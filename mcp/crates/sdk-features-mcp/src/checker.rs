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

/// Options controlling how [`run_check_matrix`] executes Cargo checks/tests.
#[derive(Debug, Clone, Copy)]
pub struct CheckMatrixOptions<'a> {
	/// Target chip feature (ignored when `host_tests` is `true`).
	pub chip: &'a str,
	/// Space-separated functional features.
	pub features: &'a str,
	/// Run on host toolchain (`+stable`) instead of `cargo +esp`.
	pub host_tests: bool,
	/// Execute host tests (`cargo +stable test`) instead of `--no-run`.
	pub run_tests: bool,
	/// Run `clippy --lib -- -D warnings` instead of `check` / `test`.
	pub with_clippy: bool,
}

/// Runs `cargo +esp check`/`clippy` (or host `cargo +stable test`/`clippy`
/// when `opts.host_tests == true`) for the requested feature combination.
pub async fn run_check_matrix(
	sdk_root: &Path,
	opts: &CheckMatrixOptions<'_>,
) -> Result<Vec<CheckDiagnostic>, String> {
	let mut cmd = Command::new("cargo");
	cmd.current_dir(sdk_root);
	let trimmed_feats = opts.features.trim();

	if opts.host_tests {
		if opts.with_clippy {
			cmd.args(["+stable", "clippy", "--lib", "--message-format=json"]);
			if !trimmed_feats.is_empty() {
				cmd.args(["--features", trimmed_feats]);
			}
			cmd.args(["--", "-D", "warnings"]);
		} else {
			cmd.args(["+stable", "test"]);
			if !opts.run_tests {
				cmd.arg("--no-run");
			}
			cmd.arg("--message-format=json");
			if !trimmed_feats.is_empty() {
				cmd.args(["--features", trimmed_feats]);
			}
		}
	} else {
		let target = target_for_chip(opts.chip)?;
		let feat_arg = if trimmed_feats.is_empty() {
			opts.chip.to_owned()
		} else {
			format!("{trimmed_feats} {}", opts.chip)
		};
		let subcmd = if opts.with_clippy { "clippy" } else { "check" };
		cmd.args(["+esp", subcmd]);
		if opts.with_clippy {
			cmd.arg("--lib");
		}
		cmd.args([
			"--target",
			target,
			"-Z",
			"build-std=core,alloc",
			"--no-default-features",
			"--features",
			&feat_arg,
			"--message-format=json",
		]);
		if opts.with_clippy {
			cmd.args(["--", "-D", "warnings"]);
		}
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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn maps_supported_chips_and_rejects_unknown() {
		assert_eq!(
			target_for_chip("chip-esp32").ok(),
			Some("xtensa-esp32-none-elf")
		);
		assert_eq!(
			target_for_chip("chip-esp32s3").ok(),
			Some("xtensa-esp32s3-none-elf")
		);
		assert_eq!(
			target_for_chip("chip-esp32c3").ok(),
			Some("riscv32imc-unknown-none-elf")
		);
		assert_eq!(
			target_for_chip("chip-esp32c6").ok(),
			Some("riscv32imac-unknown-none-elf")
		);
		assert!(target_for_chip("chip-invalid").is_err());
	}

	#[test]
	fn parses_and_deduplicates_cargo_json_diagnostics() {
		let json = concat!(
			r#"{"reason":"compiler-artifact","package_id":"sdk"}"#,
			"\n",
			r#"{"reason":"compiler-message","message":{"level":"error","message":"unresolved import","code":{"code":"E0432"},"spans":[{"file_name":"src\\net\\http\\openapi\\tests.rs","line_start":1028,"is_primary":true}]}}"#,
			"\n",
			r#"{"reason":"compiler-message","message":{"level":"error","message":"unresolved import","code":{"code":"E0432"},"spans":[{"file_name":"src\\net\\http\\openapi\\tests.rs","line_start":1028,"is_primary":true}]}}"#,
			"\n",
			r#"{"reason":"compiler-message","message":{"level":"error","message":"aborting due to 1 previous error","code":null,"spans":[]}}"#
		);
		let diags = parse_cargo_json(json);
		assert_eq!(diags.len(), 1);
		assert_eq!(diags[0].file, "src/net/http/openapi/tests.rs");
		assert_eq!(diags[0].code, "E0432");
		assert_eq!(diags[0].line, 1028);
	}
}
