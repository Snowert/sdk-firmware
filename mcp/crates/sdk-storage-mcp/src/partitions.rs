//! ESP32 `partitions.csv` parser, validator, and free-gap analyzer.

use std::fmt;

/// A parsed row from an ESP-IDF / `espflash` `partitions.csv` file.
#[derive(Debug, PartialEq, Eq)]
pub struct PartitionEntry {
	/// Partition label (e.g. `nvs`, `factory`, `wifi_cred`).
	pub name: String,
	/// Partition type (`app`, `data`, or hex).
	pub kind: String,
	/// Partition subtype (`factory`, `ota_0`, `nvs`, `phy`, `spiffs`, etc.).
	pub subtype: String,
	/// Flash offset in bytes.
	pub offset: u64,
	/// Partition size in bytes.
	pub size: u64,
	/// Optional flags column.
	pub flags: String,
}

/// Validation finding for a `partitions.csv` table.
#[derive(Debug, PartialEq, Eq)]
pub struct PartitionFinding {
	/// Severity (`error`, `warn`).
	pub level: &'static str,
	/// Stable short code.
	pub code: &'static str,
	/// Actionable explanation.
	pub detail: String,
}

/// Unallocated region between partitions or at the end of flash.
#[derive(Debug, PartialEq, Eq)]
pub struct FreeGap {
	/// Start offset in bytes.
	pub offset: u64,
	/// Gap length in bytes.
	pub size: u64,
}

/// Formats a byte count into a compact human string (`4 KiB`, `6 MiB`,
/// `0x1000`).
pub fn format_bytes(bytes: u64) -> String {
	const MIB: u64 = 1024 * 1024;
	const KIB: u64 = 1024;
	if bytes >= MIB && bytes.is_multiple_of(MIB) {
		format!("{} MiB", bytes / MIB)
	} else if bytes >= KIB && bytes.is_multiple_of(KIB) {
		format!("{} KiB", bytes / KIB)
	} else {
		format!("{bytes} B")
	}
}

/// Parses an integer size/offset supporting `0x...`, `K`, and `M` suffixes.
pub fn parse_size_or_offset(raw: &str) -> Result<u64, String> {
	let s = raw.trim();
	if s.is_empty() {
		return Err("empty numeric field".to_owned());
	}
	if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
		return u64::from_str_radix(hex, 16).map_err(|_| format!("invalid hex value '{s}'"));
	}
	if let Some(k) = s.strip_suffix('K').or_else(|| s.strip_suffix('k')) {
		let n: u64 = k
			.trim()
			.parse()
			.map_err(|_| format!("invalid KiB value '{s}'"))?;
		return Ok(n * 1024);
	}
	if let Some(m) = s.strip_suffix('M').or_else(|| s.strip_suffix('m')) {
		let n: u64 = m
			.trim()
			.parse()
			.map_err(|_| format!("invalid MiB value '{s}'"))?;
		return Ok(n * 1024 * 1024);
	}
	s.parse::<u64>()
		.map_err(|_| format!("invalid integer value '{s}'"))
}

/// Parses the contents of a `partitions.csv` file.
pub fn parse_partitions_csv(text: &str) -> Result<Vec<PartitionEntry>, String> {
	let mut entries = Vec::new();
	for (idx, line) in text.lines().enumerate() {
		let trimmed = line.trim();
		if trimmed.is_empty() || trimmed.starts_with('#') {
			continue;
		}
		let cols: Vec<&str> = trimmed.split(',').map(str::trim).collect();
		if cols.len() < 5 {
			return Err(format!(
				"line {}: expected at least 5 CSV columns (Name, Type, SubType, Offset, Size)",
				idx + 1
			));
		}
		let offset = parse_size_or_offset(cols[3])
			.map_err(|e| format!("line {} ({}): {e}", idx + 1, cols[0]))?;
		let size = parse_size_or_offset(cols[4])
			.map_err(|e| format!("line {} ({}): {e}", idx + 1, cols[0]))?;
		entries.push(PartitionEntry {
			name: cols[0].to_owned(),
			kind: cols[1].to_ascii_lowercase(),
			subtype: cols[2].to_ascii_lowercase(),
			offset,
			size,
			flags: cols.get(5).copied().unwrap_or("").to_owned(),
		});
	}
	Ok(entries)
}

/// Validates ESP32 alignment, overlaps, flash bounds, and SDK partition rules.
pub fn validate_partitions(
	entries: &[PartitionEntry],
	flash_mb: Option<u64>,
	require_wifi_cred: bool,
) -> Vec<PartitionFinding> {
	const SECTOR: u64 = 0x1000;
	const APP_ALIGN: u64 = 0x10000;
	let mut findings = Vec::new();

	if entries.is_empty() {
		findings.push(PartitionFinding {
			level: "error",
			code: "EMPTY_TABLE",
			detail: "partition table has no entries".to_owned(),
		});
		return findings;
	}

	let mut sorted_idx: Vec<usize> = (0..entries.len()).collect();
	sorted_idx.sort_by_key(|&i| entries[i].offset);

	for &i in &sorted_idx {
		let e = &entries[i];
		if e.size == 0 {
			findings.push(PartitionFinding {
				level: "error",
				code: "ZERO_SIZE",
				detail: format!("partition '{}' has size 0", e.name),
			});
		}
		if e.kind == "app" && !e.offset.is_multiple_of(APP_ALIGN) {
			findings.push(PartitionFinding {
				level: "error",
				code: "APP_ALIGN",
				detail: format!(
					"app partition '{}' offset 0x{:X} must be 64 KiB (0x10000) aligned",
					e.name, e.offset
				),
			});
		} else if !e.offset.is_multiple_of(SECTOR) || !e.size.is_multiple_of(SECTOR) {
			findings.push(PartitionFinding {
				level: "error",
				code: "SECTOR_ALIGN",
				detail: format!(
					"partition '{}' (offset 0x{:X}, size 0x{:X}) must be 4 KiB (0x1000) aligned",
					e.name, e.offset, e.size
				),
			});
		}
	}

	for pair in sorted_idx.windows(2) {
		let a = &entries[pair[0]];
		let b = &entries[pair[1]];
		let a_end = a.offset.saturating_add(a.size);
		if a_end > b.offset {
			findings.push(PartitionFinding {
				level: "error",
				code: "OVERLAP",
				detail: format!(
					"'{}' (ends 0x{:X}) overlaps '{}' (starts 0x{:X})",
					a.name, a_end, b.name, b.offset
				),
			});
		}
	}

	if let Some(mb) = flash_mb {
		let limit = mb * 1024 * 1024;
		for e in entries {
			let end = e.offset.saturating_add(e.size);
			if end > limit {
				findings.push(PartitionFinding {
					level: "error",
					code: "EXCEEDS_FLASH",
					detail: format!(
						"'{}' ends at 0x{:X} ({}) which exceeds {mb} MiB flash (0x{:X})",
						e.name,
						end,
						format_bytes(end),
						limit
					),
				});
			}
		}
	}

	let has_app = entries.iter().any(|e| e.kind == "app");
	if !has_app {
		findings.push(PartitionFinding {
			level: "error",
			code: "MISSING_APP",
			detail: "missing 'app' partition (e.g. factory or ota_0)".to_owned(),
		});
	}

	if require_wifi_cred {
		match entries.iter().find(|e| e.name == "wifi_cred") {
			None => findings.push(PartitionFinding {
				level: "error",
				code: "MISSING_WIFI_CRED",
				detail:
					"missing writable data partition 'wifi_cred' (required by wifi-provisioning)"
						.to_owned(),
			}),
			Some(wc) if wc.kind != "data" => findings.push(PartitionFinding {
				level: "error",
				code: "WIFI_CRED_TYPE",
				detail: format!("'wifi_cred' must have type 'data', found '{}'", wc.kind),
			}),
			Some(wc) if wc.size < SECTOR => findings.push(PartitionFinding {
				level: "error",
				code: "WIFI_CRED_SMALL",
				detail: format!(
					"'wifi_cred' is {} (recommend at least 4 KiB / 1 erase sector)",
					format_bytes(wc.size)
				),
			}),
			Some(wc)
				if wc
					.flags
					.split(':')
					.any(|f| f.trim().eq_ignore_ascii_case("readonly")) =>
			{
				findings.push(PartitionFinding {
					level: "error",
					code: "WIFI_CRED_READONLY",
					detail: "'wifi_cred' must not be marked readonly".to_owned(),
				});
			}
			Some(_) => {}
		}
	}

	findings
}

/// Computes unallocated gaps after the partition table header (`0x9000`..).
pub fn compute_free_gaps(entries: &[PartitionEntry], flash_bytes: Option<u64>) -> Vec<FreeGap> {
	let mut sorted: Vec<&PartitionEntry> = entries.iter().collect();
	sorted.sort_by_key(|e| e.offset);

	let mut gaps = Vec::new();
	let mut cursor = 0x9000_u64;
	for e in sorted {
		if e.offset > cursor {
			gaps.push(FreeGap {
				offset: cursor,
				size: e.offset - cursor,
			});
		}
		cursor = cursor.max(e.offset.saturating_add(e.size));
	}
	if let Some(limit) = flash_bytes
		&& limit > cursor
	{
		gaps.push(FreeGap {
			offset: cursor,
			size: limit - cursor,
		});
	}
	gaps
}

impl fmt::Display for PartitionFinding {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} [{}]: {}", self.level, self.code, self.detail)
	}
}

/// Options for generating a complete or partial `partitions.csv`.
#[derive(Debug)]
pub struct GenerateOptions {
	/// Flash size in MiB (default 4).
	pub flash_mb: u64,
	/// Optional app partition size (e.g. `0x2f0000`, `6M`).
	pub app_size: Option<u64>,
	/// Custom data partition specs (`name:size` or `name:remaining`).
	pub data_specs: Vec<(String, Option<u64>)>,
	/// Include `wifi_cred` 4 KiB partition (default `true`).
	pub include_wifi_cred: bool,
	/// Generate only a partial data-partition block (omit `nvs`, `phy`,
	/// `factory`).
	pub partial: bool,
	/// Starting offset for `partial == true` (default `0x300000`).
	pub start_offset: u64,
	/// Use dual OTA slots (`otadata`, `ota_0`, `ota_1`) instead of `factory`.
	pub ota: bool,
}

fn align_up(value: u64, align: u64) -> u64 {
	let rem = value % align;
	if rem == 0 {
		value
	} else {
		value + (align - rem)
	}
}

/// Generates a validated `partitions.csv` string (complete or partial).
pub fn generate_partitions_csv(opts: &GenerateOptions) -> Result<String, String> {
	const SECTOR: u64 = 0x1000;
	const APP_ALIGN: u64 = 0x10000;
	let flash_bytes = opts.flash_mb * 1024 * 1024;
	let mut entries = Vec::new();
	let mut cursor: u64;

	if opts.partial {
		cursor = align_up(opts.start_offset, SECTOR);
	} else {
		entries.push(PartitionEntry {
			name: "nvs".to_owned(),
			kind: "data".to_owned(),
			subtype: "nvs".to_owned(),
			offset: 0x9000,
			size: 0x6000,
			flags: String::new(),
		});
		entries.push(PartitionEntry {
			name: "phy".to_owned(),
			kind: "data".to_owned(),
			subtype: "phy".to_owned(),
			offset: 0xf000,
			size: 0x1000,
			flags: String::new(),
		});

		let default_app = match opts.flash_mb {
			0..=4 => 0x2f_0000,
			5..=8 => 0x40_0000,
			_ => 0x60_0000,
		};
		if opts.ota {
			entries.push(PartitionEntry {
				name: "otadata".to_owned(),
				kind: "data".to_owned(),
				subtype: "ota".to_owned(),
				offset: 0x10000,
				size: 0x2000,
				flags: String::new(),
			});
			let slot_size = align_up(
				opts.app_size.unwrap_or(match opts.flash_mb {
					0..=4 => 0x17_0000,
					5..=8 => 0x20_0000,
					_ => 0x30_0000,
				}),
				APP_ALIGN,
			);
			let ota0_off = align_up(0x12000, APP_ALIGN);
			entries.push(PartitionEntry {
				name: "ota_0".to_owned(),
				kind: "app".to_owned(),
				subtype: "ota_0".to_owned(),
				offset: ota0_off,
				size: slot_size,
				flags: String::new(),
			});
			let ota1_off = align_up(ota0_off + slot_size, APP_ALIGN);
			entries.push(PartitionEntry {
				name: "ota_1".to_owned(),
				kind: "app".to_owned(),
				subtype: "ota_1".to_owned(),
				offset: ota1_off,
				size: slot_size,
				flags: String::new(),
			});
			cursor = ota1_off + slot_size;
		} else {
			let app_size = align_up(opts.app_size.unwrap_or(default_app), APP_ALIGN);
			entries.push(PartitionEntry {
				name: "factory".to_owned(),
				kind: "app".to_owned(),
				subtype: "factory".to_owned(),
				offset: 0x10000,
				size: app_size,
				flags: String::new(),
			});
			cursor = 0x10000 + app_size;
		}
	}

	if opts.include_wifi_cred && !opts.data_specs.iter().any(|(n, _)| n == "wifi_cred") {
		entries.push(PartitionEntry {
			name: "wifi_cred".to_owned(),
			kind: "data".to_owned(),
			subtype: "spiffs".to_owned(),
			offset: cursor,
			size: SECTOR,
			flags: String::new(),
		});
		cursor += SECTOR;
	}

	for (idx, (name, size_opt)) in opts.data_specs.iter().enumerate() {
		let size = match size_opt {
			Some(s) => align_up(*s, SECTOR),
			None => {
				if idx + 1 != opts.data_specs.len() {
					return Err(format!(
						"only the last partition ('{name}') may use 'remaining'"
					));
				}
				if cursor >= flash_bytes {
					return Err(format!(
						"no flash space remaining at 0x{cursor:X} for '{name}' ({} MiB flash)",
						opts.flash_mb
					));
				}
				flash_bytes - cursor
			}
		};
		entries.push(PartitionEntry {
			name: name.as_str().to_owned(),
			kind: "data".to_owned(),
			subtype: "spiffs".to_owned(),
			offset: cursor,
			size,
			flags: String::new(),
		});
		cursor += size;
	}

	if !opts.partial {
		let findings = validate_partitions(&entries, Some(opts.flash_mb), opts.include_wifi_cred);
		if !findings.is_empty() {
			return Err(findings
				.into_iter()
				.map(|f| f.to_string())
				.collect::<Vec<_>>()
				.join("; "));
		}
	} else if cursor > flash_bytes {
		return Err(format!(
			"partial partitions end at 0x{cursor:X}, exceeding {} MiB flash",
			opts.flash_mb
		));
	}

	let mut out = String::from("# Name, Type, SubType, Offset, Size, Flags\n");
	for e in &entries {
		out.push_str(&format!(
			"{}, {}, {}, 0x{:x}, 0x{:x},\n",
			e.name, e.kind, e.subtype, e.offset, e.size
		));
	}
	Ok(out)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_and_validates_development_csv() {
		let csv = "\
# Name, Type, SubType, Offset, Size, Flags
nvs,    data, nvs,     0x9000,  0x6000,
phy,    data, phy,     0xf000,  0x1000,
factory,app,  factory, 0x10000, 0x2f0000,
wifi_cred,data,spiffs, 0x300000,0x1000,
";
		let entries = parse_partitions_csv(csv).expect("parse csv");
		assert_eq!(entries.len(), 4);
		let findings = validate_partitions(&entries, Some(4), true);
		assert!(findings.is_empty(), "unexpected findings: {findings:?}");
	}

	#[test]
	fn detects_overlap_and_alignment() {
		let csv = "\
factory, app, factory, 0x11000, 0x10000,
wifi_cred, data, spiffs, 0x20000, 0x1000,
";
		let entries = parse_partitions_csv(csv).expect("parse csv");
		let findings = validate_partitions(&entries, Some(4), true);
		assert!(findings.iter().any(|f| f.code == "APP_ALIGN"));
		assert!(findings.iter().any(|f| f.code == "OVERLAP"));
	}

	#[test]
	fn generates_full_and_partial_csv() {
		let full = generate_partitions_csv(&GenerateOptions {
			flash_mb: 16,
			app_size: Some(0x60_0000),
			data_specs: vec![
				("state".to_owned(), Some(0x2000)),
				("assets".to_owned(), None),
			],
			include_wifi_cred: true,
			partial: false,
			start_offset: 0,
			ota: false,
		})
		.expect("full csv");
		let parsed = parse_partitions_csv(&full).expect("reparse");
		assert!(validate_partitions(&parsed, Some(16), true).is_empty());

		let partial = generate_partitions_csv(&GenerateOptions {
			flash_mb: 4,
			app_size: None,
			data_specs: vec![("state".to_owned(), Some(0x2000))],
			include_wifi_cred: false,
			partial: true,
			start_offset: 0x30_0000,
			ota: false,
		})
		.expect("partial csv");
		assert!(partial.contains("state, data, spiffs, 0x300000, 0x2000,"));
		assert!(!partial.contains("factory"));
	}
}
