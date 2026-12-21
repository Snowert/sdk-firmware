//! MCP server for host-side fuzzing, property tests, and `StorageCodec`
//! harnesses.

use crate::fuzz::{codec_fuzz_template, run_host_tests, run_http_fuzz_corpus};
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

/// MCP server for `sdk-firmware` host testing and fuzzing.
pub struct SdkFuzzServer {
	_store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct RunHostTestsParams {
	/// Path to host-testable crate (e.g. `alarm/firmware/core` or
	/// `sdk-firmware/mcp`).
	#[serde(default)]
	project_path: Option<String>,
	/// Optional Cargo test filter string.
	#[serde(default)]
	filter: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct FuzzHttpCorpusParams {
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct FuzzCodecTemplateParams {
	/// Rust type name implementing `StorageCodec` (e.g. `AppSnapshot`).
	type_name: String,
	/// Maximum encoded byte length (default `256`).
	#[serde(default)]
	max_bytes: Option<usize>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkFuzzServer {
	/// Creates a new [`SdkFuzzServer`].
	pub fn new(store: SdkStore) -> Self {
		Self {
			_store: store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Run cargo +stable test on a host-testable crate (e.g. alarm/firmware/core) and return compact pass/fail counts."
	)]
	async fn sdk_run_host_tests(
		&self,
		Parameters(params): Parameters<RunHostTestsParams>,
	) -> CallToolResult {
		let root = match params.project_path.as_deref().map(str::trim) {
			Some(p) if !p.is_empty() => PathBuf::from(p),
			_ => match std::env::current_dir() {
				Ok(cwd) => cwd,
				Err(e) => return tool_err(format!("failed to read cwd: {e}")),
			},
		};
		let summary = match run_host_tests(&root, params.filter.as_deref()).await {
			Ok(s) => s,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"{}: {} passed, {} failed",
			root.display(),
			summary.passed,
			summary.failed
		));
		for f in &summary.failures {
			if !budget.push_line(f) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Run the built-in malformed HTTP/1.1 fuzz corpus against sdk-firmware::net::http parser invariants."
	)]
	async fn sdk_fuzz_http_corpus(
		&self,
		Parameters(params): Parameters<FuzzHttpCorpusParams>,
	) -> CallToolResult {
		let (total, rejected) = run_http_fuzz_corpus();
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"http_fuzz_corpus: {rejected}/{total} malformed inputs cleanly rejected"
		));
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Generate a host unit-test / bit-flip fuzz harness for a StorageCodec or RecordCodec type."
	)]
	async fn sdk_fuzz_codec_template(
		&self,
		Parameters(params): Parameters<FuzzCodecTemplateParams>,
	) -> CallToolResult {
		let code = codec_fuzz_template(params.type_name.trim(), params.max_bytes.unwrap_or(256));
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for line in code.lines() {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkFuzzServer {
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
