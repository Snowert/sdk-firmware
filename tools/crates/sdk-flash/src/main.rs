//! Standalone CLI entry point for `cargo-sdk-flash`.
//!
//! Subcommands:
//! - `pack`: build web UI (optional) + firmware ELF and pack `AFWB` v1
//!   `.fwpack` (and optional flat `--factory-bin`).
//! - `inspect`: parse and CRC32-validate an existing `.fwpack` archive.
//! - `flash-bundle`: flash all segments of a `.fwpack` while preserving data
//!   partitions.
//! - `deploy`: `pack` followed by `flash-bundle`.
//! - `run`: Cargo `runner` mode (`pack` existing ELF + `flash-bundle` +
//!   optional monitor).
//! - `logs`: bounded non-blocking serial log capture (with optional reset,
//!   early-stop pattern, idle timeout, and panic `addr2line` decoding).
//! - `self-update`: rebuild and reinstall `cargo-sdk-flash` from `tools/`.

use sdk_awbp::sdk_root::{resolve_sdk_root, resolve_sdk_root_from_project};
use sdk_flash::{
	bundle::{
		FlashBundleOptions, PackFirmwareOptions, flash_firmware_bundle, inspect_bundle,
		pack_firmware_bundle,
	},
	self_update::{
		AUTO_UPDATE_ENV, FreshnessStatus, REEXEC_GUARD_ENV, auto_update_enabled, check_freshness,
		cleanup_stale_backup, perform_self_update, reexec_updated, short_fingerprint,
	},
	serial::{
		DEFAULT_CAPTURE_MS, DEFAULT_MONITOR_BAUD, SerialCaptureOptions, capture_serial_bounded,
		decode_panic_addresses,
	},
};
use std::{fs, path::PathBuf, process::ExitCode};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
	cleanup_stale_backup();

	let raw_args: Vec<String> = std::env::args().collect();
	let invoked_as_cargo = raw_args
		.first()
		.is_some_and(|a| a.to_ascii_lowercase().contains("cargo-sdk-flash"));
	let mut args: Vec<String> = raw_args.into_iter().skip(1).collect();
	if invoked_as_cargo && args.first().map(String::as_str) == Some("sdk-flash") {
		args.remove(0);
	}

	if let Some(first) = args.first().map(String::as_str) {
		match first {
			"--version" | "-V" => {
				println!(
					"cargo-sdk-flash {} ({})",
					env!("CARGO_PKG_VERSION"),
					short_fingerprint()
				);
				return ExitCode::SUCCESS;
			}
			"--help" | "-h" => {
				print_usage();
				return ExitCode::SUCCESS;
			}
			_ => {}
		}
	}

	match run_cli(&args).await {
		Ok(code) => code,
		Err(err) => {
			eprintln!("error: {err}");
			ExitCode::from(1)
		}
	}
}

fn print_usage() {
	println!(
		"cargo-sdk-flash {} ({})\n\n\
		 usage:\n  \
		 cargo sdk-flash pack [options]\n  \
		 cargo sdk-flash inspect <bundle.fwpack>\n  \
		 cargo sdk-flash flash-bundle <bundle.fwpack> [--port P] [--baud B] [--erase-parts L] [--monitor] [--dry-run]\n  \
		 cargo sdk-flash deploy [options]\n  \
		 cargo sdk-flash run [options] <ELF_PATH> [extra options]\n  \
		 cargo sdk-flash logs [--port P] [--baud 115200] [--duration-ms 5000] [--idle-ms N] [--stop-on PAT] [--reset] [--project DIR]\n  \
		 cargo sdk-flash self-update [--project DIR] [--sdk-root DIR]\n\n\
		 global options:\n  \
		 --auto-update   Rebuild/reinstall automatically when tools/ sources changed (or set {AUTO_UPDATE_ENV}=1)\n  \
		 --version, -V   Print version and source fingerprint\n  \
		 --help, -h      Show this help",
		env!("CARGO_PKG_VERSION"),
		short_fingerprint()
	);
}

async fn run_cli(args: &[String]) -> Result<ExitCode, String> {
	let Some(cmd) = args.first().map(String::as_str) else {
		return Err(
			"usage: cargo sdk-flash <pack|inspect|flash-bundle|deploy|run|logs|self-update> [options]"
				.to_owned(),
		);
	};
	let rest = &args[1..];

	match cmd {
		"pack" => {
			let (opts, auto_update) = parse_pack_args(rest)?;
			if let Some(code) = maybe_handle_staleness(&opts.project_root, auto_update, args)? {
				return Ok(code);
			}
			let report = pack_firmware_bundle(&opts).await?;
			for line in report.lines {
				println!("{line}");
			}
			Ok(ExitCode::SUCCESS)
		}
		"inspect" => {
			let path = rest
				.first()
				.map(PathBuf::from)
				.ok_or_else(|| "usage: cargo sdk-flash inspect <bundle.fwpack>".to_owned())?;
			let bytes =
				fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
			let manifest = inspect_bundle(&bytes)?;
			println!(
				"{}: valid AFWB v{} | pkg={} | chip={} | flash={} | baud={}",
				path.display(),
				manifest.format_version,
				manifest.package,
				manifest.chip,
				manifest.flash_size.as_deref().unwrap_or("-"),
				manifest.baud
			);
			for seg in &manifest.segments {
				println!(
					"- {} | flash=0x{:X} | len={} B | archive_offset=0x{:X} | crc32=0x{:08X}",
					seg.label, seg.flash_offset, seg.length, seg.archive_offset, seg.crc32
				);
			}
			Ok(ExitCode::SUCCESS)
		}
		"flash-bundle" => {
			let bundle_path = rest.first().map(PathBuf::from).ok_or_else(|| {
				"usage: cargo sdk-flash flash-bundle <bundle.fwpack> [--port P] [--baud B] [--erase-parts L] [--monitor] [--dry-run]".to_owned()
			})?;
			let opts = parse_flash_args(bundle_path, &rest[1..])?;
			let lines = flash_firmware_bundle(&opts).await?;
			for line in lines {
				println!("{line}");
			}
			Ok(ExitCode::SUCCESS)
		}
		"deploy" => {
			let (pack_opts, auto_update) = parse_pack_args(rest)?;
			if let Some(code) = maybe_handle_staleness(&pack_opts.project_root, auto_update, args)?
			{
				return Ok(code);
			}
			let report = pack_firmware_bundle(&pack_opts).await?;
			for line in report.lines {
				println!("{line}");
			}
			let flash_opts = parse_flash_args(report.bundle_path, rest)?;
			let lines = flash_firmware_bundle(&flash_opts).await?;
			for line in lines {
				println!("{line}");
			}
			Ok(ExitCode::SUCCESS)
		}
		"run" => {
			let (pack_opts, mut flash_opts, auto_update) = parse_run_args(rest)?;
			if let Some(code) = maybe_handle_staleness(&pack_opts.project_root, auto_update, args)?
			{
				return Ok(code);
			}
			let report = pack_firmware_bundle(&pack_opts).await?;
			for line in report.lines {
				println!("{line}");
			}
			flash_opts.bundle_path = report.bundle_path;
			let lines = flash_firmware_bundle(&flash_opts).await?;
			for line in lines {
				println!("{line}");
			}
			Ok(ExitCode::SUCCESS)
		}
		"logs" => {
			let (opts, project_root) = parse_logs_args(rest)?;
			let report = capture_serial_bounded(&opts).await?;
			println!(
				"serial: port={} baud={} elapsed={}ms stop={} lines={} dropped={}",
				report.port,
				report.baud,
				report.elapsed_ms,
				report.stop_reason.as_str(),
				report.lines.len(),
				report.dropped_lines
			);
			for line in &report.lines {
				println!("{line}");
			}
			if report.panic_detected && !report.backtrace_addresses.is_empty() {
				println!(
					"panic detected; backtrace={}",
					report.backtrace_addresses.join(", ")
				);
				if let Ok(decoded) =
					decode_panic_addresses(&project_root, None, true, &report.backtrace_addresses)
						.await
				{
					for line in decoded {
						println!("  {line}");
					}
				}
			}
			Ok(ExitCode::SUCCESS)
		}
		"self-update" => {
			let (project_root, sdk_override) = parse_self_update_args(rest)?;
			let sdk_root = match sdk_override {
				Some(path) => resolve_sdk_root(Some(&path))
					.ok_or_else(|| format!("invalid --sdk-root '{}'", path.display()))?,
				None => resolve_sdk_root_from_project(&project_root)
					.or_else(|| resolve_sdk_root(None))
					.ok_or_else(|| {
						"could not locate sdk-firmware root (pass --sdk-root <path>)".to_owned()
					})?,
			};
			let msg = perform_self_update(&sdk_root)?;
			println!("{msg}");
			Ok(ExitCode::SUCCESS)
		}
		other => Err(format!(
			"unknown subcommand '{other}' (expected: pack, inspect, flash-bundle, deploy, run, logs, self-update)"
		)),
	}
}

fn maybe_handle_staleness(
	project_root: &std::path::Path,
	cli_auto_update: bool,
	full_args: &[String],
) -> Result<Option<ExitCode>, String> {
	if std::env::var_os(REEXEC_GUARD_ENV).is_some() {
		return Ok(None);
	}
	match check_freshness(project_root) {
		FreshnessStatus::UpToDate | FreshnessStatus::Unknown => Ok(None),
		FreshnessStatus::Outdated {
			sdk_root,
			installed,
			expected,
		} => {
			let inst_short = &installed[..installed.len().min(8)];
			let exp_short = &expected[..expected.len().min(8)];
			if auto_update_enabled(cli_auto_update) {
				eprintln!(
					"cargo-sdk-flash: outdated ({inst_short} != {exp_short}); updating from {}...",
					sdk_root.display()
				);
				perform_self_update(&sdk_root)?;
				let code = reexec_updated(full_args)?;
				Ok(Some(code))
			} else {
				eprintln!(
					"warning: cargo-sdk-flash is outdated ({inst_short} != {exp_short}); run 'cargo-sdk-flash self-update' or set {AUTO_UPDATE_ENV}=1"
				);
				Ok(None)
			}
		}
	}
}

fn parse_logs_args(args: &[String]) -> Result<(SerialCaptureOptions, PathBuf), String> {
	let mut opts = SerialCaptureOptions {
		baud: DEFAULT_MONITOR_BAUD,
		duration_ms: DEFAULT_CAPTURE_MS,
		..SerialCaptureOptions::default()
	};
	let mut project_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
	let mut idx = 0;
	while idx < args.len() {
		match args[idx].as_str() {
			"--port" | "-p" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--port requires a value".to_owned())?;
				opts.port = Some(val.as_str().to_owned());
				idx += 2;
			}
			"--baud" | "-b" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--baud requires a number".to_owned())?;
				opts.baud = val
					.parse::<u32>()
					.map_err(|_| format!("invalid --baud value '{val}'"))?;
				idx += 2;
			}
			"--duration-ms" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--duration-ms requires a number".to_owned())?;
				opts.duration_ms = val
					.parse::<u64>()
					.map_err(|_| format!("invalid --duration-ms value '{val}'"))?;
				idx += 2;
			}
			"--idle-ms" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--idle-ms requires a number".to_owned())?;
				opts.idle_ms = Some(
					val.parse::<u64>()
						.map_err(|_| format!("invalid --idle-ms value '{val}'"))?,
				);
				idx += 2;
			}
			"--stop-on" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--stop-on requires a pattern".to_owned())?;
				opts.stop_on = Some(val.as_str().to_owned());
				idx += 2;
			}
			"--reset" => {
				opts.reset_board = true;
				idx += 1;
			}
			"--project" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--project requires a path".to_owned())?;
				project_root = PathBuf::from(val);
				idx += 2;
			}
			other => return Err(format!("unknown option '{other}'")),
		}
	}
	Ok((opts, project_root))
}

fn parse_self_update_args(args: &[String]) -> Result<(PathBuf, Option<PathBuf>), String> {
	let mut project_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
	let mut sdk_override = None;
	let mut idx = 0;
	while idx < args.len() {
		match args[idx].as_str() {
			"--project" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--project requires a path".to_owned())?;
				project_root = PathBuf::from(val);
				idx += 2;
			}
			"--sdk-root" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--sdk-root requires a path".to_owned())?;
				sdk_override = Some(PathBuf::from(val));
				idx += 2;
			}
			other => return Err(format!("unknown option '{other}'")),
		}
	}
	Ok((project_root, sdk_override))
}

fn parse_pack_args(args: &[String]) -> Result<(PackFirmwareOptions, bool), String> {
	let mut project_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
	let mut output_path = None;
	let mut factory_bin_path = None;
	let mut release = true;
	let mut skip_web_build = false;
	let mut skip_rust_build = false;
	let mut dry_run = false;
	let mut auto_update = false;

	let mut idx = 0;
	while idx < args.len() {
		match args[idx].as_str() {
			"--project" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--project requires a path".to_owned())?;
				project_root = PathBuf::from(val);
				idx += 2;
			}
			"--output" | "-o" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--output requires a path".to_owned())?;
				output_path = Some(PathBuf::from(val));
				idx += 2;
			}
			"--factory-bin" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--factory-bin requires a path".to_owned())?;
				factory_bin_path = Some(PathBuf::from(val));
				idx += 2;
			}
			"--debug" => {
				release = false;
				idx += 1;
			}
			"--release" => {
				release = true;
				idx += 1;
			}
			"--skip-web-build" => {
				skip_web_build = true;
				idx += 1;
			}
			"--skip-rust-build" => {
				skip_rust_build = true;
				idx += 1;
			}
			"--dry-run" => {
				dry_run = true;
				idx += 1;
			}
			"--auto-update" => {
				auto_update = true;
				idx += 1;
			}
			"--port" | "--baud" | "--erase-parts" => {
				idx += 2;
			}
			"--monitor" => {
				idx += 1;
			}
			other => return Err(format!("unknown option '{other}'")),
		}
	}

	Ok((
		PackFirmwareOptions {
			project_root,
			output_path,
			factory_bin_path,
			release,
			elf_path: None,
			skip_web_build,
			skip_rust_build,
			dry_run,
		},
		auto_update,
	))
}

fn parse_run_args(
	args: &[String],
) -> Result<(PackFirmwareOptions, FlashBundleOptions, bool), String> {
	let mut project_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
	let mut output_path = None;
	let mut factory_bin_path = None;
	let mut elf_path = None;
	let mut port = None;
	let mut baud = None;
	let mut erase_parts = None;
	let mut monitor = false;
	let mut skip_web_build = false;
	let mut dry_run = false;
	let mut auto_update = false;

	let mut idx = 0;
	while idx < args.len() {
		match args[idx].as_str() {
			"--project" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--project requires a path".to_owned())?;
				project_root = PathBuf::from(val);
				idx += 2;
			}
			"--output" | "-o" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--output requires a path".to_owned())?;
				output_path = Some(PathBuf::from(val));
				idx += 2;
			}
			"--factory-bin" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--factory-bin requires a path".to_owned())?;
				factory_bin_path = Some(PathBuf::from(val));
				idx += 2;
			}
			"--port" | "-p" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--port requires a value".to_owned())?;
				port = Some(val.as_str().to_owned());
				idx += 2;
			}
			"--baud" | "-B" | "-b" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--baud requires a number".to_owned())?;
				baud = Some(
					val.parse::<u32>()
						.map_err(|_| format!("invalid --baud value '{val}'"))?,
				);
				idx += 2;
			}
			"--partition-table" => {
				args.get(idx + 1)
					.ok_or_else(|| "--partition-table requires a path".to_owned())?;
				idx += 2;
			}
			"--target-app-partition" => {
				args.get(idx + 1)
					.ok_or_else(|| "--target-app-partition requires a label".to_owned())?;
				idx += 2;
			}
			"--erase-parts" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--erase-parts requires a label list".to_owned())?;
				erase_parts = Some(val.as_str().to_owned());
				idx += 2;
			}
			"--monitor" | "-M" => {
				monitor = true;
				idx += 1;
			}
			"--skip-web-build" => {
				skip_web_build = true;
				idx += 1;
			}
			"--dry-run" => {
				dry_run = true;
				idx += 1;
			}
			"--auto-update" => {
				auto_update = true;
				idx += 1;
			}
			other if other.starts_with('-') => {
				return Err(format!("unknown option '{other}'"));
			}
			positional => {
				if elf_path.is_some() {
					return Err(format!("unexpected extra argument '{positional}'"));
				}
				elf_path = Some(PathBuf::from(positional));
				idx += 1;
			}
		}
	}

	let elf = elf_path.ok_or_else(|| {
		"usage: cargo-sdk-flash run [options] <ELF_PATH> [extra options]".to_owned()
	})?;
	let release = !elf.to_string_lossy().contains("debug");
	let pack_opts = PackFirmwareOptions {
		project_root,
		output_path,
		factory_bin_path,
		release,
		elf_path: Some(elf.to_path_buf()),
		skip_web_build,
		skip_rust_build: true,
		dry_run,
	};
	let flash_opts = FlashBundleOptions {
		bundle_path: PathBuf::new(),
		elf_path: Some(elf),
		port,
		baud,
		erase_parts,
		monitor,
		interactive: true,
		dry_run,
	};
	Ok((pack_opts, flash_opts, auto_update))
}

fn parse_flash_args(bundle_path: PathBuf, args: &[String]) -> Result<FlashBundleOptions, String> {
	let mut port = None;
	let mut baud = None;
	let mut erase_parts = None;
	let mut monitor = false;
	let mut dry_run = false;

	let mut idx = 0;
	while idx < args.len() {
		match args[idx].as_str() {
			"--port" | "-p" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--port requires a value".to_owned())?;
				port = Some(val.as_str().to_owned());
				idx += 2;
			}
			"--baud" | "-b" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--baud requires a number".to_owned())?;
				baud = Some(
					val.parse::<u32>()
						.map_err(|_| format!("invalid --baud value '{val}'"))?,
				);
				idx += 2;
			}
			"--erase-parts" => {
				let val = args
					.get(idx + 1)
					.ok_or_else(|| "--erase-parts requires a label list".to_owned())?;
				erase_parts = Some(val.as_str().to_owned());
				idx += 2;
			}
			"--monitor" | "-M" => {
				monitor = true;
				idx += 1;
			}
			"--dry-run" => {
				dry_run = true;
				idx += 1;
			}
			"--project" | "--output" | "-o" | "--factory-bin" => {
				idx += 2;
			}
			"--debug" | "--release" | "--skip-web-build" | "--skip-rust-build"
			| "--auto-update" => {
				idx += 1;
			}
			other => return Err(format!("unknown option '{other}'")),
		}
	}

	Ok(FlashBundleOptions {
		bundle_path,
		elf_path: None,
		port,
		baud,
		erase_parts,
		monitor,
		interactive: monitor,
		dry_run,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn to_args(items: &[&str]) -> Vec<String> {
		items.iter().map(|s| (*s).to_owned()).collect()
	}

	#[test]
	fn parses_run_args_before_and_after_elf_path() {
		let args = to_args(&[
			"--monitor",
			"--baud",
			"921600",
			"--partition-table",
			"resources/partitions/partitions.csv",
			"--target-app-partition",
			"factory",
			"--factory-bin",
			"target/bundle/firmware.bin",
			"target/xtensa-esp32s3-none-elf/release/firmware",
			"--port",
			"COM5",
			"--skip-web-build",
			"--auto-update",
			"--dry-run",
		]);
		let (pack, flash, auto_update) = parse_run_args(&args).expect("parse run args");
		assert_eq!(
			pack.elf_path.as_deref(),
			Some(std::path::Path::new(
				"target/xtensa-esp32s3-none-elf/release/firmware"
			))
		);
		assert!(pack.skip_rust_build);
		assert!(pack.skip_web_build);
		assert!(pack.dry_run);
		assert!(pack.release);
		assert!(auto_update);
		assert_eq!(
			pack.factory_bin_path.as_deref(),
			Some(std::path::Path::new("target/bundle/firmware.bin"))
		);

		assert_eq!(flash.port.as_deref(), Some("COM5"));
		assert_eq!(flash.baud, Some(921600));
		assert!(flash.monitor);
		assert!(flash.interactive);
		assert!(flash.dry_run);
		assert_eq!(flash.elf_path, pack.elf_path);
	}

	#[test]
	fn parse_run_args_accepts_elf_before_flags_and_requires_elf() {
		let args = to_args(&[
			"target/xtensa-esp32s3-none-elf/debug/firmware",
			"-M",
			"-p",
			"COM4",
		]);
		let (pack, flash, auto_update) = parse_run_args(&args).expect("parse elf-first args");
		assert!(!pack.release);
		assert!(flash.monitor);
		assert!(!auto_update);
		assert_eq!(flash.port.as_deref(), Some("COM4"));

		assert!(parse_run_args(&to_args(&["--monitor"])).is_err());
	}

	#[test]
	fn parse_pack_args_handles_auto_update() {
		let args = to_args(&[
			"--release",
			"--skip-web-build",
			"--auto-update",
			"--dry-run",
		]);
		let (pack, auto_update) = parse_pack_args(&args).expect("parse pack args");
		assert!(pack.release);
		assert!(pack.skip_web_build);
		assert!(pack.dry_run);
		assert!(auto_update);
	}

	#[test]
	fn parse_logs_args_supports_defaults_flags_and_rejects_bad_input() {
		let (defaults, _) = parse_logs_args(&[]).expect("default logs args");
		assert!(defaults.port.is_none());
		assert_eq!(defaults.baud, DEFAULT_MONITOR_BAUD);
		assert_eq!(defaults.duration_ms, DEFAULT_CAPTURE_MS);
		assert!(defaults.idle_ms.is_none());
		assert!(defaults.stop_on.is_none());
		assert!(!defaults.reset_board);

		let args = to_args(&[
			"--port",
			"COM6",
			"--baud",
			"115200",
			"--duration-ms",
			"8000",
			"--idle-ms",
			"1500",
			"--stop-on",
			"Station IPv4 ready",
			"--reset",
			"--project",
			"alarm/firmware",
		]);
		let (opts, project_root) = parse_logs_args(&args).expect("full logs args");
		assert_eq!(opts.port.as_deref(), Some("COM6"));
		assert_eq!(opts.baud, 115_200);
		assert_eq!(opts.duration_ms, 8_000);
		assert_eq!(opts.idle_ms, Some(1_500));
		assert_eq!(opts.stop_on.as_deref(), Some("Station IPv4 ready"));
		assert!(opts.reset_board);
		assert_eq!(project_root, PathBuf::from("alarm/firmware"));

		assert!(parse_logs_args(&to_args(&["--baud", "not-a-num"])).is_err());
		assert!(parse_logs_args(&to_args(&["--duration-ms"])).is_err());
		assert!(parse_logs_args(&to_args(&["--unknown"])).is_err());
	}
}
