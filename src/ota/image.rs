//! Hardware-agnostic ESP-IDF application image header and structure validation.

use super::error::OtaError;
use super::verify::{Sha256Hasher, ct_eq_32};

/// Magic byte starting every ESP-IDF application image header.
pub const ESP_IMAGE_HEADER_MAGIC: u8 = 0xE9;

/// Fixed size of the ESP-IDF common image header, in bytes.
pub const ESP_IMAGE_HEADER_LEN: usize = 24;

/// Maximum number of segments allowed in an ESP-IDF image header.
pub const ESP_IMAGE_MAX_SEGMENTS: u8 = 16;

/// Size of the optional appended SHA-256 validation digest, in bytes.
pub const ESP_IMAGE_HASH_LEN: usize = 32;

const MAX_IMAGE_LEN: usize = 16 * 1024 * 1024;
const HASH_CHUNK_LEN: usize = 256;

/// Parsed layout summary of a verified ESP-IDF application image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EspImageLayout {
	/// Exact byte length of the image including header, segments, checksum padding,
	/// and optional appended SHA-256 digest.
	pub image_len: usize,
	/// Whether the image header sets `hash_appended != 0`.
	pub hash_appended: bool,
	/// Appended ESP-IDF validation SHA-256 digest (all zeroes when absent).
	pub appended_hash: [u8; ESP_IMAGE_HASH_LEN],
}

/// Validates the first 24 bytes of an ESP-IDF application image.
///
/// Rejects raw ELF files, HTML error pages, empty payloads, and images with an
/// invalid segment count before writing the rest of the download.
pub fn validate_image_header_prefix(first_bytes: &[u8]) -> Result<(), OtaError> {
	if first_bytes.len() < ESP_IMAGE_HEADER_LEN {
		return Err(OtaError::InvalidImageHeader);
	}
	if first_bytes[0] != ESP_IMAGE_HEADER_MAGIC {
		return Err(OtaError::InvalidImageHeader);
	}
	let segment_count = first_bytes[1];
	if !(1..=ESP_IMAGE_MAX_SEGMENTS).contains(&segment_count) {
		return Err(OtaError::InvalidImageHeader);
	}
	Ok(())
}

/// Walks an image stored in flash via `read_at`, checks segment bounds, checksum
/// padding alignment, exact image length, and verifies the internal appended
/// SHA-256 digest when present.
///
/// Note that the internal ESP-IDF digest covers `image_len - 32` bytes (excluding
/// itself), whereas `sha256sum firmware.bin` covers all `image_len` bytes.
pub fn verify_image_structure_and_internal_hash<R>(
	total_written: usize,
	mut read_at: R,
) -> Result<EspImageLayout, OtaError>
where
	R: FnMut(u32, &mut [u8]) -> Result<(), OtaError>,
{
	if !(ESP_IMAGE_HEADER_LEN..=MAX_IMAGE_LEN).contains(&total_written) {
		return Err(OtaError::InvalidImageStructure);
	}

	let mut hdr = [0u8; ESP_IMAGE_HEADER_LEN];
	read_at(0, &mut hdr)?;
	validate_image_header_prefix(&hdr)?;

	let segment_count = hdr[1];
	let mut image_len = ESP_IMAGE_HEADER_LEN;

	for _ in 0..segment_count {
		if image_len
			.checked_add(8)
			.is_none_or(|end| end > total_written)
		{
			return Err(OtaError::InvalidImageStructure);
		}
		let mut seg_hdr = [0u8; 8];
		read_at(image_len as u32, &mut seg_hdr)?;
		let data_len =
			u32::from_le_bytes([seg_hdr[4], seg_hdr[5], seg_hdr[6], seg_hdr[7]]) as usize;
		if !data_len.is_multiple_of(4) || data_len >= MAX_IMAGE_LEN {
			return Err(OtaError::InvalidImageStructure);
		}
		image_len = image_len
			.checked_add(8)
			.and_then(|v| v.checked_add(data_len))
			.ok_or(OtaError::InvalidImageStructure)?;
		if image_len > total_written {
			return Err(OtaError::InvalidImageStructure);
		}
	}

	// Checksum byte plus padding to the next 16-byte boundary.
	image_len = image_len
		.checked_add(16)
		.ok_or(OtaError::InvalidImageStructure)?
		& !15;
	if image_len > total_written {
		return Err(OtaError::InvalidImageStructure);
	}

	let hash_appended = hdr[23] != 0;
	let mut appended_hash = [0u8; ESP_IMAGE_HASH_LEN];
	if hash_appended {
		let content_len = image_len;
		image_len = image_len
			.checked_add(ESP_IMAGE_HASH_LEN)
			.ok_or(OtaError::InvalidImageStructure)?;
		if image_len != total_written {
			return Err(OtaError::InvalidImageStructure);
		}

		read_at(content_len as u32, &mut appended_hash)?;

		let mut hasher = Sha256Hasher::new();
		let mut chunk = [0u8; HASH_CHUNK_LEN];
		let mut offset = 0usize;
		while offset < content_len {
			let n = (content_len - offset).min(chunk.len());
			read_at(offset as u32, &mut chunk[..n])?;
			hasher.update(&chunk[..n]);
			offset += n;
		}
		let computed = hasher.finalize();
		if !ct_eq_32(&computed, &appended_hash) {
			return Err(OtaError::InvalidImageStructure);
		}
	} else if image_len != total_written {
		return Err(OtaError::InvalidImageStructure);
	}

	Ok(EspImageLayout {
		image_len,
		hash_appended,
		appended_hash,
	})
}
