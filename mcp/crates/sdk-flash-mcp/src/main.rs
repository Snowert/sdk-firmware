//! Entry point for `sdk-flash-mcp` (MCP `stdio` server) and
//! `cargo-sdk-flash` (CLI subcommands: `pack`, `inspect`, `flash-bundle`,
//! `deploy`).

mod bundle;
mod server;
mod tools;

use crate::{
	bundle::{
		FlashBundleOptions, PackFirmwareOptions, flash_firmware_bundle, inspect_bundle,
		pack_firmware_bundle,
	},
	server::{SdkFlashServer, resolve_root},
};
use rmcp::ServiceExt;
use sdk_mcp_core::SdkStore;
use std::{fs, path::PathBuf, process::ExitCode};
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
	let raw_args: Vec<String> = std::env::args().collect();
	let invoked_as_cargo = raw_args
		.first()
		.is_some_and(|a| a.to_ascii_lowercase().contains("cargo-sdk-flash"));
	let mut args: Vec<String> = raw_args.into_iter().skip(1).collect();
	if invoked_as_cargo && args.first().map(String::as_str) == Some("sdk-flash") {
		args.remove(0);
	}

	let first = args.first().map(String::as_str);
	if invoked_as_cargo || matches!(first, Some("pack" | "inspect" | "flash-bundle" | "deploy")) {
		return match run_cli(&args).await {
			Ok(()) => ExitCode::SUCCESS,
			Err(err) => {
				eprintln!("error: {err}");
				ExitCode::from(1)
			}
		};
	}

	tracing_subscriber::fmt()
		.with_env_filter(EnvFilter::from_default_env())
		.with_writer(std::io::stderr)
		.without_time()
		.init();

	let cli_root = parse_sdk_root_arg(&args);
	let sdk_root = match resolve_root(cli_root.as_deref()) {
		Ok(r) => r,
		Err(e) => {
			eprintln!("error: {}", e.into_compact_message());
			return ExitCode::from(2);
		}
	};
	let store = SdkStore::new(sdk_root);
	let service = match SdkFlashServer::new(store)
		.serve(rmcp::transport::stdio())
		.await
	{
		Ok(s) => s,
		Err(e) => {
			eprintln!("error: {e}");
			return ExitCode::from(2);
		}
	};
	if let Err(e) = service.waiting().await {
		eprintln!("error: {e}");
		return ExitCode::from(2);
	}
	ExitCode::SUCCESS
}

async fn run_cli(args: &[String]) -> Result<(), String> {
	let Some(cmd) = args.first().map(String::as_str) else {
		return Err(
			"usage: cargo sdk-flash <pack|inspect|flash-bundle|deploy> [options]".to_owned(),
		);
	};
	let rest = &args[1..];

	match cmd {
		"pack" => {
			let opts = parse_pack_args(rest)?;
			let report = pack_firmware_bundle(&opts).await?;
			for line in report.lines {
				println!("{line}");
			}
			Ok(())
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
			Ok(())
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
			Ok(())
		}
		"deploy" => {
			let pack_opts = parse_pack_args(rest)?;
			let report = pack_firmware_bundle(&pack_opts).await?;
			for line in report.lines {
				println!("{line}");
			}
			let flash_opts = parse_flash_args(report.bundle_path, rest)?;
			let lines = flash_firmware_bundle(&flash_opts).await?;
			for line in lines {
				println!("{line}");
			}
			Ok(())
		}
		other => Err(format!(
			"unknown subcommand '{other}' (expected: pack, inspect, flash-bundle, deploy)"
		)),
	}
}

fn parse_pack_args(args: &[String]) -> Result<PackFirmwareOptions, String> {
	let mut project_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
	let mut output_path = None;
	let mut factory_bin_path = None;
	let mut release = true;
	let mut skip_web_build = false;
	let mut skip_rust_build = false;
	let mut dry_run = false;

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
			"--port" | "--baud" | "--erase-parts" => {
				idx += 2;
			}
			"--monitor" => {
				idx += 1;
			}
			other => return Err(format!("unknown option '{other}'")),
		}
	}

	Ok(PackFirmwareOptions {
		project_root,
		output_path,
		factory_bin_path,
		release,
		skip_web_build,
		skip_rust_build,
		dry_run,
	})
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
			"--debug" | "--release" | "--skip-web-build" | "--skip-rust-build" => {
				idx += 1;
			}
			other => return Err(format!("unknown option '{other}'")),
		}
	}

	Ok(FlashBundleOptions {
		bundle_path,
		port,
		baud,
		erase_parts,
		monitor,
		dry_run,
	})
}

fn parse_sdk_root_arg(args: &[String]) -> Option<PathBuf> {
	let mut iter = args.iter();
	while let Some(arg) = iter.next() {
		if arg == "--sdk-root" {
			return iter.next().map(PathBuf::from);
		}
		if let Some(val) = arg.strip_prefix("--sdk-root=") {
			return Some(PathBuf::from(val));
		}
	}
	None
}
