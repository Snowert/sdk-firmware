//! MCP server for `sdk-firmware` and `esp-hal` upgrade/migration plans.

use crate::upgrade::compute_upgrade_plan;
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

/// MCP server for `sdk-firmware` upgrade planning.
pub struct SdkUpgradeServer {
	store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct UpgradePlanParams {
	/// Consuming firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkUpgradeServer {
	/// Creates a new [`SdkUpgradeServer`] backed by `store`.
	pub fn new(store: SdkStore) -> Self {
		Self {
			store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Compare a consuming firmware project against the current sdk-firmware checkout (esp-hal rev, features, crate versions, and deprecated patterns) to produce a migration plan."
	)]
	async fn sdk_upgrade_plan(
		&self,
		Parameters(params): Parameters<UpgradePlanParams>,
	) -> CallToolResult {
		let root = match params.project_path.as_deref().map(str::trim) {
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

		let items = match compute_upgrade_plan(&root, &sdk_raw_cargo, &snap.manifest) {
			Ok(i) => i,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		if items.is_empty() {
			let _ = budget.push_line(&format!(
				"OK: {} is aligned with sdk-firmware v{} (esp-hal rev {})",
				root.display(),
				snap.manifest.version,
				snap.manifest.esp_hal_rev.as_deref().unwrap_or("unknown")
			));
			return ok_text(budget.finish(None));
		}

		let _ = budget.push_line(&format!(
			"{}: {} migration item(s) vs sdk-firmware v{}",
			root.display(),
			items.len(),
			snap.manifest.version
		));
		for item in &items {
			let line = format!("{} [{}]: {}", item.level, item.location, item.detail);
			if !budget.push_line(&line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkUpgradeServer {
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
