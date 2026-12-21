//! MCP server for scaffolding and auditing `sdk-firmware` consumer projects.

use crate::template::{audit_project_layout, build_scaffold_files, chip_target_info};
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
	fs,
	path::{Path, PathBuf},
};

/// MCP server for `sdk-firmware` consumer project scaffolding.
pub struct SdkScaffoldServer {
	store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct ScaffoldProjectParams {
	/// Cargo package name (e.g. `my-sensor-fw`).
	project_name: String,
	/// Target ESP32 chip (`esp32s3`, `esp32c3`, `esp32c6`, etc.).
	chip: String,
	/// Directory where files will be written when `write_files` is true.
	#[serde(default)]
	target_dir: Option<String>,
	/// Functional `sdk-firmware` features to enable.
	#[serde(default)]
	features: Vec<String>,
	/// Relative path from the new project to `sdk-firmware` (default
	/// `../sdk-firmware`).
	#[serde(default)]
	sdk_rel_path: Option<String>,
	/// Write files to disk (default `false` — preview only).
	#[serde(default)]
	write_files: Option<bool>,
	/// Overwrite existing files when `write_files` is true (default `false`).
	#[serde(default)]
	overwrite: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct CheckProjectLayoutParams {
	/// Consumer project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkScaffoldServer {
	/// Creates a new [`SdkScaffoldServer`] backed by `store`.
	pub fn new(store: SdkStore) -> Self {
		Self {
			store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Generate a ready-to-build sdk-firmware consumer project layout (Cargo.toml, .cargo/config.toml, build.rs, rust-toolchain.toml, partitions.csv, .vscode/mcp.json)."
	)]
	async fn sdk_scaffold_project(
		&self,
		Parameters(params): Parameters<ScaffoldProjectParams>,
	) -> CallToolResult {
		let snap = match self.store.snapshot() {
			Ok(s) => s,
			Err(e) => return tool_err(e.to_string()),
		};
		let info = match chip_target_info(&snap.manifest, &params.chip) {
			Ok(i) => i,
			Err(e) => return tool_err(e),
		};
		let sdk_rel = params
			.sdk_rel_path
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.unwrap_or("../sdk-firmware");

		let files = build_scaffold_files(
			params.project_name.trim(),
			info,
			snap.manifest.esp_hal_rev.as_deref().unwrap_or(""),
			&params.features,
			sdk_rel,
		);

		let write_files = params.write_files.unwrap_or(false);
		let overwrite = params.overwrite.unwrap_or(false);
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));

		if write_files {
			let Some(dir_str) = params
				.target_dir
				.as_deref()
				.map(str::trim)
				.filter(|s| !s.is_empty())
			else {
				return tool_err("target_dir is required when write_files=true");
			};
			let root = PathBuf::from(dir_str);
			let mut written = 0usize;
			let mut skipped = 0usize;
			for f in &files {
				let dest = root.join(f.rel_path);
				if dest.exists() && !overwrite {
					skipped += 1;
					continue;
				}
				if let Some(parent) = dest.parent()
					&& let Err(e) = fs::create_dir_all(parent)
				{
					return tool_err(format!("failed to create {}: {e}", parent.display()));
				}
				if let Err(e) = fs::write(&dest, &f.content) {
					return tool_err(format!("failed to write {}: {e}", dest.display()));
				}
				written += 1;
			}
			let _ = budget.push_line(&format!(
				"scaffolded {} ({written} written, {skipped} skipped existing)",
				root.display()
			));
		} else {
			let _ = budget.push_line(&format!(
				"preview: {} ({}, {}) — pass write_files=true + target_dir to create",
				params.project_name.trim(),
				info.chip_feature,
				info.triple
			));
		}

		for f in &files {
			if !budget.push_line(&format!("- {} ({} bytes)", f.rel_path, f.content.len())) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Audit a consuming firmware project for missing or misconfigured scaffolding files (Cargo.toml, .cargo/config.toml, build.rs, partitions.csv, .vscode/mcp.json)."
	)]
	async fn sdk_check_project_layout(
		&self,
		Parameters(params): Parameters<CheckProjectLayoutParams>,
	) -> CallToolResult {
		let root = match params.project_path.as_deref().map(str::trim) {
			Some(p) if !p.is_empty() => PathBuf::from(p),
			_ => match std::env::current_dir() {
				Ok(cwd) => cwd,
				Err(e) => return tool_err(format!("failed to read cwd: {e}")),
			},
		};
		let issues = audit_project_layout(&root);
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		if issues.is_empty() {
			let _ = budget.push_line(&format!("OK: {} layout is complete", root.display()));
			return ok_text(budget.finish(None));
		}
		let _ = budget.push_line(&format!(
			"{}: {} layout issue(s)",
			root.display(),
			issues.len()
		));
		for issue in &issues {
			if !budget.push_line(&format!("- {issue}")) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkScaffoldServer {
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
