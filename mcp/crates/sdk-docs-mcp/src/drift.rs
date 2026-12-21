//! Documentation / code drift detector for `sdk-firmware`.
//!
//! Compares `Cargo.toml`, `README.md`, `src/lib.rs`, and all `HOW_TO.md` files
//! to surface missing docs, stale feature entries, and broken relative links.

use sdk_mcp_core::{SdkSnapshot, manifest::parse_readme_table_features};
use std::path::Path;

/// One detected inconsistency between code and documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriftFinding {
	/// Stable short code (`FEAT_UNDOC`, `FEAT_GHOST`, `MOD_NO_HOWTO`,
	/// `LINK_BROKEN`, `CHIP_UNDOC`).
	pub code: &'static str,
	/// Source file or symbol concerned.
	pub target: String,
	/// Short factual detail (token-lean).
	pub detail: String,
}

/// Filters for [`check_drift`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriftScope {
	/// Run all checks.
	All,
	/// Feature and chip list consistency between `Cargo.toml` and `README.md`.
	Features,
	/// Presence of `HOW_TO.md` for every `pub mod` in `src/lib.rs`.
	Modules,
	/// Broken relative markdown links across docs.
	Links,
}

impl DriftScope {
	/// Parses an optional scope string (defaults to `All`).
	pub fn parse(raw: Option<&str>) -> Option<Self> {
		match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
			None | Some("") | Some("all") => Some(Self::All),
			Some("features") => Some(Self::Features),
			Some("modules") => Some(Self::Modules),
			Some("links") => Some(Self::Links),
			_ => None,
		}
	}
}

/// Runs drift checks over `snap` and returns findings in deterministic order.
pub fn check_drift(snap: &SdkSnapshot, scope: DriftScope) -> Vec<DriftFinding> {
	let mut findings = Vec::new();

	if matches!(scope, DriftScope::All | DriftScope::Features) {
		let readme_features = parse_readme_table_features(&snap.readme);
		for (feat, _) in snap.manifest.functional_features() {
			if !readme_features.contains(feat) {
				findings.push(DriftFinding {
					code: "FEAT_UNDOC",
					target: feat.to_string(),
					detail: "in Cargo.toml, missing from README Features table".to_string(),
				});
			}
		}
		for feat in &readme_features {
			if !snap.manifest.features.contains_key(feat) {
				findings.push(DriftFinding {
					code: "FEAT_GHOST",
					target: feat.to_owned(),
					detail: "in README Features table, missing from Cargo.toml".to_string(),
				});
			}
		}
		for chip in &snap.manifest.chips {
			if !snap.readme.contains(chip) {
				findings.push(DriftFinding {
					code: "CHIP_UNDOC",
					target: chip.to_owned(),
					detail: "in Cargo.toml, not mentioned in README".to_string(),
				});
			}
		}
	}

	if matches!(scope, DriftScope::All | DriftScope::Modules) {
		for module in &snap.lib_modules {
			let has_doc = snap.docs.iter().any(|d| d.top_module == *module);
			if !has_doc {
				findings.push(DriftFinding {
					code: "MOD_NO_HOWTO",
					target: format!("src/{module}"),
					detail: "declared in src/lib.rs, no HOW_TO.md found".to_string(),
				});
			}
		}
	}

	if matches!(scope, DriftScope::All | DriftScope::Links) {
		for doc in &snap.docs {
			let base_dir = snap
				.root
				.join(&doc.rel_path)
				.parent()
				.map(Path::to_path_buf)
				.unwrap_or_else(|| snap.root.to_path_buf());
			for link in extract_relative_md_links(&doc.raw) {
				let path_part = link.split('#').next().unwrap_or(&link);
				if path_part.is_empty() {
					continue;
				}
				let resolved = base_dir.join(path_part);
				if !resolved.exists() {
					findings.push(DriftFinding {
						code: "LINK_BROKEN",
						target: doc.rel_path.as_str().to_owned(),
						detail: format!("broken link -> {link}"),
					});
				}
			}
		}
	}

	findings
}

/// Extracts relative markdown link targets (`[label](target)`), skipping URLs,
/// anchors, and fenced code blocks.
fn extract_relative_md_links(markdown: &str) -> Vec<String> {
	let mut links = Vec::new();
	let mut in_code = false;

	for line in markdown.lines() {
		let trimmed = line.trim();
		if trimmed.starts_with("```") {
			in_code = !in_code;
			continue;
		}
		if in_code {
			continue;
		}
		let mut rest = line;
		while let Some(open) = rest.find("](") {
			let after = &rest[open + 2..];
			let Some(close) = after.find(')') else {
				break;
			};
			let target = after[..close].trim();
			if !target.is_empty()
				&& !target.starts_with("http://")
				&& !target.starts_with("https://")
				&& !target.starts_with("mailto:")
				&& !target.starts_with('#')
				&& !target.contains(' ')
			{
				links.push(target.to_string());
			}
			rest = &after[close + 1..];
		}
	}
	links
}

#[cfg(test)]
mod tests {
	use super::*;
	use sdk_mcp_core::{docs::parse_doc, manifest::parse_manifest};
	use std::path::PathBuf;

	#[test]
	fn detects_undoc_feature_and_missing_howto() {
		let manifest = parse_manifest(
			"[package]\nname = \"sdk-firmware\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nchip-esp32s3 = []\nfoo = []\n",
		)
		.unwrap();
		let readme = "## Features\n| F | D |\n|---|---|\n| `ghost` | old |\n";
		let snap = SdkSnapshot {
			root: PathBuf::from("."),
			manifest,
			readme: readme.into(),
			lib_modules: vec!["bar".into()],
			docs: vec![parse_doc(
				"readme".into(),
				"readme".into(),
				"README.md".into(),
				readme,
			)],
			error_enums: Vec::new(),
			revision: 1,
		};
		let findings = check_drift(&snap, DriftScope::All);
		assert!(
			findings
				.iter()
				.any(|f| f.code == "FEAT_UNDOC" && f.target == "foo")
		);
		assert!(
			findings
				.iter()
				.any(|f| f.code == "FEAT_GHOST" && f.target == "ghost")
		);
		assert!(
			findings
				.iter()
				.any(|f| f.code == "CHIP_UNDOC" && f.target == "chip-esp32s3")
		);
		assert!(
			findings
				.iter()
				.any(|f| f.code == "MOD_NO_HOWTO" && f.target == "src/bar")
		);
	}
}
