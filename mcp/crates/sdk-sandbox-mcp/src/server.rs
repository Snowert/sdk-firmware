//! MCP server for off-device host simulation of hardware-agnostic
//! `sdk-firmware` modules.

use crate::sim::{gamma_duty, parse_rgb, simulate_scroll, validate_http_request};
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

/// MCP server for `sdk-firmware` host sandbox simulation.
pub struct SdkSandboxServer {
	_store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct SandboxColorParams {
	/// Color string (`#ff8800`, `#f80`, `0xff8800`, or color name like
	/// `orange`).
	color: String,
	/// Optional gamma exponent (default `2.2`).
	#[serde(default)]
	gamma: Option<f64>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct SandboxScrollParams {
	/// Banner lines to scroll.
	items: Vec<String>,
	/// Display grid width in characters (default `16` for SSD1306).
	#[serde(default)]
	width: Option<usize>,
	/// Pause ticks per item (default `2`).
	#[serde(default)]
	pause_ticks: Option<usize>,
	/// Number of ticks to simulate (default `12`).
	#[serde(default)]
	steps: Option<usize>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct SandboxHttpParseParams {
	/// Raw HTTP/1.1 request text (supports `\r\n` escapes).
	raw_request: String,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkSandboxServer {
	/// Creates a new [`SdkSandboxServer`].
	pub fn new(store: SdkStore) -> Self {
		Self {
			_store: store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Simulate sdk-firmware::led::color parsing and gamma brightness mapping off-device."
	)]
	async fn sdk_sandbox_color(
		&self,
		Parameters(params): Parameters<SandboxColorParams>,
	) -> CallToolResult {
		let (r, g, b) = match parse_rgb(&params.color) {
			Ok(rgb) => rgb,
			Err(e) => return tool_err(e),
		};
		let gamma = params.gamma.unwrap_or(2.2);
		let rgb565 =
			((u16::from(r) & 0xF8) << 8) | ((u16::from(g) & 0xFC) << 3) | (u16::from(b) >> 3);
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"rgb: ({r}, {g}, {b}) | hex: #{r:02X}{g:02X}{b:02X} | rgb565: 0x{rgb565:04X}"
		));
		let _ = budget.push_line(&format!(
			"gamma({gamma:.1}) 12-bit duties: R={} G={} B={} (max 4095)",
			gamma_duty(u32::from(r) * 16, 4095, gamma),
			gamma_duty(u32::from(g) * 16, 4095, gamma),
			gamma_duty(u32::from(b) * 16, 4095, gamma)
		));
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Simulate sdk-firmware::display::text::scroll::Scroller frames on a character grid off-device."
	)]
	async fn sdk_sandbox_text_scroll(
		&self,
		Parameters(params): Parameters<SandboxScrollParams>,
	) -> CallToolResult {
		let width = params.width.unwrap_or(16).clamp(1, 80);
		let pause = params.pause_ticks.unwrap_or(2);
		let steps = params.steps.unwrap_or(12).clamp(1, 64);
		let frames = simulate_scroll(&params.items, width, pause, steps);
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for (i, frame) in frames.iter().enumerate() {
			if !budget.push_line(&format!("t={i:02}: |{frame}|")) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Validate a raw HTTP/1.1 request against sdk-firmware::net::http bounded parser rules off-device."
	)]
	async fn sdk_sandbox_http_parse(
		&self,
		Parameters(params): Parameters<SandboxHttpParseParams>,
	) -> CallToolResult {
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		match validate_http_request(&params.raw_request) {
			Ok((method, path, body_len)) => {
				let _ = budget.push_line(&format!(
					"OK: method={method} path={path} content_length={body_len}"
				));
			}
			Err(e) => {
				let _ = budget.push_line(&format!("REJECT: {e}"));
			}
		}
		ok_text(budget.finish(None))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkSandboxServer {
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
