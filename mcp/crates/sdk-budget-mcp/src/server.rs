//! MCP server exposing `sdk-firmware` SRAM, PSRAM, DMA, and static memory
//! budgeting tools.

use crate::{
	audit::audit_project_memory,
	estimator::{chip_profile, estimate_footprint, normalize_chip, plan_psram_arena},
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
use std::path::{Path, PathBuf};

/// MCP server for `sdk-firmware` memory budgeting.
pub struct SdkBudgetServer {
	store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct MemoryFootprintParams {
	/// Target chip (e.g. `esp32s3`, `chip-esp32c3`, `esp32c6`).
	chip: String,
	/// Enabled `sdk-firmware` features (e.g. `["wifi-ap", "audio-i2s",
	/// "psram-allocator"]`).
	#[serde(default)]
	features: Vec<String>,
	/// Optional total `PsramArena` block count to include SRAM `BlockMeta`
	/// overhead.
	#[serde(default)]
	psram_blocks: Option<usize>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct PsramArenaPlanParams {
	/// Comma-separated `ClassSpec` entries (e.g. `"Class1024:8,Class256:32"` or
	/// `"1024:8,256:32"`).
	specs: String,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct AuditMemoryParams {
	/// Path to firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkBudgetServer {
	/// Creates a new [`SdkBudgetServer`] backed by `store`.
	pub fn new(store: SdkStore) -> Self {
		Self {
			store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Estimate internal SRAM, DMA, and PSRAM metadata overhead for a target ESP32 chip and sdk-firmware feature set."
	)]
	async fn sdk_memory_footprint(
		&self,
		Parameters(params): Parameters<MemoryFootprintParams>,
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
		let Some(profile) = chip_profile(&chip) else {
			return tool_err(format!("no memory profile for '{chip}'"));
		};

		let report = estimate_footprint(
			&snap.manifest,
			profile,
			&params.features,
			params.psram_blocks.unwrap_or(0),
		);

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"chip: {} ({}, {} KiB SRAM, psram={})",
			report.profile.chip,
			report.profile.arch,
			report.profile.sram_kib,
			report.profile.supports_psram
		));
		if !report.active_features.is_empty() {
			let _ = budget.push_line(&format!(
				"active_features: {}",
				report.active_features.join(", ")
			));
		}
		let _ = budget.push_line(&format!(
			"estimated_sram: ~{} KiB / {} KiB ({}%)",
			report.estimated_sram_kib,
			report.profile.sram_kib,
			(report.estimated_sram_kib * 100) / report.profile.sram_kib.max(1)
		));
		for item in &report.items {
			let line = format!("- {}: ~{} KiB ({})", item.name, item.sram_kib, item.note);
			if !budget.push_line(&line) {
				break;
			}
		}
		for warn in &report.warnings {
			if !budget.push_line(&format!("warn: {warn}")) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Plan a PsramArena layout from class specs (e.g. 'Class1024:8,Class256:32'), returning PSRAM usage, SRAM BlockMeta cost, and Rust setup code."
	)]
	async fn sdk_psram_arena_plan(
		&self,
		Parameters(params): Parameters<PsramArenaPlanParams>,
	) -> CallToolResult {
		let plan = match plan_psram_arena(&params.specs) {
			Ok(p) => p,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"total_blocks: {} | psram_payload: {} B ({} KiB) | sram_meta: ~{} B ({} KiB)",
			plan.total_blocks,
			plan.psram_bytes,
			plan.psram_bytes.div_ceil(1024),
			plan.sram_meta_bytes,
			plan.sram_meta_bytes.div_ceil(1024),
		));
		for c in &plan.classes {
			let _ = budget.push_line(&format!(
				"- {}: {} blocks x {} B = {} B",
				c.variant,
				c.block_count,
				c.payload_bytes,
				c.block_count * c.payload_bytes
			));
		}
		let specs_rust: Vec<String> = plan
			.classes
			.iter()
			.map(|c| {
				format!(
					"ClassSpec {{ class: SizeClass::{}, block_count: {}, cache_limit: 0 }}",
					c.variant, c.block_count
				)
			})
			.collect();
		let _ = budget.push_line(&format!(
			"static mut BLOCKS: [BlockMeta; {}] = [BlockMeta::EMPTY; {}];",
			plan.total_blocks, plan.total_blocks
		));
		let _ = budget.push_line(&format!("let specs = [{}];", specs_rust.join(", ")));

		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Scan a firmware project's src/ for heap_allocator!, psram_allocator!, PsramArena::new, and static array allocations."
	)]
	async fn sdk_audit_memory(
		&self,
		Parameters(params): Parameters<AuditMemoryParams>,
	) -> CallToolResult {
		let project_root = match params.project_path.as_deref().map(str::trim) {
			Some(p) if !p.is_empty() => PathBuf::from(p),
			_ => match std::env::current_dir() {
				Ok(cwd) => cwd,
				Err(e) => return tool_err(format!("failed to read cwd: {e}")),
			},
		};

		let findings = match audit_project_memory(&project_root) {
			Ok(f) => f,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		if findings.is_empty() {
			let _ = budget.push_line(&format!(
				"OK: no heap/psram/static array allocations matched in {}/src",
				project_root.display()
			));
			return ok_text(budget.finish(None));
		}

		let _ = budget.push_line(&format!(
			"{}: {} memory allocation site(s)",
			project_root.display(),
			findings.len()
		));
		let mut omitted = 0usize;
		for f in &findings {
			let line = format!("{}:{}: [{}] {}", f.file, f.line, f.kind, f.detail);
			if !budget.push_line(&line) {
				omitted += 1;
			}
		}
		let hint =
			(omitted > 0).then(|| format!("{omitted} more site(s) omitted; increase max_chars"));
		ok_text(budget.finish(hint.as_deref()))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkBudgetServer {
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
