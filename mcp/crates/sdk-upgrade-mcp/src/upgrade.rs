//! Upgrade and migration audit comparing a consuming firmware project against
//! `sdk-firmware`.

use sdk_mcp_core::{collect_files, manifest::SdkManifest, rel_unix_path};
use std::{
	fs,
	path::{Path, PathBuf},
};

/// Single migration action item.
#[derive(Debug, PartialEq, Eq)]
pub struct MigrationItem {
	/// Priority (`action`, `warn`, `info`).
	pub level: &'static str,
	/// Target file or dependency.
	pub location: String,
	/// Concise migration instruction.
	pub detail: String,
}

fn extract_rev(table: Option<&toml::Value>, key: &str) -> Option<String> {
	table
		.and_then(|t| t.get(key))
		.and_then(|v| v.get("rev"))
		.and_then(toml::Value::as_str)
		.map(str::to_owned)
}

/// Audits `project_root` against `sdk_raw_cargo` and `sdk` manifest for
/// upgrades.
pub fn compute_upgrade_plan(
	project_root: &Path,
	sdk_raw_cargo: &str,
	sdk: &SdkManifest,
) -> Result<Vec<MigrationItem>, String> {
	let cargo_path = project_root.join("Cargo.toml");
	let text = fs::read_to_string(&cargo_path)
		.map_err(|e| format!("failed to read {}: {e}", cargo_path.display()))?;
	let doc: toml::Value =
		toml::from_str(&text).map_err(|e| format!("invalid consumer Cargo.toml: {e}"))?;
	let sdk_doc: toml::Value =
		toml::from_str(sdk_raw_cargo).map_err(|e| format!("invalid SDK Cargo.toml: {e}"))?;

	let mut items = Vec::new();

	let sdk_rev = sdk.esp_hal_rev.as_deref().unwrap_or("");
	let deps = doc.get("dependencies");
	let build_deps = doc.get("build-dependencies");
	let patch = doc.get("patch").and_then(|p| p.get("crates-io"));

	for (section_name, table, crate_name) in [
		("dependencies", deps, "esp-hal"),
		("dependencies", deps, "esp-rtos"),
		("dependencies", deps, "esp-radio"),
		("dependencies", deps, "esp-alloc"),
		("dependencies", deps, "esp-bootloader-esp-idf"),
		("build-dependencies", build_deps, "esp-metadata-generated"),
		("patch.crates-io", patch, "esp-rom-sys"),
	] {
		if let Some(rev) = extract_rev(table, crate_name)
			&& !sdk_rev.is_empty()
			&& rev != sdk_rev
		{
			items.push(MigrationItem {
				level: "action",
				location: format!("Cargo.toml [{section_name}].{crate_name}"),
				detail: format!("update rev from '{rev}' to '{sdk_rev}'"),
			});
		}
	}

	if let Some(sdk_dep) = deps.and_then(|d| d.get("sdk-firmware"))
		&& let Some(feats) = sdk_dep.get("features").and_then(toml::Value::as_array)
	{
		for f in feats.iter().filter_map(toml::Value::as_str) {
			if !sdk.features.contains_key(f) {
				items.push(MigrationItem {
					level: "action",
					location: "Cargo.toml sdk-firmware.features".to_owned(),
					detail: format!(
						"feature '{f}' no longer exists in sdk-firmware v{}",
						sdk.version
					),
				});
			}
		}
	}

	if let Some(sdk_println) = sdk_doc
		.get("dependencies")
		.and_then(|d| d.get("esp-println"))
		.and_then(|v| v.get("version"))
		.and_then(toml::Value::as_str)
		&& let Some(cons_println) = deps
			.and_then(|d| d.get("esp-println"))
			.and_then(|v| v.get("version"))
			.and_then(toml::Value::as_str)
		&& cons_println != sdk_println
	{
		items.push(MigrationItem {
			level: "warn",
			location: "Cargo.toml [dependencies].esp-println".to_owned(),
			detail: format!("consumer uses '{cons_println}', sdk-firmware uses '{sdk_println}'"),
		});
	}

	let src_dir = project_root.join("src");
	if src_dir.is_dir() {
		let mut rs_files: Vec<PathBuf> = Vec::new();
		if collect_files(
			&src_dir,
			&|p| p.extension().is_some_and(|e| e == "rs"),
			&mut rs_files,
		)
		.is_ok()
		{
			for path in rs_files {
				let Ok(src) = fs::read_to_string(&path) else {
					continue;
				};
				let rel = rel_unix_path(project_root, &path);
				for (idx, line) in src.lines().enumerate() {
					let t = line.trim();
					if t.starts_with("//") {
						continue;
					}
					if t.contains("psram_allocator!") {
						items.push(MigrationItem {
							level: "warn",
							location: format!("{rel}:{}", idx + 1),
							detail: "migrate esp_alloc::psram_allocator! to sdk_firmware::psram::allocator::PsramArena".to_owned(),
						});
					}
					if t.contains("core::sync::atomic") {
						items.push(MigrationItem {
							level: "warn",
							location: format!("{rel}:{}", idx + 1),
							detail: "migrate core::sync::atomic to portable_atomic for RISC-V compatibility".to_owned(),
						});
					}
				}
			}
		}
	}

	Ok(items)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn detects_rev_mismatch_in_consumer() {
		let dir = std::env::temp_dir().join("sdk_upgrade_mcp_test");
		let _ = fs::create_dir_all(&dir);
		fs::write(
			dir.join("Cargo.toml"),
			"[package]\nname=\"demo\"\nversion=\"0.1.0\"\n[dependencies]\nesp-hal = { git = \"x\", rev = \"oldrev\" }\nsdk-firmware = { path = \"../sdk\", default-features = false, features = [\"chip-esp32s3\", \"removed-feat\"] }\n",
		)
		.expect("write cargo");

		let sdk_raw = "[package]\nname=\"sdk-firmware\"\nversion=\"0.1.0\"\n[dependencies]\nesp-hal = { git = \"x\", rev = \"newrev\" }\n[features]\nchip-esp32s3 = []\n";
		let mut features = std::collections::BTreeMap::new();
		features.insert("chip-esp32s3".to_owned(), Vec::new());
		let sdk = SdkManifest {
			name: "sdk-firmware".to_owned(),
			version: "0.1.0".to_owned(),
			edition: "2024".to_owned(),
			chips: vec!["chip-esp32s3".to_owned()],
			features,
			optional_deps: std::collections::BTreeSet::new(),
			esp_hal_rev: Some("newrev".to_owned()),
		};
		let plan = compute_upgrade_plan(&dir, sdk_raw, &sdk).expect("plan");
		let _ = fs::remove_dir_all(&dir);

		assert!(plan.iter().any(|i| i.detail.contains("oldrev")));
		assert!(plan.iter().any(|i| i.detail.contains("removed-feat")));
	}
}
