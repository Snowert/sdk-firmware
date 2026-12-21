//! Declarative `pins.json` reader, writer, and hardware conflict validator.

use crate::pcb::PcbPinConnection;
use serde::{Deserialize, Serialize};
use std::{
	collections::{BTreeMap, BTreeSet},
	fs,
	path::{Path, PathBuf},
};

/// JSON value for a single role in `pins.json` (either `u8` or `{ gpio,
/// function }`).
#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum PinValue {
	/// Shorthand GPIO number (`"touch": 1`).
	Number(u8),
	/// Detailed pin declaration with optional shared `function`.
	Detailed {
		/// ESP32 GPIO number.
		gpio: u8,
		/// Optional shared function tag (roles with the same `function` may
		/// share a GPIO).
		#[serde(default, skip_serializing_if = "Option::is_none")]
		function: Option<String>,
	},
}

impl PinValue {
	/// Returns the GPIO number.
	pub const fn gpio(&self) -> u8 {
		match self {
			Self::Number(g) => *g,
			Self::Detailed { gpio, .. } => *gpio,
		}
	}

	/// Returns the optional function tag.
	pub fn function(&self) -> Option<&str> {
		match self {
			Self::Number(_) => None,
			Self::Detailed { function, .. } => function.as_deref(),
		}
	}
}

/// Top-level `pins.json` schema.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct PinsFile {
	/// Optional target chip (`esp32s3`, `esp32c3`, etc.).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub chip: Option<String>,
	/// Logical role -> GPIO mapping.
	#[serde(default)]
	pub pins: BTreeMap<String, PinValue>,
}

/// Resolves the `pins.json` path for a project.
pub fn resolve_pins_path(project_root: &Path, explicit: Option<&str>) -> PathBuf {
	if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
		return PathBuf::from(p);
	}
	let res = project_root.join("resources/pins.json");
	if res.is_file() {
		return res;
	}
	let root = project_root.join("pins.json");
	if root.is_file() {
		return root;
	}
	res
}

/// Loads and parses `pins.json`.
pub fn load_pins_file(path: &Path) -> Result<PinsFile, String> {
	let raw =
		fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
	serde_json::from_str(&raw).map_err(|e| format!("invalid {}: {e}", path.display()))
}

/// Role assignment update request.
#[derive(Debug, Deserialize)]
pub struct PinUpdate {
	/// Logical role name (snake_case).
	pub role: String,
	/// Target ESP32 GPIO number.
	pub gpio: u8,
	/// Optional shared function tag.
	#[serde(default)]
	pub function: Option<String>,
}

/// Parses a conversational list of pin assignments such as:
/// - `"touch=1"` or `"touch=GPIO1"`
/// - `"touch:4"`
/// - `"oled_sda=8:i2c_sda"` or `"oled_sda=GPIO8(i2c_sda)"`
pub fn parse_mapping_list(
	items: &[String],
	raw_text: Option<&str>,
) -> Result<Vec<PinUpdate>, String> {
	let mut tokens: Vec<&str> = Vec::new();
	for item in items {
		for part in item.split([',', ';', '\n']) {
			let t = part.trim();
			if !t.is_empty() {
				tokens.push(t);
			}
		}
	}
	if let Some(txt) = raw_text {
		for part in txt.split([',', ';', '\n']) {
			let t = part.trim();
			if !t.is_empty() {
				tokens.push(t);
			}
		}
	}

	let mut updates = Vec::with_capacity(tokens.len());
	for tok in tokens {
		let (role_raw, rhs) = tok
			.split_once('=')
			.or_else(|| tok.split_once(':'))
			.ok_or_else(|| {
				format!("invalid mapping '{tok}'; expected role=gpio or role=gpio:function")
			})?;
		let role = role_raw.trim();
		if role.is_empty() {
			return Err(format!("empty role name in '{tok}'"));
		}

		let (gpio_raw, func_opt) = if let Some((g, f)) = rhs.split_once(':') {
			(g, Some(f.trim()))
		} else if let Some((g, rest)) = rhs.split_once('(') {
			let f = rest.strip_suffix(')').unwrap_or(rest).trim();
			(g, Some(f))
		} else {
			(rhs, None)
		};

		let gpio_digits = gpio_raw.trim().to_ascii_uppercase();
		let gpio_str = gpio_digits
			.strip_prefix("GPIO")
			.or_else(|| gpio_digits.strip_prefix("IO"))
			.unwrap_or(gpio_digits.as_str())
			.trim();
		let gpio: u8 = gpio_str
			.parse()
			.map_err(|_| format!("invalid GPIO number in '{tok}'"))?;

		updates.push(PinUpdate {
			role: role.to_owned(),
			gpio,
			function: func_opt.filter(|s| !s.is_empty()).map(str::to_owned),
		});
	}

	Ok(updates)
}

/// Applies `updates` to `pins.json`, validates for conflicts, and writes the
/// file.
pub fn apply_pin_updates(
	path: &Path,
	chip: Option<&str>,
	updates: &[PinUpdate],
	replace: bool,
) -> Result<Vec<String>, String> {
	let mut file = if !replace && path.is_file() {
		load_pins_file(path)?
	} else {
		PinsFile::default()
	};
	if let Some(c) = chip.map(str::trim).filter(|s| !s.is_empty()) {
		file.chip = Some(c.to_owned());
	}
	for u in updates {
		let val = match u
			.function
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty())
		{
			Some(f) => PinValue::Detailed {
				gpio: u.gpio,
				function: Some(f.to_owned()),
			},
			None => PinValue::Number(u.gpio),
		};
		file.pins.insert(u.role.trim().to_owned(), val);
	}

	let chip_str = file.chip.as_deref().unwrap_or("esp32s3");
	let findings = validate_pins(&file, chip_str, None);
	let errors: Vec<&str> = findings
		.iter()
		.filter(|f| f.starts_with("error"))
		.map(String::as_str)
		.collect();
	if !errors.is_empty() {
		return Err(errors.join(" | "));
	}

	if let Some(parent) = path.parent() {
		fs::create_dir_all(parent)
			.map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
	}
	let json = serde_json::to_string_pretty(&file)
		.map_err(|e| format!("failed to serialize pins.json: {e}"))?;
	fs::write(path, format!("{json}\n"))
		.map_err(|e| format!("failed to write {}: {e}", path.display()))?;

	Ok(findings)
}

fn max_gpio(chip: &str) -> Option<u8> {
	match chip.trim().to_ascii_lowercase().trim_start_matches("chip-") {
		"esp32" => Some(39),
		"esp32s2" => Some(46),
		"esp32s3" => Some(48),
		"esp32c2" => Some(20),
		"esp32c3" => Some(21),
		"esp32c6" => Some(30),
		"esp32h2" => Some(27),
		_ => None,
	}
}

/// Validates GPIO ranges, chip-reserved pins, duplicate/shared rules, and
/// optional KiCad PCB cross-checks.
pub fn validate_pins(
	file: &PinsFile,
	chip: &str,
	pcb_conns: Option<&[PcbPinConnection]>,
) -> Vec<String> {
	let mut findings = Vec::new();
	let Some(max) = max_gpio(chip) else {
		findings.push(format!("error [UNKNOWN_CHIP]: unsupported chip '{chip}'"));
		return findings;
	};

	let mut by_gpio: BTreeMap<u8, Vec<(&str, Option<&str>)>> = BTreeMap::new();
	let norm_chip = chip.trim().to_ascii_lowercase();
	let is_s3 = norm_chip == "esp32s3" || norm_chip == "chip-esp32s3";

	for (role, val) in &file.pins {
		let gpio = val.gpio();
		if gpio > max {
			findings.push(format!(
				"error [GPIO_RANGE]: '{role}' uses GPIO{gpio} (> max GPIO{max} for {chip})"
			));
		}
		if is_s3 {
			if (26..=32).contains(&gpio) {
				findings.push(format!(
					"error [SPI_FLASH]: '{role}' uses GPIO{gpio} (reserved for internal SPI flash on ESP32-S3)"
				));
			} else if (33..=37).contains(&gpio) {
				findings.push(format!(
					"warn [OCTAL_PSRAM]: '{role}' uses GPIO{gpio} (reserved on ESP32-S3R8 octal PSRAM modules)"
				));
			} else if matches!(gpio, 0 | 3 | 45 | 46) {
				findings.push(format!(
					"warn [STRAP_PIN]: '{role}' uses GPIO{gpio} (boot strapping pin on ESP32-S3)"
				));
			} else if matches!(gpio, 19 | 20) {
				findings.push(format!(
					"warn [USB_JTAG]: '{role}' uses GPIO{gpio} (USB D-/D+ on ESP32-S3)"
				));
			}
		}
		by_gpio
			.entry(gpio)
			.or_default()
			.push((role.as_str(), val.function()));
	}

	for (gpio, group) in by_gpio {
		if group.len() <= 1 {
			continue;
		}
		let first_fn = group[0].1.filter(|s| !s.is_empty());
		match first_fn {
			None => {
				let names: Vec<&str> = group.iter().map(|(r, _)| *r).collect();
				findings.push(format!(
					"error [GPIO_CONFLICT]: GPIO{gpio} claimed by [{}] without shared 'function'",
					names.join(", ")
				));
			}
			Some(expected) => {
				for (role, fopt) in &group[1..] {
					if *fopt != Some(expected) {
						findings.push(format!(
							"error [GPIO_CONFLICT]: GPIO{gpio} '{}' (function '{expected}') vs '{role}' (function '{}')",
							group[0].0,
							fopt.unwrap_or("<none>")
						));
					}
				}
			}
		}
	}

	if let Some(conns) = pcb_conns {
		let pcb_gpios: BTreeSet<u8> = conns.iter().filter_map(|c| c.gpio).collect();
		for (role, val) in &file.pins {
			let g = val.gpio();
			if !pcb_gpios.contains(&g) {
				findings.push(format!(
					"warn [PCB_UNCONNECTED]: '{role}' maps to GPIO{g}, which has no active net on the PCB"
				));
			}
		}
	}

	findings
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn allows_shared_function_and_flags_conflict() {
		let ok: PinsFile = serde_json::from_str(
			r#"{"chip":"esp32s3","pins":{"oled_sda":{"gpio":8,"function":"i2c_sda"},"rtc_sda":{"gpio":8,"function":"i2c_sda"}}}"#,
		)
		.expect("json");
		assert!(validate_pins(&ok, "esp32s3", None).is_empty());

		let bad: PinsFile =
			serde_json::from_str(r#"{"chip":"esp32s3","pins":{"a":4,"b":4}}"#).expect("json");
		let f = validate_pins(&bad, "esp32s3", None);
		assert!(f.iter().any(|l| l.contains("GPIO_CONFLICT")));
	}

	#[test]
	fn parses_conversational_mapping_lists() {
		let parsed = parse_mapping_list(
			&["touch=GPIO1".to_owned(), "oled_sda=8:i2c_sda".to_owned()],
			Some("enc_clk:4, rtc_sda=GPIO8(i2c_sda)"),
		)
		.expect("valid mapping list");
		assert_eq!(parsed.len(), 4);
		assert_eq!((parsed[0].role.as_str(), parsed[0].gpio), ("touch", 1));
		assert_eq!(parsed[1].function.as_deref(), Some("i2c_sda"));
		assert_eq!((parsed[2].role.as_str(), parsed[2].gpio), ("enc_clk", 4));
		assert_eq!(parsed[3].function.as_deref(), Some("i2c_sda"));
	}
}
