//! MCP server for building and inspecting `sdk-firmware::media::assets`
//! `AIMG` binary asset packs.

use crate::aimg::{inspect_pack, pack_directory};
use rmcp::{
	ServerHandler,
	handler::server::{router::tool::ToolRouter, wrapper::Parameters},
	model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
	tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use sdk_mcp_core::{
	SdkStore,
	awbp::{WebCompression, WebSource, inspect_web_pack, pack_web_sources_with_compression},
	ok_text, resolve_sdk_root, resolve_sdk_root_from_project,
	response::{ResponseBudget, clamp_max_chars},
	tool_err,
};
use serde::Deserialize;
use std::{
	fs,
	path::{Path, PathBuf},
};

/// MCP server for `AIMG` asset pack management.
pub struct SdkAssetsServer {
	_store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct PackAssetsParams {
	/// Directory containing `.gif`, `.bmp`, `.raw`, or `.bin` asset files.
	input_dir: String,
	/// Optional output `.bin` path to write the `AIMG` pack (preview if
	/// omitted).
	#[serde(default)]
	output_bin: Option<String>,
	/// Optional target `assets` partition size in bytes (e.g. `10399744`) to
	/// check fit.
	#[serde(default)]
	partition_bytes: Option<u64>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct InspectAssetPackParams {
	/// Path to an existing `AIMG` binary pack file.
	bin_path: String,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct PackWebAssetsParams {
	/// Directory containing built web UI assets (e.g. `resources/web`).
	/// Optional when `include_swagger` is `true`.
	#[serde(default)]
	input_dir: Option<String>,
	/// Include the SDK's official `resources/swagger/dist` bundle (default
	/// `false`).
	#[serde(default)]
	include_swagger: Option<bool>,
	/// Mount prefix for Swagger UI assets when `include_swagger` is `true`
	/// (default `"/docs"`).
	#[serde(default)]
	swagger_prefix: Option<String>,
	/// Optional output `.bin` path for the `AWBP` pack (preview if omitted).
	#[serde(default)]
	output_bin: Option<String>,
	/// Optional compression mode: `"brotli"` (default), `"gzip"`, or `"none"`.
	#[serde(default)]
	compression: Option<String>,
	/// Legacy gzip flag (ignored when `compression` is set; defaults to Brotli
	/// when both are omitted).
	#[serde(default)]
	gzip: Option<bool>,
	/// Optional target `web` partition size in bytes to check fit.
	#[serde(default)]
	partition_bytes: Option<u64>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct InspectWebPackParams {
	/// Path to an existing `AWBP` binary web asset pack file.
	bin_path: String,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkAssetsServer {
	/// Creates a new [`SdkAssetsServer`].
	pub fn new(store: SdkStore) -> Self {
		Self {
			_store: store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Pack .gif/.bmp/.raw/.bin files into an AIMG binary pack for sdk-firmware::media::assets and emit asset_manifest! Rust constants."
	)]
	async fn sdk_pack_assets(
		&self,
		Parameters(params): Parameters<PackAssetsParams>,
	) -> CallToolResult {
		let input_dir = PathBuf::from(params.input_dir.trim());
		let (bytes, entries) = match pack_directory(&input_dir) {
			Ok(res) => res,
			Err(e) => return tool_err(e),
		};

		if let Some(limit) = params.partition_bytes
			&& (bytes.len() as u64) > limit
		{
			return tool_err(format!(
				"packed AIMG size ({} B) exceeds partition_bytes ({limit} B)",
				bytes.len()
			));
		}

		if let Some(out) = params
			.output_bin
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
		{
			let out_path = PathBuf::from(out);
			if let Some(parent) = out_path.parent()
				&& let Err(e) = fs::create_dir_all(parent)
			{
				return tool_err(format!("failed to create {}: {e}", parent.display()));
			}
			if let Err(e) = fs::write(&out_path, &bytes) {
				return tool_err(format!("failed to write {}: {e}", out_path.display()));
			}
		}

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"AIMG v1: {} entries, {} bytes total",
			entries.len(),
			bytes.len()
		));
		for e in &entries {
			if !budget.push_line(&format!(
				"- {} = {} ({}, offset 0x{:X}, {} B)",
				e.const_name,
				e.id,
				e.format.label(),
				e.offset,
				e.length
			)) {
				break;
			}
		}
		let manifest_items: Vec<String> = entries
			.iter()
			.map(|e| format!("{} = {}", e.const_name, e.id))
			.collect();
		let _ = budget.push_line(&format!(
			"asset_manifest! {{ pub mod assets {{ {} }} }}",
			manifest_items.join(", ")
		));
		ok_text(budget.finish(None))
	}

	#[tool(description = "Inspect and validate an existing AIMG binary asset pack file.")]
	async fn sdk_inspect_asset_pack(
		&self,
		Parameters(params): Parameters<InspectAssetPackParams>,
	) -> CallToolResult {
		let path = PathBuf::from(params.bin_path.trim());
		let bytes = match fs::read(&path) {
			Ok(b) => b,
			Err(e) => return tool_err(format!("failed to read {}: {e}", path.display())),
		};
		let entries = match inspect_pack(&bytes) {
			Ok(e) => e,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"{}: valid AIMG v1 ({} entries, {} bytes)",
			path.display(),
			entries.len(),
			bytes.len()
		));
		for e in &entries {
			if !budget.push_line(&format!(
				"- id={} | {} | offset=0x{:X} | len={} B | flags=0x{:02X}",
				e.id,
				e.format.label(),
				e.offset,
				e.length,
				e.flags
			)) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Pack one or more web UI directories (and optionally the SDK's official Swagger UI bundle) into an AWBP v1 (Brotli by default, or gzip/none) read-only web asset pack for sdk-firmware::net::http::web_assets."
	)]
	async fn sdk_pack_web_assets(
		&self,
		Parameters(params): Parameters<PackWebAssetsParams>,
	) -> CallToolResult {
		let compression = if let Some(ref name) = params.compression {
			match WebCompression::parse(name) {
				Ok(mode) => mode,
				Err(e) => return tool_err(e),
			}
		} else if let Some(gzip) = params.gzip {
			if gzip {
				WebCompression::Gzip
			} else {
				WebCompression::None
			}
		} else {
			WebCompression::Brotli
		};
		let include_swagger = params.include_swagger.unwrap_or(false);
		let swagger_prefix = params
			.swagger_prefix
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.unwrap_or("/docs");

		let input_path = params
			.input_dir
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
			.map(PathBuf::from);
		let swagger_path = if include_swagger {
			match resolve_sdk_root(None) {
				Ok(root) => Some(root.join("resources/swagger/dist")),
				Err(e) => return tool_err(format!("failed to resolve SDK root for swagger: {e}")),
			}
		} else {
			None
		};

		let mut sources = Vec::new();
		if let Some(ref dir) = input_path {
			sources.push(WebSource {
				mount_prefix: "/",
				dir,
			});
		}
		if let Some(ref dir) = swagger_path {
			sources.push(WebSource {
				mount_prefix: swagger_prefix,
				dir,
			});
		}
		if sources.is_empty() {
			return tool_err("provide input_dir or set include_swagger=true");
		}

		let (bytes, entries) = match pack_web_sources_with_compression(&sources, compression) {
			Ok(res) => res,
			Err(e) => return tool_err(e),
		};

		if let Some(limit) = params.partition_bytes
			&& (bytes.len() as u64) > limit
		{
			return tool_err(format!(
				"packed AWBP size ({} B) exceeds partition_bytes ({limit} B)",
				bytes.len()
			));
		}

		if let Some(out) = params
			.output_bin
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
		{
			let out_path = PathBuf::from(out);
			if let Some(parent) = out_path.parent()
				&& let Err(e) = fs::create_dir_all(parent)
			{
				return tool_err(format!("failed to create {}: {e}", parent.display()));
			}
			if let Err(e) = fs::write(&out_path, &bytes) {
				return tool_err(format!("failed to write {}: {e}", out_path.display()));
			}
		}

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"AWBP v1: {} route(s), {} bytes total (compression={})",
			entries.len(),
			bytes.len(),
			compression.label()
		));
		for e in &entries {
			if !budget.push_line(&format!(
				"- {} | {} | {} | offset=0x{:X} | len={} B | crc32=0x{:08X}",
				e.route,
				e.content_type.label(),
				e.encoding.label(),
				e.data_offset,
				e.data_len,
				e.crc32
			)) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(description = "Inspect and CRC-validate an existing AWBP v1 web asset pack file.")]
	async fn sdk_inspect_web_pack(
		&self,
		Parameters(params): Parameters<InspectWebPackParams>,
	) -> CallToolResult {
		let path = PathBuf::from(params.bin_path.trim());
		let bytes = match fs::read(&path) {
			Ok(b) => b,
			Err(e) => return tool_err(format!("failed to read {}: {e}", path.display())),
		};
		let entries = match inspect_web_pack(&bytes) {
			Ok(e) => e,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"{}: valid AWBP v1 ({} route(s), {} bytes)",
			path.display(),
			entries.len(),
			bytes.len()
		));
		for e in &entries {
			if !budget.push_line(&format!(
				"- {} | {} | {} | offset=0x{:X} | len={} B | crc32=0x{:08X}",
				e.route,
				e.content_type.label(),
				e.encoding.label(),
				e.data_offset,
				e.data_len,
				e.crc32
			)) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkAssetsServer {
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
