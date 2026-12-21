//! Host-side off-device simulation helpers for hardware-agnostic `sdk-firmware`
//! modules (`led::color`, `led::brightness`, `display::text::scroll`,
//! `net::http`).

/// Parses `#RRGGBB`, `#RGB`, `0xRRGGBB`, or common color names into `(r, g,
/// b)`.
pub fn parse_rgb(raw: &str) -> Result<(u8, u8, u8), String> {
	let s = raw.trim().to_ascii_lowercase();
	let named = match s.as_str() {
		"black" => Some((0, 0, 0)),
		"white" => Some((255, 255, 255)),
		"red" => Some((255, 0, 0)),
		"green" => Some((0, 255, 0)),
		"blue" => Some((0, 0, 255)),
		"orange" => Some((255, 165, 0)),
		"yellow" => Some((255, 255, 0)),
		"cyan" => Some((0, 255, 255)),
		"magenta" => Some((255, 0, 255)),
		_ => None,
	};
	if let Some(rgb) = named {
		return Ok(rgb);
	}

	let hex = s
		.strip_prefix('#')
		.or_else(|| s.strip_prefix("0x"))
		.unwrap_or(s.as_str());

	if hex.len() == 6
		&& let Ok(v) = u32::from_str_radix(hex, 16)
	{
		return Ok(((v >> 16) as u8, (v >> 8) as u8, v as u8));
	}
	if hex.len() == 3
		&& let Ok(v) = u16::from_str_radix(hex, 16)
	{
		let r = ((v >> 8) & 0xF) as u8;
		let g = ((v >> 4) & 0xF) as u8;
		let b = (v & 0xF) as u8;
		return Ok((r * 17, g * 17, b * 17));
	}
	Err(format!(
		"invalid color '{raw}' (expected #RRGGBB, #RGB, 0xRRGGBB, or color name)"
	))
}

/// Computes gamma-corrected PWM duty for `value` in `0..=max_val`.
pub fn gamma_duty(value: u32, max_val: u32, gamma: f64) -> u32 {
	if max_val == 0 || value == 0 {
		return 0;
	}
	let norm = (value.min(max_val) as f64) / (max_val as f64);
	(norm.powf(gamma) * (max_val as f64)).round() as u32
}

/// Simulates `Scroller` frames for a list of ASCII items on a `width`-char
/// grid.
pub fn simulate_scroll(
	items: &[String],
	width: usize,
	pause_ticks: usize,
	steps: usize,
) -> Vec<String> {
	if items.is_empty() || width == 0 {
		return Vec::new();
	}
	let mut frames = Vec::with_capacity(steps);
	let mut item_idx = 0usize;
	let mut offset = 0usize;
	let mut pause = pause_ticks;

	for _ in 0..steps {
		let text = items[item_idx].as_str();
		let slice: String = text.chars().skip(offset).take(width).collect();
		frames.push(format!("{slice:<width$}"));

		if pause > 0 {
			pause -= 1;
			continue;
		}
		let len = text.chars().count();
		if len > width && offset + width < len {
			offset += 1;
		} else {
			offset = 0;
			item_idx = (item_idx + 1) % items.len();
			pause = pause_ticks;
		}
	}
	frames
}

/// Validates a raw HTTP/1.1 request using `sdk-firmware::net::http` rules.
pub fn validate_http_request(raw: &str) -> Result<(String, String, usize), String> {
	let normalized = raw.replace("\\r\\n", "\r\n");
	let Some((head, body)) = normalized.split_once("\r\n\r\n") else {
		return Err("incomplete HTTP request: missing CRLFCRLF header terminator".to_owned());
	};
	let mut lines = head.split("\r\n");
	let Some(req_line) = lines.next() else {
		return Err("empty request line".to_owned());
	};
	let parts: Vec<&str> = req_line.split_whitespace().collect();
	if parts.len() != 3 || !parts[2].starts_with("HTTP/1.") {
		return Err(format!("invalid request line: '{req_line}'"));
	}

	let mut content_len: Option<usize> = None;
	for hdr in lines {
		let Some((name, val)) = hdr.split_once(':') else {
			return Err(format!("malformed header: '{hdr}'"));
		};
		let lname = name.trim().to_ascii_lowercase();
		if lname == "transfer-encoding" {
			return Err("Transfer-Encoding is rejected by bounded parser".to_owned());
		}
		if lname == "content-length" {
			if content_len.is_some() {
				return Err("duplicate Content-Length header rejected".to_owned());
			}
			let parsed: usize = val
				.trim()
				.parse()
				.map_err(|_| format!("invalid Content-Length '{}'", val.trim()))?;
			content_len = Some(parsed);
		}
	}

	let expected = content_len.unwrap_or(0);
	if body.len() < expected {
		return Err(format!(
			"truncated body: got {} bytes, Content-Length={expected}",
			body.len()
		));
	}
	Ok((parts[0].to_owned(), parts[1].to_owned(), expected))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_colors_and_validates_http() {
		assert_eq!(parse_rgb("#f80").expect("hex"), (255, 136, 0));
		let (m, p, len) = validate_http_request("GET /status HTTP/1.1\r\nHost: aube\r\n\r\n")
			.expect("valid http");
		assert_eq!((m.as_str(), p.as_str(), len), ("GET", "/status", 0));
	}
}
