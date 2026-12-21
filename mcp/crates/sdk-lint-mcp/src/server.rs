//! `rmcp` server handler for `sdk-lint-mcp`.

use crate::{
	clippy::run_clippy,
	engine::run_rules,
	rules::{RuleStore, Severity},
};
use rmcp::{
	ServerHandler,
	handler::server::{router::tool::ToolRouter, wrapper::Parameters},
	model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
	tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use sdk_mcp_core::{
	ok_text,
	response::{ResponseBudget, clamp_max_chars},
	tool_err,
};
use serde::Deserialize;
use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
	sync::Arc,
};

/// Parameters for `sdk_lint`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct LintParams {
	/// Target project directory (defaults to `sdk-firmware` root).
	#[schemars(description = "Optional project path (defaults to sdk-firmware)")]
	pub project_path: Option<String>,
	/// Optional path or subdirectory inside the project to scan (e.g.
	/// `src/net`).
	#[schemars(description = "Optional file or subdir filter (e.g. 'src/net')")]
	pub path: Option<String>,
	/// Optional comma-separated rule IDs to run.
	#[schemars(description = "Optional comma-separated rule IDs")]
	pub rules: Option<String>,
	/// Optional custom `rules.toml` override path.
	#[schemars(description = "Optional custom rules.toml path")]
	pub rules_path: Option<String>,
	/// Minimum severity (`info`, `warning`, `error`; default `info`).
	#[schemars(description = "Min severity: 'info' (default), 'warning', 'error'")]
	pub min_severity: Option<String>,
	/// Run `cargo clippy` alongside `rules.toml` (default `true`).
	#[schemars(description = "Run cargo clippy too (default true)")]
	pub with_clippy: Option<bool>,
	/// Optional Cargo features for Clippy (for `sdk-firmware`, defaults to
	/// `all`).
	#[schemars(description = "Optional Cargo features for Clippy")]
	pub features: Option<String>,
	/// Chip feature when linting `sdk-firmware` (defaults to `chip-esp32s3`).
	#[schemars(description = "Chip feature for sdk-firmware (default 'chip-esp32s3')")]
	pub chip: Option<String>,
	/// Item offset for pagination when results exceed `max_chars` (default 0).
	#[schemars(description = "Optional item offset for pagination (default 0)")]
	pub offset: Option<usize>,
	/// Output character budget (default 1600, max 12000).
	#[schemars(description = "Max chars (default 1600)")]
	pub max_chars: Option<usize>,
}

/// Parameters for `sdk_clippy`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ClippyParams {
	/// Target project directory (defaults to `sdk-firmware` root).
	#[schemars(description = "Optional project path (defaults to sdk-firmware)")]
	pub project_path: Option<String>,
	/// Optional feature list (for `sdk-firmware`, defaults to `all`).
	#[schemars(description = "Optional Cargo features")]
	pub features: Option<String>,
	/// Chip feature when linting `sdk-firmware` (defaults to `chip-esp32s3`).
	#[schemars(description = "Chip feature for sdk-firmware (default 'chip-esp32s3')")]
	pub chip: Option<String>,
	/// Item offset for pagination when diagnostics exceed `max_chars` (default
	/// 0).
	#[schemars(description = "Optional item offset for pagination (default 0)")]
	pub offset: Option<usize>,
	/// Output character budget (default 1600, max 12000).
	#[schemars(description = "Max chars (default 1600)")]
	pub max_chars: Option<usize>,
}

/// Parameters for `sdk_list_rules`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListRulesParams {
	/// Target project directory (used to locate project-local
	/// `.sdk-lint.toml`).
	#[schemars(description = "Optional project path")]
	pub project_path: Option<String>,
	/// Optional custom `rules.toml` path.
	#[schemars(description = "Optional custom rules.toml path")]
	pub rules_path: Option<String>,
}

/// MCP server running dynamic TOML lint rules and compact Clippy checks.
#[derive(Clone)]
pub struct SdkLintServer {
	sdk_root: PathBuf,
	rules: Arc<RuleStore>,
	tool_router: ToolRouter<Self>,
}

impl SdkLintServer {
	/// Creates a new lint server bound to `sdk_root`.
	pub fn new(sdk_root: PathBuf, rules_path: Option<PathBuf>) -> Self {
		let rules = Arc::new(RuleStore::new(rules_path, sdk_root.to_path_buf()));
		Self {
			sdk_root,
			rules,
			tool_router: Self::tool_router(),
		}
	}

	fn resolve_project(
		&self,
		project_path: Option<&str>,
	) -> Result<(PathBuf, bool), CallToolResult> {
		let root = match project_path {
			Some(p) if !p.trim().is_empty() => PathBuf::from(p.trim()),
			_ => self.sdk_root.to_path_buf(),
		};
		let cargo = root.join("Cargo.toml");
		if !cargo.is_file() {
			return Err(tool_err(format!(
				"Cargo.toml not found in {}",
				root.display()
			)));
		}
		let canonical = std::fs::canonicalize(&root).unwrap_or(root);
		let is_sdk = canonical == self.sdk_root;
		Ok((canonical, is_sdk))
	}
}

#[tool_router]
impl SdkLintServer {
	/// Runs dynamic `rules.toml` AST/text checks and (by default) `cargo
	/// clippy`.
	#[tool(
		description = "Run dynamic rules.toml lints and cargo clippy (default with_clippy=true) with compact grouped output."
	)]
	async fn sdk_lint(&self, Parameters(params): Parameters<LintParams>) -> CallToolResult {
		let (project_root, is_sdk) = match self.resolve_project(params.project_path.as_deref()) {
			Ok(v) => v,
			Err(e) => return e,
		};
		let min_sev = match parse_severity(params.min_severity.as_deref()) {
			Some(s) => s,
			None => return tool_err("invalid min_severity: use 'info', 'warning', or 'error'"),
		};
		let rules_override = params.rules_path.as_deref().map(Path::new);
		let ruleset = match self.rules.load_for(&project_root, rules_override) {
			Ok(r) => r,
			Err(e) => return tool_err(e.into_compact_message()),
		};

		let only_ids: Option<Vec<String>> = params.rules.as_deref().map(|raw| {
			raw.split(',')
				.map(|s| s.trim().to_string())
				.filter(|s| !s.is_empty())
				.collect()
		});
		let subpath = params.path.as_deref().map(Path::new);
		let findings = match run_rules(
			&project_root,
			is_sdk,
			&ruleset,
			only_ids.as_deref(),
			subpath,
		) {
			Ok(f) => f,
			Err(e) => return tool_err(e.into_compact_message()),
		};

		let filtered: Vec<_> = findings
			.into_iter()
			.filter(|f| f.severity >= min_sev)
			.collect();
		let with_clippy = params.with_clippy.unwrap_or(true);
		let clippy_diags = if with_clippy {
			match run_clippy(
				&project_root,
				is_sdk,
				params.features.as_deref(),
				params.chip.as_deref(),
			)
			.await
			{
				Ok(d) => d,
				Err(e) => return tool_err(e),
			}
		} else {
			Vec::new()
		};

		if filtered.is_empty() && clippy_diags.is_empty() {
			return if with_clippy {
				ok_text(format!(
					"OK: 0 findings, 0 clippy diagnostics (rules: {})",
					ruleset.source
				))
			} else {
				ok_text(format!("OK: 0 findings (rules: {})", ruleset.source))
			};
		}

		let total_findings = filtered.len();
		let mut items = group_findings(&filtered);
		let total_clippy = clippy_diags.len();
		if with_clippy {
			items.extend(group_clippy(&clippy_diags));
		}

		let total = items.len();
		let offset = params.offset.unwrap_or(0);
		if offset >= total {
			return tool_err(format!("offset {offset} >= total groups ({total})"));
		}

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let header = if with_clippy {
			format!(
				"lint: {total_findings} finding(s), clippy: {total_clippy} diagnostic(s) in {total} group(s) from {} [offset={offset}]",
				ruleset.source
			)
		} else {
			format!(
				"lint: {total_findings} finding(s) in {total} group(s) from {} [offset={offset}]",
				ruleset.source
			)
		};
		let _ = budget.push_line(&header);
		let mut shown = 0usize;
		for line in items.iter().skip(offset) {
			if !budget.push_line(line) {
				break;
			}
			shown += 1;
		}
		let next = offset + shown;
		let hint = if next < total {
			format!(
				"pass offset={next} for remaining ({}/{total})",
				total - next
			)
		} else {
			String::new()
		};
		ok_text(budget.finish((!hint.is_empty()).then_some(hint.as_str())))
	}

	/// Runs `cargo clippy --message-format=json` and returns compact
	/// deduplicated diagnostics.
	#[tool(description = "Run cargo clippy with compact deduplicated output (strips build noise).")]
	async fn sdk_clippy(&self, Parameters(params): Parameters<ClippyParams>) -> CallToolResult {
		let (project_root, is_sdk) = match self.resolve_project(params.project_path.as_deref()) {
			Ok(v) => v,
			Err(e) => return e,
		};
		let diags = match run_clippy(
			&project_root,
			is_sdk,
			params.features.as_deref(),
			params.chip.as_deref(),
		)
		.await
		{
			Ok(d) => d,
			Err(e) => return tool_err(e),
		};

		if diags.is_empty() {
			return ok_text("OK: 0 clippy diagnostics");
		}
		let total_diags = diags.len();
		let grouped = group_clippy(&diags);
		let total = grouped.len();
		let offset = params.offset.unwrap_or(0);
		if offset >= total {
			return tool_err(format!("offset {offset} >= total groups ({total})"));
		}

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"clippy: {total_diags} diagnostic(s) in {total} group(s) [offset={offset}]"
		));
		let mut shown = 0usize;
		for line in grouped.iter().skip(offset) {
			if !budget.push_line(line) {
				break;
			}
			shown += 1;
		}
		let next = offset + shown;
		let hint = if next < total {
			format!(
				"pass offset={next} for remaining ({}/{total})",
				total - next
			)
		} else {
			String::new()
		};
		ok_text(budget.finish((!hint.is_empty()).then_some(hint.as_str())))
	}

	/// Lists active dynamic lint rules from `rules.toml` (auto-reloaded on
	/// edit).
	#[tool(description = "List active dynamic lint rules from rules.toml (hot-reloaded on edit).")]
	async fn sdk_list_rules(
		&self,
		Parameters(params): Parameters<ListRulesParams>,
	) -> CallToolResult {
		let (project_root, _) = match self.resolve_project(params.project_path.as_deref()) {
			Ok(v) => v,
			Err(e) => return e,
		};
		let rules_override = params.rules_path.as_deref().map(Path::new);
		let ruleset = match self.rules.load_for(&project_root, rules_override) {
			Ok(r) => r,
			Err(e) => return tool_err(e.into_compact_message()),
		};

		let mut out = format!(
			"source: {} ({} rules)\n",
			ruleset.source,
			ruleset.rules.len()
		);
		for r in &ruleset.rules {
			out.push_str(&format!(
				"- {} [{}] ({:?}): {}\n",
				r.id,
				r.severity.as_tag(),
				r.kind,
				r.message
			));
		}
		ok_text(out.trim_end())
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkLintServer {
	fn get_info(&self) -> ServerConfig {
		let caps = ServerCapabilities::builder().enable_tools().build();
		ServerConfig::new(caps)
			.with_server_info(Implementation::new(
				env!("CARGO_PKG_NAME"),
				env!("CARGO_PKG_VERSION"),
			))
			.with_instructions(
				"sdk-firmware lint MCP. Use sdk_lint for instant dynamic rules.toml checks and sdk_clippy for compact compiler/clippy diagnostics.",
			)
	}
}

fn parse_severity(raw: Option<&str>) -> Option<Severity> {
	match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
		None | Some("") | Some("info") => Some(Severity::Info),
		Some("warning") | Some("warn") => Some(Severity::Warning),
		Some("error") => Some(Severity::Error),
		_ => None,
	}
}

fn group_findings(findings: &[crate::engine::LintFinding]) -> Vec<String> {
	let mut groups: BTreeMap<(&str, &str, Severity, &str), Vec<usize>> = BTreeMap::new();
	for f in findings {
		groups
			.entry((&f.file, &f.rule_id, f.severity, &f.message))
			.or_default()
			.push(f.line);
	}
	let mut out: Vec<(Severity, String)> = groups
		.into_iter()
		.map(|((file, rule_id, sev, msg), lines)| {
			let formatted = format_grouped_line(file, sev.as_tag(), rule_id, &lines, msg);
			(sev, formatted)
		})
		.collect();
	out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
	out.into_iter().map(|(_, s)| s).collect()
}

fn group_clippy(diags: &[crate::clippy::ClippyDiagnostic]) -> Vec<String> {
	let mut groups: BTreeMap<(&str, &str, &str, &str), Vec<usize>> = BTreeMap::new();
	for d in diags {
		groups
			.entry((&d.file, &d.code, &d.level, &d.message))
			.or_default()
			.push(d.line);
	}
	groups
		.into_iter()
		.map(|((file, code, level, msg), lines)| {
			format_grouped_line(file, level, code, &lines, msg)
		})
		.collect()
}

fn format_grouped_line(file: &str, sev: &str, id: &str, lines: &[usize], message: &str) -> String {
	if lines.len() == 1 {
		format!("- {file}:{} [{sev}] {id}: {message}", lines[0])
	} else {
		let line_list = lines
			.iter()
			.map(ToString::to_string)
			.collect::<Vec<_>>()
			.join(",");
		format!(
			"- {file} [{sev}] {id} ({}x: L{line_list}): {message}",
			lines.len()
		)
	}
}
