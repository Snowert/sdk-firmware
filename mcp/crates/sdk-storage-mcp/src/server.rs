//! MCP server for `sdk-firmware` partition tables and `KvStore`/`RecordTable`
//! capacity planning.

use crate::{
	capacity::estimate_storage_capacity,
	partitions::{
		GenerateOptions, compute_free_gaps, format_bytes, generate_partitions_csv,
		parse_partitions_csv, parse_size_or_offset, validate_partitions,
	},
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
	fs,
	path::{Path, PathBuf},
};

/// MCP server for `sdk-firmware` flash partitions and storage capacity.
pub struct SdkStorageServer {
	store: SdkStore,
	tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct InspectPartitionsParams {
	/// Project directory containing `resources/partitions/partitions.csv` (or
	/// `partitions.csv`).
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit path to a `partitions.csv` file (overrides `project_path`
	/// discovery).
	#[serde(default)]
	csv_path: Option<String>,
	/// Total flash size in MiB (e.g. `4`, `8`, `16`) to compute remaining free
	/// flash.
	#[serde(default)]
	flash_mb: Option<u64>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct ValidatePartitionsParams {
	/// Project directory containing `resources/partitions/partitions.csv` (or
	/// `partitions.csv`).
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit path to a `partitions.csv` file.
	#[serde(default)]
	csv_path: Option<String>,
	/// Total flash size in MiB (e.g. `4`, `8`, `16`).
	#[serde(default)]
	flash_mb: Option<u64>,
	/// Require a writable `wifi_cred` data partition (default `true`).
	#[serde(default)]
	require_wifi_cred: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct StorageCapacityParams {
	/// Partition size (e.g. `"0x2000"`, `"8K"`, `"8192"`). Optional if
	/// `partition_name` is given.
	#[serde(default)]
	partition_size: Option<String>,
	/// Partition label to look up in `partitions.csv` (e.g. `"state"`,
	/// `"wifi_cred"`).
	#[serde(default)]
	partition_name: Option<String>,
	/// Project directory for resolving `partitions.csv` when `partition_name`
	/// is used.
	#[serde(default)]
	project_path: Option<String>,
	/// Explicit `partitions.csv` path when `partition_name` is used.
	#[serde(default)]
	csv_path: Option<String>,
	/// Expected writes per day (optional, for compaction & flash wear-leveling
	/// estimate).
	#[serde(default)]
	writes_per_day: Option<f64>,
	/// Number of active keys (`KvStore`) or records (`RecordTable`) retained
	/// across compaction (default 0).
	#[serde(default)]
	active_entries: Option<u64>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct GeneratePartitionsParams {
	/// Total flash size in MiB (default `4`).
	#[serde(default)]
	flash_mb: Option<u64>,
	/// Optional app partition size (e.g. `"0x2f0000"`, `"6M"`).
	#[serde(default)]
	app_size: Option<String>,
	/// Custom data partitions as `name:size` (e.g. `["state:8K",
	/// "assets:remaining"]`).
	#[serde(default)]
	data_partitions: Vec<String>,
	/// Include a 4 KiB `wifi_cred` partition (default `true`).
	#[serde(default)]
	include_wifi_cred: Option<bool>,
	/// Generate only a partial data-partition block without
	/// `nvs`/`phy`/`factory` (default `false`).
	#[serde(default)]
	partial: Option<bool>,
	/// Starting offset when `partial` is true (default `"0x300000"`).
	#[serde(default)]
	start_offset: Option<String>,
	/// Use dual OTA slots (`otadata`, `ota_0`, `ota_1`) instead of `factory`
	/// (default `false`).
	#[serde(default)]
	ota: Option<bool>,
	/// Maximum output characters (default 1600, max 12000).
	#[serde(default)]
	max_chars: Option<usize>,
}

#[tool_router]
impl SdkStorageServer {
	/// Creates a new [`SdkStorageServer`] backed by `store`.
	pub fn new(store: SdkStore) -> Self {
		Self {
			store,
			tool_router: Self::tool_router(),
		}
	}

	fn load_csv_path(
		&self,
		project_path: Option<&str>,
		csv_path: Option<&str>,
	) -> Result<PathBuf, String> {
		if let Some(p) = csv_path.map(str::trim).filter(|s| !s.is_empty()) {
			return Ok(PathBuf::from(p));
		}
		let base = match project_path.map(str::trim).filter(|s| !s.is_empty()) {
			Some(p) => PathBuf::from(p),
			None => std::env::current_dir().map_err(|e| format!("failed to read cwd: {e}"))?,
		};
		let candidates = [
			base.join("resources/partitions/partitions.csv"),
			base.join("partitions.csv"),
			self.store
				.root()
				.join("resources/partitions/development.csv"),
		];
		for c in candidates {
			if c.is_file() {
				return Ok(c);
			}
		}
		Err(format!(
			"no partitions.csv found under {} or SDK development.csv",
			base.display()
		))
	}

	#[tool(
		description = "Inspect an ESP32 partitions.csv file: offsets, sizes, types, and unallocated flash gaps."
	)]
	async fn sdk_inspect_partitions(
		&self,
		Parameters(params): Parameters<InspectPartitionsParams>,
	) -> CallToolResult {
		let path =
			match self.load_csv_path(params.project_path.as_deref(), params.csv_path.as_deref()) {
				Ok(p) => p,
				Err(e) => return tool_err(e),
			};
		let text = match fs::read_to_string(&path) {
			Ok(t) => t,
			Err(e) => return tool_err(format!("failed to read {}: {e}", path.display())),
		};
		let entries = match parse_partitions_csv(&text) {
			Ok(e) => e,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"file: {} ({} partitions)",
			path.display(),
			entries.len()
		));
		for e in &entries {
			let end = e.offset.saturating_add(e.size);
			let flag_suffix = if e.flags.is_empty() {
				String::new()
			} else {
				format!(" | [{}]", e.flags)
			};
			let line = format!(
				"- {:<10} | {}/{:<7} | 0x{:06X}..0x{:06X} | {}{flag_suffix}",
				e.name,
				e.kind,
				e.subtype,
				e.offset,
				end,
				format_bytes(e.size)
			);
			if !budget.push_line(&line) {
				break;
			}
		}
		let flash_bytes = params.flash_mb.map(|m| m * 1024 * 1024);
		let gaps = compute_free_gaps(&entries, flash_bytes);
		for g in gaps {
			let line = format!(
				"free: 0x{:06X}..0x{:06X} ({})",
				g.offset,
				g.offset + g.size,
				format_bytes(g.size)
			);
			if !budget.push_line(&line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Validate an ESP32 partitions.csv against alignment (64 KiB app, 4 KiB data), overlap, flash bounds, and sdk-firmware wifi_cred rules."
	)]
	async fn sdk_validate_partitions(
		&self,
		Parameters(params): Parameters<ValidatePartitionsParams>,
	) -> CallToolResult {
		let path =
			match self.load_csv_path(params.project_path.as_deref(), params.csv_path.as_deref()) {
				Ok(p) => p,
				Err(e) => return tool_err(e),
			};
		let text = match fs::read_to_string(&path) {
			Ok(t) => t,
			Err(e) => return tool_err(format!("failed to read {}: {e}", path.display())),
		};
		let entries = match parse_partitions_csv(&text) {
			Ok(e) => e,
			Err(e) => return tool_err(e),
		};
		let findings = validate_partitions(
			&entries,
			params.flash_mb,
			params.require_wifi_cred.unwrap_or(true),
		);

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		if findings.is_empty() {
			let _ = budget.push_line(&format!("OK: {} is valid", path.display()));
			return ok_text(budget.finish(None));
		}

		let _ = budget.push_line(&format!(
			"{}: {} finding(s)",
			path.display(),
			findings.len()
		));
		let mut omitted = 0usize;
		for f in &findings {
			if !budget.push_line(&f.to_string()) {
				omitted += 1;
			}
		}
		let hint =
			(omitted > 0).then(|| format!("{omitted} more finding(s) omitted; increase max_chars"));
		ok_text(budget.finish(hint.as_deref()))
	}

	#[tool(
		description = "Calculate 256-byte KvStore/RecordTable slot capacity, append headroom, compaction frequency, and NOR flash endurance."
	)]
	async fn sdk_storage_capacity(
		&self,
		Parameters(params): Parameters<StorageCapacityParams>,
	) -> CallToolResult {
		let partition_bytes = if let Some(sz) = params.partition_size.as_deref() {
			match parse_size_or_offset(sz) {
				Ok(b) => b,
				Err(e) => return tool_err(e),
			}
		} else if let Some(name) = params.partition_name.as_deref() {
			let path = match self
				.load_csv_path(params.project_path.as_deref(), params.csv_path.as_deref())
			{
				Ok(p) => p,
				Err(e) => return tool_err(e),
			};
			let text = match fs::read_to_string(&path) {
				Ok(t) => t,
				Err(e) => return tool_err(format!("failed to read {}: {e}", path.display())),
			};
			let entries = match parse_partitions_csv(&text) {
				Ok(e) => e,
				Err(e) => return tool_err(e),
			};
			match entries.iter().find(|e| e.name == name.trim()) {
				Some(e) => e.size,
				None => {
					return tool_err(format!(
						"partition '{}' not found in {}",
						name,
						path.display()
					));
				}
			}
		} else {
			return tool_err("provide either partition_size or partition_name");
		};

		let report = match estimate_storage_capacity(
			partition_bytes,
			params.writes_per_day,
			params.active_entries.unwrap_or(0),
		) {
			Ok(r) => r,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		let _ = budget.push_line(&format!(
			"size: {} ({} x 4 KiB sectors)",
			format_bytes(report.partition_bytes),
			report.sectors
		));
		let _ = budget.push_line(&format!(
			"slots: {} total (256 B/entry) | append_headroom: {}",
			report.total_slots, report.append_headroom
		));
		if let Some(dpw) = report.days_per_wrap {
			let _ = budget.push_line(&format!("compaction_interval: ~{dpw:.2} days/wrap"));
		}
		if let Some(years) = report.endurance_years {
			let _ = budget.push_line(&format!(
				"estimated_endurance (100k cycles/sector): ~{years:.1} years"
			));
		}
		ok_text(budget.finish(None))
	}

	#[tool(
		description = "Generate a complete or partial ESP32 partitions.csv layout with automatic sector/app alignment and validation."
	)]
	async fn sdk_generate_partitions(
		&self,
		Parameters(params): Parameters<GeneratePartitionsParams>,
	) -> CallToolResult {
		let flash_mb = params.flash_mb.unwrap_or(4);
		let app_size = match params.app_size.as_deref() {
			Some(s) => match parse_size_or_offset(s) {
				Ok(v) => Some(v),
				Err(e) => return tool_err(e),
			},
			None => None,
		};
		let start_offset = match params.start_offset.as_deref() {
			Some(s) => match parse_size_or_offset(s) {
				Ok(v) => v,
				Err(e) => return tool_err(e),
			},
			None => 0x30_0000,
		};
		let mut data_specs = Vec::new();
		for raw in &params.data_partitions {
			let Some((name, sz)) = raw.split_once(':') else {
				return tool_err(format!(
					"invalid data_partitions entry '{raw}'; expected name:size or name:remaining"
				));
			};
			let size_opt = if sz.trim().eq_ignore_ascii_case("remaining") || sz.trim() == "*" {
				None
			} else {
				match parse_size_or_offset(sz) {
					Ok(v) => Some(v),
					Err(e) => return tool_err(e),
				}
			};
			data_specs.push((name.trim().to_owned(), size_opt));
		}

		let opts = GenerateOptions {
			flash_mb,
			app_size,
			data_specs,
			include_wifi_cred: params.include_wifi_cred.unwrap_or(true),
			partial: params.partial.unwrap_or(false),
			start_offset,
			ota: params.ota.unwrap_or(false),
		};
		let csv = match generate_partitions_csv(&opts) {
			Ok(c) => c,
			Err(e) => return tool_err(e),
		};

		let mut budget = ResponseBudget::new(clamp_max_chars(params.max_chars));
		for line in csv.lines() {
			if !budget.push_line(line) {
				break;
			}
		}
		ok_text(budget.finish(None))
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SdkStorageServer {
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
