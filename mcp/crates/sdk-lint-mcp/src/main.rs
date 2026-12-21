//! Entry point for `sdk-lint-mcp` (MCP `stdio` server or `--check` CLI mode).

mod clippy;
mod engine;
mod rules;
mod server;

use crate::{
	clippy::run_clippy,
	engine::run_rules,
	rules::{RuleStore, Severity},
	server::SdkLintServer,
};
use rmcp::{ServiceExt, transport::stdio};
use sdk_mcp_core::{resolve_sdk_root, resolve_sdk_root_from_project};
use std::{
	path::{Path, PathBuf},
	process::ExitCode,
};
use tracing_subscriber::EnvFilter;

#[derive(Default)]
struct CliArgs {
	sdk_root: Option<PathBuf>,
	rules_path: Option<PathBuf>,
	project_path: Option<PathBuf>,
	check: bool,
	with_clippy: bool,
	features: Option<String>,
	chip: Option<String>,
	min_severity: Option<String>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
	let invoked_as_cargo_subcommand = std::env::args()
		.next()
		.is_some_and(|a| a.to_ascii_lowercase().contains("cargo-sdk-lint"));
	let mut cli = parse_args(std::env::args().skip(1));
	if invoked_as_cargo_subcommand {
		cli.check = true;
	}

	if cli.check {
		return match run_cli_check(&cli).await {
			Ok(clean) => {
				if clean {
					ExitCode::SUCCESS
				} else {
					ExitCode::from(1)
				}
			}
			Err(err) => {
				eprintln!("error: {err}");
				ExitCode::from(2)
			}
		};
	}

	// MCP stdio reserves stdout strictly for JSON-RPC frames; logs go to
	// stderr.
	tracing_subscriber::fmt()
		.with_env_filter(EnvFilter::from_default_env())
		.with_writer(std::io::stderr)
		.with_ansi(false)
		.init();

	let sdk_root = match resolve_sdk_root(cli.sdk_root.as_deref()) {
		Ok(r) => r,
		Err(e) => {
			eprintln!("error: {}", e.into_compact_message());
			return ExitCode::from(2);
		}
	};
	tracing::info!(sdk_root = %sdk_root.display(), "starting sdk-lint-mcp");

	let server = SdkLintServer::new(sdk_root, cli.rules_path);
	let service = match server.serve(stdio()).await {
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

async fn run_cli_check(cli: &CliArgs) -> Result<bool, String> {
	let cwd = std::env::current_dir().map_err(|e| format!("cannot read cwd: {e}"))?;
	let project_raw = match cli.project_path.as_deref() {
		Some(p) => p.to_path_buf(),
		None => cwd,
	};
	if !project_raw.join("Cargo.toml").is_file() {
		return Err(format!("Cargo.toml not found in {}", project_raw.display()));
	}
	let project_root = std::fs::canonicalize(&project_raw).unwrap_or(project_raw);
	let sdk_root = resolve_sdk_root(cli.sdk_root.as_deref())
		.ok()
		.or_else(|| resolve_sdk_root_from_project(&project_root))
		.unwrap_or_else(|| project_root.to_path_buf());
	let is_sdk = project_root == sdk_root
		&& std::fs::read_to_string(project_root.join("Cargo.toml"))
			.is_ok_and(|t| t.contains("name = \"sdk-firmware\""));

	let min_sev = parse_min_severity(cli.min_severity.as_deref())?;
	let store = RuleStore::new(cli.rules_path.as_deref().map(Path::to_path_buf), sdk_root);
	let ruleset = store
		.load_for(&project_root, None)
		.map_err(|e| e.into_compact_message())?;

	let findings = run_rules(&project_root, is_sdk, &ruleset, None, None)
		.map_err(|e| e.into_compact_message())?;
	let filtered: Vec<_> = findings
		.into_iter()
		.filter(|f| f.severity >= min_sev)
		.collect();

	let mut has_error = false;
	let mut errors = 0usize;
	let mut warnings = 0usize;
	if filtered.is_empty() {
		println!("sdk-lint: OK (0 findings, rules: {})", ruleset.source);
	} else {
		println!(
			"sdk-lint: {} finding(s) from {}",
			filtered.len(),
			ruleset.source
		);
		for f in &filtered {
			match f.severity {
				Severity::Error => {
					has_error = true;
					errors += 1;
				}
				Severity::Warning => warnings += 1,
				Severity::Info => {}
			}
			println!(
				"{}:{}:1: {} [{}]: {}",
				f.file,
				f.line,
				f.severity.as_tag(),
				f.rule_id,
				f.message
			);
		}
		println!("summary: {errors} error(s), {warnings} warning(s)");
	}

	if cli.with_clippy {
		let diags = run_clippy(
			&project_root,
			is_sdk,
			cli.features.as_deref(),
			cli.chip.as_deref(),
		)
		.await?;
		if diags.is_empty() {
			println!("sdk-clippy: OK (0 diagnostics)");
		} else {
			has_error = true;
			println!("sdk-clippy: {} diagnostic(s)", diags.len());
			for d in &diags {
				println!(
					"{}:{}:1: {} [{}]: {}",
					d.file, d.line, d.level, d.code, d.message
				);
			}
		}
	}

	Ok(!has_error)
}

fn parse_min_severity(raw: Option<&str>) -> Result<Severity, String> {
	match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
		None | Some("") | Some("info") => Ok(Severity::Info),
		Some("warning") | Some("warn") => Ok(Severity::Warning),
		Some("error") => Ok(Severity::Error),
		Some(other) => Err(format!(
			"invalid --min-severity '{other}': use info, warning, or error"
		)),
	}
}

fn parse_args(args: impl Iterator<Item = String>) -> CliArgs {
	let mut args = args.peekable();
	// Cargo invokes `cargo sdk-lint ...` as `cargo-sdk-lint sdk-lint ...`.
	if args.peek().is_some_and(|a| a == "sdk-lint") {
		args.next();
	}
	let mut cli = CliArgs::default();
	while let Some(arg) = args.next() {
		match arg.as_str() {
			"--check" => cli.check = true,
			"--clippy" => cli.with_clippy = true,
			"--sdk-root" => cli.sdk_root = args.next().map(PathBuf::from),
			"--rules" => cli.rules_path = args.next().map(PathBuf::from),
			"--project" => cli.project_path = args.next().map(PathBuf::from),
			"--features" => cli.features = args.next(),
			"--chip" => cli.chip = args.next(),
			"--min-severity" => cli.min_severity = args.next(),
			_ => {
				if let Some(v) = arg.strip_prefix("--sdk-root=") {
					cli.sdk_root = Some(PathBuf::from(v));
				} else if let Some(v) = arg.strip_prefix("--rules=") {
					cli.rules_path = Some(PathBuf::from(v));
				} else if let Some(v) = arg.strip_prefix("--project=") {
					cli.project_path = Some(PathBuf::from(v));
				} else if let Some(v) = arg.strip_prefix("--features=") {
					cli.features = Some(v.to_string());
				} else if let Some(v) = arg.strip_prefix("--chip=") {
					cli.chip = Some(v.to_string());
				} else if let Some(v) = arg.strip_prefix("--min-severity=") {
					cli.min_severity = Some(v.to_string());
				} else if cli.project_path.is_none() && Path::new(&arg).is_dir() {
					cli.project_path = Some(PathBuf::from(arg));
				}
			}
		}
	}
	cli
}
