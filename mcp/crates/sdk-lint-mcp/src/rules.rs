//! Dynamic TOML-driven rule loader with mtime-based hot reload.

use sdk_mcp_core::CoreError;
use serde::Deserialize;
use std::{
	fs,
	path::{Path, PathBuf},
	sync::{Arc, RwLock},
	time::SystemTime,
};

/// Built-in default ruleset used when no `rules.toml` is found on disk.
pub const DEFAULT_RULES_TOML: &str = include_str!("../rules.toml");

/// Diagnostic severity level for a dynamic rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
	/// Informational note.
	Info,
	/// Warning (non-fatal).
	Warning,
	/// Error (rule violation).
	Error,
}

impl Severity {
	/// Short tag printed in compact diagnostics.
	pub const fn as_tag(self) -> &'static str {
		match self {
			Self::Info => "info",
			Self::Warning => "warn",
			Self::Error => "error",
		}
	}
}

/// AST/text matcher kind supported by dynamic rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
	/// Matches `receiver.method(...)` calls via `syn`.
	MethodCall,
	/// Matches `use ...` or path expressions (`a::b::c`) via `syn`.
	PathUse,
	/// Matches `macro!(...)` invocations via `syn`.
	MacroCall,
	/// Matches `unsafe { ... }` blocks and `unsafe fn` items via `syn`.
	UnsafeBlock,
	/// Matches plain non-comment, non-test lines containing any literal
	/// substring.
	TextMatch,
	/// Forbids `fn` or `impl` items inside `mod.rs` and `lib.rs` files.
	ModNoLogic,
	/// Matches generic type arguments (e.g. `TypedPool<AtomicU32>`) via `syn`.
	GenericTypeArg,
	/// Forbids `use ...;` statements inside function/method bodies.
	UseInFn,
}

/// Restricts a rule to the SDK repo, consumer projects, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetScope {
	/// Applies everywhere.
	#[default]
	All,
	/// Applies only when linting `sdk-firmware`.
	Sdk,
	/// Applies only when linting a consuming firmware project.
	Consumer,
}

/// One declarative lint rule loaded from `rules.toml`.
#[derive(Debug, Clone, Deserialize)]
pub struct LintRule {
	/// Unique rule identifier (used for filtering and `// lint:allow(<id>)`).
	pub id: String,
	/// Rule severity.
	pub severity: Severity,
	/// Matcher kind.
	pub kind: RuleKind,
	/// Concise diagnostic message.
	pub message: String,
	/// Whether this rule applies to SDK, consumer, or all projects.
	#[serde(default)]
	pub target_scope: TargetScope,
	/// Skip `#[cfg(test)]` items and `tests.rs` files (default `true`).
	#[serde(default = "default_true")]
	pub skip_tests: bool,
	/// Optional relative path prefixes/substrings to include.
	#[serde(default)]
	pub include_paths: Vec<String>,
	/// Optional relative path prefixes/substrings to exclude.
	#[serde(default)]
	pub exclude_paths: Vec<String>,
	/// Method name for `method_call` rules.
	#[serde(default)]
	pub method: Option<String>,
	/// Case-insensitive receiver substrings allowed by `method_call` (e.g.
	/// `["arc"]`).
	#[serde(default)]
	pub allow_receivers: Vec<String>,
	/// Path prefixes/substrings for `path_use` rules.
	#[serde(default)]
	pub paths: Vec<String>,
	/// Macro names (without `!`) for `macro_call` rules.
	#[serde(default)]
	pub macros: Vec<String>,
	/// Optional argument substrings for `macro_call` (if empty, every call
	/// matches).
	#[serde(default)]
	pub arg_contains: Vec<String>,
	/// Required comment marker for `unsafe_block` (default `// SAFETY:`).
	#[serde(default)]
	pub require_comment: Option<String>,
	/// Substrings for `text_match` rules.
	#[serde(default)]
	pub patterns: Vec<String>,
	/// Case-insensitive exclusion substrings for `text_match` or `path_use`.
	#[serde(default)]
	pub allow_patterns: Vec<String>,
	/// Type names (e.g. `["TypedPool"]`) for `generic_type_arg` rules.
	#[serde(default)]
	pub types: Vec<String>,
	/// Forbidden substrings inside generic type arguments for
	/// `generic_type_arg`.
	#[serde(default)]
	pub forbid_arg_contains: Vec<String>,
}

const fn default_true() -> bool {
	true
}

#[derive(Deserialize)]
struct RulesFile {
	#[serde(default)]
	rules: Vec<LintRule>,
}

/// Loaded ruleset paired with its origin label.
#[derive(Debug, Clone)]
pub struct Ruleset {
	/// Path to the loaded file, or `"embedded:default"`.
	pub source: String,
	/// Parsed rules in declaration order.
	pub rules: Vec<LintRule>,
}

/// Caches the active [`Ruleset`] and reloads automatically on file edit.
pub struct RuleStore {
	explicit_path: Option<PathBuf>,
	sdk_root: PathBuf,
	cache: RwLock<Option<(Option<Stamp>, Arc<Ruleset>)>>,
}

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
	path: PathBuf,
	len: u64,
	modified: Option<SystemTime>,
}

impl RuleStore {
	/// Creates a store checking `explicit_path`, `<project>/.sdk-lint.toml`,
	/// `<sdk_root>/mcp/crates/sdk-lint-mcp/rules.toml`, or embedded defaults.
	pub fn new(explicit_path: Option<PathBuf>, sdk_root: PathBuf) -> Self {
		Self {
			explicit_path,
			sdk_root,
			cache: RwLock::new(None),
		}
	}

	/// Resolves and loads rules for `project_root`, reloading only on file
	/// change.
	pub fn load_for(
		&self,
		project_root: &Path,
		override_path: Option<&Path>,
	) -> Result<Arc<Ruleset>, CoreError> {
		let candidate = self.resolve_candidate(project_root, override_path);
		let current_stamp = candidate.as_deref().and_then(read_stamp);

		if let Ok(guard) = self.cache.read()
			&& let Some((ref cached_stamp, ref ruleset)) = *guard
			&& *cached_stamp == current_stamp
		{
			return Ok(Arc::clone(ruleset));
		}

		let mut guard = self
			.cache
			.write()
			.unwrap_or_else(|poison| poison.into_inner());
		if let Some((ref cached_stamp, ref ruleset)) = *guard
			&& *cached_stamp == current_stamp
		{
			return Ok(Arc::clone(ruleset));
		}

		let ruleset = Arc::new(match candidate {
			Some(ref path) => {
				let raw = fs::read_to_string(path)
					.map_err(|e| CoreError::io(path.display().to_string(), e))?;
				let clean = path
					.display()
					.to_string()
					.trim_start_matches(r"\\?\")
					.to_string();
				parse_rules_toml(&raw, clean)?
			}
			None => parse_rules_toml(DEFAULT_RULES_TOML, "embedded:default".to_string())?,
		});
		*guard = Some((current_stamp, Arc::clone(&ruleset)));
		Ok(ruleset)
	}

	fn resolve_candidate(
		&self,
		project_root: &Path,
		override_path: Option<&Path>,
	) -> Option<PathBuf> {
		if let Some(p) = override_path {
			return Some(p.to_path_buf());
		}
		if let Some(ref p) = self.explicit_path {
			return Some(p.clone());
		}
		let project_local = project_root.join(".sdk-lint.toml");
		if project_local.is_file() {
			return Some(project_local);
		}
		let sdk_rules = self
			.sdk_root
			.join("mcp")
			.join("crates")
			.join("sdk-lint-mcp")
			.join("rules.toml");
		if sdk_rules.is_file() {
			return Some(sdk_rules);
		}
		None
	}
}

/// Parses and validates a `rules.toml` string.
pub fn parse_rules_toml(raw: &str, source: String) -> Result<Ruleset, CoreError> {
	let parsed: RulesFile =
		toml::from_str(raw).map_err(|e| CoreError::InvalidManifest(format!("rules.toml: {e}")))?;
	for rule in &parsed.rules {
		if rule.id.trim().is_empty() {
			return Err(CoreError::InvalidManifest(
				"rules.toml: rule id must not be empty".to_string(),
			));
		}
	}
	Ok(Ruleset {
		source,
		rules: parsed.rules,
	})
}

fn read_stamp(path: &Path) -> Option<Stamp> {
	let meta = fs::metadata(path).ok()?;
	Some(Stamp {
		path: path.to_path_buf(),
		len: meta.len(),
		modified: meta.modified().ok(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_default_rules_toml() {
		let rs = parse_rules_toml(DEFAULT_RULES_TOML, "test".into()).unwrap();
		assert!(rs.rules.iter().any(|r| r.id == "no-clone"));
		assert!(rs.rules.iter().any(|r| r.id == "unsafe-needs-safety"));
	}
}
