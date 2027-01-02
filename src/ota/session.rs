//! Streaming sector-buffered OTA session with read-back SHA-256 and Ed25519
//! verification.

#[cfg(feature = "ota-verify-ed25519")]
use super::verify::verify_ed25519_digest;
use super::{
	error::OtaError,
	image::{
		ESP_IMAGE_HEADER_LEN, validate_image_header_prefix,
		verify_image_structure_and_internal_hash,
	},
	storage::{OTA_SECTOR_SIZE, OTA_WRITE_ALIGN, OtaFlashTarget},
	verify::{Sha256Hasher, ct_eq_32},
};
use core::marker::PhantomData;

/// Verification policy applied by [`OtaSession::finish_and_verify`] before slot
/// activation.
pub struct OtaVerification<'a> {
	/// Expected SHA-256 digest of the complete `.bin` file.
	pub expected_sha256: [u8; 32],
	/// Optional expected exact byte length of the `.bin` file.
	pub expected_size: Option<usize>,
	/// Ed25519 public key compiled into the firmware.
	#[cfg(feature = "ota-verify-ed25519")]
	pub ed25519_public_key: &'a [u8; 32],
	/// Ed25519 signature over the raw 32-byte `expected_sha256` digest.
	#[cfg(feature = "ota-verify-ed25519")]
	pub ed25519_signature: &'a [u8; 64],
	/// When `true`, validates ESP-IDF image segments and any appended internal
	/// hash.
	pub verify_esp_image_structure: bool,
	/// Lifetime anchor when `ota-verify-ed25519` is disabled.
	#[cfg(not(feature = "ota-verify-ed25519"))]
	pub _marker: PhantomData<&'a ()>,
}

/// Summary returned after an image is written, read back from flash, and
/// verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaVerifiedImage {
	/// Exact number of firmware bytes written and verified.
	pub bytes_written: usize,
	/// Verified SHA-256 digest of the complete image.
	pub sha256: [u8; 32],
}

/// Sector-staged streaming OTA writer over any [`OtaFlashTarget`].
///
/// Erases each 4 KiB flash sector immediately before programming it, keeps
/// writes aligned to [`OTA_WRITE_ALIGN`] (32 bytes, compatible with flash
/// encryption), and verifies both the streaming SHA-256 and a full flash
/// read-back SHA-256 before returning [`OtaVerifiedImage`].
pub struct OtaSession<'a, T: OtaFlashTarget> {
	target: T,
	sector_buf: &'a mut [u8; OTA_SECTOR_SIZE],
	buf_len: usize,
	sector_offset: u32,
	bytes_written: usize,
	expected_size: Option<usize>,
	header_checked: bool,
	hasher: Sha256Hasher,
	_marker: PhantomData<&'a ()>,
}

impl<'a, T: OtaFlashTarget> OtaSession<'a, T> {
	/// Creates a new OTA streaming session targeting the inactive slot
	/// `target`.
	///
	/// Rejects `expected_size` immediately if it exceeds `target.capacity()`.
	pub fn new(
		target: T,
		sector_buf: &'a mut [u8; OTA_SECTOR_SIZE],
		expected_size: Option<usize>,
	) -> Result<Self, OtaError> {
		let capacity = target.capacity();
		if let Some(size) = expected_size {
			if size == 0 {
				return Err(OtaError::InvalidImageHeader);
			}
			if size > capacity {
				return Err(OtaError::ImageTooLarge { size, capacity });
			}
		}
		Ok(Self {
			target,
			sector_buf,
			buf_len: 0,
			sector_offset: 0,
			bytes_written: 0,
			expected_size,
			header_checked: false,
			hasher: Sha256Hasher::new(),
			_marker: PhantomData,
		})
	}

	/// Number of logical firmware bytes accepted so far.
	pub fn bytes_written(&self) -> usize {
		self.bytes_written
	}

	/// Capacity of the underlying target OTA slot, in bytes.
	pub fn capacity(&self) -> usize {
		self.target.capacity()
	}

	fn flush_full_sector(&mut self) -> Result<(), OtaError> {
		self.target.erase_sector(self.sector_offset)?;
		self.target
			.write_aligned(self.sector_offset, &self.sector_buf[..])?;
		self.sector_offset = self
			.sector_offset
			.checked_add(OTA_SECTOR_SIZE as u32)
			.ok_or(OtaError::FlashError)?;
		self.buf_len = 0;
		Ok(())
	}

	/// Appends the next chunk of firmware bytes to the streaming session.
	///
	/// Fails fast if the image header does not match ESP-IDF magic `0xE9` or if
	/// the size exceeds the slot capacity or `expected_size`.
	pub fn write_chunk(&mut self, mut data: &[u8]) -> Result<(), OtaError> {
		let capacity = self.target.capacity();
		let new_total =
			self.bytes_written
				.checked_add(data.len())
				.ok_or(OtaError::ImageTooLarge {
					size: usize::MAX,
					capacity,
				})?;
		if new_total > capacity {
			return Err(OtaError::ImageTooLarge {
				size: new_total,
				capacity,
			});
		}
		if let Some(expected) = self.expected_size
			&& new_total > expected
		{
			return Err(OtaError::SizeMismatch {
				expected,
				actual: new_total,
			});
		}

		while !data.is_empty() {
			let space = OTA_SECTOR_SIZE - self.buf_len;
			let take = space.min(data.len());
			self.sector_buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
			self.buf_len += take;
			self.bytes_written += take;
			self.hasher.update(&data[..take]);
			data = &data[take..];

			if !self.header_checked
				&& self.sector_offset == 0
				&& self.buf_len >= ESP_IMAGE_HEADER_LEN
			{
				validate_image_header_prefix(&self.sector_buf[..ESP_IMAGE_HEADER_LEN])?;
				self.header_checked = true;
			}

			if self.buf_len == OTA_SECTOR_SIZE {
				self.flush_full_sector()?;
			}
		}

		Ok(())
	}

	/// Flushes any trailing partial sector (padded with `0xFF` to
	/// [`OTA_WRITE_ALIGN`]), verifies the streaming SHA-256, re-reads every
	/// written byte from flash to compute a second SHA-256, optionally
	/// validates the ESP-IDF image layout and internal hash, and verifies the
	/// Ed25519 signature when `ota-verify-ed25519` is enabled.
	pub fn finish_and_verify(
		mut self,
		verification: &OtaVerification<'_>,
	) -> Result<OtaVerifiedImage, OtaError> {
		if self.bytes_written == 0 {
			return Err(OtaError::InvalidImageHeader);
		}
		if !self.header_checked {
			return Err(OtaError::InvalidImageHeader);
		}
		if let Some(expected) = verification.expected_size.or(self.expected_size)
			&& self.bytes_written != expected
		{
			return Err(OtaError::SizeMismatch {
				expected,
				actual: self.bytes_written,
			});
		}

		if self.buf_len > 0 {
			let align_mask = OTA_WRITE_ALIGN - 1;
			let aligned_len = (self.buf_len + align_mask) & !align_mask;
			self.sector_buf[self.buf_len..aligned_len].fill(0xFF);
			self.target.erase_sector(self.sector_offset)?;
			self.target
				.write_aligned(self.sector_offset, &self.sector_buf[..aligned_len])?;
			self.buf_len = 0;
		}

		// 1. Fail fast on streaming SHA-256 mismatch.
		let stream_digest = self.hasher.finalize();
		if !ct_eq_32(&stream_digest, &verification.expected_sha256) {
			return Err(OtaError::Sha256Mismatch);
		}

		// 2. Full flash read-back SHA-256 verification (catches flash
		//    write/bit-flip errors).
		let mut readback_hasher = Sha256Hasher::new();
		let mut offset = 0usize;
		while offset < self.bytes_written {
			let n = (self.bytes_written - offset).min(OTA_SECTOR_SIZE);
			self.target.read(offset as u32, &mut self.sector_buf[..n])?;
			readback_hasher.update(&self.sector_buf[..n]);
			offset += n;
		}
		let readback_digest = readback_hasher.finalize();
		if !ct_eq_32(&readback_digest, &verification.expected_sha256) {
			return Err(OtaError::Sha256Mismatch);
		}

		// 3. Structural ESP-IDF image verification + appended internal digest
		//    check.
		if verification.verify_esp_image_structure {
			let _ = verify_image_structure_and_internal_hash(self.bytes_written, |off, dst| {
				self.target.read(off, dst)
			})?;
		}

		// 4. Asymmetric Ed25519 signature check over the verified 32-byte
		//    SHA-256 digest.
		#[cfg(feature = "ota-verify-ed25519")]
		verify_ed25519_digest(
			verification.ed25519_public_key,
			&readback_digest,
			verification.ed25519_signature,
		)?;

		Ok(OtaVerifiedImage {
			bytes_written: self.bytes_written,
			sha256: readback_digest,
		})
	}
}
