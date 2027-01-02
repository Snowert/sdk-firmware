//! MCP server for ESP32 flashing, board diagnostics, ELF section sizing,
//! backtrace decoding, and non-blocking serial log capture.

use rmcp::{
	ServerHandler,
	handler::server::{router::tool::ToolRouter, wrapper::Parameters},
	model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
	tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use sdk_flash::{
	bundle::{
		FlashBundleOptions, PackFirmwareOptions, flash_firmware_bundle, inspect_bundle,
		pack_firmware_bundle,
	},
	serial::{
		DEFAULT_CAPTURE_MS, DEFAULT_MONITOR_BAUD, DEFAULT_MONITOR_TTL_SECS, MonitorManager,
		MonitorReadOptions, MonitorStartOptions, ReleasedMonitor, SerialCaptureOptions,
		capture_serial_bounded, decode_panic_addresses,
	},
	tools::{
		find_esp_binutil, inspect_project_flash_config, resolve_elf_path, run_compact_command,
	},
};
use sdk_mcp_core::{
	SdkStore, ok_text, resolve_sdk_root_from_project,
	response::{ResponseBudget, clamp_max_chars},
	tool_err,
};
use serde::Deserialize;
use std::{
	fs,
	path::{Path, PathBuf},
	sync::Arc,
};

const DEFAULT_SERIAL_MAX_CHARS: usize = 3_200;

/// MCP server for ESP32 deployment, diagnostics, and non-blocking serial logs.
pub struct SdkFlashServer {
	_store: SdkStore,
	monitors: Arc<MonitorManager>,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct ListPortsParams {
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct BoardInfoParams {
	/// Serial port (e.g. `COM3`, `/dev/ttyACM0`). Optional if only one board is
	/// connected.
	#[serde(default)]
	port: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct ElfSizeParams {
	/// Firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit path to an ELF binary (overrides auto-discovery).
	#[serde(default)]
	elf_path: Option<String>,
	/// Inspect `release` ELF instead of `debug` (default `true`).
	#[serde(default)]
	release: Option<bool>,
	/// Show detailed `.iram0`/`.dram0`/`.flash` sections (`-A`) instead of
	/// summary (`-B`).
	#[serde(default)]
	sections: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct DecodeBacktraceParams {
	/// Space- or comma-separated hex PC/backtrace addresses (e.g. `"0x42001234
	/// 0x4037abcd"`).
	addresses: String,
	/// Firmware project root for ELF discovery (defaults to current working
	/// directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit path to an ELF binary.
	#[serde(default)]
	elf_path: Option<String>,
	/// Inspect `release` ELF instead of `debug` (default `true`).
	#[serde(default)]
	release: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct FlashAppParams {
	/// Firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Serial port (e.g. `COM3`).
	#[serde(default)]
	port: Option<String>,
	/// Override baud rate (defaults to `.cargo/config.toml` runner or
	/// `921600`).
	#[serde(default)]
	baud: Option<u32>,
	/// Override partition table CSV path.
	#[serde(default)]
	partition_table: Option<String>,
	/// Optional comma-separated data partitions to erase before flashing (e.g.
	/// `"state"`).
	#[serde(default)]
	erase_parts: Option<String>,
	/// Build with `--release` (default `true`).
	#[serde(default)]
	release: Option<bool>,
	/// Skip `cargo +esp build` and flash existing ELF directly (default
	/// `false`).
	#[serde(default)]
	skip_build: Option<bool>,
	/// Preview exact commands without building or flashing (default `false`).
	#[serde(default)]
	dry_run: Option<bool>,
	/// Optional bounded post-flash boot log capture duration in ms (max 30000).
	#[serde(default)]
	capture_boot_ms: Option<u64>,
	/// Optional substring trigger to stop post-flash boot capture early.
	#[serde(default)]
	stop_on: Option<String>,
	/// Optional silence timeout in ms to stop post-flash boot capture early.
	#[serde(default)]
	idle_ms: Option<u64>,
	/// UART console baud rate for post-flash capture/monitor (default 115200).
	#[serde(default)]
	serial_baud: Option<u32>,
	/// Start (or resume) a background ring-buffer monitor after flashing.
	#[serde(default)]
	start_monitor: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct PackFirmwareParams {
	/// Firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Optional output `.fwpack` path.
	#[serde(default)]
	output_path: Option<String>,
	/// Optional path to also emit a flat `0x0` merged factory `.bin`.
	#[serde(default)]
	factory_bin: Option<String>,
	/// Build Rust firmware in `--release` mode (default `true`).
	#[serde(default)]
	release: Option<bool>,
	/// Skip running the web UI build command (default `false`).
	#[serde(default)]
	skip_web_build: Option<bool>,
	/// Skip running `cargo +esp build` (default `false`).
	#[serde(default)]
	skip_rust_build: Option<bool>,
	/// Preview planned steps without executing builds or writing files.
	#[serde(default)]
	dry_run: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct InspectBundleParams {
	/// Path to an `.fwpack` (`AFWB` v1) archive.
	bundle_path: String,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct FlashBundleParams {
	/// Path to an `.fwpack` (`AFWB` v1) archive.
	bundle_path: String,
	/// Optional serial port override (e.g. `COM3`).
	#[serde(default)]
	port: Option<String>,
	/// Optional baud rate override.
	#[serde(default)]
	baud: Option<u32>,
	/// Optional comma-separated partition labels to erase before writing.
	#[serde(default)]
	erase_parts: Option<String>,
	/// Legacy alias: when `true` and `capture_boot_ms` is unset, captures up to
	/// 5000 ms of boot logs non-interactively (never hangs).
	#[serde(default)]
	monitor: Option<bool>,
	/// Optional bounded post-flash boot log capture duration in ms (max 30000).
	#[serde(default)]
	capture_boot_ms: Option<u64>,
	/// Optional substring trigger to stop post-flash boot capture early.
	#[serde(default)]
	stop_on: Option<String>,
	/// Optional silence timeout in ms to stop post-flash boot capture early.
	#[serde(default)]
	idle_ms: Option<u64>,
	/// UART console baud rate for post-flash capture/monitor (default 115200).
	#[serde(default)]
	serial_baud: Option<u32>,
	/// Start (or resume) a background ring-buffer monitor after flashing.
	#[serde(default)]
	start_monitor: Option<bool>,
	/// Optional firmware project root for automatic panic `addr2line` decoding.
	#[serde(default)]
	project_path: Option<String>,
	/// Optional ELF binary path for automatic panic `addr2line` decoding.
	#[serde(default)]
	elf_path: Option<String>,
	/// Use `release` ELF when auto-decoding panics (default `true`).
	#[serde(default)]
	release: Option<bool>,
	/// Preview exact espflash commands without flashing (default `false`).
	#[serde(default)]
	dry_run: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct ReadSerialParams {
	/// Serial port (e.g. `COM6`). Optional when unambiguous.
	#[serde(default)]
	port: Option<String>,
	/// UART console baud rate (default 115200).
	#[serde(default)]
	baud: Option<u32>,
	/// Maximum capture duration in ms (default 5000, hard cap 30000).
	#[serde(default)]
	duration_ms: Option<u64>,
	/// Optional early-stop silence window in ms after receiving at least one
	/// line.
	#[serde(default)]
	idle_ms: Option<u64>,
	/// Optional substring trigger that stops capture immediately once matched.
	#[serde(default)]
	stop_on: Option<String>,
	/// Pulse DTR/RTS to reset the board before reading (default `false`).
	#[serde(default)]
	reset: Option<bool>,
	/// Firmware project root for panic `addr2line` decoding.
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit ELF binary path for panic `addr2line` decoding.
	#[serde(default)]
	elf_path: Option<String>,
	/// Use `release` ELF when auto-decoding panics (default `true`).
	#[serde(default)]
	release: Option<bool>,
	/// Auto-decode panic backtrace addresses via `addr2line` (default `true`).
	#[serde(default)]
	decode_panic: Option<bool>,
	/// Maximum output characters (default 3200, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct MonitorStartParams {
	/// Serial port (e.g. `COM6`). Optional when unambiguous.
	#[serde(default)]
	port: Option<String>,
	/// UART console baud rate (default 115200).
	#[serde(default)]
	baud: Option<u32>,
	/// Inactivity watchdog TTL in seconds before auto-closing (default 120,
	/// max 300).
	#[serde(default)]
	ttl_secs: Option<u64>,
	/// Pulse DTR/RTS to reset the board when attaching (default `false`).
	#[serde(default)]
	reset: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct MonitorReadParams {
	/// Optional serial port (defaults to the single active monitor session).
	#[serde(default)]
	port: Option<String>,
	/// Return only lines with `seq > since_cursor` (default `0`).
	#[serde(default)]
	since_cursor: Option<u64>,
	/// Optional wait duration in ms for new lines or `stop_on` (default `0`,
	/// max 10000).
	#[serde(default)]
	wait_ms: Option<u64>,
	/// Optional substring trigger that ends `wait_ms` early once matched.
	#[serde(default)]
	stop_on: Option<String>,
	/// Optional case-insensitive substring filter.
	#[serde(default)]
	filter: Option<String>,
	/// Firmware project root for panic `addr2line` decoding.
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit ELF binary path for panic `addr2line` decoding.
	#[serde(default)]
	elf_path: Option<String>,
	/// Use `release` ELF when auto-decoding panics (default `true`).
	#[serde(default)]
	release: Option<bool>,
	/// Auto-decode panic backtrace addresses via `addr2line` (default `true`).
	#[serde(default)]
	decode_panic: Option<bool>,
	/// Maximum output characters (default 3200, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct MonitorStopParams {
	/// Optional serial port (omitting stops all active monitor sessions).
	#[serde(default)]
	port: Option<String>,
}

struct PanicDecodeContext {
	project_root: PathBuf,
	elf_path: Option<PathBuf>,
	release: bool,
	enabled: bool,
}

struct PostFlashSerialOptions {
	port: Option<String>,
	serial_baud: Option<u32>,
	capture_boot_ms: Option<u64>,
	stop_on: Option<String>,
	idle_ms: Option<u64>,
	start_monitor: Option<bool>,
	released: Vec<ReleasedMonitor>,
	panic_ctx: PanicDecodeContext,
}

#[tool_router]
impl SdkFlashServer {
	/// Creates a new [`SdkFlashServer`].
	pub fn new(store: SdkStore) -> Self {
		Self {
			_store: store,
			monitors: Arc::new(MonitorManager::new()),
			tool_router: Self::tool_router(),
		}
	}

	#[tool(description = "List available ESP32 serial ports via espflash.")]
	async fn sdk_list_ports(
		&self,
		Parameters(params): Parameters<ListPortsParams>,
	) -> CallToolResult {
		let out = match run_compact_command("espflash", &["-S", "list-ports"], None).await {
			Ok(o) => o,
			Err(e) => return tool_err(e),
		};
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for line in out.lines() {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Query connected ESP32 chip model, crystal, flash size, MAC, and features via espflash board-info."
	)]
	async fn sdk_board_info(
		&self,
		Parameters(params): Parameters<BoardInfoParams>,
	) -> CallToolResult {
		let mut args = vec!["-S", "board-info", "--non-interactive"];
		let port_owned = params
			.port
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty());
		if let Some(p) = port_owned {
			args.push("--port");
			args.push(p);
		}
		// Release any background monitor holding the COM port before espflash
		// tries to open it.
		let released = self.monitors.release_port_for_flash(port_owned);
		let out = match run_compact_command("espflash", &args, None).await {
			Ok(o) => o,
			Err(e) => return tool_err(e),
		};
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for rel in &released {
			let _ = budget.push_line(&format!("monitor: released {}", rel.port));
		}
		for line in out.lines() {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Report compiled ELF section sizes (.text, .data, .bss, .iram0, .dram0, .flash) for a firmware project."
	)]
	async fn sdk_elf_size(&self, Parameters(params): Parameters<ElfSizeParams>) -> CallToolResult {
		let project_root = resolve_project_root(params.project_path.as_deref());
		let cfg = inspect_project_flash_config(&project_root);
		let elf = match params.elf_path.as_deref().map(str::trim) {
			Some(p) if !p.is_empty() => PathBuf::from(p),
			_ => match resolve_elf_path(&project_root, &cfg, params.release.unwrap_or(true)) {
				Ok(p) => p,
				Err(e) => return tool_err(e),
			},
		};

		let Some(size_bin) = find_esp_binutil("size", cfg.target.as_deref()) else {
			return tool_err(
				"no esp-elf-size / llvm-size binary found in ~/.rustup/toolchains/esp",
			);
		};
		let elf_str = elf.to_string_lossy().into_owned();
		let size_str = size_bin.to_string_lossy().into_owned();
		let mode_flag = if params.sections.unwrap_or(false) {
			"-A"
		} else {
			"-B"
		};
		let out = match run_compact_command(&size_str, &[mode_flag, &elf_str], None).await {
			Ok(o) => o,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!("elf: {}", elf.display()));
		for line in out.lines() {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Decode ESP32 panic/backtrace hex addresses into function names and file:line locations using addr2line."
	)]
	async fn sdk_decode_backtrace(
		&self,
		Parameters(params): Parameters<DecodeBacktraceParams>,
	) -> CallToolResult {
		let project_root = resolve_project_root(params.project_path.as_deref());
		let cfg = inspect_project_flash_config(&project_root);
		let elf = match params.elf_path.as_deref().map(str::trim) {
			Some(p) if !p.is_empty() => PathBuf::from(p),
			_ => match resolve_elf_path(&project_root, &cfg, params.release.unwrap_or(true)) {
				Ok(p) => p,
				Err(e) => return tool_err(e),
			},
		};

		let addrs: Vec<&str> = params
			.addresses
			.split([',', ' ', '\n', '\t'])
			.map(str::trim)
			.filter(|s| s.starts_with("0x") || s.starts_with("0X"))
			.collect();
		if addrs.is_empty() {
			return tool_err("no hex addresses (0x...) found in 'addresses'");
		}

		let Some(a2l_bin) = find_esp_binutil("addr2line", cfg.target.as_deref()) else {
			return tool_err("no esp-elf-addr2line binary found in ~/.rustup/toolchains/esp");
		};
		let a2l_str = a2l_bin.to_string_lossy().into_owned();
		let elf_str = elf.to_string_lossy().into_owned();
		let mut args = vec!["-pfiaC", "-e", &elf_str];
		args.extend(addrs);

		let out = match run_compact_command(&a2l_str, &args, None).await {
			Ok(o) => o,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!("elf: {}", elf.display()));
		for line in out.lines() {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Build (optional) and flash an ESP32 firmware ELF non-interactively via espflash using .cargo/config.toml settings."
	)]
	async fn sdk_flash_app(
		&self,
		Parameters(params): Parameters<FlashAppParams>,
	) -> CallToolResult {
		let project_root = resolve_project_root(params.project_path.as_deref());
		let cfg = inspect_project_flash_config(&project_root);
		let release = params.release.unwrap_or(true);
		let dry_run = params.dry_run.unwrap_or(false);
		let skip_build = params.skip_build.unwrap_or(false);

		let pkg = match cfg.package_name.as_deref() {
			Some(p) => p.to_owned(),
			None => {
				return tool_err(format!(
					"missing [package].name in {}/Cargo.toml",
					project_root.display()
				));
			}
		};
		let target = match cfg.target.as_deref() {
			Some(t) => t.to_owned(),
			None => {
				return tool_err(format!(
					"missing [build].target in {}/.cargo/config.toml",
					project_root.display()
				));
			}
		};
		let profile = if release { "release" } else { "debug" };
		let elf = project_root
			.join("target")
			.join(&target)
			.join(profile)
			.join(&pkg);

		let baud_str = params.baud.or(cfg.baud).unwrap_or(921_600).to_string();
		let pt_path = params
			.partition_table
			.as_deref()
			.map(PathBuf::from)
			.or_else(|| cfg.partition_table.as_deref().map(Path::to_path_buf));

		let mut flash_args: Vec<String> = vec![
			"-S".to_owned(),
			"flash".to_owned(),
			"--non-interactive".to_owned(),
			"--baud".to_owned(),
			baud_str,
		];
		if let Some(port) = params
			.port
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
		{
			flash_args.push("--port".to_owned());
			flash_args.push(port.to_owned());
		}
		if let Some(pt) = &pt_path {
			flash_args.push("--partition-table".to_owned());
			flash_args.push(pt.to_string_lossy().into_owned());
		}
		if let Some(app_part) = cfg.target_app_partition.as_deref() {
			flash_args.push("--target-app-partition".to_owned());
			flash_args.push(app_part.to_owned());
		}
		if let Some(erase) = params
			.erase_parts
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
		{
			flash_args.push("--erase-parts".to_owned());
			flash_args.push(erase.to_owned());
		}
		flash_args.push(elf.to_string_lossy().into_owned());

		if dry_run {
			let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
			if !skip_build {
				let build_cmd = if release {
					"cargo +esp build --release"
				} else {
					"cargo +esp build"
				};
				let _ = budget.push_line(&format!(
					"build: {build_cmd} (cwd: {})",
					project_root.display()
				));
			}
			let _ = budget.push_line(&format!("flash: espflash {}", flash_args.join(" ")));
			return ok_text(budget.finish(None));
		}

		if !skip_build {
			let build_args = if release {
				vec!["+esp", "build", "--release"]
			} else {
				vec!["+esp", "build"]
			};
			if let Err(e) = run_compact_command("cargo", &build_args, Some(&project_root)).await {
				return tool_err(e);
			}
		}

		let port_opt = params
			.port
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty());
		let released = self.monitors.release_port_for_flash(port_opt);

		let arg_refs: Vec<&str> = flash_args.iter().map(String::as_str).collect();
		let out = match run_compact_command("espflash", &arg_refs, Some(&project_root)).await {
			Ok(o) => o,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for rel in &released {
			let _ = budget.push_line(&format!("monitor: released {}", rel.port));
		}
		for line in out.lines() {
			if !budget.push_line(line) {
				break;
			}
		}
		let post_opts = PostFlashSerialOptions {
			port: port_opt.map(str::to_owned),
			serial_baud: params.serial_baud,
			capture_boot_ms: params.capture_boot_ms,
			stop_on: params.stop_on,
			idle_ms: params.idle_ms,
			start_monitor: params.start_monitor,
			released,
			panic_ctx: PanicDecodeContext {
				project_root,
				elf_path: Some(elf),
				release,
				enabled: true,
			},
		};
		self.run_post_flash_serial(&post_opts, &mut budget).await;
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Build web UI + firmware ELF and pack them into a single AFWB v1 (.fwpack) archive with CRC32 validation."
	)]
	async fn sdk_pack_firmware(
		&self,
		Parameters(params): Parameters<PackFirmwareParams>,
	) -> CallToolResult {
		let opts = PackFirmwareOptions {
			project_root: resolve_project_root(params.project_path.as_deref()),
			output_path: params
				.output_path
				.as_deref()
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(PathBuf::from),
			factory_bin_path: params
				.factory_bin
				.as_deref()
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(PathBuf::from),
			release: params.release.unwrap_or(true),
			elf_path: None,
			skip_web_build: params.skip_web_build.unwrap_or(false),
			skip_rust_build: params.skip_rust_build.unwrap_or(false),
			dry_run: params.dry_run.unwrap_or(false),
		};
		let report = match pack_firmware_bundle(&opts).await {
			Ok(r) => r,
			Err(e) => return tool_err(e),
		};
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for line in &report.lines {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Inspect and CRC-validate an AFWB v1 (.fwpack) single-archive firmware bundle."
	)]
	async fn sdk_inspect_bundle(
		&self,
		Parameters(params): Parameters<InspectBundleParams>,
	) -> CallToolResult {
		let path = PathBuf::from(params.bundle_path.trim());
		let bytes = match fs::read(&path) {
			Ok(b) => b,
			Err(e) => return tool_err(format!("failed to read {}: {e}", path.display())),
		};
		let manifest = match inspect_bundle(&bytes) {
			Ok(m) => m,
			Err(e) => return tool_err(e),
		};
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"{}: valid AFWB v{} | pkg={} | chip={} | flash={}",
			path.display(),
			manifest.format_version,
			manifest.package,
			manifest.chip,
			manifest.flash_size.as_deref().unwrap_or("-")
		));
		for seg in &manifest.segments {
			if !budget.push_line(&format!(
				"- {} | flash=0x{:X} | len={} B | crc32=0x{:08X}",
				seg.label, seg.flash_offset, seg.length, seg.crc32
			)) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Flash all segments of an AFWB v1 (.fwpack) archive while preserving data partitions. Auto-releases active monitors on that port; supports bounded non-blocking boot capture."
	)]
	async fn sdk_flash_bundle(
		&self,
		Parameters(params): Parameters<FlashBundleParams>,
	) -> CallToolResult {
		let bundle_path = PathBuf::from(params.bundle_path.trim());
		let dry_run = params.dry_run.unwrap_or(false);
		let port_opt = params
			.port
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.map(str::to_owned);
		let released = if dry_run {
			Vec::new()
		} else {
			self.monitors.release_port_for_flash(port_opt.as_deref())
		};

		// Never pass `monitor: true` into `flash_firmware_bundle` from MCP:
		// that launches interactive `espflash --monitor` which never exits. Map
		// the legacy flag to a bounded 5s non-blocking capture instead.
		let capture_boot_ms = params.capture_boot_ms.or_else(|| {
			if params.monitor.unwrap_or(false) {
				Some(DEFAULT_CAPTURE_MS)
			} else {
				None
			}
		});

		let opts = FlashBundleOptions {
			bundle_path: bundle_path.to_path_buf(),
			elf_path: None,
			port: port_opt.as_deref().map(str::to_owned),
			baud: params.baud,
			erase_parts: params.erase_parts,
			monitor: false,
			interactive: false,
			dry_run,
		};
		let lines = match flash_firmware_bundle(&opts).await {
			Ok(l) => l,
			Err(e) => return tool_err(e),
		};
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for rel in &released {
			let _ = budget.push_line(&format!("monitor: released {}", rel.port));
		}
		for line in &lines {
			if !budget.push_line(line) {
				break;
			}
		}
		if !dry_run {
			let project_root = params
				.project_path
				.as_deref()
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(PathBuf::from)
				.or_else(|| infer_project_root_from_bundle(&bundle_path))
				.unwrap_or_else(|| resolve_project_root(None));
			let elf_override = params
				.elf_path
				.as_deref()
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(PathBuf::from);
			let post_opts = PostFlashSerialOptions {
				port: port_opt,
				serial_baud: params.serial_baud,
				capture_boot_ms,
				stop_on: params.stop_on,
				idle_ms: params.idle_ms,
				start_monitor: params.start_monitor,
				released,
				panic_ctx: PanicDecodeContext {
					project_root,
					elf_path: elf_override,
					release: params.release.unwrap_or(true),
					enabled: true,
				},
			};
			self.run_post_flash_serial(&post_opts, &mut budget).await;
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "One-shot bounded ESP32 serial log capture (never hangs). Stops at duration_ms (max 30000), stop_on pattern, idle_ms silence, or panic (with auto addr2line decode)."
	)]
	async fn sdk_read_serial(
		&self,
		Parameters(params): Parameters<ReadSerialParams>,
	) -> CallToolResult {
		let port_opt = params
			.port
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.map(str::to_owned);
		let released = self.monitors.release_port_for_flash(port_opt.as_deref());
		let opts = SerialCaptureOptions {
			port: port_opt,
			baud: params.baud.unwrap_or(DEFAULT_MONITOR_BAUD),
			duration_ms: params.duration_ms.unwrap_or(DEFAULT_CAPTURE_MS),
			idle_ms: params.idle_ms,
			stop_on: params.stop_on,
			reset_board: params.reset.unwrap_or(false),
			..SerialCaptureOptions::default()
		};
		let report = match capture_serial_bounded(&opts).await {
			Ok(r) => r,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(
			params.max_chars.or(Some(DEFAULT_SERIAL_MAX_CHARS)),
		));
		for rel in &released {
			let _ = budget.push_line(&format!("monitor: released {}", rel.port));
		}
		let _ = budget.push_line(&format!(
			"serial: port={} baud={} elapsed={}ms stop={} lines={} dropped={}",
			report.port,
			report.baud,
			report.elapsed_ms,
			report.stop_reason.as_str(),
			report.lines.len(),
			report.dropped_lines
		));
		for line in &report.lines {
			if !budget.push_line(line) {
				break;
			}
		}
		let panic_ctx = PanicDecodeContext {
			project_root: resolve_project_root(params.project_path.as_deref()),
			elf_path: params
				.elf_path
				.as_deref()
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(PathBuf::from),
			release: params.release.unwrap_or(true),
			enabled: params.decode_panic.unwrap_or(true),
		};
		append_panic_decode(
			report.panic_detected,
			&report.backtrace_addresses,
			&panic_ctx,
			&mut budget,
		)
		.await;
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Start a background ring-buffer serial monitor session with inactivity TTL auto-close (default 120s, max 300s) for interactive debugging."
	)]
	async fn sdk_monitor_start(
		&self,
		Parameters(params): Parameters<MonitorStartParams>,
	) -> CallToolResult {
		let opts = MonitorStartOptions {
			port: params.port,
			baud: params.baud.unwrap_or(DEFAULT_MONITOR_BAUD),
			ttl_secs: params.ttl_secs.unwrap_or(DEFAULT_MONITOR_TTL_SECS),
			reset_board: params.reset.unwrap_or(false),
			..MonitorStartOptions::default()
		};
		match self.monitors.start(&opts) {
			Ok(report) => ok_text(format!(
				"monitor: started port={} baud={} ttl={}s cursor={} replaced={}",
				report.port, report.baud, report.ttl_secs, report.cursor, report.replaced_existing
			)),
			Err(e) => tool_err(e),
		}
	}

	#[tool(
		description = "Read new lines since since_cursor from an active background serial monitor (optional wait_ms up to 10000, stop_on, filter, and panic addr2line decode)."
	)]
	async fn sdk_monitor_read(
		&self,
		Parameters(params): Parameters<MonitorReadParams>,
	) -> CallToolResult {
		let opts = MonitorReadOptions {
			port: params.port,
			since_cursor: params.since_cursor.unwrap_or(0),
			wait_ms: params.wait_ms.unwrap_or(0),
			stop_on: params.stop_on,
			filter: params.filter,
		};
		let report = match self.monitors.read(&opts).await {
			Ok(r) => r,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(
			params.max_chars.or(Some(DEFAULT_SERIAL_MAX_CHARS)),
		));
		let status = match &report.closed_reason {
			Some(reason) => format!("closed ({reason})"),
			None => "active".to_owned(),
		};
		let _ = budget.push_line(&format!(
			"monitor: port={} status={} next_cursor={} lines={} dropped={} panic={}",
			report.port,
			status,
			report.next_cursor,
			report.lines.len(),
			report.dropped_count,
			report.panic_detected
		));
		for line in &report.lines {
			if !budget.push_line(&format!(
				"[#{} +{}ms] {}",
				line.seq, line.elapsed_ms, line.text
			)) {
				break;
			}
		}
		let panic_ctx = PanicDecodeContext {
			project_root: resolve_project_root(params.project_path.as_deref()),
			elf_path: params
				.elf_path
				.as_deref()
				.map(str::trim)
				.filter(|s| !s.is_empty())
				.map(PathBuf::from),
			release: params.release.unwrap_or(true),
			enabled: params.decode_panic.unwrap_or(true),
		};
		append_panic_decode(
			report.panic_detected,
			&report.backtrace_addresses,
			&panic_ctx,
			&mut budget,
		)
		.await;
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Stop an active background serial monitor session and release its COM port."
	)]
	async fn sdk_monitor_stop(
		&self,
		Parameters(params): Parameters<MonitorStopParams>,
	) -> CallToolResult {
		let stopped = self.monitors.stop(params.port.as_deref());
		if stopped.is_empty() {
			ok_text("monitor: no matching active session".to_owned())
		} else {
			ok_text(format!("monitor: stopped {}", stopped.join(", ")))
		}
	}

	async fn run_post_flash_serial(
		&self,
		opts: &PostFlashSerialOptions,
		budget: &mut ResponseBudget,
	) {
		let baud = opts
			.serial_baud
			.or_else(|| opts.released.first().map(|r| r.baud))
			.unwrap_or(DEFAULT_MONITOR_BAUD);

		if let Some(duration_ms) = opts.capture_boot_ms.filter(|ms| *ms > 0) {
			let cap_opts = SerialCaptureOptions {
				port: opts.port.as_deref().map(str::to_owned),
				baud,
				duration_ms,
				idle_ms: opts.idle_ms,
				stop_on: opts.stop_on.as_deref().map(str::to_owned),
				reset_board: false,
				..SerialCaptureOptions::default()
			};
			match capture_serial_bounded(&cap_opts).await {
				Ok(report) => {
					let _ = budget.push_line(&format!(
						"boot-log: port={} baud={} elapsed={}ms stop={} lines={} dropped={}",
						report.port,
						report.baud,
						report.elapsed_ms,
						report.stop_reason.as_str(),
						report.lines.len(),
						report.dropped_lines
					));
					for line in &report.lines {
						if !budget.push_line(line) {
							break;
						}
					}
					append_panic_decode(
						report.panic_detected,
						&report.backtrace_addresses,
						&opts.panic_ctx,
						budget,
					)
					.await;
				}
				Err(err) => {
					let _ = budget.push_line(&format!("boot-log error: {err}"));
				}
			}
		}

		// Explicitly requested, OR resume a monitor that was released for flash
		// (when the caller didn't opt out and didn't request a one-shot
		// capture).
		let should_start_monitor = match opts.start_monitor {
			Some(flag) => flag,
			None => !opts.released.is_empty() && opts.capture_boot_ms.is_none(),
		};
		if should_start_monitor {
			let ttl_secs = opts
				.released
				.first()
				.map_or(DEFAULT_MONITOR_TTL_SECS, |r| r.ttl_secs);
			let start_opts = MonitorStartOptions {
				port: opts
					.port
					.as_deref()
					.map(str::to_owned)
					.or_else(|| opts.released.first().map(|r| r.port.as_str().to_owned())),
				baud,
				ttl_secs,
				reset_board: false,
				..MonitorStartOptions::default()
			};
			match self.monitors.start(&start_opts) {
				Ok(rep) => {
					let _ = budget.push_line(&format!(
						"monitor: resumed port={} baud={} ttl={}s cursor={}",
						rep.port, rep.baud, rep.ttl_secs, rep.cursor
					));
				}
				Err(err) => {
					let _ = budget.push_line(&format!("monitor resume error: {err}"));
				}
			}
		}
	}
}

async fn append_panic_decode(
	panic_detected: bool,
	addresses: &[String],
	ctx: &PanicDecodeContext,
	budget: &mut ResponseBudget,
) {
	if !panic_detected {
		return;
	}
	let _ = budget.push_line(&format!(
		"panic: detected backtrace={}",
		if addresses.is_empty() {
			"none".to_owned()
		} else {
			addresses.join(", ")
		}
	));
	if !ctx.enabled || addresses.is_empty() {
		return;
	}
	match decode_panic_addresses(
		&ctx.project_root,
		ctx.elf_path.as_deref(),
		ctx.release,
		addresses,
	)
	.await
	{
		Ok(lines) => {
			for line in lines {
				if !budget.push_line(&format!("  {line}")) {
					break;
				}
			}
		}
		Err(err) => {
			let _ = budget.push_line(&format!("  addr2line skipped: {err}"));
		}
	}
}

fn infer_project_root_from_bundle(bundle_path: &Path) -> Option<PathBuf> {
	let mut dir = bundle_path.parent();
	for _ in 0..4 {
		let cur = dir?;
		if cur.join("Cargo.toml").is_file() {
			return Some(cur.to_path_buf());
		}
		dir = cur.parent();
	}
	None
}

fn resolve_project_root(raw: Option<&str>) -> PathBuf {
	match raw.map(str::trim).filter(|s| !s.is_empty()) {
		Some(p) => PathBuf::from(p),
		None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkFlashServer {
	fn get_info(&self) -> ServerConfig {
		let mut caps = ServerCapabilities::default();
		caps.tools = Some(Default::default());
		ServerConfig::new(caps).with_server_info(Implementation::new(
			env!("CARGO_PKG_NAME"),
			env!("CARGO_PKG_VERSION"),
		))
	}
}

/// Resolves the SDK root from an optional `--sdk-root` override or project
/// context.
pub fn resolve_root(cli_override: Option<&Path>) -> Result<PathBuf, sdk_mcp_core::CoreError> {
	match cli_override {
		Some(p) => sdk_mcp_core::resolve_sdk_root(Some(p)),
		None => {
			if let Ok(cwd) = std::env::current_dir()
				&& let Some(root) = resolve_sdk_root_from_project(&cwd)
			{
				return Ok(root);
			}
			sdk_mcp_core::resolve_sdk_root(None)
		}
	}
}
