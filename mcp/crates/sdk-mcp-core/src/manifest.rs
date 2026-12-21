//! Lightweight `Cargo.toml` manifest parser tailored to `sdk-firmware`.
//!
//! Parses features, chip targets, dependency pins, and meta-features once per
//! snapshot so docs, features, scaffold, and upgrade MCP servers all share one
//! source of truth.

use crate::error::CoreError;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Parsed subset of `sdk-firmware/Cargo.toml`.
#[derive(Debug, Clone)]
pub struct SdkManifest {
	/// Package name (expected `sdk-firmware`).
	pub name: String,
	/// Package version string.
	pub version: String,
	/// Rust edition string.
	pub edition: String,
	/// Supported `chip-*` features (e.g. `chip-esp32s3`).
	pub chips: Vec<String>,
	/// Functional/meta features mapped to their direct feature-list entries.
	pub features: BTreeMap<String, Vec<String>>,
	/// Optional dependencies mapped to the features that enable them via
	/// `dep:`.
	pub optional_deps: BTreeSet<String>,
	/// Pinned `esp-hal` git revision if present.
	pub esp_hal_rev: Option<String>,
}

impl SdkManifest {
	/// Returns `true` if `feature` is a chip selector (`chip-*`).
	pub fn is_chip_feature(feature: &str) -> bool {
		feature.starts_with("chip-")
	}

	/// Returns all non-chip, non-default features.
	pub fn functional_features(&self) -> impl Iterator<Item = (&str, &Vec<String>)> {
		self.features
			.iter()
			.filter(|(name, _)| !Self::is_chip_feature(name) && name.as_str() != "default")
			.map(|(name, deps)| (name.as_str(), deps))
	}

	/// Infers hardware scope tags for a feature from its direct/transitive
	/// deps.
	pub fn hardware_scope(&self, feature: &str) -> Vec<&'static str> {
		let mut visited = BTreeSet::new();
		self.collect_transitive_deps(feature, &mut visited);

		let mut tags = Vec::new();
		if feature.contains("xtensa") {
			tags.push("xtensa-only");
		} else if feature == "psram-probe" {
			tags.push("esp32/s2/s3");
		}
		if visited.contains("esp-hal")
			|| visited.contains("esp-radio")
			|| visited.contains("esp-alloc")
			|| visited.contains("esp-println")
			|| visited.contains("esp-bootloader-esp-idf")
		{
			if tags.is_empty() {
				tags.push("esp-hw");
			}
		} else if visited.contains("embassy-net") {
			tags.push("embassy-net");
		} else if tags.is_empty() {
			tags.push("pure-host");
		}
		tags
	}

	/// Collects direct `dep:` references and transitive feature names.
	pub fn collect_transitive_deps<'a>(&'a self, feature: &'a str, out: &mut BTreeSet<&'a str>) {
		let Some(items) = self.features.get(feature) else {
			return;
		};
		for item in items {
			if let Some(dep) = item.strip_prefix("dep:") {
				out.insert(dep);
			} else if let Some((dep, _)) = item.split_once('/') {
				out.insert(dep);
			} else if out.insert(item.as_str()) {
				self.collect_transitive_deps(item, out);
			}
		}
	}

	/// Lists features belonging to a given top-level module prefix
	/// heuristically (e.g. `wifi` -> `wifi-ap`, `wifi-ap-dns`,
	/// `wifi-provisioning`, ...).
	pub fn features_for_module(&self, module: &str) -> Vec<String> {
		let (prefixes, exact): (&[&str], &[&str]) = match module {
			"audio" => (&["audio-"], &[]),
			"display" => (&["display-"], &[]),
			"led" => (&["led-", "lighting-"], &[]),
			"logging" => (&["logging-"], &["debug-logs", "trace-logs"]),
			"media" => (&["media-"], &[]),
			"metrics" => (&["metrics-"], &[]),
			"net" => (&["net-"], &[]),
			"psram" => (&["psram-"], &[]),
			"storage" => (&["storage-"], &["wifi-provisioning"]),
			"system" => (&["system-"], &[]),
			"wifi" => (&["wifi-"], &[]),
			_ => return Vec::new(),
		};
		self.functional_features()
			.filter(|(name, _)| {
				(prefixes.iter().any(|p| name.starts_with(p)) || exact.contains(name))
					&& !matches!(*name, "development" | "all" | "vscode")
			})
			.map(|(name, _)| name.to_string())
			.collect()
	}
}

#[derive(Deserialize)]
struct RawManifest {
	package: RawPackage,
	#[serde(default)]
	features: BTreeMap<String, Vec<String>>,
	#[serde(default)]
	dependencies: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize)]
struct RawPackage {
	name: String,
	version: String,
	edition: String,
}

/// Parses `Cargo.toml` text into [`SdkManifest`].
pub fn parse_manifest(text: &str) -> Result<SdkManifest, CoreError> {
	let raw: RawManifest =
		toml::from_str(text).map_err(|e| CoreError::InvalidManifest(e.to_string()))?;

	let mut chips = Vec::new();
	let mut features = BTreeMap::new();
	for (k, v) in raw.features {
		if SdkManifest::is_chip_feature(&k) {
			chips.push(k.as_str().to_owned());
		}
		features.insert(k, v);
	}
	chips.sort();

	let optional_deps = raw
		.dependencies
		.iter()
		.filter(|(_, val)| {
			val.as_table()
				.and_then(|t| t.get("optional"))
				.and_then(toml::Value::as_bool)
				.unwrap_or(false)
		})
		.map(|(name, _)| name.as_str().to_owned())
		.collect();

	let esp_hal_rev = raw
		.dependencies
		.get("esp-hal")
		.and_then(toml::Value::as_table)
		.and_then(|t| t.get("rev"))
		.and_then(toml::Value::as_str)
		.map(ToOwned::to_owned);

	Ok(SdkManifest {
		name: raw.package.name,
		version: raw.package.version,
		edition: raw.package.edition,
		chips,
		features,
		optional_deps,
		esp_hal_rev,
	})
}

/// Extracts feature names listed in the first column of the `README.md`
/// `## Features` markdown table.
pub fn parse_readme_table_features(readme: &str) -> BTreeSet<String> {
	let mut in_features = false;
	let mut out = BTreeSet::new();

	for raw_line in readme.lines() {
		let line = raw_line.trim();
		if let Some(heading) = line.strip_prefix("## ") {
			in_features = heading.trim().eq_ignore_ascii_case("Features");
			continue;
		}
		if !in_features || !line.starts_with('|') {
			continue;
		}
		let Some(first_col) = line.split('|').nth(1) else {
			continue;
		};
		for name in extract_backtick_tokens(first_col) {
			if !name.is_empty() && !name.contains('*') && !name.contains(' ') {
				out.insert(name);
			}
		}
	}
	out
}

fn extract_backtick_tokens(cell: &str) -> Vec<String> {
	let mut tokens = Vec::new();
	let mut rest = cell;
	while let Some(start) = rest.find('`') {
		let after_start = &rest[start + 1..];
		let Some(end) = after_start.find('`') else {
			break;
		};
		tokens.push(after_start[..end].trim().to_string());
		rest = &after_start[end + 1..];
	}
	tokens
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_chips_features_and_readme_table() {
		let cargo = r#"
[package]
name = "sdk-firmware"
version = "0.1.0"
edition = "2024"

[dependencies]
esp-hal = { git = "https://example.com/esp-hal", rev = "abc123", optional = true }
heapless = { version = "0.9", optional = true }

[features]
default = []
chip-esp32s3 = ["esp-hal/esp32s3"]
metrics-cpu-xtensa = ["dep:esp-hal"]
display-text-scroll = []
"#;
		let m = parse_manifest(cargo).unwrap();
		assert_eq!(m.chips, vec!["chip-esp32s3"]);
		assert_eq!(m.esp_hal_rev.as_deref(), Some("abc123"));
		assert_eq!(m.hardware_scope("metrics-cpu-xtensa"), vec!["xtensa-only"]);
		assert_eq!(m.hardware_scope("display-text-scroll"), vec!["pure-host"]);

		let readme = "## Features\n| Feature | Adds |\n|---|---|\n| `metrics-cpu-xtensa` | CPU |\n| `debug-logs`/`trace-logs` | logs |\n## Usage\n| `ignored` | x |\n";
		let table = parse_readme_table_features(readme);
		assert!(table.contains("metrics-cpu-xtensa"));
		assert!(table.contains("debug-logs"));
		assert!(table.contains("trace-logs"));
		assert!(!table.contains("ignored"));
	}
}
