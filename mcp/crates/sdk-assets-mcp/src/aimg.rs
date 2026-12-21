//! `AIMG` binary asset pack builder and inspector for
//! `sdk-firmware::media::assets`.

use std::{fs, path::Path};

/// 4-byte magic header for `sdk-firmware` asset packs.
pub const MAGIC: &[u8; 4] = b"AIMG";

/// Supported format version.
pub const FORMAT_VERSION: u16 = 1;

/// Header + entry binary sizes.
pub const HEADER_BYTES: usize = 8;
/// Size of one entry in the `AIMG` index table.
pub const ENTRY_BYTES: usize = 16;

/// Image encoding code matching `sdk_firmware::media::assets::ImageFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ImageFormat {
	/// GIF animation (`*.gif`).
	Gif = 1,
	/// 1-bit BMP (`*.bmp`).
	Bmp1Bit = 2,
	/// MSB-first packed monochrome raw (`*.raw`, `*.bin`).
	RawMono = 3,
}

impl ImageFormat {
	/// Infers format from a file extension.
	pub fn from_extension(ext: &str) -> Option<Self> {
		match ext.to_ascii_lowercase().as_str() {
			"gif" => Some(Self::Gif),
			"bmp" => Some(Self::Bmp1Bit),
			"raw" | "bin" => Some(Self::RawMono),
			_ => None,
		}
	}

	/// Human label.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Gif => "Gif",
			Self::Bmp1Bit => "Bmp1Bit",
			Self::RawMono => "RawMono",
		}
	}
}

/// Parsed entry from an `AIMG` pack.
#[derive(Debug, PartialEq, Eq)]
pub struct PackedEntry {
	/// Numeric asset ID.
	pub id: u32,
	/// Constant name derived from filename.
	pub const_name: String,
	/// Offset relative to pack start.
	pub offset: u32,
	/// Payload length in bytes.
	pub length: u32,
	/// Image encoding.
	pub format: ImageFormat,
	/// Flag byte.
	pub flags: u8,
}

/// Packs all `.gif`/`.bmp`/`.raw`/`.bin` files in `input_dir` into an `AIMG`
/// byte buffer and returns `(bytes, entries)`.
pub fn pack_directory(input_dir: &Path) -> Result<(Vec<u8>, Vec<PackedEntry>), String> {
	if !input_dir.is_dir() {
		return Err(format!(
			"input_dir '{}' is not a directory",
			input_dir.display()
		));
	}
	let mut paths: Vec<_> = fs::read_dir(input_dir)
		.map_err(|e| format!("failed to read {}: {e}", input_dir.display()))?
		.filter_map(Result::ok)
		.map(|e| e.path())
		.filter(|p| p.is_file())
		.collect();
	paths.sort();

	let mut raw_items = Vec::new();
	for path in paths {
		let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
			continue;
		};
		let Some(fmt) = ImageFormat::from_extension(ext) else {
			continue;
		};
		let data =
			fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
		let stem = path
			.file_stem()
			.and_then(|s| s.to_str())
			.unwrap_or("ASSET")
			.chars()
			.map(|c| {
				if c.is_ascii_alphanumeric() {
					c.to_ascii_uppercase()
				} else {
					'_'
				}
			})
			.collect::<String>();
		raw_items.push((stem, fmt, data));
	}

	if raw_items.is_empty() {
		return Err(format!(
			"no .gif/.bmp/.raw/.bin assets found in {}",
			input_dir.display()
		));
	}

	let entry_count = u16::try_from(raw_items.len())
		.map_err(|_| "too many assets for u16 entry count".to_owned())?;
	let table_len = HEADER_BYTES + raw_items.len() * ENTRY_BYTES;
	let total_payload: usize = raw_items.iter().map(|(_, _, d)| d.len()).sum();
	let mut out = Vec::with_capacity(table_len + total_payload);

	out.extend_from_slice(MAGIC);
	out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
	out.extend_from_slice(&entry_count.to_le_bytes());

	let mut cursor =
		u32::try_from(table_len).map_err(|_| "asset table exceeds u32 offset".to_owned())?;
	let mut entries = Vec::with_capacity(raw_items.len());

	for (idx, (const_name, fmt, data)) in raw_items.iter().enumerate() {
		let id = idx as u32;
		let len = u32::try_from(data.len())
			.map_err(|_| format!("asset '{const_name}' exceeds u32 length"))?;
		out.extend_from_slice(&id.to_le_bytes());
		out.extend_from_slice(&cursor.to_le_bytes());
		out.extend_from_slice(&len.to_le_bytes());
		out.push(*fmt as u8);
		out.push(0);
		out.extend_from_slice(&[0u8; 2]);
		entries.push(PackedEntry {
			id,
			const_name: const_name.as_str().to_owned(),
			offset: cursor,
			length: len,
			format: *fmt,
			flags: 0,
		});
		cursor = cursor
			.checked_add(len)
			.ok_or_else(|| "asset pack exceeds 4 GiB".to_owned())?;
	}

	for (_, _, data) in raw_items {
		out.extend_from_slice(&data);
	}

	Ok((out, entries))
}

/// Parses and validates an existing `AIMG` binary buffer.
pub fn inspect_pack(bytes: &[u8]) -> Result<Vec<PackedEntry>, String> {
	if bytes.len() < HEADER_BYTES || &bytes[0..4] != MAGIC {
		return Err("invalid AIMG header (expected 'AIMG' magic)".to_owned());
	}
	let version = u16::from_le_bytes([bytes[4], bytes[5]]);
	if version != FORMAT_VERSION {
		return Err(format!("unsupported AIMG version {version}"));
	}
	let count = usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
	let table_end = HEADER_BYTES + count * ENTRY_BYTES;
	if bytes.len() < table_end {
		return Err("truncated AIMG entry table".to_owned());
	}

	let mut entries = Vec::with_capacity(count);
	for i in 0..count {
		let base = HEADER_BYTES + i * ENTRY_BYTES;
		let id = u32::from_le_bytes([
			bytes[base],
			bytes[base + 1],
			bytes[base + 2],
			bytes[base + 3],
		]);
		let offset = u32::from_le_bytes([
			bytes[base + 4],
			bytes[base + 5],
			bytes[base + 6],
			bytes[base + 7],
		]);
		let length = u32::from_le_bytes([
			bytes[base + 8],
			bytes[base + 9],
			bytes[base + 10],
			bytes[base + 11],
		]);
		let fmt = match bytes[base + 12] {
			1 => ImageFormat::Gif,
			2 => ImageFormat::Bmp1Bit,
			3 => ImageFormat::RawMono,
			other => return Err(format!("entry {id}: unknown ImageFormat {other}")),
		};
		let flags = bytes[base + 13];
		let end = (offset as usize)
			.checked_add(length as usize)
			.ok_or_else(|| format!("entry {id}: offset overflow"))?;
		if end > bytes.len() {
			return Err(format!(
				"entry {id}: payload out of bounds ({end} > {})",
				bytes.len()
			));
		}
		entries.push(PackedEntry {
			id,
			const_name: format!("ASSET_{id}"),
			offset,
			length,
			format: fmt,
			flags,
		});
	}
	Ok(entries)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn roundtrips_aimg_header_and_entries() {
		let mut buf = Vec::new();
		buf.extend_from_slice(MAGIC);
		buf.extend_from_slice(&1u16.to_le_bytes());
		buf.extend_from_slice(&1u16.to_le_bytes());
		buf.extend_from_slice(&0u32.to_le_bytes());
		buf.extend_from_slice(&24u32.to_le_bytes());
		buf.extend_from_slice(&4u32.to_le_bytes());
		buf.push(3);
		buf.push(0);
		buf.extend_from_slice(&[0u8; 2]);
		buf.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);

		let parsed = inspect_pack(&buf).expect("valid aimg");
		assert_eq!(parsed.len(), 1);
		assert_eq!(parsed[0].format, ImageFormat::RawMono);
		assert_eq!(parsed[0].length, 4);
	}
}
