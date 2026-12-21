//! MCP server for ESP32 flashing, board diagnostics, ELF section sizing, and
//! backtrace decoding.

use crate::{
	bundle::{
		FlashBundleOptions, PackFirmwareOptions, flash_firmware_bundle, inspect_bundle,
		pack_firmware_bundle,
	},
	tools::{
		find_esp_binutil, inspect_project_flash_config, resolve_elf_path, run_compact_command,
	},
};
use rmcp::{
	ServerHandler,
	handler::server::{router::tool::ToolRouter, wrapper::Parameters},
	model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
	tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use sdk_mcp_core::{
	SdkStore, ok_text, resolve_sdk_root_from_project,
	response::{ResponseBudget, clamp_max_chars},
	tool_err,
};
use serde::Deserialize;
use std::{
	fs,
	path::{Path, PathBuf},
};

/// MCP server for ESP32 deployment and diagnostics.
pub struct SdkFlashServer {
	_store: SdkStore,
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
	/// Open serial monitor after flashing (default `false`).
	#[serde(default)]
	monitor: Option<bool>,
	/// Preview exact espflash commands without flashing (default `false`).
	#[serde(default)]
	dry_run: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkFlashServer {
	/// Creates a new [`SdkFlashServer`].
	pub fn new(store: SdkStore) -> Self {
		Self {
			_store: store,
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
		let out = match run_compact_command("espflash", &args, None).await {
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

		let arg_refs: Vec<&str> = flash_args.iter().map(String::as_str).collect();
		let out = match run_compact_command("espflash", &arg_refs, Some(&project_root)).await {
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
		description = "Flash all segments of an AFWB v1 (.fwpack) archive in one command while preserving writable data partitions."
	)]
	async fn sdk_flash_bundle(
		&self,
		Parameters(params): Parameters<FlashBundleParams>,
	) -> CallToolResult {
		let opts = FlashBundleOptions {
			bundle_path: PathBuf::from(params.bundle_path.trim()),
			port: params.port,
			baud: params.baud,
			erase_parts: params.erase_parts,
			monitor: params.monitor.unwrap_or(false),
			dry_run: params.dry_run.unwrap_or(false),
		};
		let lines = match flash_firmware_bundle(&opts).await {
			Ok(l) => l,
			Err(e) => return tool_err(e),
		};
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for line in &lines {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}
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
