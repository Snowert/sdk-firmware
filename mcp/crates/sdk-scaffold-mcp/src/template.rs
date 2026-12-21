//! Consumer project template generation and layout auditing for
//! `sdk-firmware`.

use sdk_mcp_core::manifest::SdkManifest;
use std::{fs, path::Path};

/// Chip-specific build metadata for scaffolding.
#[derive(Debug, Clone, Copy)]
pub struct ChipTargetInfo {
	/// Normalized `chip-*` feature.
	pub chip_feature: &'static str,
	/// Rust target triple.
	pub triple: &'static str,
	/// `esp_metadata_generated::Chip` variant name.
	pub metadata_chip: &'static str,
	/// `esp-*` feature name (e.g. `esp32s3`).
	pub hal_feature: &'static str,
	/// Extra rustflags for `.cargo/config.toml`.
	pub link_arg: &'static str,
}

/// Resolves target metadata for a raw chip string (`"esp32s3"` or
/// `"chip-esp32s3"`).
pub fn chip_target_info(manifest: &SdkManifest, raw: &str) -> Result<ChipTargetInfo, String> {
	let trimmed = raw.trim().to_ascii_lowercase();
	let chip_feat = if trimmed.starts_with("chip-") {
		trimmed
	} else {
		format!("chip-{trimmed}")
	};
	if !manifest.chips.contains(&chip_feat) {
		return Err(format!(
			"unknown chip '{raw}'; supported: {}",
			manifest.chips.join(", ")
		));
	}
	match chip_feat.as_str() {
		"chip-esp32" => Ok(ChipTargetInfo {
			chip_feature: "chip-esp32",
			triple: "xtensa-esp32-none-elf",
			metadata_chip: "Esp32",
			hal_feature: "esp32",
			link_arg: "-Tlinkall.x",
		}),
		"chip-esp32s2" => Ok(ChipTargetInfo {
			chip_feature: "chip-esp32s2",
			triple: "xtensa-esp32s2-none-elf",
			metadata_chip: "Esp32s2",
			hal_feature: "esp32s2",
			link_arg: "-Tlinkall.x",
		}),
		"chip-esp32s3" => Ok(ChipTargetInfo {
			chip_feature: "chip-esp32s3",
			triple: "xtensa-esp32s3-none-elf",
			metadata_chip: "Esp32s3",
			hal_feature: "esp32s3",
			link_arg: "-Tlinkall.x",
		}),
		"chip-esp32c2" => Ok(ChipTargetInfo {
			chip_feature: "chip-esp32c2",
			triple: "riscv32imc-unknown-none-elf",
			metadata_chip: "Esp32c2",
			hal_feature: "esp32c2",
			link_arg: "-Tlinkall.x",
		}),
		"chip-esp32c3" => Ok(ChipTargetInfo {
			chip_feature: "chip-esp32c3",
			triple: "riscv32imc-unknown-none-elf",
			metadata_chip: "Esp32c3",
			hal_feature: "esp32c3",
			link_arg: "-Tlinkall.x",
		}),
		"chip-esp32c6" => Ok(ChipTargetInfo {
			chip_feature: "chip-esp32c6",
			triple: "riscv32imac-unknown-none-elf",
			metadata_chip: "Esp32c6",
			hal_feature: "esp32c6",
			link_arg: "-Tlinkall.x",
		}),
		"chip-esp32h2" => Ok(ChipTargetInfo {
			chip_feature: "chip-esp32h2",
			triple: "riscv32imac-unknown-none-elf",
			metadata_chip: "Esp32h2",
			hal_feature: "esp32h2",
			link_arg: "-Tlinkall.x",
		}),
		other => Err(format!("unsupported chip '{other}'")),
	}
}

/// A generated scaffold file (`rel_path`, `contents`).
#[derive(Debug)]
pub struct GeneratedFile {
	/// Relative path inside the consumer project.
	pub rel_path: &'static str,
	/// File content.
	pub content: String,
}

/// Generates all template files for a new `sdk-firmware` consumer project.
pub fn build_scaffold_files(
	project_name: &str,
	info: ChipTargetInfo,
	esp_hal_rev: &str,
	features: &[String],
	sdk_rel_path: &str,
) -> Vec<GeneratedFile> {
	let mut feat_list = vec![format!("\"{}\"", info.chip_feature)];
	for f in features {
		let trimmed = f.trim();
		if !trimmed.is_empty() && !SdkManifest::is_chip_feature(trimmed) {
			feat_list.push(format!("\"{trimmed}\""));
		}
	}
	let rev = if esp_hal_rev.is_empty() {
		"05690aeccc3c353828d5cc5ca7982fbac7e9b240"
	} else {
		esp_hal_rev
	};

	let cargo_toml = format!(
		"[package]\nname = \"{project_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nesp-bootloader-esp-idf = {{ git = \"https://github.com/esp-rs/esp-hal.git\", rev = \"{rev}\", package = \"esp-bootloader-esp-idf\", features = [\"{}\"] }}\nesp-hal = {{ git = \"https://github.com/esp-rs/esp-hal.git\", rev = \"{rev}\", package = \"esp-hal\", features = [\"{}\", \"unstable\", \"log-04\"] }}\nesp-rtos = {{ git = \"https://github.com/esp-rs/esp-hal.git\", rev = \"{rev}\", package = \"esp-rtos\", features = [\"embassy\", \"{}\"] }}\nesp-println = {{ version = \"0.18.0\", default-features = false, features = [\"{}\", \"uart\", \"log-04\"] }}\nesp-backtrace = {{ version = \"0.20.0\", features = [\"{}\", \"panic-handler\", \"println\"] }}\nsdk-firmware = {{ path = \"{sdk_rel_path}\", default-features = false, features = [{}] }}\n\n[features]\ndefault = []\ndevelopment = [\"sdk-firmware/development\"]\n\n[build-dependencies]\nesp-metadata-generated = {{ git = \"https://github.com/esp-rs/esp-hal.git\", rev = \"{rev}\", package = \"esp-metadata-generated\" }}\n\n[patch.crates-io]\nesp-rom-sys = {{ git = \"https://github.com/esp-rs/esp-hal.git\", rev = \"{rev}\", package = \"esp-rom-sys\" }}\n",
		info.hal_feature,
		info.hal_feature,
		info.hal_feature,
		info.hal_feature,
		info.hal_feature,
		feat_list.join(", ")
	);

	let cargo_cfg = format!(
		"[build]\ntarget = \"{}\"\n\n[target.{}]\nrunner = \"espflash flash --monitor --baud 921600 --partition-table resources/partitions/partitions.csv --target-app-partition factory\"\nrustflags = [\"--cfg\", \"{}\", \"-C\", \"link-arg={}\"]\n\n[unstable]\nbuild-std = [\"core\", \"alloc\"]\n\n[alias]\nlint = [\"sdk-lint\", \"--clippy\"]\n",
		info.triple, info.triple, info.hal_feature, info.link_arg
	);

	let build_rs = format!(
		"//! Build-time ESP chip configuration.\n\nfn main() {{\n\tesp_metadata_generated::Chip::{}.define_cfgs();\n}}\n",
		info.metadata_chip
	);

	let toolchain = "[toolchain]\nchannel = \"esp\"\n".to_owned();

	let main_rs = "#![no_std]\n#![no_main]\n\nuse esp_backtrace as _;\nuse sdk_firmware::info;\n\n#[esp_rtos::main]\nasync fn main(_spawner: embassy_executor::Spawner) -> ! {\n\tlet _peripherals = esp_hal::init(esp_hal::Config::default());\n\tinfo!(\"firmware boot\");\n\tloop {\n\t\tembassy_time::Timer::after(embassy_time::Duration::from_secs(60)).await;\n\t}\n}\n".to_owned();

	let partitions = "# Name, Type, SubType, Offset, Size, Flags\nnvs, data, nvs, 0x9000, 0x6000,\nphy, data, phy, 0xf000, 0x1000,\nfactory, app, factory, 0x10000, 0x2f0000,\nwifi_cred, data, spiffs, 0x300000, 0x1000,\nstate, data, spiffs, 0x301000, 0x2000,\n".to_owned();

	let mcp_json = format!(
		"{{\n  \"servers\": {{\n    \"sdk-docs\": {{ \"type\": \"stdio\", \"command\": \"${{workspaceFolder}}/{sdk_rel_path}/mcp/target/release/sdk-docs-mcp.exe\", \"args\": [\"--sdk-root\", \"${{workspaceFolder}}/{sdk_rel_path}\"] }},\n    \"sdk-lint\": {{ \"type\": \"stdio\", \"command\": \"${{workspaceFolder}}/{sdk_rel_path}/mcp/target/release/sdk-lint-mcp.exe\", \"args\": [\"--sdk-root\", \"${{workspaceFolder}}/{sdk_rel_path}\"] }},\n    \"sdk-features\": {{ \"type\": \"stdio\", \"command\": \"${{workspaceFolder}}/{sdk_rel_path}/mcp/target/release/sdk-features-mcp.exe\", \"args\": [\"--sdk-root\", \"${{workspaceFolder}}/{sdk_rel_path}\"] }},\n    \"sdk-budget\": {{ \"type\": \"stdio\", \"command\": \"${{workspaceFolder}}/{sdk_rel_path}/mcp/target/release/sdk-budget-mcp.exe\", \"args\": [\"--sdk-root\", \"${{workspaceFolder}}/{sdk_rel_path}\"] }},\n    \"sdk-storage\": {{ \"type\": \"stdio\", \"command\": \"${{workspaceFolder}}/{sdk_rel_path}/mcp/target/release/sdk-storage-mcp.exe\", \"args\": [\"--sdk-root\", \"${{workspaceFolder}}/{sdk_rel_path}\"] }},\n    \"sdk-flash\": {{ \"type\": \"stdio\", \"command\": \"${{workspaceFolder}}/{sdk_rel_path}/mcp/target/release/sdk-flash-mcp.exe\", \"args\": [\"--sdk-root\", \"${{workspaceFolder}}/{sdk_rel_path}\"] }}\n  }}\n}}\n"
	);

	vec![
		GeneratedFile {
			rel_path: "Cargo.toml",
			content: cargo_toml,
		},
		GeneratedFile {
			rel_path: ".cargo/config.toml",
			content: cargo_cfg,
		},
		GeneratedFile {
			rel_path: "build.rs",
			content: build_rs,
		},
		GeneratedFile {
			rel_path: "rust-toolchain.toml",
			content: toolchain,
		},
		GeneratedFile {
			rel_path: "src/main.rs",
			content: main_rs,
		},
		GeneratedFile {
			rel_path: "resources/partitions/partitions.csv",
			content: partitions,
		},
		GeneratedFile {
			rel_path: ".vscode/mcp.json",
			content: mcp_json,
		},
	]
}

/// Audits a consumer project directory for expected files and settings.
pub fn audit_project_layout(project_root: &Path) -> Vec<String> {
	let required = [
		("Cargo.toml", "package manifest"),
		(".cargo/config.toml", "ESP target & espflash runner"),
		("build.rs", "esp_metadata_generated chip cfgs"),
		("rust-toolchain.toml", "esp toolchain pin"),
		("src/main.rs", "firmware entrypoint"),
		(
			"resources/partitions/partitions.csv",
			"flash partition table",
		),
		(".vscode/mcp.json", "portable MCP workspace config"),
	];
	let mut issues = Vec::new();
	for (rel, desc) in required {
		if !project_root.join(rel).is_file() {
			issues.push(format!("missing {rel} ({desc})"));
		}
	}
	if let Ok(cfg) = fs::read_to_string(project_root.join(".cargo/config.toml"))
		&& !cfg.contains("build-std")
	{
		issues.push(
			".cargo/config.toml missing [unstable] build-std = [\"core\", \"alloc\"]".to_owned(),
		);
	}
	issues
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn generates_expected_scaffold_files() {
		let info = ChipTargetInfo {
			chip_feature: "chip-esp32s3",
			triple: "xtensa-esp32s3-none-elf",
			metadata_chip: "Esp32s3",
			hal_feature: "esp32s3",
			link_arg: "-Tlinkall.x",
		};
		let files = build_scaffold_files("demo", info, "abc123", &[], "../sdk-firmware");
		assert_eq!(files.len(), 7);
		assert!(files[0].content.contains("default-features = false"));
		assert!(files[1].content.contains("xtensa-esp32s3-none-elf"));
	}
}
