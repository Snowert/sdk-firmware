//! Compact `cargo clippy --message-format=json` runner and deduplicator.

use serde::Deserialize;
use std::{collections::BTreeSet, path::Path};
use tokio::process::Command;

/// One deduplicated Clippy / rustc compiler diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClippyDiagnostic {
	/// Severity (`error`, `warning`, `note`, ...).
	pub level: String,
	/// Optional lint/error code (e.g. `clippy::needless_clone`, `E0308`).
	pub code: String,
	/// Primary source file relative to project root.
	pub file: String,
	/// 1-based start line.
	pub line: usize,
	/// Concise diagnostic message.
	pub message: String,
}

#[derive(Deserialize)]
struct CargoLine {
	reason: String,
	#[serde(default)]
	message: Option<CompilerMessage>,
}

#[derive(Deserialize)]
struct CompilerMessage {
	level: String,
	message: String,
	#[serde(default)]
	code: Option<DiagnosticCode>,
	#[serde(default)]
	spans: Vec<DiagnosticSpan>,
}

#[derive(Deserialize)]
struct DiagnosticCode {
	code: String,
}

#[derive(Deserialize)]
struct DiagnosticSpan {
	file_name: String,
	line_start: usize,
	is_primary: bool,
}

/// Runs `cargo clippy --message-format=json` on `project_root` and returns
/// deduplicated, token-lean diagnostics.
pub async fn run_clippy(
	project_root: &Path,
	is_sdk_repo: bool,
	features: Option<&str>,
	chip: Option<&str>,
) -> Result<Vec<ClippyDiagnostic>, String> {
	let mut cmd = Command::new("cargo");
	cmd.current_dir(project_root);

	if is_sdk_repo {
		let chip_feat = chip.unwrap_or("chip-esp32s3");
		let target = target_for_chip(chip_feat)?;
		let feat_list = match features {
			Some(f) if !f.trim().is_empty() => format!("{f} {chip_feat}"),
			_ => format!("all {chip_feat}"),
		};
		cmd.args([
			"+esp",
			"clippy",
			"--target",
			target,
			"-Z",
			"build-std=core,alloc",
			"--no-default-features",
			"--features",
			&feat_list,
			"--message-format=json",
			"--",
			"-D",
			"warnings",
		]);
	} else {
		let target_flag = if is_no_std_consumer(project_root) {
			"--bins"
		} else {
			"--all-targets"
		};
		cmd.args(["clippy", target_flag, "--message-format=json"]);
		if let Some(f) = features
			&& !f.trim().is_empty()
		{
			cmd.args(["--features", f]);
		}
		cmd.args(["--", "-D", "warnings"]);
	}

	let output = cmd
		.output()
		.await
		.map_err(|e| format!("failed to spawn cargo clippy: {e}"))?;

	let stdout = String::from_utf8_lossy(&output.stdout);
	let mut diagnostics = parse_clippy_json(&stdout);

	if !output.status.success() && diagnostics.is_empty() {
		let stderr = String::from_utf8_lossy(&output.stderr);
		let tail: Vec<&str> = stderr.lines().rev().take(6).collect();
		let summary = tail.into_iter().rev().collect::<Vec<_>>().join(" | ");
		return Err(format!("cargo clippy failed: {summary}"));
	}

	if is_sdk_repo && project_root.join("mcp").join("Cargo.toml").is_file() {
		let mcp_dir = project_root.join("mcp");
		let mcp_out = Command::new("cargo")
			.current_dir(&mcp_dir)
			.args([
				"clippy",
				"--workspace",
				"--all-targets",
				"--message-format=json",
				"--",
				"-D",
				"warnings",
			])
			.output()
			.await
			.map_err(|e| format!("failed to spawn cargo clippy in mcp/: {e}"))?;
		let mcp_stdout = String::from_utf8_lossy(&mcp_out.stdout);
		for mut d in parse_clippy_json(&mcp_stdout) {
			if !d.file.starts_with("mcp/") {
				d.file = format!("mcp/{}", d.file);
			}
			diagnostics.push(d);
		}
		if !mcp_out.status.success() && diagnostics.is_empty() {
			let stderr = String::from_utf8_lossy(&mcp_out.stderr);
			let tail: Vec<&str> = stderr.lines().rev().take(6).collect();
			let summary = tail.into_iter().rev().collect::<Vec<_>>().join(" | ");
			return Err(format!("cargo clippy in mcp/ failed: {summary}"));
		}
	}

	Ok(diagnostics)
}

/// Parses `cargo --message-format=json` lines into deduplicated diagnostics.
pub fn parse_clippy_json(stdout: &str) -> Vec<ClippyDiagnostic> {
	let mut seen = BTreeSet::new();

	for line in stdout.lines() {
		let Ok(parsed) = serde_json::from_str::<CargoLine>(line) else {
			continue;
		};
		if parsed.reason != "compiler-message" {
			continue;
		}
		let Some(msg) = parsed.message else {
			continue;
		};
		// Skip summary lines like "aborting due to N previous errors".
		if msg.spans.is_empty() && msg.code.is_none() {
			continue;
		}
		let primary = msg
			.spans
			.iter()
			.find(|s| s.is_primary)
			.or_else(|| msg.spans.first());
		let (file, line_no) = match primary {
			Some(s) => (s.file_name.replace('\\', "/"), s.line_start),
			None => ("<unknown>".to_string(), 0),
		};
		let code = msg.code.map_or_else(|| "-".to_string(), |c| c.code);
		seen.insert(ClippyDiagnostic {
			level: msg.level,
			code,
			file,
			line: line_no,
			message: msg.message,
		});
	}

	seen.into_iter().collect()
}

fn is_no_std_consumer(project_root: &Path) -> bool {
	let main_rs = project_root.join("src").join("main.rs");
	if let Ok(content) = std::fs::read_to_string(&main_rs)
		&& content.contains("#![no_std]")
	{
		return true;
	}
	let cargo_toml = project_root.join("Cargo.toml");
	if let Ok(content) = std::fs::read_to_string(&cargo_toml)
		&& content.contains("[package.metadata.sdk]")
	{
		return true;
	}
	false
}

fn target_for_chip(chip: &str) -> Result<&'static str, String> {
	match chip {
		"chip-esp32" => Ok("xtensa-esp32-none-elf"),
		"chip-esp32s2" => Ok("xtensa-esp32s2-none-elf"),
		"chip-esp32s3" => Ok("xtensa-esp32s3-none-elf"),
		"chip-esp32c2" | "chip-esp32c3" => Ok("riscv32imc-unknown-none-elf"),
		"chip-esp32c6" | "chip-esp32h2" => Ok("riscv32imac-unknown-none-elf"),
		other => Err(format!("unknown chip feature '{other}'")),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn deduplicates_clippy_json_and_strips_noise() {
		let json = concat!(
			r#"{"reason":"compiler-artifact","package_id":"foo"}"#,
			"\n",
			r#"{"reason":"compiler-message","message":{"level":"warning","message":"redundant clone","code":{"code":"clippy::redundant_clone"},"spans":[{"file_name":"src\\main.rs","line_start":12,"is_primary":true}]}}"#,
			"\n",
			r#"{"reason":"compiler-message","message":{"level":"warning","message":"redundant clone","code":{"code":"clippy::redundant_clone"},"spans":[{"file_name":"src\\main.rs","line_start":12,"is_primary":true}]}}"#,
			"\n",
			r#"{"reason":"compiler-message","message":{"level":"warning","message":"1 warning emitted","code":null,"spans":[]}}"#
		);
		let diags = parse_clippy_json(json);
		assert_eq!(diags.len(), 1);
		assert_eq!(diags[0].file, "src/main.rs");
		assert_eq!(diags[0].code, "clippy::redundant_clone");
	}
}
