//! Validation of a consuming firmware project's `Cargo.toml` against
//! `sdk-firmware`.

use crate::resolver::{is_feature_compatible_with_chip, prune_implied_features};
use sdk_mcp_core::{CoreError, manifest::SdkManifest};
use std::{collections::BTreeSet, fs, path::Path};

/// Validation issue found in a consuming project's `Cargo.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationFinding {
	/// Short severity (`error`, `warn`).
	pub level: &'static str,
	/// Stable short code.
	pub code: &'static str,
	/// Actionable explanation.
	pub detail: String,
}

/// Validates `<project_root>/Cargo.toml` against `sdk`.
pub fn validate_consumer(
	project_root: &Path,
	sdk_raw_cargo: &str,
	sdk: &SdkManifest,
) -> Result<Vec<ValidationFinding>, CoreError> {
	let cargo_path = project_root.join("Cargo.toml");
	let text = fs::read_to_string(&cargo_path)
		.map_err(|e| CoreError::io(cargo_path.display().to_string(), e))?;
	let doc: toml::Value =
		toml::from_str(&text).map_err(|e| CoreError::InvalidManifest(e.to_string()))?;

	let mut findings = Vec::new();
	let sdk_dep = doc
		.get("dependencies")
		.and_then(|d| d.get("sdk-firmware"))
		.or_else(|| {
			doc.get("workspace")
				.and_then(|w| w.get("dependencies"))
				.and_then(|d| d.get("sdk-firmware"))
		});

	let Some(sdk_dep) = sdk_dep else {
		findings.push(ValidationFinding {
			level: "error",
			code: "NO_SDK_DEP",
			detail: "no 'sdk-firmware' dependency found in Cargo.toml".to_owned(),
		});
		return Ok(findings);
	};

	if sdk_dep
		.get("default-features")
		.and_then(toml::Value::as_bool)
		!= Some(false)
	{
		findings.push(ValidationFinding {
			level: "warn",
			code: "DEFAULT_FEATURES",
			detail: "set default-features = false on sdk-firmware".to_owned(),
		});
	}

	let enabled: Vec<String> = sdk_dep
		.get("features")
		.and_then(toml::Value::as_array)
		.map(|arr| {
			arr.iter()
				.filter_map(toml::Value::as_str)
				.map(str::to_owned)
				.collect()
		})
		.unwrap_or_default();

	let chips: Vec<&str> = enabled
		.iter()
		.filter(|f| SdkManifest::is_chip_feature(f))
		.map(String::as_str)
		.collect();

	if chips.is_empty() {
		findings.push(ValidationFinding {
			level: "error",
			code: "NO_CHIP",
			detail: "select exactly one chip-* feature on sdk-firmware".to_owned(),
		});
	} else if chips.len() > 1 {
		findings.push(ValidationFinding {
			level: "error",
			code: "MULTI_CHIP",
			detail: format!("multiple chip-* features selected: {}", chips.join(", ")),
		});
	}

	for feat in &enabled {
		if !sdk.features.contains_key(feat) {
			findings.push(ValidationFinding {
				level: "error",
				code: "UNKNOWN_FEATURE",
				detail: format!("unknown sdk-firmware feature '{feat}'"),
			});
		}
	}

	if chips.len() == 1 {
		let chip = chips[0];
		for feat in &enabled {
			if !SdkManifest::is_chip_feature(feat) && !is_feature_compatible_with_chip(feat, chip) {
				findings.push(ValidationFinding {
					level: "error",
					code: "CHIP_MISMATCH",
					detail: format!("feature '{feat}' is incompatible with '{chip}'"),
				});
			}
		}
	}

	let selected_func: BTreeSet<String> = enabled
		.iter()
		.filter(|f| !SdkManifest::is_chip_feature(f))
		.map(|f| f.as_str().to_owned())
		.collect();
	let minimal = prune_implied_features(sdk, &selected_func);
	for feat in &selected_func {
		if !minimal.contains(feat) {
			findings.push(ValidationFinding {
				level: "warn",
				code: "REDUNDANT_FEATURE",
				detail: format!("'{feat}' is already implied by another selected feature"),
			});
		}
	}

	check_esp_hal_pins(&doc, sdk_raw_cargo, sdk, &mut findings);
	Ok(findings)
}

fn check_esp_hal_pins(
	consumer_doc: &toml::Value,
	sdk_raw_cargo: &str,
	sdk: &SdkManifest,
	findings: &mut Vec<ValidationFinding>,
) {
	let Some(expected_rev) = sdk.esp_hal_rev.as_deref() else {
		return;
	};
	for crate_name in [
		"esp-hal",
		"esp-alloc",
		"esp-radio",
		"esp-bootloader-esp-idf",
		"esp-sync",
	] {
		if let Some(rev) = consumer_doc
			.get("dependencies")
			.and_then(|d| d.get(crate_name))
			.and_then(|v| v.get("rev"))
			.and_then(toml::Value::as_str)
			&& rev != expected_rev
		{
			findings.push(ValidationFinding {
				level: "error",
				code: "ESP_HAL_PIN_DRIFT",
				detail: format!("{crate_name} rev {rev} != sdk-firmware rev {expected_rev}"),
			});
		}
	}

	let sdk_has_patch = toml::from_str::<toml::Value>(sdk_raw_cargo)
		.ok()
		.and_then(|v| {
			v.get("patch")
				.and_then(|p| p.get("crates-io"))
				.and_then(|c| c.get("esp-rom-sys"))
				.and_then(|r| r.get("rev"))
				.and_then(toml::Value::as_str)
				.map(str::to_owned)
		});
	if let Some(expected_patch_rev) = sdk_has_patch {
		let consumer_patch = consumer_doc
			.get("patch")
			.and_then(|p| p.get("crates-io"))
			.and_then(|c| c.get("esp-rom-sys"))
			.and_then(|r| r.get("rev"))
			.and_then(toml::Value::as_str);
		if consumer_patch != Some(expected_patch_rev.as_str()) {
			findings.push(ValidationFinding {
				level: "warn",
				code: "MISSING_ROM_SYS_PATCH",
				detail: format!(
					"[patch.crates-io].esp-rom-sys rev should match {expected_patch_rev}"
				),
			});
		}
	}
}
