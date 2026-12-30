//! Allocation-free flat JSON manifest parser and device compatibility checks.
//!
//! Expected manifest shape:
//! ```json
//! {
//!   "version": "1.2.0",
//!   "chip": "esp32s3",
//!   "url": "https://updates.example.com/fw-1.2.0.bin",
//!   "size": 1248512,
//!   "sha256": "<64 hex chars>",
//!   "signature": "<128 hex chars, optional in parser / required by ota-http>"
//! }
//! ```

use heapless::String;

use super::error::ManifestError;
use super::verify::{parse_hex_32, parse_hex_64};

/// Maximum version string length in a manifest.
pub const MAX_MANIFEST_VERSION_LEN: usize = 32;

/// Maximum chip identifier length in a manifest.
pub const MAX_MANIFEST_CHIP_LEN: usize = 16;

/// Maximum firmware URL length in a manifest.
pub const MAX_MANIFEST_URL_LEN: usize = 256;

/// Parsed `major.minor.patch` semantic version used for anti-downgrade checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
	/// Major version number.
	pub major: u16,
	/// Minor version number.
	pub minor: u16,
	/// Patch version number.
	pub patch: u16,
}

/// Parses a `major.minor.patch` string (with optional leading `v`).
pub fn parse_semver(input: &str) -> Result<SemVer, ManifestError> {
	let trimmed = input.strip_prefix('v').unwrap_or(input);
	let mut parts = trimmed.split('.');
	let major = parts
		.next()
		.ok_or(ManifestError::InvalidField("version"))?
		.parse::<u16>()
		.map_err(|_| ManifestError::InvalidField("version"))?;
	let minor = parts
		.next()
		.ok_or(ManifestError::InvalidField("version"))?
		.parse::<u16>()
		.map_err(|_| ManifestError::InvalidField("version"))?;
	let patch = parts
		.next()
		.ok_or(ManifestError::InvalidField("version"))?
		.parse::<u16>()
		.map_err(|_| ManifestError::InvalidField("version"))?;
	if parts.next().is_some() {
		return Err(ManifestError::InvalidField("version"));
	}
	Ok(SemVer {
		major,
		minor,
		patch,
	})
}

/// Validated release metadata parsed from a flat JSON OTA manifest.
#[derive(Debug, PartialEq, Eq)]
pub struct OtaManifest {
	/// Release semantic version string.
	pub version: String<MAX_MANIFEST_VERSION_LEN>,
	/// Target chip identifier (e.g. `esp32s3`, `esp32c3`).
	pub chip: String<MAX_MANIFEST_CHIP_LEN>,
	/// Firmware binary download URL.
	pub url: String<MAX_MANIFEST_URL_LEN>,
	/// Exact firmware `.bin` size in bytes.
	pub size: u32,
	/// Expected SHA-256 digest of the complete `.bin` file.
	pub sha256: [u8; 32],
	/// Optional Ed25519 signature over the raw 32-byte `sha256` digest.
	pub signature: Option<[u8; 64]>,
}

struct JsonCursor<'a> {
	bytes: &'a [u8],
	pos: usize,
}

impl<'a> JsonCursor<'a> {
	fn new(bytes: &'a [u8]) -> Self {
		Self { bytes, pos: 0 }
	}

	fn skip_ws(&mut self) {
		while self.pos < self.bytes.len() {
			match self.bytes[self.pos] {
				b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
				_ => break,
			}
		}
	}

	fn peek(&self) -> Option<u8> {
		self.bytes.get(self.pos).copied()
	}

	fn expect_byte(&mut self, ch: u8) -> Result<(), ManifestError> {
		self.skip_ws();
		if self.peek() == Some(ch) {
			self.pos += 1;
			Ok(())
		} else {
			Err(ManifestError::InvalidJson)
		}
	}

	fn parse_string_into<const N: usize>(
		&mut self,
		field: &'static str,
	) -> Result<String<N>, ManifestError> {
		self.skip_ws();
		if self.peek() != Some(b'"') {
			return Err(ManifestError::InvalidField(field));
		}
		self.pos += 1;
		let mut out = String::<N>::new();
		while self.pos < self.bytes.len() {
			let b = self.bytes[self.pos];
			self.pos += 1;
			match b {
				b'"' => return Ok(out),
				b'\\' => {
					let esc = *self
						.bytes
						.get(self.pos)
						.ok_or(ManifestError::InvalidJson)?;
					self.pos += 1;
					let ch = match esc {
						b'"' => '"',
						b'\\' => '\\',
						b'/' => '/',
						b'b' => '\x08',
						b'f' => '\x0c',
						b'n' => '\n',
						b'r' => '\r',
						b't' => '\t',
						_ => return Err(ManifestError::InvalidJson),
					};
					out.push(ch)
						.map_err(|_| ManifestError::FieldTooLong(field))?;
				}
				0x00..=0x1f => return Err(ManifestError::InvalidJson),
				_ => {
					if b.is_ascii() {
						out.push(b as char)
							.map_err(|_| ManifestError::FieldTooLong(field))?;
					} else {
						// Copy multi-byte UTF-8 sequence starting at `pos - 1`.
						let start = self.pos - 1;
						let rest = &self.bytes[start..];
						let Ok(s) = core::str::from_utf8(rest) else {
							let ch_len = if b & 0xE0 == 0xC0 {
								2
							} else if b & 0xF0 == 0xE0 {
								3
							} else if b & 0xF8 == 0xF0 {
								4
							} else {
								return Err(ManifestError::InvalidJson);
							};
							if start + ch_len > self.bytes.len() {
								return Err(ManifestError::InvalidJson);
							}
							let slice = core::str::from_utf8(&self.bytes[start..start + ch_len])
								.map_err(|_| ManifestError::InvalidJson)?;
							out.push_str(slice)
								.map_err(|_| ManifestError::FieldTooLong(field))?;
							self.pos = start + ch_len;
							continue;
						};
						let Some(ch) = s.chars().next() else {
							return Err(ManifestError::InvalidJson);
						};
						out.push(ch)
							.map_err(|_| ManifestError::FieldTooLong(field))?;
						self.pos = start + ch.len_utf8();
					}
				}
			}
		}
		Err(ManifestError::InvalidJson)
	}

	fn parse_u32(&mut self, field: &'static str) -> Result<u32, ManifestError> {
		self.skip_ws();
		let start = self.pos;
		while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
			self.pos += 1;
		}
		if self.pos == start {
			return Err(ManifestError::InvalidField(field));
		}
		let text = core::str::from_utf8(&self.bytes[start..self.pos])
			.map_err(|_| ManifestError::InvalidField(field))?;
		text.parse::<u32>()
			.map_err(|_| ManifestError::InvalidField(field))
	}

	fn skip_primitive_or_string(&mut self) -> Result<(), ManifestError> {
		self.skip_ws();
		match self.peek() {
			Some(b'"') => {
				self.pos += 1;
				while self.pos < self.bytes.len() {
					let b = self.bytes[self.pos];
					self.pos += 1;
					if b == b'\\' {
						self.pos += 1;
					} else if b == b'"' {
						return Ok(());
					}
				}
				Err(ManifestError::InvalidJson)
			}
			Some(b'-' | b'0'..=b'9') => {
				while self.pos < self.bytes.len() {
					match self.bytes[self.pos] {
						b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9' => self.pos += 1,
						_ => break,
					}
				}
				Ok(())
			}
			Some(b't') if self.bytes[self.pos..].starts_with(b"true") => {
				self.pos += 4;
				Ok(())
			}
			Some(b'f') if self.bytes[self.pos..].starts_with(b"false") => {
				self.pos += 5;
				Ok(())
			}
			Some(b'n') if self.bytes[self.pos..].starts_with(b"null") => {
				self.pos += 4;
				Ok(())
			}
			_ => Err(ManifestError::InvalidJson),
		}
	}
}

/// Parses a flat JSON OTA manifest without heap allocation.
///
/// Unknown scalar/string fields are skipped for forward compatibility.
pub fn parse_manifest_json(bytes: &[u8]) -> Result<OtaManifest, ManifestError> {
	let mut cur = JsonCursor::new(bytes);
	cur.expect_byte(b'{')?;
	cur.skip_ws();

	let mut version: Option<String<MAX_MANIFEST_VERSION_LEN>> = None;
	let mut chip: Option<String<MAX_MANIFEST_CHIP_LEN>> = None;
	let mut url: Option<String<MAX_MANIFEST_URL_LEN>> = None;
	let mut size: Option<u32> = None;
	let mut sha256: Option<[u8; 32]> = None;
	let mut signature: Option<[u8; 64]> = None;

	if cur.peek() != Some(b'}') {
		loop {
			let key = cur.parse_string_into::<32>("key")?;
			cur.expect_byte(b':')?;
			match key.as_str() {
				"version" => {
					version = Some(cur.parse_string_into::<MAX_MANIFEST_VERSION_LEN>("version")?);
				}
				"chip" => {
					chip = Some(cur.parse_string_into::<MAX_MANIFEST_CHIP_LEN>("chip")?);
				}
				"url" => {
					url = Some(cur.parse_string_into::<MAX_MANIFEST_URL_LEN>("url")?);
				}
				"size" => {
					size = Some(cur.parse_u32("size")?);
				}
				"sha256" => {
					let hex = cur.parse_string_into::<64>("sha256")?;
					let digest = parse_hex_32(hex.as_str())
						.map_err(|_| ManifestError::InvalidField("sha256"))?;
					sha256 = Some(digest);
				}
				"signature" => {
					cur.skip_ws();
					if cur.bytes[cur.pos..].starts_with(b"null") {
						cur.pos += 4;
						signature = None;
					} else {
						let hex = cur.parse_string_into::<128>("signature")?;
						let sig = parse_hex_64(hex.as_str())
							.map_err(|_| ManifestError::InvalidField("signature"))?;
						signature = Some(sig);
					}
				}
				_ => cur.skip_primitive_or_string()?,
			}
			cur.skip_ws();
			match cur.peek() {
				Some(b',') => {
					cur.pos += 1;
				}
				Some(b'}') => break,
				_ => return Err(ManifestError::InvalidJson),
			}
		}
	}

	cur.expect_byte(b'}')?;
	cur.skip_ws();
	if cur.pos != cur.bytes.len() {
		return Err(ManifestError::InvalidJson);
	}

	let version = version.ok_or(ManifestError::MissingField("version"))?;
	let chip = chip.ok_or(ManifestError::MissingField("chip"))?;
	let url = url.ok_or(ManifestError::MissingField("url"))?;
	let size = size.ok_or(ManifestError::MissingField("size"))?;
	let sha256 = sha256.ok_or(ManifestError::MissingField("sha256"))?;

	if size == 0 {
		return Err(ManifestError::InvalidField("size"));
	}
	let _ = parse_semver(version.as_str())?;

	Ok(OtaManifest {
		version,
		chip,
		url,
		size,
		sha256,
		signature,
	})
}

/// Validates manifest compatibility against the running device before starting download.
pub fn validate_manifest_for_device(
	manifest: &OtaManifest,
	current_version: Option<&str>,
	expected_chip: &str,
	allow_downgrade: bool,
	slot_capacity: usize,
) -> Result<(), ManifestError> {
	if !manifest.chip.as_str().eq_ignore_ascii_case(expected_chip) {
		return Err(ManifestError::ChipMismatch);
	}
	if (manifest.size as usize) > slot_capacity {
		return Err(ManifestError::ImageTooLarge);
	}
	let target_ver = parse_semver(manifest.version.as_str())?;
	if !allow_downgrade && let Some(current) = current_version {
		let cur_ver = parse_semver(current)?;
		if target_ver <= cur_ver {
			return Err(ManifestError::VersionNotNewer);
		}
	}
	Ok(())
}
