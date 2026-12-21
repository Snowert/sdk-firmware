//! MCP server for declarative ESP32 GPIO mapping (`pins.json`) and KiCad PCB
//! pin extraction.

use crate::{
	mapping::{
		PinUpdate, PinValue, PinsFile, apply_pin_updates, load_pins_file, parse_mapping_list,
		resolve_pins_path, validate_pins,
	},
	pcb::parse_kicad_pcb,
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

/// MCP server for declarative GPIO mapping and KiCad PCB pin extraction.
pub struct SdkPinsServer {
	_store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct ParsePcbPinsParams {
	/// Path to a KiCad `.kicad_pcb` file.
	pcb_path: String,
	/// Optional footprint substring filter (defaults to `"ESP32"`).
	#[serde(default)]
	footprint_filter: Option<String>,
	/// Include power/NC pads as well as connected GPIOs (default `false`).
	#[serde(default)]
	include_power: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct GetPinMappingParams {
	/// Firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit `pins.json` path (overrides `resources/pins.json` discovery).
	#[serde(default)]
	pins_path: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct PinUpdateInput {
	/// Logical role name in `pins.json` (snake_case).
	role: String,
	/// Target ESP32 GPIO number.
	gpio: u8,
	/// Optional shared function tag (allows sharing a GPIO across roles with
	/// the same function).
	#[serde(default)]
	function: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct SetPinMappingParams {
	/// Structured list of role -> GPIO assignments.
	#[serde(default)]
	updates: Vec<PinUpdateInput>,
	/// Conversational list of assignments (e.g. `["touch=1",
	/// "oled_sda=8:i2c_sda"]`).
	#[serde(default)]
	mappings: Vec<String>,
	/// Comma- or newline-separated assignments (e.g. `"touch=1, enc_clk=4"`).
	#[serde(default)]
	mapping_text: Option<String>,
	/// Replace existing `pins.json` instead of merging (default `false`).
	#[serde(default)]
	replace: Option<bool>,
	/// Firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit `pins.json` path.
	#[serde(default)]
	pins_path: Option<String>,
	/// Target chip (e.g. `esp32s3`). Stored in `pins.json` if provided.
	#[serde(default)]
	chip: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct ValidatePinMappingParams {
	/// Firmware project root (defaults to current working directory).
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit `pins.json` path.
	#[serde(default)]
	pins_path: Option<String>,
	/// Optional conversational list to validate directly without reading
	/// `pins.json`.
	#[serde(default)]
	mappings: Vec<String>,
	/// Optional comma/newline-separated mapping string to validate directly.
	#[serde(default)]
	mapping_text: Option<String>,
	/// Optional `.kicad_pcb` path to cross-check declared GPIOs against active
	/// PCB nets.
	#[serde(default)]
	pcb_path: Option<String>,
	/// Override chip for validation (defaults to `pins.json` `chip` or
	/// `esp32s3`).
	#[serde(default)]
	chip: Option<String>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkPinsServer {
	/// Creates a new [`SdkPinsServer`].
	pub fn new(store: SdkStore) -> Self {
		Self {
			_store: store,
			tool_router: Self::tool_router(),
		}
	}

	#[tool(
		description = "Parse a KiCad .kicad_pcb file to extract ESP32 pad -> GPIO -> net connections."
	)]
	async fn sdk_parse_pcb_pins(
		&self,
		Parameters(params): Parameters<ParsePcbPinsParams>,
	) -> CallToolResult {
		let pcb_path = PathBuf::from(params.pcb_path.trim());
		let conns = match parse_kicad_pcb(
			&pcb_path,
			params.footprint_filter.as_deref(),
			params.include_power.unwrap_or(false),
		) {
			Ok(c) => c,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"{}: {} ESP32 pin connection(s)",
			pcb_path.display(),
			conns.len()
		));
		let mut omitted = 0usize;
		for c in &conns {
			let gpio_str = match c.gpio {
				Some(g) => format!("GPIO{g:<2}"),
				None => "PWR/NC".to_owned(),
			};
			let line = format!("- pad {:<2} | {gpio_str} | net={}", c.pad, c.net);
			if !budget.push_line(&line) {
				omitted += 1;
			}
		}
		let hint =
			(omitted > 0).then(|| format!("{omitted} more pin(s) omitted; increase max_chars"));
		ok_text(budget.finish(hint.as_deref()))
	}

	#[tool(
		description = "Read a firmware project's declarative pins.json mapping (roles, GPIOs, and shared functions)."
	)]
	async fn sdk_get_pin_mapping(
		&self,
		Parameters(params): Parameters<GetPinMappingParams>,
	) -> CallToolResult {
		let root = resolve_project_root(params.project_path.as_deref());
		let path = resolve_pins_path(&root, params.pins_path.as_deref());
		let file = match load_pins_file(&path) {
			Ok(f) => f,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"{} (chip={}, {} role(s))",
			path.display(),
			file.chip.as_deref().unwrap_or("unspecified"),
			file.pins.len()
		));
		for (role, val) in &file.pins {
			let line = match val.function() {
				Some(f) => format!("- {role} -> GPIO{} (function: {f})", val.gpio()),
				None => format!("- {role} -> GPIO{}", val.gpio()),
			};
			if !budget.push_line(&line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Update or create a firmware project's pins.json mapping from structured updates or a conversational list (e.g. 'touch=1, oled_sda=8:i2c_sda')."
	)]
	async fn sdk_set_pin_mapping(
		&self,
		Parameters(params): Parameters<SetPinMappingParams>,
	) -> CallToolResult {
		let root = resolve_project_root(params.project_path.as_deref());
		let path = resolve_pins_path(&root, params.pins_path.as_deref());
		let mut updates: Vec<PinUpdate> = params
			.updates
			.iter()
			.map(|u| PinUpdate {
				role: u.role.as_str().to_owned(),
				gpio: u.gpio,
				function: u.function.as_deref().map(str::to_owned),
			})
			.collect();
		match parse_mapping_list(&params.mappings, params.mapping_text.as_deref()) {
			Ok(extra) => updates.extend(extra),
			Err(e) => return tool_err(e),
		}
		if updates.is_empty() {
			return tool_err("provide at least one entry in updates, mappings, or mapping_text");
		}

		let warnings = match apply_pin_updates(
			&path,
			params.chip.as_deref(),
			&updates,
			params.replace.unwrap_or(false),
		) {
			Ok(w) => w,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"updated {} ({} role(s) applied)",
			path.display(),
			updates.len()
		));
		for w in &warnings {
			if !budget.push_line(w) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Validate pins.json (or a direct conversational mapping list) against chip GPIO limits, reserved/strapping pins, conflicts, and an optional KiCad .kicad_pcb netlist."
	)]
	async fn sdk_validate_pin_mapping(
		&self,
		Parameters(params): Parameters<ValidatePinMappingParams>,
	) -> CallToolResult {
		let has_direct = !params.mappings.is_empty()
			|| params
				.mapping_text
				.as_deref()
				.is_some_and(|s| !s.trim().is_empty());

		let (label, file) = if has_direct {
			let direct = match parse_mapping_list(&params.mappings, params.mapping_text.as_deref())
			{
				Ok(u) => u,
				Err(e) => return tool_err(e),
			};
			let mut f = PinsFile {
				chip: params.chip.as_deref().map(str::to_owned),
				pins: Default::default(),
			};
			for u in direct {
				let val = match u.function {
					Some(func) => PinValue::Detailed {
						gpio: u.gpio,
						function: Some(func),
					},
					None => PinValue::Number(u.gpio),
				};
				f.pins.insert(u.role, val);
			}
			("direct mapping".to_owned(), f)
		} else {
			let root = resolve_project_root(params.project_path.as_deref());
			let path = resolve_pins_path(&root, params.pins_path.as_deref());
			let f = match load_pins_file(&path) {
				Ok(f) => f,
				Err(e) => return tool_err(e),
			};
			(path.display().to_string(), f)
		};

		let chip = params
			.chip
			.as_deref()
			.or(file.chip.as_deref())
			.unwrap_or("esp32s3");

		let pcb_conns = match params
			.pcb_path
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
		{
			Some(p) => match parse_kicad_pcb(Path::new(p), None, false) {
				Ok(c) => Some(c),
				Err(e) => return tool_err(e),
			},
			None => None,
		};

		let findings = validate_pins(&file, chip, pcb_conns.as_deref());
		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		if findings.is_empty() {
			let _ = budget.push_line(&format!("OK: {label} is valid for {chip}"));
			return ok_text(budget.finish(None));
		}
		let _ = budget.push_line(&format!("{label}: {} finding(s)", findings.len()));
		for f in &findings {
			if !budget.push_line(f) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}
}

fn resolve_project_root(raw: Option<&str>) -> PathBuf {
	match raw.map(str::trim).filter(|s| !s.is_empty()) {
		Some(p) => PathBuf::from(p),
		None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkPinsServer {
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
