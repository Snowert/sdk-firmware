//! Helpers for discovering project target/ELF paths, ESP toolchain binaries
//! (`espflash`, `xtensa-esp-elf-size`, `xtensa-esp-elf-addr2line`), and running
//! compact diagnostic/deployment commands.

use std::{
	fs,
	path::{Path, PathBuf},
};
use tokio::process::Command;

/// Parsed project build/flash metadata from `Cargo.toml` and
/// `.cargo/config.toml`.
#[derive(Debug, Default)]
pub struct ProjectFlashConfig {
	/// Package name from `Cargo.toml`.
	pub package_name: Option<String>,
	/// Target triple from `.cargo/config.toml` `[build].target`.
	pub target: Option<String>,
	/// Partition table path from `.cargo/config.toml` runner or
	/// `resources/partitions/partitions.csv`.
	pub partition_table: Option<PathBuf>,
	/// Target app partition from runner (e.g. `factory`).
	pub target_app_partition: Option<String>,
	/// Baud rate from runner (e.g. `921600`).
	pub baud: Option<u32>,
}

/// Discovers `Cargo.toml` package name and `.cargo/config.toml` settings.
pub fn inspect_project_flash_config(project_root: &Path) -> ProjectFlashConfig {
	let mut cfg = ProjectFlashConfig::default();

	if let Ok(cargo_text) = fs::read_to_string(project_root.join("Cargo.toml"))
		&& let Ok(doc) = toml::from_str::<toml::Value>(&cargo_text)
	{
		cfg.package_name = doc
			.get("package")
			.and_then(|p| p.get("name"))
			.and_then(toml::Value::as_str)
			.map(str::to_owned);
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

	if cfg.partition_table.is_none() {
		let candidate = project_root.join("resources/partitions/partitions.csv");
		if candidate.is_file() {
			cfg.partition_table = Some(candidate);
		}
	}

	cfg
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
}
