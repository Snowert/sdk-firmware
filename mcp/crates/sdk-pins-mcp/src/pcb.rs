//! KiCad `.kicad_pcb` and `.kicad_sch` S-expression parser for extracting
//! ESP32 GPIO-to-net connections.

use std::{fs, path::Path};

/// One pad/pin connection extracted from a KiCad PCB or schematic.
#[derive(Debug, PartialEq, Eq)]
pub struct PcbPinConnection {
	/// Footprint pad or symbol pin number.
	pub pad: String,
	/// Parsed ESP32 GPIO number, if this pin is a GPIO.
	pub gpio: Option<u8>,
	/// Connected PCB net name (e.g. `ENC_CLK`, `I2C_SDA`).
	pub net: String,
	/// Raw KiCad pinfunction string.
	pub pinfunction: String,
}

/// Extracts ESP32 pin-to-net connections from a `.kicad_pcb` file.
pub fn parse_kicad_pcb(
	pcb_path: &Path,
	footprint_filter: Option<&str>,
	include_power: bool,
) -> Result<Vec<PcbPinConnection>, String> {
	let text = fs::read_to_string(pcb_path)
		.map_err(|e| format!("failed to read {}: {e}", pcb_path.display()))?;
	let filter = footprint_filter
		.map(str::trim)
		.filter(|s| !s.is_empty())
		.unwrap_or("ESP32")
		.to_ascii_lowercase();

	let mut results = Vec::new();
	let mut in_target_fp = false;
	let mut fp_depth = 0usize;
	let mut depth = 0usize;

	let mut cur_pad: Option<String> = None;
	let mut pad_depth = 0usize;
	let mut cur_net: Option<String> = None;
	let mut cur_fn: Option<String> = None;

	for line in text.lines() {
		let trimmed = line.trim();
		let opens = trimmed.bytes().filter(|&b| b == b'(').count();
		let closes = trimmed.bytes().filter(|&b| b == b')').count();

		if !in_target_fp && trimmed.starts_with("(footprint ") {
			let lower = trimmed.to_ascii_lowercase();
			if lower.contains(&filter) {
				in_target_fp = true;
				fp_depth = depth;
			}
		}

		if in_target_fp {
			if cur_pad.is_none() && trimmed.starts_with("(pad ") {
				cur_pad = extract_first_quoted(trimmed);
				pad_depth = depth;
				cur_net = None;
				cur_fn = None;
			}
			if cur_pad.is_some() {
				if trimmed.starts_with("(net ") {
					cur_net = extract_first_quoted(trimmed);
				} else if trimmed.starts_with("(pinfunction ") {
					cur_fn = extract_first_quoted(trimmed);
				}
			}
		}

		depth = depth + opens - closes;

		if in_target_fp
			&& let Some(pad) = cur_pad.as_ref()
			&& depth <= pad_depth
		{
			let net = cur_net.take().unwrap_or_default();
			let pinfn = cur_fn.take().unwrap_or_default();
			let gpio = extract_gpio_number(&pinfn).or_else(|| extract_gpio_number(&net));
			let is_power_or_nc = net.is_empty()
				|| net.starts_with("unconnected-")
				|| matches!(net.as_str(), "GND" | "+3V3" | "+5V" | "3V3" | "5V");

			if include_power || (gpio.is_some() && !is_power_or_nc) {
				results.push(PcbPinConnection {
					pad: pad.as_str().to_owned(),
					gpio,
					net,
					pinfunction: pinfn,
				});
			}
			cur_pad = None;
		}

		if in_target_fp && depth <= fp_depth {
			in_target_fp = false;
			if !results.is_empty() {
				break;
			}
		}
	}

	if results.is_empty() {
		return Err(format!(
			"no matching '{filter}' footprint pads found in {}",
			pcb_path.display()
		));
	}
	Ok(results)
}

fn extract_first_quoted(s: &str) -> Option<String> {
	let start = s.find('"')? + 1;
	let end = s[start..].find('"')?;
	Some(s[start..start + end].to_owned())
}

/// Extracts `N` from `"...,GPIO4,..."` or `"IO12"`.
pub fn extract_gpio_number(text: &str) -> Option<u8> {
	for token in text.split([',', '/', ' ', '_', '-']) {
		let upper = token.trim().to_ascii_uppercase();
		if let Some(num) = upper
			.strip_prefix("GPIO")
			.or_else(|| upper.strip_prefix("IO"))
			&& !num.is_empty()
			&& num.bytes().all(|b| b.is_ascii_digit())
			&& let Ok(v) = num.parse::<u8>()
		{
			return Some(v);
		}
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn extracts_gpio_from_pinfunction() {
		assert_eq!(
			extract_gpio_number("RTC_GPIO4,GPIO4,TOUCH4,ADC1_CH3_4"),
			Some(4)
		);
		assert_eq!(extract_gpio_number("GPIO46"), Some(46));
		assert_eq!(extract_gpio_number("3V3_2"), None);
	}
}
