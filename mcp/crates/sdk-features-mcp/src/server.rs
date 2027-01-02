//! MCP server exposing `sdk-firmware` feature resolution, explanation,
//! consumer validation, and compile-matrix checking tools.

use crate::{
	checker::{CheckMatrixOptions, run_check_matrix},
	resolver::{is_feature_compatible_with_chip, normalize_chip, resolve_features},
	validator::validate_consumer,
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
	collections::BTreeSet,
	path::{Path, PathBuf},
};

/// MCP server for `sdk-firmware` feature management.
pub struct SdkFeaturesServer {
	store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct ResolveFeaturesParams {
	/// Target chip (e.g. `esp32s3`, `chip-esp32c3`, `esp32c6`).
	chip: String,
	/// High-level goals or feature names (e.g. `["wifi", "oled", "http",
	/// "psram"]`).
	goals: Vec<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct ExplainFeatureParams {
	/// Exact feature name (e.g. `wifi-sta`, `psram-alloc`, `dev`).
	feature: String,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct ValidateConsumerParams {
	/// Path to consuming project directory (defaults to current working
	/// directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct CheckMatrixParams {
	/// Target chip (defaults to `chip-esp32s3`; ignored when `host_tests` is
	/// true).
	#[serde(default)]
	chip: Option<String>,
	/// Space- or comma-separated functional features (e.g. `wifi-sta
	/// display-ssd1306`).
	#[serde(default)]
	features: Option<String>,
	/// Run `cargo +stable test --no-run` on host instead of `cargo +esp check`.
	#[serde(default)]
	host_tests: Option<bool>,
	/// When `host_tests` is `true`, execute the compiled tests instead of
	/// `--no-run` (default `false`).
	#[serde(default)]
	run_tests: Option<bool>,
	/// Run `cargo clippy --lib -- -D warnings` instead of `check`/`test`
	/// (default `false`).
	#[serde(default)]
	with_clippy: Option<bool>,
	/// Diagnostic offset for pagination (default 0).
	#[serde(default)]
	offset: Option<usize>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkFeaturesServer {
	/// Creates a new [`SdkFeaturesServer`] backed by `store`.
	pub fn new(store: SdkStore) -> Self {
		Self {
			store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Resolve high-level goals (e.g. wifi, oled, psram, http, ntp, audio) into a minimal, non-redundant Cargo feature list for a target ESP32 chip."
	)]
	async fn sdk_resolve_features(
		&self,
		Parameters(params): Parameters<ResolveFeaturesParams>,
	) -> CallToolResult {
		let snap = match self.store.snapshot() {
			Ok(s) => s,
			Err(e) => return tool_err(e.to_string()),
		};
		let Some(chip) = normalize_chip(&snap.manifest, &params.chip) else {
			return tool_err(format!(
				"unknown chip '{}'; supported: {}",
				params.chip,
				snap.manifest.chips.join(", ")
			));
		};

		let resolved = resolve_features(&snap.manifest, &chip, &params.goals);
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));

		let mut all_features = vec![resolved.chip.as_str().to_owned()];
		all_features.extend(
			resolved
				.minimal_features
				.iter()
				.map(|s| s.as_str().to_owned()),
		);

		let _ = budget.push_line(&format!("chip: {}", resolved.chip));
		let _ = budget.push_line(&format!(
			"features: [{}]",
			all_features
				.iter()
				.map(|f| format!("\"{f}\""))
				.collect::<Vec<_>>()
				.join(", ")
		));
		let _ = budget.push_line(&format!(
			"cargo_toml: sdk-firmware = {{ ..., default-features = false, features = [{}] }}",
			all_features
				.iter()
				.map(|f| format!("\"{f}\""))
				.collect::<Vec<_>>()
				.join(", ")
		));

		if !resolved.unknown_goals.is_empty() {
			let _ = budget.push_line(&format!(
				"unknown_goals: {}",
				resolved.unknown_goals.join(", ")
			));
		}
		for warn in &resolved.warnings {
			if !budget.push_line(&format!("warn: {warn}")) {
				break;
			}
		}

		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Explain a single sdk-firmware feature: direct Cargo dependencies, transitive features, hardware scope, and chip compatibility."
	)]
	async fn sdk_explain_feature(
		&self,
		Parameters(params): Parameters<ExplainFeatureParams>,
	) -> CallToolResult {
		let snap = match self.store.snapshot() {
			Ok(s) => s,
			Err(e) => return tool_err(e.to_string()),
		};
		let feat = params.feature.trim();
		let Some(direct) = snap.manifest.features.get(feat) else {
			return tool_err(format!("unknown feature '{feat}'"));
		};

		let mut transitive = BTreeSet::new();
		snap.manifest.collect_transitive_deps(feat, &mut transitive);
		transitive.remove(feat);

		let compat_chips: Vec<&str> = snap
			.manifest
			.chips
			.iter()
			.map(String::as_str)
			.filter(|c| is_feature_compatible_with_chip(feat, c))
			.collect();

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!("feature: {feat}"));
		let scope = snap.manifest.hardware_scope(feat);
		let _ = budget.push_line(&format!(
			"scope: {}",
			if scope.is_empty() {
				"software/general".to_owned()
			} else {
				scope.join(", ")
			}
		));
		let _ = budget.push_line(&format!(
			"direct_deps: {}",
			if direct.is_empty() {
				"(none)".to_owned()
			} else {
				direct.join(", ")
			}
		));
		let _ = budget.push_line(&format!(
			"transitive_deps: {}",
			if transitive.is_empty() {
				"(none)".to_owned()
			} else {
				transitive.into_iter().collect::<Vec<_>>().join(", ")
			}
		));
		let _ = budget.push_line(&format!("chips: {}", compat_chips.join(", ")));

		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Validate a consuming project's Cargo.toml against sdk-firmware (default-features=false, single chip-*, redundant/incompatible features, and esp-* rev alignment)."
	)]
	async fn sdk_validate_consumer(
		&self,
		Parameters(params): Parameters<ValidateConsumerParams>,
	) -> CallToolResult {
		let project_root = match params.project_path.as_deref().map(str::trim) {
			Some(p) if !p.is_empty() => PathBuf::from(p),
			_ => match std::env::current_dir() {
				Ok(cwd) => cwd,
				Err(e) => return tool_err(format!("failed to read cwd: {e}")),
			},
		};

		let snap = match self.store.snapshot() {
			Ok(s) => s,
			Err(e) => return tool_err(e.to_string()),
		};

		let sdk_raw_cargo =
			match sdk_mcp_core::config::read_sdk_file(self.store.root(), "Cargo.toml") {
				Ok(c) => c,
				Err(e) => return tool_err(e.to_string()),
			};

		let findings = match validate_consumer(&project_root, &sdk_raw_cargo, &snap.manifest) {
			Ok(f) => f,
			Err(e) => return tool_err(e.to_string()),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		if findings.is_empty() {
			let _ = budget.push_line(&format!(
				"OK: {} Cargo.toml is valid against sdk-firmware v{}",
				project_root.display(),
				snap.manifest.version
			));
			return ok_text(budget.finish(None));
		}

		let _ = budget.push_line(&format!(
			"{}: {} finding(s)",
			project_root.display(),
			findings.len()
		));
		let mut omitted = 0usize;
		for f in &findings {
			let line = format!("{} [{}]: {}", f.level, f.code, f.detail);
			if !budget.push_line(&line) {
				omitted += 1;
			}
		}
		let hint =
			(omitted > 0).then(|| format!("{omitted} more finding(s) omitted; increase max_chars"));
		ok_text(budget.finish(hint.as_deref()))
	}

	#[tool(
		description = "Run cargo +esp check/clippy (or host cargo +stable test/clippy) on sdk-firmware for a chip and feature set, returning deduplicated diagnostics."
	)]
	async fn sdk_check_matrix(
		&self,
		Parameters(params): Parameters<CheckMatrixParams>,
	) -> CallToolResult {
		let snap = match self.store.snapshot() {
			Ok(s) => s,
			Err(e) => return tool_err(e.to_string()),
		};
		let host_tests = params.host_tests.unwrap_or(false);
		let run_tests = params.run_tests.unwrap_or(false);
		let with_clippy = params.with_clippy.unwrap_or(false);
		let chip_raw = params.chip.as_deref().unwrap_or("chip-esp32s3");
		let chip = if host_tests {
			chip_raw.to_owned()
		} else {
			match normalize_chip(&snap.manifest, chip_raw) {
				Some(c) => c,
				None => {
					return tool_err(format!(
						"unknown chip '{chip_raw}'; supported: {}",
						snap.manifest.chips.join(", ")
					));
				}
			}
		};

		let raw_feats = params.features.as_deref().unwrap_or("");
		let normalized_feats = raw_feats
			.split([',', ' '])
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.collect::<Vec<_>>()
			.join(" ");

		let opts = CheckMatrixOptions {
			chip: &chip,
			features: &normalized_feats,
			host_tests,
			run_tests,
			with_clippy,
		};
		let diags = match run_check_matrix(self.store.root(), &opts).await {
			Ok(d) => d,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let mode = match (host_tests, with_clippy, run_tests) {
			(true, true, _) => "host clippy".to_owned(),
			(true, false, true) => "host test run".to_owned(),
			(true, false, false) => "host tests".to_owned(),
			(false, true, _) => format!("{chip} clippy [{normalized_feats}]"),
			(false, false, _) => format!("{chip} [{normalized_feats}]"),
		};
		if diags.is_empty() {
			let _ = budget.push_line(&format!("OK: {mode} compiled with 0 diagnostics"));
			return ok_text(budget.finish(None));
		}

		let offset = params.offset.unwrap_or(0);
		let total = diags.len();
		let _ = budget.push_line(&format!("{mode}: {total} diagnostic(s) (offset {offset})"));
		let mut omitted = 0usize;
		let mut shown = 0usize;
		for d in diags.iter().skip(offset) {
			let line = if d.code.is_empty() {
				format!("{}:{}: {}: {}", d.file, d.line, d.level, d.message)
			} else {
				format!(
					"{}:{}: {} [{}]: {}",
					d.file, d.line, d.level, d.code, d.message
				)
			};
			if budget.push_line(&line) {
				shown += 1;
			} else {
				omitted += 1;
			}
		}
		let next_offset = offset + shown;
		let hint = (omitted > 0).then(|| {
			format!("{omitted} diagnostic(s) omitted; pass offset={next_offset} for next page")
		});
		ok_text(budget.finish(hint.as_deref()))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkFeaturesServer {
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
