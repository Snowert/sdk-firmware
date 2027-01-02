//! ECDSA P-256 TLS certificate lifecycle manager and CRC32 storage codec.
//!
//! Enforces a two-phase RTC/NTP-aware validity policy compliant with the
//! 398-day browser limit:
//! - Before UTC time is known, self-signed certificates use a 395-day
//!   provisional window ([`PROVISIONAL_NOT_BEFORE_UTC`]).
//! - When RTC, NTP, or browser time arrives via [`TlsCertRecord::sync_clock`],
//!   provisional or expiring self-signed certificates are automatically
//!   re-signed (`utc_now - 24h` to `utc_now + 365d`, 366 days total).
//! - Custom uploaded certificates are never overwritten or auto-re-signed, and
//!   [`TlsCertRecord::rotate`] returns
//!   [`TlsCertError::CustomCertificateActive`] until
//!   [`TlsCertRecord::reset_to_self_signed`] clears the custom certificate.

#[cfg(feature = "net-tls-cert-rsa")]
use super::rsa::{
	extract_rsa2048_private_key_der, generate_rsa2048_key_der, sign_self_signed_rsa_x509_der,
	verify_rsa_key_matches_cert,
};
#[cfg(feature = "net-tls-cert-rsa")]
use super::x509::X509CertSpec;
use super::x509::{
	MAX_CN_BYTES, MAX_PRIVATE_KEY_DER_BYTES, MAX_SAN_DNS, MAX_SAN_IPS, TlsKeyAlgorithm,
	build_self_signed_x509_der, decode_pem_or_der, encode_p256_sec1_der, extract_p256_private_key,
	parse_x509_metadata, verify_key_matches_cert,
};
use heapless::{String, Vec};
#[cfg(feature = "net-tls-cert-rsa")]
use rand_core::CryptoRng;

/// Maximum supported DER certificate length stored inside a [`TlsCertRecord`].
pub const MAX_CERT_DER_BYTES: usize = 2048;

/// Maximum serialized byte size of a [`TlsCertRecord`] (`ATLS` v2 + CRC32).
///
/// Flash sizing: `3472 B` fits comfortably inside one 8 KiB bank of a 16 KiB
/// two-bank `tls_cert` snapshot partition (`0x4000`).
pub const MAX_ENCODED_TLS_CERT_BYTES: usize =
	12 + MAX_PRIVATE_KEY_DER_BYTES + MAX_CERT_DER_BYTES + 4;

/// Maximum number of SAN DNS entries surfaced in [`TlsCertStatus`].
pub const MAX_SAN_DNS_ENTRIES: usize = MAX_SAN_DNS;

/// Maximum number of SAN IPv4 entries surfaced in [`TlsCertStatus`].
pub const MAX_SAN_IP_ENTRIES: usize = MAX_SAN_IPS;

/// Provisional `notBefore` anchor (`2026-12-31T00:00:00Z`) used before the
/// first RTC/NTP/browser UTC sync.
pub const PROVISIONAL_NOT_BEFORE_UTC: i64 = 1_798_675_200;

/// Provisional validity span (395 days, strictly under the 398-day browser
/// cap).
pub const PROVISIONAL_SPAN_SECONDS: i64 = 395 * 86_400;

/// Backdate applied when re-signing with a synced UTC clock (24 h skew grace).
pub const SYNCED_BACKDATE_SECONDS: i64 = 86_400;

/// Forward validity applied when re-signing with a synced UTC clock (365 days;
/// total span 366 days, strictly under the 398-day browser cap).
pub const SYNCED_FORWARD_SECONDS: i64 = 365 * 86_400;

/// Threshold below which certificates report
/// [`CertValidityState::ExpiringSoon`] and self-signed certificates auto-renew
/// on clock sync (30 days).
pub const RENEW_BEFORE_EXPIRY_SECONDS: i64 = 30 * 86_400;

// Binary persistence layout (`ATLS`, big-endian lengths and IEEE CRC32):
//
// ATLS v1 (legacy ECDSA P-256 only, 42-byte header):
//   [0..4]   magic "ATLS"
//   [4]      version = 1
//   [5]      mode (0 = SelfSigned, 1 = Custom)
//   [6]      validity_provisional (0/1)
//   [7]      reserved (0)
//   [8..40]  raw 32-byte P-256 scalar
//   [40..42] cert_len (u16 BE)
//   [42..]   cert_der[cert_len] + crc32(u32 BE)
//
// ATLS v2 (ECDSA P-256 or RSA-2048, 12-byte header):
//   [0..4]   magic "ATLS"
//   [4]      version = 2
//   [5]      mode (0 = SelfSigned, 1 = Custom)
//   [6]      validity_provisional (0/1)
//   [7]      key_algorithm (0 = EcdsaP256, 1 = Rsa2048)
//   [8..10]  key_len (u16 BE; 32 for ECDSA, ~1192 for RSA-2048 PKCS#1 DER)
//   [10..12] cert_len (u16 BE)
//   [12..]   private_key[key_len] + cert_der[cert_len] + crc32(u32 BE)
//
// `decode` accepts both versions so existing devices upgrade seamlessly without
// losing custom uploaded certificates.
const RECORD_MAGIC: &[u8; 4] = b"ATLS";
const RECORD_VERSION_V1: u8 = 1;
const RECORD_VERSION_V2: u8 = 2;
const RECORD_V1_HEADER_BYTES: usize = 4 + 1 + 1 + 1 + 1 + 32 + 2; // 42 bytes
const RECORD_V2_HEADER_BYTES: usize = 4 + 1 + 1 + 1 + 1 + 2 + 2; // 12 bytes
const RECORD_CRC_BYTES: usize = 4;

/// Active ownership mode of the persisted TLS certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TlsCertMode {
	/// Device-generated ECDSA P-256 self-signed certificate.
	SelfSigned = 0,
	/// User-uploaded custom certificate and matching ECDSA P-256 private key.
	Custom = 1,
}

impl TlsCertMode {
	/// Stable lowercase string representation used in JSON status responses.
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::SelfSigned => "self_signed",
			Self::Custom => "custom",
		}
	}
}

/// Live validity state reported by [`TlsCertRecord::status`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertValidityState {
	/// Current UTC time is within `[not_before, not_after - 30d)`.
	Valid,
	/// Current UTC time is within 30 days of `not_after`.
	ExpiringSoon,
	/// Current UTC time is past `not_after`.
	Expired,
	/// Current UTC time is before `not_before`.
	NotYetValid,
	/// Self-signed certificate was issued before any RTC/NTP/browser sync.
	Provisional,
	/// Custom certificate is active, but no UTC clock anchor is available yet.
	ClockUnknown,
}

impl CertValidityState {
	/// Stable lowercase string representation used in JSON status responses.
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::Valid => "valid",
			Self::ExpiringSoon => "expiring_soon",
			Self::Expired => "expired",
			Self::NotYetValid => "not_yet_valid",
			Self::Provisional => "provisional",
			Self::ClockUnknown => "clock_unknown",
		}
	}
}

/// Failures produced by [`TlsCertRecord`] lifecycle or codec operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsCertError {
	/// Supplied hostname is empty, too long, or invalid for a DNS label.
	InvalidHostname,
	/// Supplied certificate PEM/DER could not be parsed or validated.
	InvalidCertificate,
	/// Supplied private key PEM/DER/scalar is not a valid ECDSA P-256 key.
	InvalidPrivateKey,
	/// The private key does not match the certificate's EC P-256 public key.
	KeyCertMismatch,
	/// Caller buffer or record capacity is too small.
	BufferTooSmall,
	/// Rotation is blocked while a custom uploaded certificate is active.
	CustomCertificateActive,
	/// Encoded record header or version is invalid.
	InvalidRecord,
	/// Encoded record failed IEEE CRC32 validation.
	CorruptedRecord,
}

/// Non-secret metadata surfaced by `GET /api/tls/status` and UI components.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsCertStatus {
	/// Active certificate mode (`self_signed` or `custom`).
	pub mode: TlsCertMode,
	/// `true` only when `mode == TlsCertMode::SelfSigned`.
	pub can_rotate: bool,
	/// Evaluated validity state against the supplied UTC timestamp.
	pub validity_state: CertValidityState,
	/// `true` when the certificate was issued before UTC clock sync.
	pub validity_provisional: bool,
	/// Subject Common Name (`CN`).
	pub subject_cn: String<MAX_CN_BYTES>,
	/// Issuer Common Name (`CN`).
	pub issuer_cn: String<MAX_CN_BYTES>,
	/// DNS Subject Alternative Names.
	pub san_dns: Vec<String<MAX_CN_BYTES>, MAX_SAN_DNS_ENTRIES>,
	/// IPv4 Subject Alternative Names.
	pub san_ips: Vec<[u8; 4], MAX_SAN_IP_ENTRIES>,
	/// Validity start as Unix UTC seconds.
	pub not_before_utc: i64,
	/// Validity end as Unix UTC seconds.
	pub not_after_utc: i64,
	/// Remaining whole days until `not_after_utc`, when UTC time is known.
	pub days_remaining: Option<i64>,
	/// Lowercase hex SHA-256 fingerprint of the DER certificate (64 chars).
	pub fingerprint_sha256: String<64>,
	/// Lowercase hex serial number (up to 40 chars).
	pub serial_hex: String<40>,
	/// Key algorithm label (currently always `"ECDSA-P256"`).
	pub key_algorithm: &'static str,
}

/// Persisted TLS certificate record (private key + active DER leaf cert).
///
/// The private key is never exposed through [`Self::status`] or `Debug` logs.
pub struct TlsCertRecord {
	mode: TlsCertMode,
	key_algorithm: TlsKeyAlgorithm,
	validity_provisional: bool,
	key_len: u16,
	private_key: [u8; MAX_PRIVATE_KEY_DER_BYTES],
	cert_len: u16,
	cert_der: [u8; MAX_CERT_DER_BYTES],
}

impl TlsCertRecord {
	/// Creates a zero-initialized placeholder record for static / in-place
	/// initialization without placing a `~3.5 KiB` copy on the caller's stack.
	///
	/// Always populate via [`Self::decode_into`],
	/// [`Self::generate_self_signed_rsa2048_into`], or
	/// [`Self::install_custom_into`] before serving TLS connections.
	pub const fn empty() -> Self {
		Self {
			mode: TlsCertMode::SelfSigned,
			key_algorithm: TlsKeyAlgorithm::EcdsaP256,
			validity_provisional: true,
			key_len: 0,
			private_key: [0u8; MAX_PRIVATE_KEY_DER_BYTES],
			cert_len: 0,
			cert_der: [0u8; MAX_CERT_DER_BYTES],
		}
	}

	/// Generates a new ECDSA P-256 self-signed certificate record directly into
	/// `out` without allocating a `~3.5 KiB` `TlsCertRecord` on the caller's
	/// stack.
	///
	/// Pass hardware TRNG bytes for `key_entropy` and `serial_entropy`.
	#[inline(never)]
	pub fn generate_self_signed_into(
		out: &mut Self,
		key_entropy: [u8; 32],
		serial_entropy: [u8; 16],
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<(), TlsCertError> {
		let host = validate_hostname(hostname)?;
		let (not_before, not_after, provisional) = validity_window(utc_now);
		let cert_len = build_self_signed_x509_der(
			&key_entropy,
			serial_entropy,
			host.as_str(),
			ips,
			not_before,
			not_after,
			&mut out.cert_der,
		)?;
		out.private_key[..32].copy_from_slice(&key_entropy);
		out.private_key[32..].fill(0);
		out.cert_der[cert_len..].fill(0);
		out.mode = TlsCertMode::SelfSigned;
		out.key_algorithm = TlsKeyAlgorithm::EcdsaP256;
		out.validity_provisional = provisional;
		out.key_len = 32;
		out.cert_len = cert_len as u16;
		Ok(())
	}

	/// Generates a new ECDSA P-256 self-signed certificate record.
	///
	/// Pass hardware TRNG bytes for `key_entropy` and `serial_entropy`.
	pub fn generate_self_signed(
		key_entropy: [u8; 32],
		serial_entropy: [u8; 16],
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<Self, TlsCertError> {
		let mut record = Self::empty();
		Self::generate_self_signed_into(
			&mut record,
			key_entropy,
			serial_entropy,
			hostname,
			ips,
			utc_now,
		)?;
		Ok(record)
	}

	/// Generates a fresh RSA-2048 self-signed certificate record directly into
	/// `out` using `mbedtls-rs::sys` (hardware-accelerated on ESP32-S3 when
	/// hooks are installed).
	///
	/// Writing straight into `out` avoids allocating a second `~3.5 KiB`
	/// `TlsCertRecord` on the caller's stack or inside async futures.
	#[cfg(feature = "net-tls-cert-rsa")]
	#[inline(never)]
	pub fn generate_self_signed_rsa2048_into<R: CryptoRng>(
		out: &mut Self,
		rng: &mut R,
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<(), TlsCertError> {
		let host = validate_hostname(hostname)?;
		let (not_before, not_after, provisional) = validity_window(utc_now);
		let key_len = generate_rsa2048_key_der(rng, &mut out.private_key)?;
		let mut serial_entropy = [0u8; 16];
		rng.fill_bytes(&mut serial_entropy);
		let spec = X509CertSpec {
			serial_entropy,
			hostname: host.as_str(),
			ips,
			not_before_utc: not_before,
			not_after_utc: not_after,
		};
		let cert_len = sign_self_signed_rsa_x509_der(
			&out.private_key[..key_len],
			rng,
			&spec,
			&mut out.cert_der,
		)?;
		out.private_key[key_len..].fill(0);
		out.cert_der[cert_len..].fill(0);
		out.mode = TlsCertMode::SelfSigned;
		out.key_algorithm = TlsKeyAlgorithm::Rsa2048;
		out.validity_provisional = provisional;
		out.key_len = key_len as u16;
		out.cert_len = cert_len as u16;
		Ok(())
	}

	/// Generates a fresh RSA-2048 self-signed certificate record using
	/// `mbedtls-rs::sys` (hardware-accelerated on ESP32-S3 when hooks are
	/// installed).
	#[cfg(feature = "net-tls-cert-rsa")]
	pub fn generate_self_signed_rsa2048<R: CryptoRng>(
		rng: &mut R,
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<Self, TlsCertError> {
		let mut record = Self::empty();
		Self::generate_self_signed_rsa2048_into(&mut record, rng, hostname, ips, utc_now)?;
		Ok(record)
	}

	/// Re-signs the active self-signed certificate for a new `hostname` / `ips`
	/// while keeping the existing ECDSA P-256 key pair.
	///
	/// Returns `Ok(false)` without modifying anything when a custom certificate
	/// is active or when the key algorithm is RSA-2048 (use
	/// [`Self::resign_for_hostname_with_rng`] for RSA-2048).
	pub fn resign_for_hostname(
		&mut self,
		serial_entropy: [u8; 16],
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<bool, TlsCertError> {
		if self.mode != TlsCertMode::SelfSigned {
			return Ok(false);
		}
		if self.key_algorithm != TlsKeyAlgorithm::EcdsaP256 {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		let host = validate_hostname(hostname)?;
		let (not_before, not_after, provisional) = validity_window(utc_now);
		let mut scalar = [0u8; 32];
		scalar.copy_from_slice(&self.private_key[..32]);
		let mut new_der = [0u8; MAX_CERT_DER_BYTES];
		let new_len = build_self_signed_x509_der(
			&scalar,
			serial_entropy,
			host.as_str(),
			ips,
			not_before,
			not_after,
			&mut new_der,
		)?;
		self.cert_der = new_der;
		self.cert_len = new_len as u16;
		self.validity_provisional = provisional;
		Ok(true)
	}

	/// Re-signs the active self-signed certificate (ECDSA P-256 or RSA-2048)
	/// for a new `hostname` / `ips` while reusing the existing key pair.
	///
	/// Returns `Ok(false)` without modifying anything when a custom certificate
	/// is active.
	#[cfg(feature = "net-tls-cert-rsa")]
	pub fn resign_for_hostname_with_rng<R: CryptoRng>(
		&mut self,
		rng: &mut R,
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<bool, TlsCertError> {
		if self.mode != TlsCertMode::SelfSigned {
			return Ok(false);
		}
		let mut serial_entropy = [0u8; 16];
		rng.fill_bytes(&mut serial_entropy);
		match self.key_algorithm {
			TlsKeyAlgorithm::EcdsaP256 => {
				self.resign_for_hostname(serial_entropy, hostname, ips, utc_now)
			}
			TlsKeyAlgorithm::Rsa2048 => {
				let host = validate_hostname(hostname)?;
				let (not_before, not_after, provisional) = validity_window(utc_now);
				let key_len = usize::from(self.key_len);
				let spec = X509CertSpec {
					serial_entropy,
					hostname: host.as_str(),
					ips,
					not_before_utc: not_before,
					not_after_utc: not_after,
				};
				let mut new_der = [0u8; MAX_CERT_DER_BYTES];
				let new_len = sign_self_signed_rsa_x509_der(
					&self.private_key[..key_len],
					rng,
					&spec,
					&mut new_der,
				)?;
				self.cert_der = new_der;
				self.cert_len = new_len as u16;
				self.validity_provisional = provisional;
				Ok(true)
			}
		}
	}

	/// Anchors or renews a self-signed certificate once a valid UTC clock is
	/// available from RTC, NTP, or the browser.
	///
	/// Returns `Ok(true)` if the certificate was re-signed and should be
	/// persisted, or `Ok(false)` when no update was required (including when
	/// a custom certificate is active).
	pub fn sync_clock(
		&mut self,
		serial_entropy: [u8; 16],
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: i64,
	) -> Result<bool, TlsCertError> {
		if self.mode != TlsCertMode::SelfSigned {
			return Ok(false);
		}
		let meta = parse_x509_metadata(self.cert_der())?;
		let needs_resign = self.validity_provisional
			|| utc_now < meta.not_before_utc
			|| utc_now.saturating_add(RENEW_BEFORE_EXPIRY_SECONDS) >= meta.not_after_utc;
		if !needs_resign {
			return Ok(false);
		}
		self.resign_for_hostname(serial_entropy, hostname, ips, Some(utc_now))
	}

	/// Anchors or renews a self-signed certificate (ECDSA P-256 or RSA-2048)
	/// once a valid UTC clock is available from RTC, NTP, or the browser.
	#[cfg(feature = "net-tls-cert-rsa")]
	pub fn sync_clock_with_rng<R: CryptoRng>(
		&mut self,
		rng: &mut R,
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: i64,
	) -> Result<bool, TlsCertError> {
		if self.mode != TlsCertMode::SelfSigned {
			return Ok(false);
		}
		let meta = parse_x509_metadata(self.cert_der())?;
		let needs_resign = self.validity_provisional
			|| utc_now < meta.not_before_utc
			|| utc_now.saturating_add(RENEW_BEFORE_EXPIRY_SECONDS) >= meta.not_after_utc;
		if !needs_resign {
			return Ok(false);
		}
		self.resign_for_hostname_with_rng(rng, hostname, ips, Some(utc_now))
	}

	/// Validates a user-supplied custom certificate and matching private key
	/// (PEM or raw DER; ECDSA P-256 or RSA-2048 when `net-tls-cert-rsa` is
	/// enabled) and writes it into `out` only after all checks succeed.
	///
	/// On error, `out` is left unchanged.
	#[inline(never)]
	pub fn install_custom_into(
		out: &mut Self,
		cert_pem_or_der: &[u8],
		key_pem_or_der: &[u8],
	) -> Result<(), TlsCertError> {
		let mut cert_der = [0u8; MAX_CERT_DER_BYTES];
		let cert_len = decode_pem_or_der(cert_pem_or_der, &mut cert_der)?;
		let meta = parse_x509_metadata(&cert_der[..cert_len])?;
		let mut private_key = [0u8; MAX_PRIVATE_KEY_DER_BYTES];
		let key_len = match meta.key_algorithm {
			TlsKeyAlgorithm::EcdsaP256 => {
				let scalar = extract_p256_private_key(key_pem_or_der)?;
				verify_key_matches_cert(&scalar, &meta)?;
				private_key[..32].copy_from_slice(&scalar);
				32
			}
			#[cfg(feature = "net-tls-cert-rsa")]
			TlsKeyAlgorithm::Rsa2048 => {
				let len = extract_rsa2048_private_key_der(key_pem_or_der, &mut private_key)?;
				verify_rsa_key_matches_cert(&private_key[..len], &meta)?;
				len
			}
			#[cfg(not(feature = "net-tls-cert-rsa"))]
			TlsKeyAlgorithm::Rsa2048 => return Err(TlsCertError::InvalidCertificate),
		};
		out.private_key[..key_len].copy_from_slice(&private_key[..key_len]);
		out.private_key[key_len..].fill(0);
		out.cert_der[..cert_len].copy_from_slice(&cert_der[..cert_len]);
		out.cert_der[cert_len..].fill(0);
		out.mode = TlsCertMode::Custom;
		out.key_algorithm = meta.key_algorithm;
		out.validity_provisional = false;
		out.key_len = key_len as u16;
		out.cert_len = cert_len as u16;
		Ok(())
	}

	/// Validates and installs a user-supplied custom certificate and matching
	/// private key (PEM or raw DER; ECDSA P-256 or RSA-2048 when
	/// `net-tls-cert-rsa` is enabled).
	pub fn install_custom(
		cert_pem_or_der: &[u8],
		key_pem_or_der: &[u8],
	) -> Result<Self, TlsCertError> {
		let mut record = Self::empty();
		Self::install_custom_into(&mut record, cert_pem_or_der, key_pem_or_der)?;
		Ok(record)
	}

	/// Rotates the key pair and certificate when in [`TlsCertMode::SelfSigned`]
	/// mode (ECDSA P-256).
	///
	/// Returns [`TlsCertError::CustomCertificateActive`] while a custom
	/// uploaded certificate is installed.
	pub fn rotate(
		&mut self,
		new_key_entropy: [u8; 32],
		serial_entropy: [u8; 16],
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<(), TlsCertError> {
		if self.mode != TlsCertMode::SelfSigned {
			return Err(TlsCertError::CustomCertificateActive);
		}
		Self::generate_self_signed_into(
			self,
			new_key_entropy,
			serial_entropy,
			hostname,
			ips,
			utc_now,
		)
	}

	/// Rotates the key pair and certificate to a fresh self-signed RSA-2048
	/// record when in [`TlsCertMode::SelfSigned`] mode.
	#[cfg(feature = "net-tls-cert-rsa")]
	pub fn rotate_rsa2048<R: CryptoRng>(
		&mut self,
		rng: &mut R,
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<(), TlsCertError> {
		if self.mode != TlsCertMode::SelfSigned {
			return Err(TlsCertError::CustomCertificateActive);
		}
		Self::generate_self_signed_rsa2048_into(self, rng, hostname, ips, utc_now)
	}

	/// Replaces any active (including custom) certificate with a freshly
	/// generated self-signed ECDSA P-256 certificate, re-enabling rotation.
	pub fn reset_to_self_signed(
		new_key_entropy: [u8; 32],
		serial_entropy: [u8; 16],
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<Self, TlsCertError> {
		Self::generate_self_signed(new_key_entropy, serial_entropy, hostname, ips, utc_now)
	}

	/// Replaces any active (including custom) certificate with a freshly
	/// generated self-signed RSA-2048 certificate, re-enabling rotation.
	#[cfg(feature = "net-tls-cert-rsa")]
	pub fn reset_to_self_signed_rsa2048<R: CryptoRng>(
		rng: &mut R,
		hostname: &str,
		ips: &[[u8; 4]],
		utc_now: Option<i64>,
	) -> Result<Self, TlsCertError> {
		Self::generate_self_signed_rsa2048(rng, hostname, ips, utc_now)
	}

	/// Active ownership mode.
	pub const fn mode(&self) -> TlsCertMode {
		self.mode
	}

	/// Active public-key algorithm (`ECDSA-P256` or `RSA-2048`).
	pub const fn key_algorithm(&self) -> TlsKeyAlgorithm {
		self.key_algorithm
	}

	/// Whether rotation is permitted for the active certificate.
	pub const fn can_rotate(&self) -> bool {
		matches!(self.mode, TlsCertMode::SelfSigned)
	}

	/// Whether the active certificate uses a provisional pre-sync validity
	/// window.
	pub const fn validity_provisional(&self) -> bool {
		self.validity_provisional
	}

	/// Raw DER bytes of the active leaf certificate.
	pub fn cert_der(&self) -> &[u8] {
		&self.cert_der[..usize::from(self.cert_len)]
	}

	/// Encodes the active ECDSA P-256 private key as RFC 5915 SEC1 DER for TLS
	/// server libraries such as `mbedtls-rs`.
	pub fn private_key_sec1_der(&self, out: &mut [u8]) -> Result<usize, TlsCertError> {
		if self.key_algorithm != TlsKeyAlgorithm::EcdsaP256 {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		let mut scalar = [0u8; 32];
		scalar.copy_from_slice(&self.private_key[..32]);
		encode_p256_sec1_der(&scalar, out)
	}

	/// Writes the active private key as DER suitable for `mbedtls-rs`
	/// (RFC 5915 SEC1 DER for ECDSA P-256, PKCS#1 `RSAPrivateKey` DER for
	/// RSA-2048).
	pub fn private_key_der(&self, out: &mut [u8]) -> Result<usize, TlsCertError> {
		match self.key_algorithm {
			TlsKeyAlgorithm::EcdsaP256 => self.private_key_sec1_der(out),
			TlsKeyAlgorithm::Rsa2048 => {
				let key_len = usize::from(self.key_len);
				if key_len == 0 || key_len > out.len() {
					return Err(TlsCertError::BufferTooSmall);
				}
				out[..key_len].copy_from_slice(&self.private_key[..key_len]);
				Ok(key_len)
			}
		}
	}

	/// Computes public, non-secret metadata suitable for status APIs and UI.
	pub fn status(&self, utc_now: Option<i64>) -> Result<TlsCertStatus, TlsCertError> {
		let meta = parse_x509_metadata(self.cert_der())?;
		let (validity_state, days_remaining) = match utc_now {
			Some(now) if now < meta.not_before_utc => {
				let rem = (meta.not_after_utc - now).div_euclid(86_400);
				(CertValidityState::NotYetValid, Some(rem))
			}
			Some(now) if now >= meta.not_after_utc => {
				let rem = (meta.not_after_utc - now).div_euclid(86_400);
				(CertValidityState::Expired, Some(rem))
			}
			Some(now) if self.validity_provisional => {
				let rem = (meta.not_after_utc - now).div_euclid(86_400);
				(CertValidityState::Provisional, Some(rem))
			}
			Some(now) if meta.not_after_utc - now < RENEW_BEFORE_EXPIRY_SECONDS => {
				let rem = (meta.not_after_utc - now).div_euclid(86_400);
				(CertValidityState::ExpiringSoon, Some(rem))
			}
			Some(now) => {
				let rem = (meta.not_after_utc - now).div_euclid(86_400);
				(CertValidityState::Valid, Some(rem))
			}
			None if self.validity_provisional => (CertValidityState::Provisional, None),
			None => (CertValidityState::ClockUnknown, None),
		};

		let mut fingerprint_sha256 = String::<64>::new();
		push_hex(&meta.fingerprint_sha256, &mut fingerprint_sha256);

		let mut serial_hex = String::<40>::new();
		push_hex(meta.serial.as_slice(), &mut serial_hex);

		Ok(TlsCertStatus {
			mode: self.mode,
			can_rotate: self.can_rotate(),
			validity_state,
			validity_provisional: self.validity_provisional,
			subject_cn: meta.subject_cn,
			issuer_cn: meta.issuer_cn,
			san_dns: meta.san_dns,
			san_ips: meta.san_ips,
			not_before_utc: meta.not_before_utc,
			not_after_utc: meta.not_after_utc,
			days_remaining,
			fingerprint_sha256,
			serial_hex,
			key_algorithm: self.key_algorithm.as_str(),
		})
	}

	/// Serializes this record into `out` with an `ATLS` v2 header and CRC32.
	pub fn encode(&self, out: &mut [u8]) -> Result<usize, TlsCertError> {
		let key_len = usize::from(self.key_len);
		let cert_len = usize::from(self.cert_len);
		let body_end = RECORD_V2_HEADER_BYTES + key_len + cert_len;
		let total = body_end + RECORD_CRC_BYTES;
		if total > out.len() {
			return Err(TlsCertError::BufferTooSmall);
		}
		out[0..4].copy_from_slice(RECORD_MAGIC);
		out[4] = RECORD_VERSION_V2;
		out[5] = self.mode as u8;
		out[6] = u8::from(self.validity_provisional);
		out[7] = self.key_algorithm as u8;
		out[8..10].copy_from_slice(&self.key_len.to_be_bytes());
		out[10..12].copy_from_slice(&self.cert_len.to_be_bytes());
		out[12..12 + key_len].copy_from_slice(&self.private_key[..key_len]);
		out[12 + key_len..body_end].copy_from_slice(&self.cert_der[..cert_len]);
		let crc = crc32_ieee(&out[..body_end]);
		out[body_end..total].copy_from_slice(&crc.to_be_bytes());
		Ok(total)
	}

	/// Decodes and CRC32-validates a serialized [`TlsCertRecord`] directly
	/// into `out` without allocating `private_key` or `cert_der` stack copies.
	///
	/// Supports both legacy `ATLS` v1 (ECDSA P-256) and `ATLS` v2 (ECDSA P-256
	/// / RSA-2048). On error, `out` is left unchanged.
	#[inline(never)]
	pub fn decode_into(input: &[u8], out: &mut Self) -> Result<(), TlsCertError> {
		if input.len() < 5 || &input[0..4] != RECORD_MAGIC {
			return Err(TlsCertError::InvalidRecord);
		}
		match input[4] {
			RECORD_VERSION_V1 => Self::decode_v1_into(input, out),
			RECORD_VERSION_V2 => Self::decode_v2_into(input, out),
			_ => Err(TlsCertError::InvalidRecord),
		}
	}

	/// Decodes and CRC32-validates a serialized [`TlsCertRecord`], supporting
	/// both legacy `ATLS` v1 (ECDSA P-256) and `ATLS` v2 (ECDSA P-256 /
	/// RSA-2048).
	pub fn decode(input: &[u8]) -> Result<Self, TlsCertError> {
		let mut out = Self::empty();
		Self::decode_into(input, &mut out)?;
		Ok(out)
	}

	fn decode_v1_into(input: &[u8], out: &mut Self) -> Result<(), TlsCertError> {
		if input.len() < RECORD_V1_HEADER_BYTES + RECORD_CRC_BYTES {
			return Err(TlsCertError::InvalidRecord);
		}
		let mode = match input[5] {
			0 => TlsCertMode::SelfSigned,
			1 => TlsCertMode::Custom,
			_ => return Err(TlsCertError::InvalidRecord),
		};
		let validity_provisional = match input[6] {
			0 => false,
			1 => true,
			_ => return Err(TlsCertError::InvalidRecord),
		};
		let cert_len = u16::from_be_bytes([input[40], input[41]]) as usize;
		if cert_len == 0 || cert_len > MAX_CERT_DER_BYTES {
			return Err(TlsCertError::InvalidRecord);
		}
		let body_end = RECORD_V1_HEADER_BYTES + cert_len;
		let total = body_end + RECORD_CRC_BYTES;
		if total > input.len() {
			return Err(TlsCertError::InvalidRecord);
		}
		let expected_crc = u32::from_be_bytes([
			input[body_end],
			input[body_end + 1],
			input[body_end + 2],
			input[body_end + 3],
		]);
		if expected_crc != crc32_ieee(&input[..body_end]) {
			return Err(TlsCertError::CorruptedRecord);
		}
		let mut scalar = [0u8; 32];
		scalar.copy_from_slice(&input[8..40]);
		let cert_slice = &input[42..body_end];

		let meta = parse_x509_metadata(cert_slice)?;
		verify_key_matches_cert(&scalar, &meta)?;

		out.private_key[..32].copy_from_slice(&scalar);
		out.private_key[32..].fill(0);
		out.cert_der[..cert_len].copy_from_slice(cert_slice);
		out.cert_der[cert_len..].fill(0);
		out.mode = mode;
		out.key_algorithm = TlsKeyAlgorithm::EcdsaP256;
		out.validity_provisional = validity_provisional;
		out.key_len = 32;
		out.cert_len = cert_len as u16;
		Ok(())
	}

	fn decode_v2_into(input: &[u8], out: &mut Self) -> Result<(), TlsCertError> {
		if input.len() < RECORD_V2_HEADER_BYTES + RECORD_CRC_BYTES {
			return Err(TlsCertError::InvalidRecord);
		}
		let mode = match input[5] {
			0 => TlsCertMode::SelfSigned,
			1 => TlsCertMode::Custom,
			_ => return Err(TlsCertError::InvalidRecord),
		};
		let validity_provisional = match input[6] {
			0 => false,
			1 => true,
			_ => return Err(TlsCertError::InvalidRecord),
		};
		let key_algorithm = match input[7] {
			0 => TlsKeyAlgorithm::EcdsaP256,
			1 => TlsKeyAlgorithm::Rsa2048,
			_ => return Err(TlsCertError::InvalidRecord),
		};
		let key_len = u16::from_be_bytes([input[8], input[9]]) as usize;
		let cert_len = u16::from_be_bytes([input[10], input[11]]) as usize;
		if key_len == 0
			|| key_len > MAX_PRIVATE_KEY_DER_BYTES
			|| cert_len == 0
			|| cert_len > MAX_CERT_DER_BYTES
		{
			return Err(TlsCertError::InvalidRecord);
		}
		let body_end = RECORD_V2_HEADER_BYTES + key_len + cert_len;
		let total = body_end + RECORD_CRC_BYTES;
		if total > input.len() {
			return Err(TlsCertError::InvalidRecord);
		}
		let expected_crc = u32::from_be_bytes([
			input[body_end],
			input[body_end + 1],
			input[body_end + 2],
			input[body_end + 3],
		]);
		if expected_crc != crc32_ieee(&input[..body_end]) {
			return Err(TlsCertError::CorruptedRecord);
		}
		let key_slice = &input[12..12 + key_len];
		let cert_slice = &input[12 + key_len..body_end];

		let meta = parse_x509_metadata(cert_slice)?;
		match key_algorithm {
			TlsKeyAlgorithm::EcdsaP256 => {
				if key_len != 32 {
					return Err(TlsCertError::InvalidRecord);
				}
				let mut scalar = [0u8; 32];
				scalar.copy_from_slice(key_slice);
				verify_key_matches_cert(&scalar, &meta)?;
			}
			#[cfg(feature = "net-tls-cert-rsa")]
			TlsKeyAlgorithm::Rsa2048 => {
				verify_rsa_key_matches_cert(key_slice, &meta)?;
			}
			#[cfg(not(feature = "net-tls-cert-rsa"))]
			TlsKeyAlgorithm::Rsa2048 => return Err(TlsCertError::InvalidRecord),
		}

		out.private_key[..key_len].copy_from_slice(key_slice);
		out.private_key[key_len..].fill(0);
		out.cert_der[..cert_len].copy_from_slice(cert_slice);
		out.cert_der[cert_len..].fill(0);
		out.mode = mode;
		out.key_algorithm = key_algorithm;
		out.validity_provisional = validity_provisional;
		out.key_len = key_len as u16;
		out.cert_len = cert_len as u16;
		Ok(())
	}
}

// Enforces the 398-day maximum lifetime accepted by modern browsers:
// - Synced UTC clock: `[now - 24h, now + 365d]` (366 days, 24h skew grace).
// - Unsynced boot clock: fixed provisional window of 395 days so TLS works
//   immediately; `sync_clock*` automatically re-signs once RTC/NTP arrives.
fn validity_window(utc_now: Option<i64>) -> (i64, i64, bool) {
	match utc_now {
		Some(now) => (
			now.saturating_sub(SYNCED_BACKDATE_SECONDS),
			now.saturating_add(SYNCED_FORWARD_SECONDS),
			false,
		),
		None => (
			PROVISIONAL_NOT_BEFORE_UTC,
			PROVISIONAL_NOT_BEFORE_UTC + PROVISIONAL_SPAN_SECONDS,
			true,
		),
	}
}

fn validate_hostname(raw: &str) -> Result<String<MAX_CN_BYTES>, TlsCertError> {
	let trimmed = raw.trim().trim_end_matches('.');
	if trimmed.is_empty() || trimmed.len() > 32 {
		return Err(TlsCertError::InvalidHostname);
	}
	let bytes = trimmed.as_bytes();
	if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
		return Err(TlsCertError::InvalidHostname);
	}
	let mut out = String::new();
	for &b in bytes {
		if b.is_ascii_alphanumeric() || b == b'-' {
			let _ = out.push(b.to_ascii_lowercase() as char);
		} else {
			return Err(TlsCertError::InvalidHostname);
		}
	}
	Ok(out)
}

fn push_hex<const N: usize>(bytes: &[u8], out: &mut String<N>) {
	const HEX: &[u8; 16] = b"0123456789abcdef";
	for &b in bytes {
		let _ = out.push(HEX[usize::from(b >> 4)] as char);
		let _ = out.push(HEX[usize::from(b & 0x0F)] as char);
	}
}

fn crc32_ieee(data: &[u8]) -> u32 {
	let mut crc = 0xFFFF_FFFF_u32;
	for &byte in data {
		crc ^= u32::from(byte);
		for _ in 0..8 {
			let mask = (crc & 1).wrapping_neg();
			crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
		}
	}
	!crc
}
