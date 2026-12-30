use core::cell::RefCell;
use std::rc::Rc;

use super::error::{ManifestError, OtaError};
use super::image::{ESP_IMAGE_HEADER_LEN, ESP_IMAGE_HEADER_MAGIC};
use super::manifest::{parse_manifest_json, validate_manifest_for_device};
use super::session::{OtaSession, OtaVerification};
use super::storage::{OTA_SECTOR_SIZE, OTA_WRITE_ALIGN, OtaFlashTarget};
use super::verify::Sha256Hasher;

struct MockFlashInner {
	data: std::vec::Vec<u8>,
	erased: std::vec::Vec<bool>,
}

struct MockFlash {
	inner: Rc<RefCell<MockFlashInner>>,
}

impl MockFlash {
	fn new(capacity: usize) -> Self {
		let sectors = capacity / OTA_SECTOR_SIZE;
		Self {
			inner: Rc::new(RefCell::new(MockFlashInner {
				data: std::vec![0xFFu8; capacity],
				erased: std::vec![false; sectors],
			})),
		}
	}

	fn handle(&self) -> Rc<RefCell<MockFlashInner>> {
		Rc::clone(&self.inner)
	}
}

impl OtaFlashTarget for MockFlash {
	fn capacity(&self) -> usize {
		self.inner.borrow().data.len()
	}

	fn erase_sector(&mut self, offset: u32) -> Result<(), OtaError> {
		let off = offset as usize;
		if off % OTA_SECTOR_SIZE != 0 || off + OTA_SECTOR_SIZE > self.capacity() {
			return Err(OtaError::FlashError);
		}
		let mut inner = self.inner.borrow_mut();
		inner.data[off..off + OTA_SECTOR_SIZE].fill(0xFF);
		inner.erased[off / OTA_SECTOR_SIZE] = true;
		Ok(())
	}

	fn write_aligned(&mut self, offset: u32, data: &[u8]) -> Result<(), OtaError> {
		let off = offset as usize;
		if off % OTA_WRITE_ALIGN != 0 || data.len() % OTA_WRITE_ALIGN != 0 {
			return Err(OtaError::InvalidBufferSize);
		}
		let mut inner = self.inner.borrow_mut();
		if off + data.len() > inner.data.len() {
			return Err(OtaError::FlashError);
		}
		let start_sector = off / OTA_SECTOR_SIZE;
		let end_sector = (off + data.len() - 1) / OTA_SECTOR_SIZE;
		for sec in start_sector..=end_sector {
			if !inner.erased[sec] {
				return Err(OtaError::FlashError);
			}
		}
		inner.data[off..off + data.len()].copy_from_slice(data);
		Ok(())
	}

	fn read(&mut self, offset: u32, out: &mut [u8]) -> Result<(), OtaError> {
		let off = offset as usize;
		let inner = self.inner.borrow();
		if off + out.len() > inner.data.len() {
			return Err(OtaError::FlashError);
		}
		out.copy_from_slice(&inner.data[off..off + out.len()]);
		Ok(())
	}
}

struct FlippingMockFlash {
	inner: MockFlash,
	flip_at: Option<usize>,
	flipped: bool,
}

impl OtaFlashTarget for FlippingMockFlash {
	fn capacity(&self) -> usize {
		self.inner.capacity()
	}

	fn erase_sector(&mut self, offset: u32) -> Result<(), OtaError> {
		self.inner.erase_sector(offset)
	}

	fn write_aligned(&mut self, offset: u32, data: &[u8]) -> Result<(), OtaError> {
		self.inner.write_aligned(offset, data)?;
		if let Some(pos) = self.flip_at
			&& !self.flipped
		{
			let mut inner = self.inner.inner.borrow_mut();
			let end = offset as usize + data.len();
			if (offset as usize..end).contains(&pos) {
				inner.data[pos] ^= 0x01;
				self.flipped = true;
			}
		}
		Ok(())
	}

	fn read(&mut self, offset: u32, out: &mut [u8]) -> Result<(), OtaError> {
		self.inner.read(offset, out)
	}
}

fn build_synthetic_esp_image(seg1_len: usize, seg2_len: usize, append_hash: bool) -> std::vec::Vec<u8> {
	let mut img = std::vec::Vec::new();
	let mut hdr = [0u8; ESP_IMAGE_HEADER_LEN];
	hdr[0] = ESP_IMAGE_HEADER_MAGIC;
	hdr[1] = 2;
	hdr[23] = u8::from(append_hash);
	img.extend_from_slice(&hdr);

	// Segment 1
	img.extend_from_slice(&0x3F00_0000u32.to_le_bytes());
	img.extend_from_slice(&(seg1_len as u32).to_le_bytes());
	for i in 0..seg1_len {
		img.push((i.wrapping_mul(31).wrapping_add(7)) as u8);
	}

	// Segment 2
	img.extend_from_slice(&0x4200_0000u32.to_le_bytes());
	img.extend_from_slice(&(seg2_len as u32).to_le_bytes());
	for i in 0..seg2_len {
		img.push((i.wrapping_mul(17).wrapping_add(3)) as u8);
	}

	// Pad for checksum byte to 16-byte boundary.
	let padded_len = (img.len() + 16) & !15;
	img.resize(padded_len, 0x00);

	if append_hash {
		let mut h = Sha256Hasher::new();
		h.update(&img);
		img.extend_from_slice(&h.finalize());
	}
	img
}

fn sha256_of(bytes: &[u8]) -> [u8; 32] {
	let mut h = Sha256Hasher::new();
	h.update(bytes);
	h.finalize()
}

fn to_hex(bytes: &[u8]) -> std::string::String {
	const LUT: &[u8; 16] = b"0123456789abcdef";
	let mut s = std::string::String::with_capacity(bytes.len() * 2);
	for &b in bytes {
		s.push(LUT[(b >> 4) as usize] as char);
		s.push(LUT[(b & 0x0f) as usize] as char);
	}
	s
}

#[cfg(feature = "ota-verify-ed25519")]
fn sign_digest(seed: u8, digest: &[u8; 32]) -> ([u8; 32], [u8; 64]) {
	use ed25519_dalek::{Signer as _, SigningKey};
	let sk = SigningKey::from_bytes(&[seed; 32]);
	let pk = sk.verifying_key().to_bytes();
	let sig = sk.sign(digest).to_bytes();
	(pk, sig)
}

fn make_verification<'a>(
	expected_sha256: [u8; 32],
	expected_size: Option<usize>,
	#[cfg(feature = "ota-verify-ed25519")] pk: &'a [u8; 32],
	#[cfg(feature = "ota-verify-ed25519")] sig: &'a [u8; 64],
) -> OtaVerification<'a> {
	OtaVerification {
		expected_sha256,
		expected_size,
		#[cfg(feature = "ota-verify-ed25519")]
		ed25519_public_key: pk,
		#[cfg(feature = "ota-verify-ed25519")]
		ed25519_signature: sig,
		verify_esp_image_structure: true,
		#[cfg(not(feature = "ota-verify-ed25519"))]
		_marker: core::marker::PhantomData,
	}
}

#[test]
fn session_streams_irregular_chunks_and_verifies_sha256_and_signature() {
	let img = build_synthetic_esp_image(5000, 1236, true);
	let digest = sha256_of(&img);
	#[cfg(feature = "ota-verify-ed25519")]
	let (pk, sig) = sign_digest(0x42, &digest);

	let flash = MockFlash::new(OTA_SECTOR_SIZE * 4);
	let inspect = flash.handle();
	let mut sector_buf = [0u8; OTA_SECTOR_SIZE];
	let mut session = OtaSession::new(flash, &mut sector_buf, Some(img.len())).unwrap();

	let chunk_sizes = [1usize, 7, 16, 513, 4096, 127];
	let mut pos = 0usize;
	let mut idx = 0usize;
	while pos < img.len() {
		let step = chunk_sizes[idx % chunk_sizes.len()].min(img.len() - pos);
		session.write_chunk(&img[pos..pos + step]).unwrap();
		pos += step;
		idx += 1;
	}

	let ver = make_verification(
		digest,
		Some(img.len()),
		#[cfg(feature = "ota-verify-ed25519")]
		&pk,
		#[cfg(feature = "ota-verify-ed25519")]
		&sig,
	);
	let verified = session.finish_and_verify(&ver).unwrap();
	assert_eq!(verified.bytes_written, img.len());
	assert_eq!(verified.sha256, digest);
	assert_eq!(&inspect.borrow().data[..img.len()], img.as_slice());
}

#[test]
fn session_rejects_bad_magic_and_overflow_and_truncation() {
	let mut sector_buf = [0u8; OTA_SECTOR_SIZE];
	let mut bad = OtaSession::new(MockFlash::new(OTA_SECTOR_SIZE * 2), &mut sector_buf, None).unwrap();
	assert_eq!(
		bad.write_chunk(b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x01\x00\x00\x00"),
		Err(OtaError::InvalidImageHeader)
	);

	assert!(matches!(
		OtaSession::new(
			MockFlash::new(OTA_SECTOR_SIZE),
			&mut sector_buf,
			Some(OTA_SECTOR_SIZE + 1),
		),
		Err(OtaError::ImageTooLarge { .. })
	));

	let img = build_synthetic_esp_image(64, 64, true);
	let digest = sha256_of(&img);
	#[cfg(feature = "ota-verify-ed25519")]
	let (pk, sig) = sign_digest(0x11, &digest);
	let mut trunc = OtaSession::new(
		MockFlash::new(OTA_SECTOR_SIZE * 2),
		&mut sector_buf,
		Some(img.len()),
	)
	.unwrap();
	trunc.write_chunk(&img[..img.len() - 4]).unwrap();
	let ver = make_verification(
		digest,
		Some(img.len()),
		#[cfg(feature = "ota-verify-ed25519")]
		&pk,
		#[cfg(feature = "ota-verify-ed25519")]
		&sig,
	);
	assert!(matches!(
		trunc.finish_and_verify(&ver),
		Err(OtaError::SizeMismatch { .. })
	));
}

#[test]
fn session_detects_flash_bitflip_and_corrupted_internal_hash() {
	let img = build_synthetic_esp_image(4200, 100, true);
	let digest = sha256_of(&img);
	#[cfg(feature = "ota-verify-ed25519")]
	let (pk, sig) = sign_digest(0x22, &digest);
	let mut sector_buf = [0u8; OTA_SECTOR_SIZE];

	let flash = FlippingMockFlash {
		inner: MockFlash::new(OTA_SECTOR_SIZE * 4),
		flip_at: Some(128),
		flipped: false,
	};
	let mut session = OtaSession::new(flash, &mut sector_buf, Some(img.len())).unwrap();
	session.write_chunk(&img).unwrap();
	let ver = make_verification(
		digest,
		Some(img.len()),
		#[cfg(feature = "ota-verify-ed25519")]
		&pk,
		#[cfg(feature = "ota-verify-ed25519")]
		&sig,
	);
	assert_eq!(session.finish_and_verify(&ver), Err(OtaError::Sha256Mismatch));

	// Corrupt internal ESP-IDF appended hash, but pass matching outer SHA-256.
	let mut corrupted = img;
	let last = corrupted.len() - 1;
	corrupted[last] ^= 0xFF;
	let outer_digest = sha256_of(&corrupted);
	#[cfg(feature = "ota-verify-ed25519")]
	let (pk2, sig2) = sign_digest(0x22, &outer_digest);
	let mut session2 = OtaSession::new(
		MockFlash::new(OTA_SECTOR_SIZE * 4),
		&mut sector_buf,
		Some(corrupted.len()),
	)
	.unwrap();
	session2.write_chunk(&corrupted).unwrap();
	let ver2 = make_verification(
		outer_digest,
		Some(corrupted.len()),
		#[cfg(feature = "ota-verify-ed25519")]
		&pk2,
		#[cfg(feature = "ota-verify-ed25519")]
		&sig2,
	);
	assert_eq!(
		session2.finish_and_verify(&ver2),
		Err(OtaError::InvalidImageStructure)
	);
}

#[cfg(feature = "ota-verify-ed25519")]
#[test]
fn session_rejects_bad_signature_and_wrong_public_key() {
	let img = build_synthetic_esp_image(256, 128, true);
	let digest = sha256_of(&img);
	let (pk, mut bad_sig) = sign_digest(0x55, &digest);
	let (other_pk, good_sig) = sign_digest(0x99, &digest);
	bad_sig[0] ^= 0x01;

	let mut sector_buf = [0u8; OTA_SECTOR_SIZE];
	let mut s1 = OtaSession::new(MockFlash::new(OTA_SECTOR_SIZE * 2), &mut sector_buf, None).unwrap();
	s1.write_chunk(&img).unwrap();
	let v1 = make_verification(digest, Some(img.len()), &pk, &bad_sig);
	assert_eq!(s1.finish_and_verify(&v1), Err(OtaError::SignatureInvalid));

	let mut s2 = OtaSession::new(MockFlash::new(OTA_SECTOR_SIZE * 2), &mut sector_buf, None).unwrap();
	s2.write_chunk(&img).unwrap();
	let v2 = make_verification(digest, Some(img.len()), &pk, &good_sig);
	assert_eq!(s2.finish_and_verify(&v2), Err(OtaError::SignatureInvalid));
	let _ = other_pk;
}

#[test]
fn manifest_parser_and_device_validation() {
	let sha = [0xABu8; 32];
	let sig = [0xCDu8; 64];
	let json = std::format!(
		r#"{{"version":"1.2.3","chip":"esp32s3","url":"https://updates.example.com/fw.bin","size":4096,"sha256":"{}","signature":"{}","notes":"ignored"}}"#,
		to_hex(&sha),
		to_hex(&sig)
	);
	let manifest = parse_manifest_json(json.as_bytes()).unwrap();
	assert_eq!(manifest.version.as_str(), "1.2.3");
	assert_eq!(manifest.chip.as_str(), "esp32s3");
	assert_eq!(manifest.size, 4096);
	assert_eq!(manifest.sha256, sha);
	assert_eq!(manifest.signature, Some(sig));

	validate_manifest_for_device(&manifest, Some("1.2.2"), "esp32s3", false, 8192).unwrap();
	assert_eq!(
		validate_manifest_for_device(&manifest, Some("1.2.3"), "esp32s3", false, 8192),
		Err(ManifestError::VersionNotNewer)
	);
	validate_manifest_for_device(&manifest, Some("1.2.3"), "esp32s3", true, 8192).unwrap();
	assert_eq!(
		validate_manifest_for_device(&manifest, Some("1.0.0"), "esp32c3", false, 8192),
		Err(ManifestError::ChipMismatch)
	);
	assert_eq!(
		validate_manifest_for_device(&manifest, Some("1.0.0"), "esp32s3", false, 1024),
		Err(ManifestError::ImageTooLarge)
	);

	let missing = br#"{"version":"1.2.3","chip":"esp32s3","url":"https://a/b","size":100}"#;
	assert_eq!(
		parse_manifest_json(missing),
		Err(ManifestError::MissingField("sha256"))
	);
}
