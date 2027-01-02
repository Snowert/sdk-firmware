//! Single-archive firmware bundle (`AFWB` v1 `.fwpack`) builder, inspector,
//! flat factory image exporter, and `espflash` bundle deployer.

use crate::tools::{
	inspect_project_flash_config, parse_partitions_csv_rows, run_compact_command,
	run_interactive_command, run_shell_command,
};
use sdk_awbp::{
	awbp::{WebSource, crc32_ieee, pack_web_sources_with_compression},
	sdk_root::{resolve_sdk_root, resolve_sdk_root_from_project},
};
use serde::{Deserialize, Serialize};
use std::{
	fs,
	path::{Path, PathBuf},
};

/// 4-byte magic identifying an `AFWB` single-archive firmware bundle.
pub const MAGIC: &[u8; 4] = b"AFWB";
/// Supported `AFWB` archive version.
pub const FORMAT_VERSION: u16 = 1;
/// Header size in bytes (`magic[4] + version: u16 + manifest_len: u32`).
pub const HEADER_BYTES: usize = 10;

/// One flashable segment stored inside an `AFWB` v1 archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleSegment {
	/// Logical label (`app_image`, `web`, `assets`, etc.).
	pub label: String,
	/// Destination flash byte offset on the target device.
	pub flash_offset: u64,
	/// Byte length of the segment payload.
	pub length: u64,
	/// Byte offset of this segment's payload inside the `.fwpack` file.
	pub archive_offset: u64,
	/// IEEE CRC32 checksum of the segment payload.
	pub crc32: u32,
}

/// JSON manifest embedded at the start of every `AFWB` v1 `.fwpack` archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
	/// Archive format version (always `1`).
	pub format_version: u16,
	/// Firmware Cargo package name.
	pub package: String,
	/// Target ESP chip name (`esp32s3`, `esp32c6`, etc.).
	pub chip: String,
	/// Optional target flash size (e.g. `16mb`).
	pub flash_size: Option<String>,
	/// Default flashing baud rate.
	pub baud: u32,
	/// Exact `partitions.csv` contents used when building this bundle.
	pub partitions_csv: String,
	/// Ordered flashable segments contained in the archive.
	pub segments: Vec<BundleSegment>,
}

/// Options for [`pack_firmware_bundle`].
#[derive(Debug)]
pub struct PackFirmwareOptions {
	/// Firmware project root directory.
	pub project_root: PathBuf,
	/// Optional explicit `.fwpack` output path.
	pub output_path: Option<PathBuf>,
	/// Optional path to also emit a flat `0x0` merged factory `.bin` padded
	/// with `0xFF`.
	pub factory_bin_path: Option<PathBuf>,
	/// Build Rust firmware in `--release` mode.
	pub release: bool,
	/// Optional explicit ELF path (skips `cargo +esp build` when set, e.g.
	/// when invoked as a Cargo runner).
	pub elf_path: Option<PathBuf>,
	/// Skip running the web UI build command.
	pub skip_web_build: bool,
	/// Skip running `cargo +esp build`.
	pub skip_rust_build: bool,
	/// Preview commands without executing builds or writing files.
	pub dry_run: bool,
}

/// Summary returned by [`pack_firmware_bundle`].
#[derive(Debug)]
pub struct PackReport {
	/// Output `.fwpack` path (or planned path on `dry_run`).
	pub bundle_path: PathBuf,
	/// Concise step-by-step log lines.
	pub lines: Vec<String>,
}

/// Options for [`flash_firmware_bundle`].
#[derive(Debug)]
pub struct FlashBundleOptions {
	/// Path to the `.fwpack` archive.
	pub bundle_path: PathBuf,
	/// Optional ELF path passed via `--elf` when opening `--monitor` so
	/// backtraces resolve symbols.
	pub elf_path: Option<PathBuf>,
	/// Optional serial port override.
	pub port: Option<String>,
	/// Optional baud rate override.
	pub baud: Option<u32>,
	/// Optional comma-separated partition labels to erase before writing.
	pub erase_parts: Option<String>,
	/// Open the serial monitor after writing the last segment.
	pub monitor: bool,
	/// Run `espflash` interactively (inherits stdio and omits
	/// `--non-interactive`).
	pub interactive: bool,
	/// Preview exact commands without talking to hardware.
	pub dry_run: bool,
}

/// Packs a manifest and named `(label, flash_offset, payload)` segments into an
/// `AFWB` v1 archive buffer.
pub fn pack_bundle(
	base_manifest: &BundleManifest,
	payloads: &[(&str, u64, &[u8])],
) -> Result<Vec<u8>, String> {
	// First pass: calculate exact manifest JSON length with placeholder offsets
	// using a stable fixed-width hex/decimal check via convergence loop.
	let mut segments: Vec<BundleSegment> = payloads
		.iter()
		.map(|(label, flash_offset, data)| BundleSegment {
			label: (*label).to_owned(),
			flash_offset: *flash_offset,
			length: data.len() as u64,
			archive_offset: 0,
			crc32: crc32_ieee(data),
		})
		.collect();

	let mut manifest = BundleManifest {
		format_version: FORMAT_VERSION,
		package: base_manifest.package.as_str().to_owned(),
		chip: base_manifest.chip.as_str().to_owned(),
		flash_size: base_manifest.flash_size.as_deref().map(str::to_owned),
		baud: base_manifest.baud,
		partitions_csv: base_manifest.partitions_csv.as_str().to_owned(),
		segments: Vec::new(),
	};

	let mut manifest_json = Vec::new();
	for _ in 0..4 {
		manifest.segments.clear();
		for seg in &segments {
			manifest.segments.push(BundleSegment {
				label: seg.label.as_str().to_owned(),
				flash_offset: seg.flash_offset,
				length: seg.length,
				archive_offset: seg.archive_offset,
				crc32: seg.crc32,
			});
		}
		manifest_json = serde_json::to_vec(&manifest)
			.map_err(|e| format!("failed to serialize AFWB manifest: {e}"))?;
		let mut cursor = (HEADER_BYTES + manifest_json.len()) as u64;
		let mut changed = false;
		for seg in &mut segments {
			if seg.archive_offset != cursor {
				seg.archive_offset = cursor;
				changed = true;
			}
			cursor = cursor
				.checked_add(seg.length)
				.ok_or_else(|| "AFWB archive exceeds u64".to_owned())?;
		}
		if !changed {
			break;
		}
	}

	let manifest_len = u32::try_from(manifest_json.len())
		.map_err(|_| "AFWB manifest exceeds u32 length".to_owned())?;
	let total_payload: usize = payloads.iter().map(|(_, _, data)| data.len()).sum();
	let mut out = Vec::with_capacity(HEADER_BYTES + manifest_json.len() + total_payload);
	out.extend_from_slice(MAGIC);
	out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
	out.extend_from_slice(&manifest_len.to_le_bytes());
	out.extend_from_slice(&manifest_json);
	for (_, _, data) in payloads {
		out.extend_from_slice(data);
	}
	Ok(out)
}

/// Parses and CRC-validates an `AFWB` v1 archive buffer.
pub fn inspect_bundle(bytes: &[u8]) -> Result<BundleManifest, String> {
	if bytes.len() < HEADER_BYTES || &bytes[0..4] != MAGIC {
		return Err("invalid AFWB header (expected 'AFWB' magic)".to_owned());
	}
	let version = u16::from_le_bytes([bytes[4], bytes[5]]);
	if version != FORMAT_VERSION {
		return Err(format!("unsupported AFWB version {version}"));
	}
	let manifest_len = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]) as usize;
	let manifest_end = HEADER_BYTES
		.checked_add(manifest_len)
		.ok_or_else(|| "AFWB manifest length overflow".to_owned())?;
	if manifest_end > bytes.len() {
		return Err("truncated AFWB manifest".to_owned());
	}

	let manifest: BundleManifest = serde_json::from_slice(&bytes[HEADER_BYTES..manifest_end])
		.map_err(|e| format!("invalid AFWB manifest JSON: {e}"))?;
	if manifest.format_version != FORMAT_VERSION {
		return Err(format!(
			"unsupported AFWB manifest version {}",
			manifest.format_version
		));
	}

	for seg in &manifest.segments {
		let start = usize::try_from(seg.archive_offset)
			.map_err(|_| format!("segment '{}': archive_offset overflow", seg.label))?;
		let len = usize::try_from(seg.length)
			.map_err(|_| format!("segment '{}': length overflow", seg.label))?;
		let end = start
			.checked_add(len)
			.ok_or_else(|| format!("segment '{}': bounds overflow", seg.label))?;
		if start < manifest_end || end > bytes.len() {
			return Err(format!(
				"segment '{}': out of bounds ({start}..{end}, archive={} B)",
				seg.label,
				bytes.len()
			));
		}
		let actual_crc = crc32_ieee(&bytes[start..end]);
		if actual_crc != seg.crc32 {
			return Err(format!(
				"segment '{}': CRC32 mismatch (expected 0x{:08X}, got 0x{actual_crc:08X})",
				seg.label, seg.crc32
			));
		}
	}

	Ok(manifest)
}

/// Returns the borrowed payload slice for a validated [`BundleSegment`].
pub fn extract_segment<'a>(bytes: &'a [u8], seg: &BundleSegment) -> Result<&'a [u8], String> {
	let start = usize::try_from(seg.archive_offset)
		.map_err(|_| format!("segment '{}': archive_offset overflow", seg.label))?;
	let len = usize::try_from(seg.length)
		.map_err(|_| format!("segment '{}': length overflow", seg.label))?;
	let end = start
		.checked_add(len)
		.ok_or_else(|| format!("segment '{}': bounds overflow", seg.label))?;
	if end > bytes.len() {
		return Err(format!("segment '{}': truncated payload", seg.label));
	}
	Ok(&bytes[start..end])
}

/// Exports a single flat `0x0`-based `.bin` image padded with `0xFF` bytes for
/// factory or ESP Web Tools flashing.
pub fn export_merged_factory_bin(bytes: &[u8]) -> Result<Vec<u8>, String> {
	let manifest = inspect_bundle(bytes)?;
	let mut max_end = 0_usize;
	for seg in &manifest.segments {
		let offset = usize::try_from(seg.flash_offset)
			.map_err(|_| format!("segment '{}': flash_offset overflow", seg.label))?;
		let len = usize::try_from(seg.length)
			.map_err(|_| format!("segment '{}': length overflow", seg.label))?;
		let end = offset
			.checked_add(len)
			.ok_or_else(|| format!("segment '{}': flash end overflow", seg.label))?;
		max_end = max_end.max(end);
	}

	let mut image = vec![0xFF_u8; max_end];
	for seg in &manifest.segments {
		let offset = seg.flash_offset as usize;
		let payload = extract_segment(bytes, seg)?;
		image[offset..offset + payload.len()].copy_from_slice(payload);
	}
	Ok(image)
}

fn resolve_swagger_dist_dir(project_root: &Path) -> Result<PathBuf, String> {
	let sdk_root = resolve_sdk_root_from_project(project_root)
		.or_else(|| resolve_sdk_root(None))
		.ok_or_else(|| {
			"failed to resolve SDK root for Swagger assets (set SDK_FIRMWARE_ROOT)".to_owned()
		})?;
	let dist = sdk_root.join("resources/swagger/dist");
	if !dist.is_dir() {
		return Err(format!(
			"Swagger dist directory not found at {}",
			dist.display()
		));
	}
	Ok(dist)
}

/// Builds the web UI (if configured), builds the firmware ELF, creates the
/// ESP-IDF app image, and writes a single `.fwpack` (`AFWB` v1) archive.
pub async fn pack_firmware_bundle(opts: &PackFirmwareOptions) -> Result<PackReport, String> {
	let cfg = inspect_project_flash_config(&opts.project_root);
	let pkg = cfg.package_name.as_deref().ok_or_else(|| {
		format!(
			"missing [package].name in {}/Cargo.toml",
			opts.project_root.display()
		)
	})?;
	let target = cfg.target.as_deref().ok_or_else(|| {
		format!(
			"missing [build].target in {}/.cargo/config.toml",
			opts.project_root.display()
		)
	})?;
	let chip = cfg
		.chip
		.as_deref()
		.ok_or_else(|| "missing chip (set [package.metadata.sdk].chip or target)".to_owned())?;
	let pt_path = cfg.partition_table.as_deref().ok_or_else(|| {
		"missing partition table (configure runner --partition-table or resources/partitions/partitions.csv)".to_owned()
	})?;
	let partitions_csv = fs::read_to_string(pt_path)
		.map_err(|e| format!("failed to read {}: {e}", pt_path.display()))?;
	let rows = parse_partitions_csv_rows(&partitions_csv)?;
	let baud = cfg.baud.unwrap_or(921_600);
	let profile = if opts.release { "release" } else { "debug" };
	let elf_path = match &opts.elf_path {
		Some(p) => p.to_path_buf(),
		None => opts
			.project_root
			.join("target")
			.join(target)
			.join(profile)
			.join(pkg),
	};
	let skip_rust_build = opts.skip_rust_build || opts.elf_path.is_some();
	let bundle_path = match &opts.output_path {
		Some(p) => p.to_path_buf(),
		None => opts
			.project_root
			.join("target/bundle")
			.join(format!("{pkg}.fwpack")),
	};

	let mut lines = Vec::new();
	let web_partition = if let Some(web) = &cfg.web {
		let part = rows
			.iter()
			.find(|r| r.name == web.partition)
			.ok_or_else(|| {
				format!(
					"web partition '{}' not found in {}",
					web.partition,
					pt_path.display()
				)
			})?;
		if !part.read_only {
			return Err(format!(
				"web partition '{}' in {} must include the 'readonly' flag",
				web.partition,
				pt_path.display()
			));
		}
		Some((web, part))
	} else {
		None
	};

	if let (Some(web), Some(sw)) = (&cfg.web, &cfg.swagger)
		&& web.swagger
		&& web.partition == sw.partition
	{
		return Err(format!(
			"conflicting Swagger config: both [package.metadata.sdk.web] (swagger=true) and [package.metadata.sdk.swagger] target partition '{}'",
			web.partition
		));
	}

	let swagger_partition = if let Some(sw) = &cfg.swagger {
		let part = rows
			.iter()
			.find(|r| r.name == sw.partition)
			.ok_or_else(|| {
				format!(
					"swagger partition '{}' not found in {}",
					sw.partition,
					pt_path.display()
				)
			})?;
		if !part.read_only {
			return Err(format!(
				"swagger partition '{}' in {} must include the 'readonly' flag",
				sw.partition,
				pt_path.display()
			));
		}
		Some((sw, part))
	} else {
		None
	};

	let mut save_args: Vec<String> = vec![
		"-S".to_owned(),
		"save-image".to_owned(),
		"--chip".to_owned(),
		chip.to_owned(),
	];
	if let Some(fs_size) = cfg.flash_size.as_deref() {
		save_args.push("--flash-size".to_owned());
		save_args.push(fs_size.to_owned());
	}
	save_args.push("--partition-table".to_owned());
	save_args.push(pt_path.to_string_lossy().into_owned());
	if let Some(app_part) = cfg.target_app_partition.as_deref() {
		save_args.push("--target-app-partition".to_owned());
		save_args.push(app_part.to_owned());
	}
	save_args.push("--merge".to_owned());
	save_args.push("--skip-padding".to_owned());
	save_args.push(elf_path.to_string_lossy().into_owned());

	if opts.dry_run {
		if let Some((web, part)) = web_partition {
			if !opts.skip_web_build
				&& let Some(cmd) = web.build_command.as_deref()
			{
				let cwd = web.source_dir.as_deref().unwrap_or(&opts.project_root);
				lines.push(format!("web-build: {cmd} (cwd: {})", cwd.display()));
			}
			lines.push(format!(
				"web-pack: AWBP v1 from {}{} (compression={}) -> '{}' at 0x{:X} (max {} B, readonly)",
				web.dist_dir.display(),
				if web.swagger {
					format!(" + swagger@{}", web.swagger_prefix)
				} else {
					String::new()
				},
				web.compression.label(),
				part.name,
				part.offset,
				part.size
			));
		}
		if let Some((sw, part)) = swagger_partition {
			lines.push(format!(
				"swagger-pack: AWBP v1 resources/swagger/dist@{} (compression={}) -> '{}' at 0x{:X} (max {} B, readonly)",
				sw.prefix, sw.compression.label(), part.name, part.offset, part.size
			));
		}
		if !skip_rust_build {
			lines.push(format!(
				"rust-build: cargo +esp build{} (cwd: {})",
				if opts.release { " --release" } else { "" },
				opts.project_root.display()
			));
		}
		lines.push(format!(
			"save-image: espflash {} <tmp_app.bin>",
			save_args.join(" ")
		));
		lines.push(format!("bundle: {}", bundle_path.display()));
		if let Some(fb) = &opts.factory_bin_path {
			lines.push(format!("factory-bin: {}", fb.display()));
		}
		return Ok(PackReport { bundle_path, lines });
	}

	let web_payload: Option<(String, u64, Vec<u8>)> = if let Some((web, part)) = web_partition {
		if !opts.skip_web_build
			&& let Some(cmd) = web.build_command.as_deref()
		{
			let cwd = web.source_dir.as_deref().unwrap_or(&opts.project_root);
			run_shell_command(cmd, cwd).await?;
			lines.push(format!("web-build: ok ({cmd})"));
		}
		let swagger_dir = if web.swagger {
			Some(resolve_swagger_dist_dir(&opts.project_root)?)
		} else {
			None
		};
		let mut sources = vec![WebSource {
			mount_prefix: "/",
			dir: &web.dist_dir,
		}];
		if let Some(ref sw_dir) = swagger_dir {
			sources.push(WebSource {
				mount_prefix: &web.swagger_prefix,
				dir: sw_dir,
			});
		}
		let (awbp_bytes, entries) = pack_web_sources_with_compression(&sources, web.compression)?;
		if (awbp_bytes.len() as u64) > part.size {
			return Err(format!(
				"packed AWBP ({} B) exceeds '{}' partition size ({} B)",
				awbp_bytes.len(),
				part.name,
				part.size
			));
		}
		lines.push(format!(
			"web-pack: {} route(s), {} B (compression={}, swagger={}, readonly) -> '{}' @ 0x{:X}",
			entries.len(),
			awbp_bytes.len(),
			web.compression.label(),
			web.swagger,
			part.name,
			part.offset
		));
		Some((part.name.as_str().to_owned(), part.offset, awbp_bytes))
	} else {
		None
	};

	let swagger_payload: Option<(String, u64, Vec<u8>)> =
		if let Some((sw, part)) = swagger_partition {
			let sw_dir = resolve_swagger_dist_dir(&opts.project_root)?;
			let (awbp_bytes, entries) = pack_web_sources_with_compression(
				&[WebSource {
					mount_prefix: &sw.prefix,
					dir: &sw_dir,
				}],
				sw.compression,
			)?;
			if (awbp_bytes.len() as u64) > part.size {
				return Err(format!(
					"packed Swagger AWBP ({} B) exceeds '{}' partition size ({} B)",
					awbp_bytes.len(),
					part.name,
					part.size
				));
			}
			lines.push(format!(
				"swagger-pack: {} route(s), {} B (compression={}, readonly) -> '{}' @ 0x{:X}",
				entries.len(),
				awbp_bytes.len(),
				sw.compression.label(),
				part.name,
				part.offset
			));
			Some((part.name.as_str().to_owned(), part.offset, awbp_bytes))
		} else {
			None
		};

	if !skip_rust_build {
		let build_args = if opts.release {
			vec!["+esp", "build", "--release"]
		} else {
			vec!["+esp", "build"]
		};
		run_compact_command("cargo", &build_args, Some(&opts.project_root)).await?;
		lines.push(format!("rust-build: ok ({profile})"));
	}

	if !elf_path.is_file() {
		return Err(format!("ELF not found at {}", elf_path.display()));
	}

	let tmp_app = std::env::temp_dir().join(format!("sdk_app_{}_{}.bin", pkg, std::process::id()));
	save_args.push(tmp_app.to_string_lossy().into_owned());
	let arg_refs: Vec<&str> = save_args.iter().map(String::as_str).collect();
	let save_res = run_compact_command("espflash", &arg_refs, Some(&opts.project_root)).await;
	if let Err(err) = save_res {
		let _ = fs::remove_file(&tmp_app);
		return Err(err);
	}
	let app_bytes =
		fs::read(&tmp_app).map_err(|e| format!("failed to read {}: {e}", tmp_app.display()))?;
	let _ = fs::remove_file(&tmp_app);

	let app_end = app_bytes.len() as u64;
	let app_part_end = rows
		.iter()
		.find(|r| r.kind == "app")
		.map(|r| r.offset.saturating_add(r.size));
	let first_data_after_app = rows
		.iter()
		.filter(|r| r.kind == "data" && app_part_end.is_some_and(|e| r.offset >= e))
		.map(|r| (r.name.as_str(), r.offset))
		.min_by_key(|(_, offset)| *offset);
	if let Some((data_name, data_offset)) = first_data_after_app
		&& app_end > data_offset
	{
		return Err(format!(
			"app_image ({app_end} B) overlaps data partition '{data_name}' @ 0x{data_offset:X}"
		));
	}
	lines.push(format!("app-image: {app_end} B @ 0x0"));

	let mut payloads: Vec<(&str, u64, &[u8])> = vec![("app_image", 0, &app_bytes)];
	if let Some((name, offset, data)) = &web_payload {
		payloads.push((name.as_str(), *offset, data.as_slice()));
	}
	if let Some((name, offset, data)) = &swagger_payload {
		payloads.push((name.as_str(), *offset, data.as_slice()));
	}

	let manifest = BundleManifest {
		format_version: FORMAT_VERSION,
		package: pkg.to_owned(),
		chip: chip.to_owned(),
		flash_size: cfg.flash_size.as_deref().map(str::to_owned),
		baud,
		partitions_csv,
		segments: Vec::new(),
	};
	let bundle_bytes = pack_bundle(&manifest, &payloads)?;
	if let Some(parent) = bundle_path.parent() {
		fs::create_dir_all(parent)
			.map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
	}
	fs::write(&bundle_path, &bundle_bytes)
		.map_err(|e| format!("failed to write {}: {e}", bundle_path.display()))?;
	lines.push(format!(
		"bundle: {} ({} B, {} segment(s))",
		bundle_path.display(),
		bundle_bytes.len(),
		payloads.len()
	));

	if let Some(factory_path) = &opts.factory_bin_path {
		let merged = export_merged_factory_bin(&bundle_bytes)?;
		if let Some(parent) = factory_path.parent() {
			fs::create_dir_all(parent)
				.map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
		}
		fs::write(factory_path, &merged)
			.map_err(|e| format!("failed to write {}: {e}", factory_path.display()))?;
		lines.push(format!(
			"factory-bin: {} ({} B)",
			factory_path.display(),
			merged.len()
		));
	}

	Ok(PackReport { bundle_path, lines })
}

/// Flashes every segment of an `AFWB` v1 `.fwpack` archive in order, resetting
/// only after the last segment.
pub async fn flash_firmware_bundle(opts: &FlashBundleOptions) -> Result<Vec<String>, String> {
	let bytes = fs::read(&opts.bundle_path)
		.map_err(|e| format!("failed to read {}: {e}", opts.bundle_path.display()))?;
	let manifest = inspect_bundle(&bytes)?;
	if manifest.segments.is_empty() {
		return Err("AFWB bundle contains no segments".to_owned());
	}

	let baud_str = opts.baud.unwrap_or(manifest.baud).to_string();
	let port_opt = opts
		.port
		.as_deref()
		.map(str::trim)
		.filter(|s| !s.is_empty());
	let use_interactive = opts.interactive || opts.monitor;
	let mut lines = Vec::new();

	if let Some(erase) = opts
		.erase_parts
		.as_deref()
		.map(str::trim)
		.filter(|s| !s.is_empty())
	{
		let mut erase_args = vec!["-S".to_owned(), "erase-parts".to_owned()];
		if !opts.interactive {
			erase_args.push("--non-interactive".to_owned());
		}
		erase_args.extend([
			"--chip".to_owned(),
			manifest.chip.as_str().to_owned(),
			"--baud".to_owned(),
			baud_str.as_str().to_owned(),
		]);
		if let Some(port) = port_opt {
			erase_args.push("--port".to_owned());
			erase_args.push(port.to_owned());
		}
		erase_args.push(erase.to_owned());
		if opts.dry_run {
			lines.push(format!("erase: espflash {}", erase_args.join(" ")));
		} else {
			let refs: Vec<&str> = erase_args.iter().map(String::as_str).collect();
			if use_interactive {
				run_interactive_command("espflash", &refs, None).await?;
			} else {
				run_compact_command("espflash", &refs, None).await?;
			}
			lines.push(format!("erase: ok ({erase})"));
		}
	}

	let last_idx = manifest.segments.len() - 1;
	for (idx, seg) in manifest.segments.iter().enumerate() {
		let is_last = idx == last_idx;
		let tmp_seg = std::env::temp_dir().join(format!(
			"sdk_seg_{}_{}_{}.bin",
			manifest.package,
			seg.label,
			std::process::id()
		));
		let offset_hex = format!("0x{:X}", seg.flash_offset);
		let mut args = vec!["-S".to_owned(), "write-bin".to_owned()];
		if !opts.interactive {
			args.push("--non-interactive".to_owned());
		}
		args.extend([
			"--chip".to_owned(),
			manifest.chip.as_str().to_owned(),
			"--baud".to_owned(),
			baud_str.as_str().to_owned(),
			"--before".to_owned(),
			"default-reset".to_owned(),
			"--after".to_owned(),
			if is_last { "hard-reset" } else { "no-reset" }.to_owned(),
		]);
		if let Some(port) = port_opt {
			args.push("--port".to_owned());
			args.push(port.to_owned());
		}
		if is_last && opts.monitor {
			args.push("--monitor".to_owned());
			if let Some(elf) = &opts.elf_path {
				args.push("--elf".to_owned());
				args.push(elf.to_string_lossy().into_owned());
			}
		}
		args.push(offset_hex.as_str().to_owned());
		args.push(tmp_seg.to_string_lossy().into_owned());

		if opts.dry_run {
			lines.push(format!("write[{}]: espflash {}", seg.label, args.join(" ")));
			continue;
		}

		let payload = extract_segment(&bytes, seg)?;
		fs::write(&tmp_seg, payload)
			.map_err(|e| format!("failed to write {}: {e}", tmp_seg.display()))?;
		let refs: Vec<&str> = args.iter().map(String::as_str).collect();
		let res = if use_interactive {
			run_interactive_command("espflash", &refs, None).await
		} else {
			run_compact_command("espflash", &refs, None)
				.await
				.map(|_| ())
		};
		let _ = fs::remove_file(&tmp_seg);
		res?;
		lines.push(format!(
			"write[{}]: ok ({} B @ {offset_hex})",
			seg.label, seg.length
		));
	}

	Ok(lines)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn roundtrips_afwb_bundle_and_merged_factory_bin() {
		let manifest = BundleManifest {
			format_version: FORMAT_VERSION,
			package: "firmware".to_owned(),
			chip: "esp32s3".to_owned(),
			flash_size: Some("16mb".to_owned()),
			baud: 921_600,
			partitions_csv: "web, data, spiffs, 0x20, 0x10, readonly\n".to_owned(),
			segments: Vec::new(),
		};
		let app = [0xAA_u8; 12];
		let web = [0xBB_u8; 8];
		let archive = pack_bundle(&manifest, &[("app_image", 0x0, &app), ("web", 0x20, &web)])
			.expect("pack bundle");

		let parsed = inspect_bundle(&archive).expect("inspect bundle");
		assert_eq!(parsed.segments.len(), 2);
		assert_eq!(
			extract_segment(&archive, &parsed.segments[0]).expect("app"),
			&app
		);
		assert_eq!(
			extract_segment(&archive, &parsed.segments[1]).expect("web"),
			&web
		);

		let flat = export_merged_factory_bin(&archive).expect("flat bin");
		assert_eq!(flat.len(), 0x28);
		assert_eq!(&flat[..12], &app);
		assert!(flat[12..0x20].iter().all(|&b| b == 0xFF));
		assert_eq!(&flat[0x20..0x28], &web);

		let mut corrupted = archive;
		let last = corrupted.len() - 1;
		corrupted[last] ^= 0x01;
		assert!(inspect_bundle(&corrupted).is_err());
	}
}
