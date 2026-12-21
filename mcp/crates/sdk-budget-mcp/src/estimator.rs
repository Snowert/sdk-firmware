//! Memory footprint estimation for `sdk-firmware` chips, features, and
//! `PsramArena` layouts.

use sdk_mcp_core::manifest::SdkManifest;
use std::collections::BTreeSet;

/// Estimated size of `sdk_firmware::psram::allocator::BlockMeta` on 32-bit
/// ESP32.
pub const BLOCK_META_BYTES_32BIT: usize = 24;

/// Chip memory baseline.
#[derive(Debug, Clone, Copy)]
pub struct ChipProfile {
	/// Normalized `chip-*` name.
	pub chip: &'static str,
	/// Architecture family (`Xtensa` or `RISC-V`).
	pub arch: &'static str,
	/// Internal SRAM in KiB.
	pub sram_kib: usize,
	/// Whether external PSRAM is supported on this chip family.
	pub supports_psram: bool,
}

/// Returns the memory profile for a normalized `chip-*` feature.
pub fn chip_profile(chip: &str) -> Option<ChipProfile> {
	match chip {
		"chip-esp32" => Some(ChipProfile {
			chip: "chip-esp32",
			arch: "Xtensa",
			sram_kib: 520,
			supports_psram: true,
		}),
		"chip-esp32s2" => Some(ChipProfile {
			chip: "chip-esp32s2",
			arch: "Xtensa",
			sram_kib: 320,
			supports_psram: true,
		}),
		"chip-esp32s3" => Some(ChipProfile {
			chip: "chip-esp32s3",
			arch: "Xtensa",
			sram_kib: 512,
			supports_psram: true,
		}),
		"chip-esp32c2" => Some(ChipProfile {
			chip: "chip-esp32c2",
			arch: "RISC-V",
			sram_kib: 272,
			supports_psram: false,
		}),
		"chip-esp32c3" => Some(ChipProfile {
			chip: "chip-esp32c3",
			arch: "RISC-V",
			sram_kib: 400,
			supports_psram: false,
		}),
		"chip-esp32c6" => Some(ChipProfile {
			chip: "chip-esp32c6",
			arch: "RISC-V",
			sram_kib: 512,
			supports_psram: false,
		}),
		"chip-esp32h2" => Some(ChipProfile {
			chip: "chip-esp32h2",
			arch: "RISC-V",
			sram_kib: 320,
			supports_psram: false,
		}),
		_ => None,
	}
}

/// Normalizes `"esp32s3"` or `"chip-esp32s3"` against [`SdkManifest::chips`].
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

/// One line item in a memory footprint estimate.
#[derive(Debug)]
pub struct FootprintItem {
	/// Feature or subsystem name.
	pub name: String,
	/// Estimated SRAM / DMA cost in KiB.
	pub sram_kib: usize,
	/// Short breakdown note.
	pub note: &'static str,
}

/// Full memory footprint estimate for a chip and feature set.
#[derive(Debug)]
pub struct FootprintReport {
	/// Target chip profile.
	pub profile: ChipProfile,
	/// Transitive active features.
	pub active_features: Vec<String>,
	/// Estimated itemized SRAM costs.
	pub items: Vec<FootprintItem>,
	/// Sum of itemized SRAM costs in KiB.
	pub estimated_sram_kib: usize,
	/// Compatibility or sizing warnings.
	pub warnings: Vec<String>,
}

fn feature_sram_cost(feat: &str) -> Option<(usize, &'static str)> {
	match feat {
		"audio-i2s" => Some((36, "DMA_STREAM_BYTES (36 KiB) + I2S TX task")),
		"audio-mp3" => Some((16, "MP3 decoder frame/scratch buffers")),
		"display-ssd1306-mono" => Some((1, "128x64 mono framebuffer (1 KiB)")),
		"wifi-ap" => Some((48, "Wi-Fi AP + embassy-net stack buffers")),
		"wifi-ap-sta" => Some((64, "Wi-Fi AP+STA + dual netif buffers")),
		"wifi-ap-dns" => Some((2, "captive portal UDP DNS socket")),
		"net-http" => Some((8, "HTTP client socket RX/TX buffers")),
		"net-http-server" => Some((12, "HTTP server listener + request buffer")),
		"net-ntp" => Some((1, "UDP SNTP client")),
		"storage-partitions" => Some((4, "flash sector scratch / partition table")),
		"storage-records" => Some((1, "256 B record buffer")),
		"media-gif" => Some((8, "GIF frame decode / LZW table")),
		_ => None,
	}
}

/// Computes the estimated SRAM/DMA footprint for `chip` and `features`.
pub fn estimate_footprint(
	manifest: &SdkManifest,
	profile: ChipProfile,
	features: &[String],
	psram_blocks: usize,
) -> FootprintReport {
	let mut expanded = BTreeSet::new();
	let mut warnings = Vec::new();

	for f in features {
		let trimmed = f.trim();
		if trimmed.is_empty() || SdkManifest::is_chip_feature(trimmed) {
			continue;
		}
		if manifest.features.contains_key(trimmed) {
			manifest.collect_transitive_deps(trimmed, &mut expanded);
		} else {
			warnings.push(format!("unknown feature '{trimmed}' ignored"));
		}
	}

	let mut items = vec![FootprintItem {
		name: "rtos-base".to_owned(),
		sram_kib: 24,
		note: "esp-hal + esp-rtos + idle/main stacks (approx)",
	}];

	let active_features: Vec<String> = expanded.into_iter().map(str::to_owned).collect();
	for feat in &active_features {
		if (feat == "psram-allocator" || feat == "psram-probe") && !profile.supports_psram {
			warnings.push(format!(
				"{feat} requires PSRAM, which {} does not support",
				profile.chip
			));
		}
		if feat == "metrics-cpu-xtensa" && profile.arch != "Xtensa" {
			warnings.push(format!(
				"metrics-cpu-xtensa is Xtensa-only (target is {})",
				profile.arch
			));
		}
		if let Some((sram_kib, note)) = feature_sram_cost(feat) {
			items.push(FootprintItem {
				name: feat.as_str().to_owned(),
				sram_kib,
				note,
			});
		}
	}

	if psram_blocks > 0 {
		let meta_bytes = psram_blocks * BLOCK_META_BYTES_32BIT;
		let meta_kib = meta_bytes.div_ceil(1024);
		items.push(FootprintItem {
			name: format!("psram-meta({psram_blocks})"),
			sram_kib: meta_kib,
			note: "SRAM BlockMeta array (~24 B/block on 32-bit ESP32)",
		});
	}

	let estimated_sram_kib = items.iter().map(|i| i.sram_kib).sum();
	if estimated_sram_kib * 10 > profile.sram_kib * 7 {
		warnings.push(format!(
			"estimated SRAM ({estimated_sram_kib} KiB) exceeds 70% of {} ({} KiB)",
			profile.chip, profile.sram_kib
		));
	}

	FootprintReport {
		profile,
		active_features,
		items,
		estimated_sram_kib,
		warnings,
	}
}

/// Parsed `ClassSpec` entry for `PsramArena` planning.
#[derive(Debug, PartialEq, Eq)]
pub struct ArenaClassEntry {
	/// `SizeClass` enum variant name (e.g. `Class256`).
	pub variant: &'static str,
	/// Payload size in bytes.
	pub payload_bytes: usize,
	/// Number of blocks reserved.
	pub block_count: usize,
}

/// Planned `PsramArena` memory layout.
#[derive(Debug)]
pub struct ArenaPlan {
	/// Parsed class specifications.
	pub classes: Vec<ArenaClassEntry>,
	/// Total blocks across all classes.
	pub total_blocks: usize,
	/// Total PSRAM payload bytes.
	pub psram_bytes: usize,
	/// Estimated SRAM metadata bytes (`total_blocks * 24`).
	pub sram_meta_bytes: usize,
}

fn parse_size_class(raw: &str) -> Result<(&'static str, usize), String> {
	match raw.trim().to_ascii_lowercase().as_str() {
		"32" | "class32" => Ok(("Class32", 32)),
		"64" | "class64" => Ok(("Class64", 64)),
		"128" | "class128" => Ok(("Class128", 128)),
		"256" | "class256" => Ok(("Class256", 256)),
		"512" | "class512" => Ok(("Class512", 512)),
		"1024" | "class1024" => Ok(("Class1024", 1024)),
		other => Err(format!(
			"unknown SizeClass '{other}'; expected Class32/64/128/256/512/1024"
		)),
	}
}

/// Parses a spec string like `"Class1024:8,Class256:32"` into an [`ArenaPlan`].
pub fn plan_psram_arena(specs: &str) -> Result<ArenaPlan, String> {
	let mut classes = Vec::new();
	for part in specs
		.split([',', ';'])
		.map(str::trim)
		.filter(|s| !s.is_empty())
	{
		let Some((lhs, rhs)) = part.split_once(':').or_else(|| part.split_once('=')) else {
			return Err(format!(
				"invalid class spec '{part}'; expected Class256:32 or 256:32"
			));
		};
		let (variant, payload_bytes) = parse_size_class(lhs)?;
		let block_count: usize = rhs
			.trim()
			.parse()
			.map_err(|_| format!("invalid block count '{rhs}' for {variant}"))?;
		if block_count == 0 {
			return Err(format!("block count for {variant} must be > 0"));
		}
		classes.push(ArenaClassEntry {
			variant,
			payload_bytes,
			block_count,
		});
	}
	if classes.is_empty() {
		return Err("provide at least one class spec (e.g. Class1024:8,Class256:32)".to_owned());
	}

	let total_blocks = classes.iter().map(|c| c.block_count).sum();
	let psram_bytes = classes
		.iter()
		.map(|c| c.payload_bytes * c.block_count)
		.sum();
	let sram_meta_bytes = total_blocks * BLOCK_META_BYTES_32BIT;

	Ok(ArenaPlan {
		classes,
		total_blocks,
		psram_bytes,
		sram_meta_bytes,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn plans_psram_arena_totals() {
		let plan = plan_psram_arena("Class1024:8, 256:32").expect("valid spec");
		assert_eq!(plan.total_blocks, 40);
		assert_eq!(plan.psram_bytes, 8 * 1024 + 32 * 256);
		assert_eq!(plan.sram_meta_bytes, 40 * BLOCK_META_BYTES_32BIT);
	}
}
