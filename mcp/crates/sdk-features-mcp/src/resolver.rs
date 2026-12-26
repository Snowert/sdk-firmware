//! Feature resolution, transitive dependency graph, and chip compatibility
//! checks over [`SdkManifest`].

use sdk_mcp_core::manifest::SdkManifest;
use std::collections::BTreeSet;

/// Result of resolving requested goals for a target chip.
#[derive(Debug)]
pub struct ResolvedFeatures {
	/// Normalized `chip-*` feature name.
	pub chip: String,
	/// Minimal non-redundant functional features to enable.
	pub minimal_features: Vec<String>,
	/// Any goals that could not be mapped to an SDK feature.
	pub unknown_goals: Vec<String>,
	/// Compatibility warnings (e.g. Xtensa-only feature on RISC-V).
	pub warnings: Vec<String>,
}

/// Checks whether `feature` is compatible with `chip` (e.g. `chip-esp32c3`).
pub fn is_feature_compatible_with_chip(feature: &str, chip: &str) -> bool {
	let is_xtensa = matches!(chip, "chip-esp32" | "chip-esp32s2" | "chip-esp32s3");
	if feature == "metrics-cpu-xtensa" || feature == "psram-probe" {
		return is_xtensa;
	}
	true
}

/// Normalizes a chip identifier (`"esp32s3"` or `"chip-esp32s3"`) against the
/// manifest's supported chips.
pub fn normalize_chip(manifest: &SdkManifest, raw: &str) -> Option<String> {
	let trimmed = raw.trim().to_ascii_lowercase();
	let candidate = if trimmed.starts_with("chip-") {
		trimmed
	} else {
		format!("chip-{trimmed}")
	};
	manifest
		.chips
		.iter()
		.find(|c| **c == candidate)
		.map(|c| c.as_str().to_owned())
}

/// Resolves a list of goals or feature names into a minimal, non-redundant
/// feature list for `chip`.
pub fn resolve_features(manifest: &SdkManifest, chip: &str, goals: &[String]) -> ResolvedFeatures {
	let mut requested: BTreeSet<String> = BTreeSet::new();
	let mut unknown_goals = Vec::new();
	let mut warnings = Vec::new();

	for goal in goals {
		let g = goal.trim().to_ascii_lowercase();
		if g.is_empty() {
			continue;
		}
		if manifest.features.contains_key(&g) && !SdkManifest::is_chip_feature(&g) {
			requested.insert(g);
			continue;
		}
		let mapped = map_goal_to_features(&g);
		if mapped.is_empty() {
			unknown_goals.push(g);
		} else {
			for &feat in mapped {
				if manifest.features.contains_key(feat) {
					requested.insert(feat.to_owned());
				}
			}
		}
	}

	// Filter out chip-incompatible features and record clear warnings.
	let mut compatible = BTreeSet::new();
	for feat in requested {
		if is_feature_compatible_with_chip(&feat, chip) {
			compatible.insert(feat);
		} else {
			warnings.push(format!("{feat} is not supported on {chip}"));
		}
	}

	// Prune features already implied transitively by another selected feature.
	let minimal_features = prune_implied_features(manifest, &compatible);

	ResolvedFeatures {
		chip: chip.to_owned(),
		minimal_features,
		unknown_goals,
		warnings,
	}
}

/// Removes features that are already enabled transitively by another feature in
/// `selected`.
pub fn prune_implied_features(manifest: &SdkManifest, selected: &BTreeSet<String>) -> Vec<String> {
	let mut implied: BTreeSet<&str> = BTreeSet::new();
	for feat in selected {
		let mut deps = BTreeSet::new();
		manifest.collect_transitive_deps(feat, &mut deps);
		for dep in deps {
			if manifest.features.contains_key(dep) && dep != feat.as_str() {
				implied.insert(dep);
			}
		}
	}
	selected
		.iter()
		.filter(|f| !implied.contains(f.as_str()))
		.map(|f| f.as_str().to_owned())
		.collect()
}

fn map_goal_to_features(goal: &str) -> &'static [&'static str] {
	match goal {
		"uart" | "log" | "logging" => &["logging-esp-uart"],
		"debug" | "dev" | "development" => &["development"],
		"heap" | "metrics" => &["metrics-heap"],
		"cpu" | "cpu_xtensa" => &["metrics-cpu-xtensa"],
		"ws2812" | "neopixel" | "rgb" => &["led-ws2812"],
		"gamma" | "pwm" | "brightness" | "lighting" => &["lighting-gamma"],
		"oled" | "ssd1306" | "display" => &["display-ssd1306-mono"],
		"scroll" | "banner" => &["display-text-scroll"],
		"gif" => &["media-gif"],
		"assets" | "aimg" | "media" => &["media-assets"],
		"wifi" | "ap" | "wifi_ap" => &["wifi-ap", "net-dhcp"],
		"ap_sta" | "sta" | "station" => &["wifi-ap-sta"],
		"provisioning" | "wifi_onboarding" | "onboarding" => {
			&["wifi-provisioning-manager", "wifi-ap-dns", "net-dhcp"]
		}
		"dns" | "ap_dns" => &["wifi-ap-dns"],
		"dhcp" => &["net-dhcp"],
		"http" => &["net-http"],
		"http_server" | "web" | "webserver" => &["net-http-server"],
		"ntp" | "time" | "clock" => &["net-ntp"],
		"rtc" | "ds3231" => &["rtc-ds3231"],
		"i2c" | "i2c_shared" => &["i2c-shared"],
		"partitions" | "flash" => &["storage-partitions"],
		"kv" | "table" | "snapshot" | "storage" | "persistent_kv" => &["storage-records"],
		"psram" | "psram_allocator" => &["psram-allocator"],
		"psram_probe" => &["psram-probe"],
		"reset" | "reset_button" | "button" => &["system-reset-button"],
		"mp3" => &["audio-mp3"],
		"tone" | "beeps" => &["audio-tone"],
		"audio_mp3" | "i2s_mp3" => &["audio-i2s-mp3"],
		"audio_tone" | "i2s_tone" | "audio" => &["audio-i2s-tone"],
		_ => &[],
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use sdk_mcp_core::manifest::parse_manifest;

	#[test]
	fn prunes_redundant_and_incompatible_features() {
		let m = parse_manifest(
			r#"
[package]
name = "sdk-firmware"
version = "0.1.0"
edition = "2024"

[features]
chip-esp32s3 = []
chip-esp32c3 = []
metrics-cpu-xtensa = ["dep:esp-hal"]
wifi-ap = ["dep:esp-radio"]
wifi-ap-sta = ["wifi-ap"]
wifi-provisioning-manager = ["wifi-ap-sta"]
"#,
		)
		.unwrap();
		let res = resolve_features(
			&m,
			"chip-esp32c3",
			&[
				"wifi-ap".into(),
				"wifi-provisioning-manager".into(),
				"cpu".into(),
			],
		);
		assert_eq!(res.minimal_features, vec!["wifi-provisioning-manager"]);
		assert_eq!(res.warnings.len(), 1);
	}
}
