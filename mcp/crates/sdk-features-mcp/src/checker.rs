//! Runs targeted `cargo +esp check` or host `cargo +stable test` over
//! `sdk-firmware` feature combinations and returns deduplicated diagnostics.

use serde::Deserialize;
use std::{collections::BTreeSet, path::Path};
use tokio::process::Command;

/// Deduplicated compiler diagnostic from a feature matrix check.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheckDiagnostic {
	/// Severity (`error`, `warning`).
	pub level: String,
	/// Optional compiler code.
	pub code: String,
	/// Source file relative to `sdk-firmware`.
	pub file: String,
	/// 1-based line number.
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

/// Maps a `chip-*` feature to its target triple.
pub fn target_for_chip(chip: &str) -> Result<&'static str, String> {
	match chip {
		"chip-esp32" => Ok("xtensa-esp32-none-elf"),
		"chip-esp32s2" => Ok("xtensa-esp32s2-none-elf"),
		"chip-esp32s3" => Ok("xtensa-esp32s3-none-elf"),
		"chip-esp32c2" | "chip-esp32c3" => Ok("riscv32imc-unknown-none-elf"),
		"chip-esp32c6" | "chip-esp32h2" => Ok("riscv32imac-unknown-none-elf"),
		other => Err(format!("unknown chip feature '{other}'")),
	}
}

/// Runs `cargo +esp check` (or `cargo +stable test` when `host_tests == true`)
/// for the requested feature combination.
pub async fn run_check_matrix(
	sdk_root: &Path,
	chip: &str,
	features: &str,
	host_tests: bool,
) -> Result<Vec<CheckDiagnostic>, String> {
	let mut cmd = Command::new("cargo");
	cmd.current_dir(sdk_root);

	if host_tests {
		cmd.args(["+stable", "test", "--no-run", "--message-format=json"]);
		if !features.trim().is_empty() {
			cmd.args(["--features", features.trim()]);
		}
	} else {
		let target = target_for_chip(chip)?;
		let feat_arg = if features.trim().is_empty() {
			chip.to_owned()
		} else {
			format!("{} {chip}", features.trim())
		};
		cmd.args([
			"+esp",
			"check",
			"--target",
			target,
			"-Z",
			"build-std=core,alloc",
			"--no-default-features",
			"--features",
			&feat_arg,
			"--message-format=json",
		]);
	}

	let output = cmd
		.output()
		.await
		.map_err(|e| format!("failed to spawn cargo: {e}"))?;

	let stdout = String::from_utf8_lossy(&output.stdout);
	let diags = parse_cargo_json(&stdout);

	if !output.status.success() && diags.is_empty() {
		let stderr = String::from_utf8_lossy(&output.stderr);
		let tail: Vec<&str> = stderr.lines().rev().take(6).collect();
		let summary = tail.into_iter().rev().collect::<Vec<_>>().join(" | ");
		return Err(format!("cargo check failed: {summary}"));
	}
	Ok(diags)
}

fn parse_cargo_json(stdout: &str) -> Vec<CheckDiagnostic> {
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
			None => ("<unknown>".to_owned(), 0),
		};
		let code = msg.code.map_or_else(|| "-".to_owned(), |c| c.code);
		seen.insert(CheckDiagnostic {
			level: msg.level,
			code,
			file,
			line: line_no,
			message: msg.message,
		});
	}
	seen.into_iter().collect()
}
