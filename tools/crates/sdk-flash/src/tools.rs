//! Helpers for discovering project target/ELF paths, `[package.metadata.sdk]`
//! declarative config, `partitions.csv` rows, ESP toolchain binaries, and
//! running compact deployment commands.

use sdk_awbp::awbp::WebCompression;
use std::{
	fs,
	path::{Path, PathBuf},
};
use tokio::process::Command;

/// Declarative web UI build & packaging metadata from
/// `[package.metadata.sdk.web]`.
#[derive(Debug)]
pub struct SdkWebMetadata {
	/// Target partition label in `partitions.csv` (default `"web"`).
	pub partition: String,
	/// Optional web source directory where `build_command` runs.
	pub source_dir: Option<PathBuf>,
	/// Optional shell command to build the web UI (e.g. `"npm run build"`).
	pub build_command: Option<String>,
	/// Directory containing built web files to pack into `AWBP` v1.
	pub dist_dir: PathBuf,
	/// Asset compression mode (defaults to [`WebCompression::Brotli`]).
	pub compression: WebCompression,
	/// Whether to merge the SDK's `resources/swagger/dist` bundle into this
	/// `web` partition (default `false`).
	pub swagger: bool,
	/// Route prefix for merged Swagger UI assets (default `"/docs"`).
	pub swagger_prefix: String,
}

/// Declarative dedicated Swagger UI packaging metadata from
/// `[package.metadata.sdk.swagger]`.
#[derive(Debug)]
pub struct SdkSwaggerMetadata {
	/// Target partition label in `partitions.csv` (default `"swagger"`).
	pub partition: String,
	/// Route prefix where Swagger UI files are mounted (default `"/docs"`).
	pub prefix: String,
	/// Asset compression mode (defaults to [`WebCompression::Brotli`]).
	pub compression: WebCompression,
}

/// Parsed row from an ESP-IDF `partitions.csv` file.
#[derive(Debug, PartialEq, Eq)]
pub struct PartitionRow {
	/// Partition label (e.g. `factory`, `wifi_cred`, `web`).
	pub name: String,
	/// Partition type (`app`, `data`, etc.).
	pub kind: String,
	/// Partition subtype (`factory`, `spiffs`, etc.).
	pub subtype: String,
	/// Flash offset in bytes.
	pub offset: u64,
	/// Partition size in bytes.
	pub size: u64,
	/// Whether the `readonly` flag is set in the flags column.
	pub read_only: bool,
}

/// Parsed project build/flash metadata from `Cargo.toml` and
/// `.cargo/config.toml`.
#[derive(Debug, Default)]
pub struct ProjectFlashConfig {
	/// Package name from `Cargo.toml`.
	pub package_name: Option<String>,
	/// Target triple from `.cargo/config.toml` `[build].target`.
	pub target: Option<String>,
	/// Chip name (`esp32s3`, `esp32c6`, etc.) from
	/// `[package.metadata.sdk].chip` or inferred from `target`.
	pub chip: Option<String>,
	/// Flash size (`4mb`, `8mb`, `16mb`, etc.) from
	/// `[package.metadata.sdk].flash_size`.
	pub flash_size: Option<String>,
	/// Partition table path from `.cargo/config.toml` runner or
	/// `resources/partitions/partitions.csv`.
	pub partition_table: Option<PathBuf>,
	/// Target app partition from runner (e.g. `factory`).
	pub target_app_partition: Option<String>,
	/// Baud rate from runner (e.g. `921600`).
	pub baud: Option<u32>,
	/// Optional declarative web UI packaging config.
	pub web: Option<SdkWebMetadata>,
	/// Optional dedicated Swagger UI partition packaging config.
	pub swagger: Option<SdkSwaggerMetadata>,
}

/// Discovers `Cargo.toml` metadata and `.cargo/config.toml` settings.
pub fn inspect_project_flash_config(project_root: &Path) -> ProjectFlashConfig {
	let mut cfg = ProjectFlashConfig::default();

	if let Ok(cargo_text) = fs::read_to_string(project_root.join("Cargo.toml"))
		&& let Ok(doc) = toml::from_str::<toml::Value>(&cargo_text)
	{
		let pkg = doc.get("package");
		cfg.package_name = pkg
			.and_then(|p| p.get("name"))
			.and_then(toml::Value::as_str)
			.map(str::to_owned);

		if let Some(sdk_meta) = pkg
			.and_then(|p| p.get("metadata"))
			.and_then(|m| m.get("sdk"))
		{
			cfg.chip = sdk_meta
				.get("chip")
				.and_then(toml::Value::as_str)
				.map(str::to_owned);
			cfg.flash_size = sdk_meta
				.get("flash_size")
				.and_then(toml::Value::as_str)
				.map(str::to_owned);
			if let Some(web) = sdk_meta.get("web") {
				let partition = web
					.get("partition")
					.and_then(toml::Value::as_str)
					.unwrap_or("web")
					.to_owned();
				let source_dir = web
					.get("source_dir")
					.and_then(toml::Value::as_str)
					.map(|s| project_root.join(s));
				let build_command = web
					.get("build_command")
					.and_then(toml::Value::as_str)
					.map(str::to_owned);
				let dist_dir = web
					.get("dist_dir")
					.and_then(toml::Value::as_str)
					.map(|s| project_root.join(s))
					.unwrap_or_else(|| project_root.join("resources/web"));
				let compression =
					if let Some(name) = web.get("compression").and_then(toml::Value::as_str) {
						WebCompression::parse(name).unwrap_or_default()
					} else if let Some(gzip) = web.get("gzip").and_then(toml::Value::as_bool) {
						if gzip {
							WebCompression::Gzip
						} else {
							WebCompression::None
						}
					} else {
						WebCompression::Brotli
					};
				let swagger = web
					.get("swagger")
					.and_then(toml::Value::as_bool)
					.unwrap_or(false);
				let swagger_prefix = web
					.get("swagger_prefix")
					.and_then(toml::Value::as_str)
					.unwrap_or("/docs")
					.to_owned();
				cfg.web = Some(SdkWebMetadata {
					partition,
					source_dir,
					build_command,
					dist_dir,
					compression,
					swagger,
					swagger_prefix,
				});
			}
			if let Some(sw) = sdk_meta.get("swagger") {
				let partition = sw
					.get("partition")
					.and_then(toml::Value::as_str)
					.unwrap_or("swagger")
					.to_owned();
				let prefix = sw
					.get("prefix")
					.and_then(toml::Value::as_str)
					.unwrap_or("/docs")
					.to_owned();
				let compression =
					if let Some(name) = sw.get("compression").and_then(toml::Value::as_str) {
						WebCompression::parse(name).unwrap_or_default()
					} else if let Some(gzip) = sw.get("gzip").and_then(toml::Value::as_bool) {
						if gzip {
							WebCompression::Gzip
						} else {
							WebCompression::None
						}
					} else {
						WebCompression::Brotli
					};
				cfg.swagger = Some(SdkSwaggerMetadata {
					partition,
					prefix,
					compression,
				});
			}
		}
	}

	if let Ok(cfg_text) = fs::read_to_string(project_root.join(".cargo/config.toml"))
		&& let Ok(doc) = toml::from_str::<toml::Value>(&cfg_text)
	{
		cfg.target = doc
			.get("build")
			.and_then(|b| b.get("target"))
			.and_then(toml::Value::as_str)
			.map(str::to_owned);

		if let Some(target_name) = cfg.target.as_deref()
			&& let Some(runner) = doc
				.get("target")
				.and_then(|t| t.get(target_name))
				.and_then(|t| t.get("runner"))
				.and_then(toml::Value::as_str)
		{
			parse_runner_flags(project_root, runner, &mut cfg);
		}
	}

	if cfg.chip.is_none()
		&& let Some(target_name) = cfg.target.as_deref()
	{
		cfg.chip = infer_chip_from_target(target_name).map(str::to_owned);
	}

	if cfg.partition_table.is_none() {
		let candidate = project_root.join("resources/partitions/partitions.csv");
		if candidate.is_file() {
			cfg.partition_table = Some(candidate);
		}
	}

	cfg
}

/// Infers an `espflash` `--chip` name from a Rust target triple.
pub fn infer_chip_from_target(target: &str) -> Option<&'static str> {
	[
		"esp32s3", "esp32s2", "esp32c6", "esp32c3", "esp32c2", "esp32h2", "esp32",
	]
	.into_iter()
	.find(|chip| target.contains(chip))
}

/// Parses rows of an ESP-IDF `partitions.csv` file, including the `readonly`
/// flag.
pub fn parse_partitions_csv_rows(text: &str) -> Result<Vec<PartitionRow>, String> {
	let mut rows = Vec::new();
	for (idx, line) in text.lines().enumerate() {
		let trimmed = line.trim();
		if trimmed.is_empty() || trimmed.starts_with('#') {
			continue;
		}
		let cols: Vec<&str> = trimmed.split(',').map(str::trim).collect();
		if cols.len() < 5 {
			return Err(format!(
				"partitions.csv line {}: expected at least 5 CSV columns",
				idx + 1
			));
		}
		let offset = parse_size_or_offset(cols[3])
			.map_err(|e| format!("partitions.csv line {} ({}): {e}", idx + 1, cols[0]))?;
		let size = parse_size_or_offset(cols[4])
			.map_err(|e| format!("partitions.csv line {} ({}): {e}", idx + 1, cols[0]))?;
		let flags_col = cols.get(5).copied().unwrap_or("");
		let read_only = flags_col
			.split(':')
			.any(|flag| flag.trim().eq_ignore_ascii_case("readonly"));
		rows.push(PartitionRow {
			name: cols[0].to_owned(),
			kind: cols[1].to_ascii_lowercase(),
			subtype: cols[2].to_ascii_lowercase(),
			offset,
			size,
			read_only,
		});
	}
	Ok(rows)
}

fn parse_size_or_offset(raw: &str) -> Result<u64, String> {
	let s = raw.trim();
	if s.is_empty() {
		return Err("empty numeric field".to_owned());
	}
	if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
		return u64::from_str_radix(hex, 16).map_err(|_| format!("invalid hex value '{s}'"));
	}
	if let Some(k) = s.strip_suffix('K').or_else(|| s.strip_suffix('k')) {
		let n: u64 = k
			.trim()
			.parse()
			.map_err(|_| format!("invalid KiB value '{s}'"))?;
		return Ok(n * 1024);
	}
	if let Some(m) = s.strip_suffix('M').or_else(|| s.strip_suffix('m')) {
		let n: u64 = m
			.trim()
			.parse()
			.map_err(|_| format!("invalid MiB value '{s}'"))?;
		return Ok(n * 1024 * 1024);
	}
	s.parse::<u64>()
		.map_err(|_| format!("invalid integer value '{s}'"))
}

fn parse_runner_flags(project_root: &Path, runner: &str, cfg: &mut ProjectFlashConfig) {
	let parts: Vec<&str> = runner.split_whitespace().collect();
	let mut idx = 0;
	while idx < parts.len() {
		match parts[idx] {
			"--partition-table" if idx + 1 < parts.len() => {
				cfg.partition_table = Some(project_root.join(parts[idx + 1]));
				idx += 2;
			}
			"--target-app-partition" if idx + 1 < parts.len() => {
				cfg.target_app_partition = Some(parts[idx + 1].to_owned());
				idx += 2;
			}
			"--baud" if idx + 1 < parts.len() => {
				cfg.baud = parts[idx + 1].parse().ok();
				idx += 2;
			}
			_ => idx += 1,
		}
	}
}

/// Resolves the compiled ELF binary for `project_root`.
pub fn resolve_elf_path(
	project_root: &Path,
	cfg: &ProjectFlashConfig,
	release: bool,
) -> Result<PathBuf, String> {
	let pkg = cfg.package_name.as_deref().ok_or_else(|| {
		format!(
			"missing [package].name in {}/Cargo.toml",
			project_root.display()
		)
	})?;
	let target = cfg.target.as_deref().ok_or_else(|| {
		format!(
			"missing [build].target in {}/.cargo/config.toml",
			project_root.display()
		)
	})?;
	let profile = if release { "release" } else { "debug" };
	let elf = project_root
		.join("target")
		.join(target)
		.join(profile)
		.join(pkg);
	if elf.is_file() {
		Ok(elf)
	} else {
		Err(format!(
			"ELF not found at {} (build first with cargo +esp build{})",
			elf.display(),
			if release { " --release" } else { "" }
		))
	}
}

/// Locates an ESP GNU binutils tool (`size` or `addr2line`) in PATH or
/// `~/.rustup/toolchains/esp`.
pub fn find_esp_binutil(tool_suffix: &str, target: Option<&str>) -> Option<PathBuf> {
	let is_riscv = target.is_some_and(|t| t.starts_with("riscv32"));
	let candidates: Vec<String> = if is_riscv {
		vec![
			format!("riscv32-esp-elf-{tool_suffix}"),
			format!("llvm-{tool_suffix}"),
		]
	} else {
		vec![
			format!("xtensa-esp-elf-{tool_suffix}"),
			format!("xtensa-esp32s3-elf-{tool_suffix}"),
			format!("llvm-{tool_suffix}"),
		]
	};

	let exe_ext = if cfg!(windows) { ".exe" } else { "" };
	let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));

	if let Some(home_dir) = home {
		let esp_tc = PathBuf::from(home_dir).join(".rustup/toolchains/esp");
		let subdirs = ["xtensa-esp-elf/bin", "riscv32-esp-elf/bin", "bin"];
		for sub in subdirs {
			for name in &candidates {
				let p = esp_tc.join(sub).join(format!("{name}{exe_ext}"));
				if p.is_file() {
					return Some(p);
				}
			}
		}
	}

	None
}

/// Runs a command and returns trimmed combined stdout/stderr, stripping noise.
pub async fn run_compact_command(
	program: &str,
	args: &[&str],
	cwd: Option<&Path>,
) -> Result<String, String> {
	let mut cmd = Command::new(program);
	cmd.args(args);
	if let Some(dir) = cwd {
		cmd.current_dir(dir);
	}
	let out = cmd
		.output()
		.await
		.map_err(|e| format!("failed to execute '{program}': {e}"))?;

	let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
	let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();

	if !out.status.success() {
		let msg = if stderr.is_empty() { stdout } else { stderr };
		return Err(format!("{program} exited with {}: {msg}", out.status));
	}
	Ok(if stdout.is_empty() { stderr } else { stdout })
}

/// Runs a command with inherited stdin/stdout/stderr for interactive tools
/// (such as `espflash --monitor`).
pub async fn run_interactive_command(
	program: &str,
	args: &[&str],
	cwd: Option<&Path>,
) -> Result<(), String> {
	let mut cmd = Command::new(program);
	cmd.args(args)
		.stdin(std::process::Stdio::inherit())
		.stdout(std::process::Stdio::inherit())
		.stderr(std::process::Stdio::inherit());
	if let Some(dir) = cwd {
		cmd.current_dir(dir);
	}
	let status = cmd
		.status()
		.await
		.map_err(|e| format!("failed to execute '{program}': {e}"))?;
	if !status.success() {
		return Err(format!("{program} exited with {status}"));
	}
	Ok(())
}

/// Runs a shell command string (`cmd /C` on Windows, `sh -c` on Unix).
pub async fn run_shell_command(command: &str, cwd: &Path) -> Result<String, String> {
	if cfg!(windows) {
		run_compact_command("cmd", &["/C", command], Some(cwd)).await
	} else {
		run_compact_command("sh", &["-c", command], Some(cwd)).await
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_espflash_runner_flags() {
		let mut cfg = ProjectFlashConfig::default();
		parse_runner_flags(
			Path::new("."),
			"espflash flash --monitor --baud 921600 --partition-table resources/partitions/partitions.csv --target-app-partition factory",
			&mut cfg,
		);
		assert_eq!(cfg.baud, Some(921600));
		assert_eq!(cfg.target_app_partition.as_deref(), Some("factory"));
		assert!(cfg.partition_table.is_some());
	}

	#[test]
	fn parses_readonly_partition_rows() {
		let csv = "\
# comment
nvs, data, nvs, 0x9000, 0x6000,
web, data, spiffs, 0x615000, 0x80000, readonly
";
		let rows = parse_partitions_csv_rows(csv).expect("parse rows");
		assert_eq!(rows.len(), 2);
		assert!(!rows[0].read_only);
		assert!(rows[1].read_only);
		assert_eq!(rows[1].offset, 0x615000);
		assert_eq!(rows[1].size, 0x80000);
	}

	#[test]
	fn parses_web_swagger_and_dedicated_swagger_metadata() {
		let dir = std::env::temp_dir().join(format!("sdk_flash_meta_{}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).expect("mkdir");
		fs::write(
			dir.join("Cargo.toml"),
			r#"
[package]
name = "demo-fw"
version = "0.1.0"

[package.metadata.sdk]
chip = "esp32s3"

[package.metadata.sdk.web]
dist_dir = "web/dist"
swagger = true
swagger_prefix = "/api/docs"

[package.metadata.sdk.swagger]
partition = "swagger_ui"
prefix = "/swagger"
gzip = false
"#,
		)
		.expect("write Cargo.toml");

		let cfg = inspect_project_flash_config(&dir);
		let web = cfg.web.expect("web metadata");
		assert!(web.swagger);
		assert_eq!(web.swagger_prefix, "/api/docs");
		assert_eq!(web.compression, WebCompression::Brotli);
		let sw = cfg.swagger.expect("swagger metadata");
		assert_eq!(sw.partition, "swagger_ui");
		assert_eq!(sw.prefix, "/swagger");
		assert_eq!(sw.compression, WebCompression::None);

		let _ = fs::remove_dir_all(&dir);
	}
}
