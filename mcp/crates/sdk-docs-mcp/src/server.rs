//! `rmcp` server handler exposing token-efficient `sdk-firmware` doc tools
//! and cacheable markdown resources.

use crate::{
	drift::{DriftScope, check_drift},
	index::{EntryKind, SearchIndex},
};
use rmcp::{
	ErrorData as McpError, RoleServer, ServerHandler,
	handler::server::{router::tool::ToolRouter, wrapper::Parameters},
	model::{
		CacheScope, CallToolResult, Implementation, ListResourcesResult, PaginatedRequestParams,
		ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
		ResourceContents, ServerCapabilities, ServerConfig,
	},
	service::RequestContext,
	tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use sdk_mcp_core::{
	SdkSnapshot, SdkStore, ok_text,
	response::{ResponseBudget, clamp_max_chars, truncate_inline},
	tool_err,
};
use serde::Deserialize;
use std::{fmt::Write as _, sync::Arc};

const RESOURCE_TTL_MS: u64 = 30_000;

/// Parameters for `sdk_list_modules`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListModulesParams {
	/// Optional module name filter (e.g. "psram", "audio").
	#[schemars(description = "Optional module filter")]
	pub module: Option<String>,
}

/// Parameters for `sdk_search_docs`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchDocsParams {
	/// Concise search keywords.
	#[schemars(description = "Keywords (e.g. 'BlockMeta SRAM')")]
	pub query: String,
	/// Restrict search to one module or doc key.
	#[schemars(description = "Optional module filter")]
	pub module: Option<String>,
	/// Maximum hits to return (default 5, max 15).
	#[schemars(description = "Max hits (default 5, max 15)")]
	pub limit: Option<usize>,
	/// Output character budget (default 1600, max 12000).
	#[schemars(description = "Max chars (default 1600)")]
	pub max_chars: Option<usize>,
}

/// Parameters for `sdk_get_doc`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetDocParams {
	/// Doc key: `"readme"`, `"audio"`, `"psram/allocator"`, `"display/text"`,
	/// etc.
	#[schemars(description = "Doc key (e.g. 'audio', 'psram/allocator', 'readme')")]
	pub module: String,
	/// Optional heading name (exact or substring) to return only one section.
	#[schemars(description = "Optional section heading filter")]
	pub section: Option<String>,
	/// `"sections"` (default, minimal tokens) or `"full"`.
	#[schemars(description = "'sections' (default) or 'full'")]
	pub detail: Option<String>,
	/// Output character budget (default 1600, max 12000).
	#[schemars(description = "Max chars (default 1600)")]
	pub max_chars: Option<usize>,
}

/// Parameters for `sdk_explain_error`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExplainErrorParams {
	/// Error enum or variant name (e.g. `PoolError`, `SourceTooShort`).
	#[schemars(description = "Error enum or variant name")]
	pub name: String,
	/// Optional top-level module filter.
	#[schemars(description = "Optional module filter")]
	pub module: Option<String>,
	/// Output character budget (default 1600, max 12000).
	#[schemars(description = "Max chars (default 1600)")]
	pub max_chars: Option<usize>,
}

/// Parameters for `sdk_list_constraints`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListConstraintsParams {
	/// Optional module/doc key filter (strongly recommended to save tokens).
	#[schemars(description = "Optional module filter")]
	pub module: Option<String>,
	/// Output character budget (default 1600, max 12000).
	#[schemars(description = "Max chars (default 1600)")]
	pub max_chars: Option<usize>,
}

/// Parameters for `sdk_check_docs_drift`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CheckDriftParams {
	/// Scope: `"all"` (default), `"features"`, `"modules"`, or `"links"`.
	#[schemars(description = "'all' (default), 'features', 'modules', or 'links'")]
	pub scope: Option<String>,
	/// Output character budget (default 1600, max 12000).
	#[schemars(description = "Max chars (default 1600)")]
	pub max_chars: Option<usize>,
}

/// MCP server serving `sdk-firmware` documentation, error references,
/// constraints, and doc/code drift checks.
#[derive(Clone)]
pub struct SdkDocsServer {
	store: Arc<SdkStore>,
	index: Arc<SearchIndex>,
	tool_router: ToolRouter<Self>,
}

#[tool_router]
impl SdkDocsServer {
	/// Creates a new server backed by `store`.
	pub fn new(store: Arc<SdkStore>) -> Self {
		Self {
			store,
			index: Arc::new(SearchIndex::new()),
			tool_router: Self::tool_router(),
		}
	}

	/// Lists SDK modules with compact feature, scope, doc-key, and error
	/// summaries.
	#[tool(
		description = "Compact index of sdk-firmware modules, features, scope, doc keys, and error enums."
	)]
	async fn sdk_list_modules(
		&self,
		Parameters(params): Parameters<ListModulesParams>,
	) -> CallToolResult {
		let snap = match self.snapshot() {
			Ok(s) => s,
			Err(e) => return e,
		};
		let filter = params
			.module
			.as_deref()
			.map(|s| s.trim().to_ascii_lowercase());
		let mut out = String::new();
		let _ = writeln!(
			out,
			"sdk-firmware v{} (ed {}) | chips: {}",
			snap.manifest.version,
			snap.manifest.edition,
			snap.manifest.chips.join(", ")
		);
		if let Some(ref rev) = snap.manifest.esp_hal_rev {
			let short = &rev[..rev.len().min(10)];
			let _ = writeln!(out, "esp-hal rev: {short}");
		}

		let mut matched = 0usize;
		for module in &snap.lib_modules {
			if let Some(ref f) = filter
				&& !module.to_ascii_lowercase().contains(f)
			{
				continue;
			}
			matched += 1;
			let features = snap.manifest.features_for_module(module);
			let doc_keys: Vec<&str> = snap
				.docs
				.iter()
				.filter(|d| d.top_module == *module)
				.map(|d| d.key.as_str())
				.collect();
			let err_count = snap
				.error_enums
				.iter()
				.filter(|e| e.top_module == *module)
				.count();
			let feat_str = if features.is_empty() {
				"always-on".to_string()
			} else {
				features.join(",")
			};
			let doc_str = if doc_keys.is_empty() {
				"-".to_string()
			} else {
				doc_keys.join(",")
			};
			let _ = writeln!(
				out,
				"- {module} | feat: {feat_str} | docs: {doc_str} | errors: {err_count}"
			);
		}
		if matched == 0 {
			return tool_err(format!(
				"no module matching '{}'",
				filter.unwrap_or_default()
			));
		}
		ok_text(out.trim_end())
	}

	/// Searches HOW_TO.md files, README.md, and error enums with compact
	/// snippets.
	#[tool(
		description = "Search sdk-firmware docs and *Error enums; returns ranked compact snippets."
	)]
	async fn sdk_search_docs(
		&self,
		Parameters(params): Parameters<SearchDocsParams>,
	) -> CallToolResult {
		if params.query.trim().is_empty() {
			return tool_err("query must not be empty");
		}
		let snap = match self.snapshot() {
			Ok(s) => s,
			Err(e) => return e,
		};
		let limit = params.limit.unwrap_or(5).clamp(1, 15);
		let max_chars = clamp_max_chars(params.max_chars);
		let hits = self
			.index
			.search(&snap, &params.query, params.module.as_deref(), limit);
		if hits.is_empty() {
			return ok_text(format!("no hits for '{}'", params.query.trim()));
		}

		let mut budget = ResponseBudget::new(max_chars);
		for hit in hits {
			let tag = match hit.kind {
				EntryKind::DocSection => "doc",
				EntryKind::ErrorEnum => "err",
			};
			let line = if hit.snippet.is_empty() {
				format!("[{tag}] {} > {} ({})", hit.doc_key, hit.title, hit.rel_path)
			} else {
				format!(
					"[{tag}] {} > {} ({})\n  {}",
					hit.doc_key, hit.title, hit.rel_path, hit.snippet
				)
			};
			if !budget.push_line(&line) {
				break;
			}
		}
		ok_text(budget.finish(Some("use sdk_get_doc(module, section) or raise max_chars")))
	}

	/// Reads a HOW_TO.md/README outline or a single targeted section.
	#[tool(
		description = "Read doc outline (default), one section, or budgeted full text for a module key."
	)]
	async fn sdk_get_doc(&self, Parameters(params): Parameters<GetDocParams>) -> CallToolResult {
		let snap = match self.snapshot() {
			Ok(s) => s,
			Err(e) => return e,
		};
		let key = params.module.trim().to_ascii_lowercase();
		let Some(doc) = snap
			.docs
			.iter()
			.find(|d| d.key.eq_ignore_ascii_case(&key))
			.or_else(|| {
				snap.docs
					.iter()
					.find(|d| d.top_module.eq_ignore_ascii_case(&key))
			})
		else {
			let keys = snap
				.docs
				.iter()
				.map(|d| d.key.as_str())
				.collect::<Vec<_>>()
				.join(", ");
			return tool_err(format!("unknown doc '{key}'. available: {keys}"));
		};

		let max_chars = clamp_max_chars(params.max_chars);
		let mut budget = ResponseBudget::new(max_chars);

		if let Some(ref sec_q) = params.section {
			let Some(sec) = doc.find_section(sec_q) else {
				let headings = doc
					.sections
					.iter()
					.map(|s| s.heading.as_str())
					.collect::<Vec<_>>()
					.join(", ");
				return tool_err(format!(
					"section '{sec_q}' not found in '{}'. sections: {headings}",
					doc.key
				));
			};
			let _ = budget.push_line(&format!("{} ({}) > {}", doc.key, doc.rel_path, sec.heading));
			let _ = budget.push_str(&sec.body);
			return ok_text(budget.finish(Some("raise max_chars to read full section")));
		}

		let detail = params
			.detail
			.as_deref()
			.unwrap_or("sections")
			.trim()
			.to_ascii_lowercase();
		match detail.as_str() {
			"sections" => {
				let _ = budget.push_line(&format!("{} ({})", doc.title, doc.rel_path));
				for sec in &doc.sections {
					let indent = if sec.level >= 3 { "  - " } else { "- " };
					let line = format!("{indent}{} ({}c)", sec.heading, sec.body.len());
					if !budget.push_line(&line) {
						break;
					}
				}
				let _ = budget.push_line("hint: pass section=\"<heading>\" or detail=\"full\"");
				ok_text(budget.finish(None))
			}
			"full" => {
				let _ = budget.push_line(&format!("# {} ({})", doc.title, doc.rel_path));
				let _ = budget.push_str(&doc.raw);
				ok_text(budget.finish(Some("pass section=\"<heading>\" or raise max_chars")))
			}
			other => tool_err(format!(
				"invalid detail '{other}': use 'sections' or 'full'"
			)),
		}
	}

	/// Looks up an SDK `*Error` enum or variant with doc comments.
	#[tool(
		description = "Lookup an sdk-firmware *Error enum or variant name and its doc comments."
	)]
	async fn sdk_explain_error(
		&self,
		Parameters(params): Parameters<ExplainErrorParams>,
	) -> CallToolResult {
		let query = params.name.trim().to_ascii_lowercase();
		if query.is_empty() {
			return tool_err("name must not be empty");
		}
		let snap = match self.snapshot() {
			Ok(s) => s,
			Err(e) => return e,
		};
		let mod_filter = params
			.module
			.as_deref()
			.map(|m| m.trim().to_ascii_lowercase());

		let mut matches = Vec::new();
		for e in &snap.error_enums {
			if let Some(ref mf) = mod_filter
				&& !e.top_module.eq_ignore_ascii_case(mf)
			{
				continue;
			}
			let enum_hit = e.name.to_ascii_lowercase() == query
				|| e.name.to_ascii_lowercase().contains(&query);
			let variant_hit = e
				.variants
				.iter()
				.any(|v| v.name.to_ascii_lowercase().contains(&query));
			if enum_hit || variant_hit {
				matches.push(e);
			}
		}

		if matches.is_empty() {
			let known = snap
				.error_enums
				.iter()
				.map(|e| e.name.as_str())
				.collect::<Vec<_>>()
				.join(", ");
			return tool_err(format!("no error matching '{query}'. known: {known}"));
		}

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for err in matches {
			let header = if err.doc.is_empty() {
				format!("{} ({})", err.name, err.rel_path)
			} else {
				format!("{} ({}) — {}", err.name, err.rel_path, err.doc)
			};
			if !budget.push_line(&header) {
				break;
			}
			for v in &err.variants {
				let line = if v.doc.is_empty() {
					format!("  - {}", v.name)
				} else {
					format!("  - {}: {}", v.name, v.doc)
				};
				if !budget.push_line(&line) {
					break;
				}
			}
		}
		ok_text(budget.finish(Some("pass module or raise max_chars")))
	}

	/// Extracts concise hardware, memory, safety, and scope constraints from
	/// docs.
	#[tool(
		description = "Extract concise invariants/constraints (SRAM, PSRAM, chips, safety) from HOW_TOs."
	)]
	async fn sdk_list_constraints(
		&self,
		Parameters(params): Parameters<ListConstraintsParams>,
	) -> CallToolResult {
		let snap = match self.snapshot() {
			Ok(s) => s,
			Err(e) => return e,
		};
		let filter = params
			.module
			.as_deref()
			.map(|s| s.trim().to_ascii_lowercase());
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let mut count = 0usize;

		for doc in &snap.docs {
			if let Some(ref f) = filter
				&& !doc.key.to_ascii_lowercase().starts_with(f)
				&& doc.top_module.to_ascii_lowercase() != *f
			{
				continue;
			}
			let constraints = doc.extract_constraints();
			if constraints.is_empty() {
				continue;
			}
			count += constraints.len();
			if !budget.push_line(&format!("[{}]", doc.key)) {
				break;
			}
			for c in constraints {
				let line = format!("- {}", truncate_inline(&c, 220));
				if !budget.push_line(&line) {
					break;
				}
			}
			if budget.is_truncated() {
				break;
			}
		}
		if count == 0 {
			return ok_text("no constraints matched");
		}
		ok_text(budget.finish(Some("filter by module=\"<name>\" or raise max_chars")))
	}

	/// Checks Cargo.toml, README.md, src/lib.rs, and HOW_TO.md for drift.
	#[tool(
		description = "Audit doc/code drift (features, chips, missing HOW_TO.md, broken links)."
	)]
	async fn sdk_check_docs_drift(
		&self,
		Parameters(params): Parameters<CheckDriftParams>,
	) -> CallToolResult {
		let Some(scope) = DriftScope::parse(params.scope.as_deref()) else {
			return tool_err("invalid scope: use 'all', 'features', 'modules', or 'links'");
		};
		let snap = match self.snapshot() {
			Ok(s) => s,
			Err(e) => return e,
		};
		let findings = check_drift(&snap, scope);
		if findings.is_empty() {
			return ok_text("OK: no drift");
		}
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!("drift: {} finding(s)", findings.len()));
		for f in findings {
			let line = format!("- {} {}: {}", f.code, f.target, f.detail);
			if !budget.push_line(&line) {
				break;
			}
		}
		ok_text(budget.finish(Some("filter by scope or raise max_chars")))
	}

	fn snapshot(&self) -> Result<Arc<SdkSnapshot>, CallToolResult> {
		self.store
			.snapshot()
			.map_err(|e| tool_err(e.into_compact_message()))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkDocsServer {
	fn get_info(&self) -> ServerConfig {
		let caps = ServerCapabilities::builder()
			.enable_tools()
			.enable_resources()
			.build();
		ServerConfig::new(caps)
			.with_server_info(Implementation::new(
				env!("CARGO_PKG_NAME"),
				env!("CARGO_PKG_VERSION"),
			))
			.with_instructions(
				"sdk-firmware docs MCP. Start with sdk_list_modules or sdk_search_docs; use sdk_get_doc(module, section) to stay token-lean.",
			)
	}

	async fn list_resources(
		&self,
		_request: Option<PaginatedRequestParams>,
		_context: RequestContext<RoleServer>,
	) -> Result<ListResourcesResult, McpError> {
		let snap = self
			.store
			.snapshot()
			.map_err(|e| McpError::internal_error(e.into_compact_message(), None))?;
		let items = snap
			.docs
			.iter()
			.map(|doc| {
				Resource::new(format!("sdk://docs/{}", doc.key), doc.key.as_str())
					.with_title(doc.title.as_str())
					.with_mime_type("text/markdown")
			})
			.collect();
		Ok(ListResourcesResult::with_all_items(items))
	}

	async fn read_resource(
		&self,
		request: ReadResourceRequestParams,
		_context: RequestContext<RoleServer>,
	) -> Result<ReadResourceResponse, McpError> {
		let snap = self
			.store
			.snapshot()
			.map_err(|e| McpError::internal_error(e.into_compact_message(), None))?;
		let Some(key) = request.uri.strip_prefix("sdk://docs/") else {
			return Err(McpError::resource_not_found(
				format!("unknown uri: {}", request.uri),
				None,
			));
		};
		let Some(doc) = snap.docs.iter().find(|d| d.key == key) else {
			return Err(McpError::resource_not_found(
				format!("unknown doc: {key}"),
				None,
			));
		};
		let content = ResourceContents::text(doc.raw.as_str(), request.uri);
		let result = ReadResourceResult::new(vec![content])
			.with_ttl_ms(RESOURCE_TTL_MS)
			.with_cache_scope(CacheScope::Public);
		Ok(result.into())
	}
}
