//! Cryptographic hashing, constant-time comparison, hex decoding, and Ed25519
//! verification.
//!
//! When `ota-verify-ed25519` is enabled, signatures are verified using strict
//! Ed25519 over the **raw 32-byte SHA-256 digest of the complete `.bin` file**
//! (i.e. `message = sha256(firmware.bin)`).

use super::error::OtaError;
use sha2::{Digest as _, Sha256};

/// Constant-time equality comparison for 32-byte digests.
pub fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
	let mut diff = 0u8;
	for i in 0..32 {
		diff |= a[i] ^ b[i];
	}
	diff == 0
}

fn hex_nibble(byte: u8) -> Result<u8, OtaError> {
	match byte {
		b'0'..=b'9' => Ok(byte - b'0'),
		b'a'..=b'f' => Ok(byte - b'a' + 10),
		b'A'..=b'F' => Ok(byte - b'A' + 10),
		_ => Err(OtaError::Sha256Mismatch),
	}
}

fn parse_hex_exact<const N: usize>(hex: &str) -> Result<[u8; N], OtaError> {
	let bytes = hex.as_bytes();
	if bytes.len() != N * 2 {
		return Err(OtaError::Sha256Mismatch);
	}
	let mut out = [0u8; N];
	for i in 0..N {
		let hi = hex_nibble(bytes[i * 2])?;
		let lo = hex_nibble(bytes[i * 2 + 1])?;
		out[i] = (hi << 4) | lo;
	}
	Ok(out)
}

/// Decodes a 64-character hex string into a 32-byte SHA-256 digest
/// (case-insensitive).
pub fn parse_hex_32(hex: &str) -> Result<[u8; 32], OtaError> {
	parse_hex_exact::<32>(hex)
}

/// Decodes a 128-character hex string into a 64-byte Ed25519 signature
/// (case-insensitive).
pub fn parse_hex_64(hex: &str) -> Result<[u8; 64], OtaError> {
	parse_hex_exact::<64>(hex).map_err(|_| OtaError::SignatureInvalid)
}

/// Streaming SHA-256 hasher wrapper with zero heap allocation.
pub struct Sha256Hasher {
	inner: Sha256,
}

impl Default for Sha256Hasher {
	fn default() -> Self {
		Self::new()
	}
}

impl Sha256Hasher {
	/// Starts a new SHA-256 digest calculation.
	pub fn new() -> Self {
		Self {
			inner: Sha256::new(),
		}
	}

	/// Feeds the next slice of bytes into the running digest.
	pub fn update(&mut self, data: &[u8]) {
		self.inner.update(data);
	}

	/// Finishes the calculation and returns the 32-byte digest.
	pub fn finalize(self) -> [u8; 32] {
		let mut out = [0u8; 32];
		out.copy_from_slice(&self.inner.finalize());
		out
	}
}

/// Verifies a strict Ed25519 signature over the raw 32-byte SHA-256 digest of a
/// firmware `.bin`.
///
/// Uses `VerifyingKey::verify_strict` to reject non-canonical/malleable
/// signatures.
#[cfg(feature = "ota-verify-ed25519")]
pub fn verify_ed25519_digest(
	public_key_bytes: &[u8; 32],
	sha256_digest: &[u8; 32],
	signature_bytes: &[u8; 64],
) -> Result<(), OtaError> {
	let key = ed25519_dalek::VerifyingKey::from_bytes(public_key_bytes)
		.map_err(|_| OtaError::PublicKeyInvalid)?;
	let signature = ed25519_dalek::Signature::from_bytes(signature_bytes);
	key.verify_strict(sha256_digest, &signature)
		.map_err(|_| OtaError::SignatureInvalid)
}
