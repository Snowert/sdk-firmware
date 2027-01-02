//! Pure `no_std` ASN.1 DER X.509 v3 builder, metadata parser, PEM decoder,
//! and ECDSA P-256 key-to-certificate matcher.

use super::manager::TlsCertError;
use heapless::{String, Vec};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use sha2::{Digest, Sha256};

/// Maximum length in bytes of a parsed Subject/Issuer Common Name (`CN`).
pub const MAX_CN_BYTES: usize = 64;
/// Maximum length in bytes of a parsed X.509 serial number.
pub const MAX_SERIAL_BYTES: usize = 20;
/// Maximum number of SAN DNS entries retained by [`parse_x509_metadata`].
pub const MAX_SAN_DNS: usize = 4;
/// Maximum number of SAN IPv4 entries retained by [`parse_x509_metadata`].
pub const MAX_SAN_IPS: usize = 4;
/// Length of an uncompressed SEC1 EC P-256 public key (`0x04 || X || Y`).
pub const P256_UNCOMPRESSED_PUBKEY_LEN: usize = 65;
/// Maximum encoded length of an RFC 5915 SEC1 EC P-256 `ECPrivateKey` DER blob.
pub const MAX_SEC1_P256_DER_BYTES: usize = 128;
/// Maximum stored private key length (fits both ECDSA P-256 raw/SEC1 and
/// RSA-2048 PKCS#1 `RSAPrivateKey` DER).
pub const MAX_PRIVATE_KEY_DER_BYTES: usize = 1408;

/// Public-key algorithm carried by a TLS leaf certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TlsKeyAlgorithm {
	/// NIST P-256 elliptic-curve key (`prime256v1`).
	EcdsaP256 = 0,
	/// 2048-bit RSA key (`rsaEncryption`).
	Rsa2048 = 1,
}

impl TlsKeyAlgorithm {
	/// Stable uppercase label surfaced in status JSON and UI components.
	pub const fn as_str(self) -> &'static str {
		match self {
			Self::EcdsaP256 => "ECDSA-P256",
			Self::Rsa2048 => "RSA-2048",
		}
	}
}

const OID_ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
const OID_RSA_ENCRYPTION: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
const OID_SHA256_WITH_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
const OID_PRIME256V1: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x0F];
const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25];
const OID_SERVER_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1D, 0x11];

const TAG_BOOLEAN: u8 = 0x01;
const TAG_INTEGER: u8 = 0x02;
const TAG_BIT_STRING: u8 = 0x03;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_NULL: u8 = 0x05;
const TAG_OID: u8 = 0x06;
const TAG_UTF8_STRING: u8 = 0x0C;
const TAG_PRINTABLE_STRING: u8 = 0x13;
const TAG_IA5_STRING: u8 = 0x16;
const TAG_UTC_TIME: u8 = 0x17;
const TAG_GEN_TIME: u8 = 0x18;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_SET: u8 = 0x31;
const TAG_CTX_0: u8 = 0xA0;
const TAG_CTX_1: u8 = 0xA1;
const TAG_CTX_3: u8 = 0xA3;

/// Parsed non-secret metadata from a DER-encoded X.509 certificate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X509Metadata {
	/// Serial number bytes (big-endian, leading zero stripped only if parsed).
	pub serial: Vec<u8, MAX_SERIAL_BYTES>,
	/// Issuer Common Name (`CN`), if present.
	pub issuer_cn: String<MAX_CN_BYTES>,
	/// Subject Common Name (`CN`), if present.
	pub subject_cn: String<MAX_CN_BYTES>,
	/// Validity start as Unix UTC seconds.
	pub not_before_utc: i64,
	/// Validity end as Unix UTC seconds.
	pub not_after_utc: i64,
	/// DNS Subject Alternative Names (bounded to [`MAX_SAN_DNS`]).
	pub san_dns: Vec<String<MAX_CN_BYTES>, MAX_SAN_DNS>,
	/// IPv4 Subject Alternative Names (bounded to [`MAX_SAN_IPS`]).
	pub san_ips: Vec<[u8; 4], MAX_SAN_IPS>,
	/// Detected SPKI key algorithm (`ECDSA-P256` or `RSA-2048`).
	pub key_algorithm: TlsKeyAlgorithm,
	/// Uncompressed SEC1 EC P-256 SPKI public key, when present.
	pub ec_p256_public_key: Option<[u8; P256_UNCOMPRESSED_PUBKEY_LEN]>,
	/// SHA-256 of the RSA SPKI `BIT STRING` payload (`SEQUENCE { n, e }`),
	/// when present.
	pub rsa_public_key_sha256: Option<[u8; 32]>,
	/// SHA-256 digest of the complete DER certificate.
	pub fingerprint_sha256: [u8; 32],
}

/// Decodes a PEM-armored block or copies a raw DER `SEQUENCE` into `out`.
///
/// If multiple PEM blocks are present (e.g. a certificate chain), the first
/// block is decoded.
pub fn decode_pem_or_der(input: &[u8], out: &mut [u8]) -> Result<usize, TlsCertError> {
	let trimmed = trim_ascii(input);
	if trimmed.is_empty() {
		Err(TlsCertError::InvalidCertificate)
	} else if trimmed.starts_with(b"-----BEGIN ") {
		decode_first_pem_block(trimmed, out)
	} else if trimmed[0] != TAG_SEQUENCE {
		Err(TlsCertError::InvalidCertificate)
	} else if trimmed.len() > out.len() {
		Err(TlsCertError::BufferTooSmall)
	} else {
		out[..trimmed.len()].copy_from_slice(trimmed);
		Ok(trimmed.len())
	}
}

/// Extracts a 32-byte ECDSA P-256 private scalar from PEM/DER PKCS#8,
/// PEM/DER SEC1 `ECPrivateKey`, or a raw 32-byte big-endian scalar.
pub fn extract_p256_private_key(input: &[u8]) -> Result<[u8; 32], TlsCertError> {
	let trimmed = trim_ascii(input);
	if trimmed.is_empty() {
		Err(TlsCertError::InvalidPrivateKey)
	} else if trimmed.len() == 32 && !trimmed.starts_with(b"-----") {
		let mut scalar = [0u8; 32];
		scalar.copy_from_slice(trimmed);
		SigningKey::from_slice(&scalar).map_err(|_| TlsCertError::InvalidPrivateKey)?;
		Ok(scalar)
	} else {
		let mut der_buf = [0u8; 512];
		let der_len = decode_pem_or_der(trimmed, &mut der_buf)
			.map_err(|_| TlsCertError::InvalidPrivateKey)?;
		let der = &der_buf[..der_len];
		let scalar = parse_ec_private_key_der(der)?;
		SigningKey::from_slice(&scalar).map_err(|_| TlsCertError::InvalidPrivateKey)?;
		Ok(scalar)
	}
}

/// Encodes a 32-byte ECDSA P-256 private scalar as an RFC 5915 SEC1
/// `ECPrivateKey` DER structure (`curve = prime256v1`, including the
/// uncompressed public key).
pub fn encode_p256_sec1_der(private_key: &[u8; 32], out: &mut [u8]) -> Result<usize, TlsCertError> {
	let signing_key =
		SigningKey::from_slice(private_key).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	let pubkey = signing_key.verifying_key().to_encoded_point(false);
	let pubkey_bytes = pubkey.as_bytes();
	if pubkey_bytes.len() != P256_UNCOMPRESSED_PUBKEY_LEN {
		return Err(TlsCertError::InvalidPrivateKey);
	}

	let mut body = [0u8; MAX_SEC1_P256_DER_BYTES];
	let mut pos = 0usize;
	// version: INTEGER 1
	pos = write_tlv(&mut body, pos, TAG_INTEGER, &[1])?;
	// privateKey: OCTET STRING (32 bytes)
	pos = write_tlv(&mut body, pos, TAG_OCTET_STRING, private_key)?;
	// parameters [0] EXPLICIT: OID prime256v1
	let mut oid_buf = [0u8; 16];
	let oid_len = write_tlv(&mut oid_buf, 0, TAG_OID, OID_PRIME256V1)?;
	pos = write_tlv(&mut body, pos, TAG_CTX_0, &oid_buf[..oid_len])?;
	// publicKey [1] EXPLICIT: BIT STRING (0x00 || 0x04 || X || Y)
	let mut pk_buf = [0u8; 80];
	let pk_len = write_bit_string(&mut pk_buf, 0, pubkey_bytes)?;
	pos = write_tlv(&mut body, pos, TAG_CTX_1, &pk_buf[..pk_len])?;

	write_tlv(out, 0, TAG_SEQUENCE, &body[..pos])
}

/// Subject identity, serial entropy, and validity window for an X.509 v3
/// certificate builder.
///
/// Grouping these fields keeps certificate builders readable and avoids
/// transposing positional `hostname` / timestamp arguments.
#[derive(Debug, Clone, Copy)]
pub struct X509CertSpec<'a> {
	/// 16 random bytes turned into a positive non-zero DER `INTEGER` serial.
	pub serial_entropy: [u8; 16],
	/// Common Name (`CN`) and primary `DNS` Subject Alternative Name.
	pub hostname: &'a str,
	/// IPv4 addresses embedded as `IP` Subject Alternative Names.
	pub ips: &'a [[u8; 4]],
	/// Inclusive start of validity as Unix epoch seconds (UTC).
	pub not_before_utc: i64,
	/// Inclusive end of validity as Unix epoch seconds (UTC).
	pub not_after_utc: i64,
}

/// Borrowed big-endian RSA public key components (`n`, `e`) used when encoding
/// an X.509 `SubjectPublicKeyInfo`.
#[derive(Debug, Clone, Copy)]
pub struct RsaPublicKeyRef<'a> {
	/// Big-endian RSA modulus `n`.
	pub modulus_be: &'a [u8],
	/// Big-endian RSA public exponent `e`.
	pub exponent_be: &'a [u8],
}

/// Builds a DER-encoded self-signed X.509 v3 certificate signed with the given
/// ECDSA P-256 `private_key` (deterministic RFC 6979 low-S signature).
///
/// The certificate includes `BasicConstraints CA:FALSE` (critical),
/// `KeyUsage digitalSignature` (critical), `ExtendedKeyUsage serverAuth`, and
/// `SubjectAlternativeName` entries for `DNS:<hostname>`,
/// `DNS:<hostname>`, and each IPv4 address in `ips`.
pub fn build_self_signed_x509_der(
	private_key: &[u8; 32],
	serial_entropy: [u8; 16],
	hostname: &str,
	ips: &[[u8; 4]],
	not_before_utc: i64,
	not_after_utc: i64,
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let signing_key =
		SigningKey::from_slice(private_key).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	let verifying = signing_key.verifying_key().to_encoded_point(false);
	let pubkey_bytes = verifying.as_bytes();
	if pubkey_bytes.len() != P256_UNCOMPRESSED_PUBKEY_LEN {
		return Err(TlsCertError::InvalidPrivateKey);
	}

	let mut sig_alg_buf = [0u8; 16];
	let sig_alg_len = write_ecdsa_sha256_alg_id(&mut sig_alg_buf, 0)?;
	let mut spki_buf = [0u8; 128];
	let spki_len = encode_p256_spki_der(pubkey_bytes, &mut spki_buf)?;

	let spec = X509CertSpec {
		serial_entropy,
		hostname,
		ips,
		not_before_utc,
		not_after_utc,
	};
	let mut tbs_buf = [0u8; 1024];
	let tbs_len = build_tbs_certificate_with_alg(
		&spec,
		&sig_alg_buf[..sig_alg_len],
		&spki_buf[..spki_len],
		&mut tbs_buf,
	)?;
	let tbs = &tbs_buf[..tbs_len];

	let raw_sig: Signature = signing_key.sign(tbs);
	let sig = raw_sig.normalize_s().unwrap_or(raw_sig);
	let der_sig = sig.to_der();
	let sig_bytes = der_sig.as_bytes();

	let mut cert_body = [0u8; 1280];
	let mut pos = 0usize;
	pos = append_slice(&mut cert_body, pos, tbs)?;
	pos = append_slice(&mut cert_body, pos, &sig_alg_buf[..sig_alg_len])?;
	pos = write_bit_string(&mut cert_body, pos, sig_bytes)?;

	write_tlv(out, 0, TAG_SEQUENCE, &cert_body[..pos])
}

/// Encodes an RSA `SubjectPublicKeyInfo` DER structure for the given big-endian
/// modulus `n` and public exponent `e`.
pub fn encode_rsa_spki_der(
	modulus_be: &[u8],
	exponent_be: &[u8],
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let mut pub_payload = [0u8; 320];
	let payload_len = encode_rsa_pubkey_seq(modulus_be, exponent_be, &mut pub_payload)?;
	let mut alg_buf = [0u8; 20];
	let alg_len = write_rsa_encryption_alg_id(&mut alg_buf, 0)?;
	let mut spki_body = [0u8; 360];
	let mut pos = 0usize;
	pos = append_slice(&mut spki_body, pos, &alg_buf[..alg_len])?;
	pos = write_bit_string(&mut spki_body, pos, &pub_payload[..payload_len])?;
	write_tlv(out, 0, TAG_SEQUENCE, &spki_body[..pos])
}

/// Computes the SHA-256 hash of the DER `RSAPublicKey` sequence
/// (`SEQUENCE { INTEGER n, INTEGER e }`) used to match RSA keys against parsed
/// certificate metadata.
pub fn rsa_spki_payload_sha256(
	modulus_be: &[u8],
	exponent_be: &[u8],
) -> Result<[u8; 32], TlsCertError> {
	let mut pub_payload = [0u8; 320];
	let payload_len = encode_rsa_pubkey_seq(modulus_be, exponent_be, &mut pub_payload)?;
	let digest = Sha256::digest(&pub_payload[..payload_len]);
	let mut out = [0u8; 32];
	out.copy_from_slice(&digest);
	Ok(out)
}

/// Builds and wraps a self-signed RSA-SHA256 X.509 v3 certificate given the
/// RSA public key `pubkey`, certificate parameters `spec`, and a
/// caller-provided signing closure `sign_tbs_sha256` (which receives the
/// 32-byte SHA-256 digest of the DER `TBSCertificate` and returns the raw
/// PKCS#1 v1.5 signature length).
pub fn build_self_signed_rsa_x509_der<F>(
	pubkey: RsaPublicKeyRef<'_>,
	spec: &X509CertSpec<'_>,
	mut sign_tbs_sha256: F,
	out: &mut [u8],
) -> Result<usize, TlsCertError>
where
	F: FnMut(&[u8; 32], &mut [u8]) -> Result<usize, TlsCertError>,
{
	let mut sig_alg_buf = [0u8; 20];
	let sig_alg_len = write_rsa_sha256_alg_id(&mut sig_alg_buf, 0)?;
	let mut spki_buf = [0u8; 360];
	let spki_len = encode_rsa_spki_der(pubkey.modulus_be, pubkey.exponent_be, &mut spki_buf)?;

	let mut tbs_buf = [0u8; 1280];
	let tbs_len = build_tbs_certificate_with_alg(
		spec,
		&sig_alg_buf[..sig_alg_len],
		&spki_buf[..spki_len],
		&mut tbs_buf,
	)?;
	let tbs = &tbs_buf[..tbs_len];
	let digest = Sha256::digest(tbs);
	let mut hash = [0u8; 32];
	hash.copy_from_slice(&digest);

	let mut sig_buf = [0u8; 320];
	let sig_len = sign_tbs_sha256(&hash, &mut sig_buf)?;

	let mut cert_body = [0u8; 1800];
	let mut pos = 0usize;
	pos = append_slice(&mut cert_body, pos, tbs)?;
	pos = append_slice(&mut cert_body, pos, &sig_alg_buf[..sig_alg_len])?;
	pos = write_bit_string(&mut cert_body, pos, &sig_buf[..sig_len])?;

	write_tlv(out, 0, TAG_SEQUENCE, &cert_body[..pos])
}

/// Parses non-secret metadata and the EC P-256 SPKI public key from a
/// DER-encoded X.509 certificate.
pub fn parse_x509_metadata(cert_der: &[u8]) -> Result<X509Metadata, TlsCertError> {
	let (cert_body, cert_rest) =
		read_tlv_expect(cert_der, TAG_SEQUENCE).map_err(|_| TlsCertError::InvalidCertificate)?;
	if !cert_rest.is_empty() {
		return Err(TlsCertError::InvalidCertificate);
	}

	let (tbs_body, after_tbs) =
		read_tlv_expect(cert_body, TAG_SEQUENCE).map_err(|_| TlsCertError::InvalidCertificate)?;
	// Confirm signatureAlgorithm + signatureValue follow tbsCertificate.
	let (_, after_sig_alg) =
		read_tlv_expect(after_tbs, TAG_SEQUENCE).map_err(|_| TlsCertError::InvalidCertificate)?;
	let (_, sig_tail) = read_tlv_expect(after_sig_alg, TAG_BIT_STRING)
		.map_err(|_| TlsCertError::InvalidCertificate)?;
	if !sig_tail.is_empty() {
		return Err(TlsCertError::InvalidCertificate);
	}

	let mut cursor = tbs_body;
	// Optional v3 version [0] EXPLICIT INTEGER.
	if let Some(&TAG_CTX_0) = cursor.first() {
		let (_, rest) = read_tlv_expect(cursor, TAG_CTX_0)?;
		cursor = rest;
	}

	// Serial number INTEGER.
	let (serial_raw, rest) = read_tlv_expect(cursor, TAG_INTEGER)?;
	if serial_raw.is_empty() || serial_raw.len() > MAX_SERIAL_BYTES {
		return Err(TlsCertError::InvalidCertificate);
	}
	let mut serial = Vec::new();
	serial
		.extend_from_slice(serial_raw)
		.map_err(|_| TlsCertError::InvalidCertificate)?;
	cursor = rest;

	// signature AlgorithmIdentifier.
	let (_, rest) = read_tlv_expect(cursor, TAG_SEQUENCE)?;
	cursor = rest;

	// issuer Name.
	let (issuer_body, rest) = read_tlv_expect(cursor, TAG_SEQUENCE)?;
	let issuer_cn = extract_common_name(issuer_body);
	cursor = rest;

	// validity SEQUENCE { notBefore, notAfter }.
	let (validity_body, rest) = read_tlv_expect(cursor, TAG_SEQUENCE)?;
	let (nb_tag, nb_val, after_nb) = read_tlv(validity_body)?;
	let not_before_utc = parse_asn1_time(nb_tag, nb_val)?;
	let (na_tag, na_val, after_na) = read_tlv(after_nb)?;
	if !after_na.is_empty() {
		return Err(TlsCertError::InvalidCertificate);
	}
	let not_after_utc = parse_asn1_time(na_tag, na_val)?;
	cursor = rest;

	// subject Name.
	let (subject_body, rest) = read_tlv_expect(cursor, TAG_SEQUENCE)?;
	let subject_cn = extract_common_name(subject_body);
	cursor = rest;

	// subjectPublicKeyInfo SEQUENCE.
	let (spki_body, rest) = read_tlv_expect(cursor, TAG_SEQUENCE)?;
	let (key_algorithm, ec_p256_public_key, rsa_public_key_sha256) = match parse_spki(spki_body)? {
		ParsedSpki::EcdsaP256(key) => (TlsKeyAlgorithm::EcdsaP256, Some(key), None),
		ParsedSpki::Rsa2048(sha) => (TlsKeyAlgorithm::Rsa2048, None, Some(sha)),
	};
	cursor = rest;

	// Optional extensions [3] EXPLICIT SEQUENCE.
	let mut san_dns = Vec::new();
	let mut san_ips = Vec::new();
	while !cursor.is_empty() {
		let (tag, val, next) = read_tlv(cursor)?;
		if tag == TAG_CTX_3 {
			parse_extensions(val, &mut san_dns, &mut san_ips)?;
		}
		cursor = next;
	}

	let digest = Sha256::digest(cert_der);
	let mut fingerprint_sha256 = [0u8; 32];
	fingerprint_sha256.copy_from_slice(&digest);

	Ok(X509Metadata {
		serial,
		issuer_cn,
		subject_cn,
		not_before_utc,
		not_after_utc,
		san_dns,
		san_ips,
		key_algorithm,
		ec_p256_public_key,
		rsa_public_key_sha256,
		fingerprint_sha256,
	})
}

/// Verifies that the ECDSA P-256 `private_key` derives the exact public key
/// stored in the certificate's `SubjectPublicKeyInfo`.
pub fn verify_key_matches_cert(
	private_key: &[u8; 32],
	meta: &X509Metadata,
) -> Result<(), TlsCertError> {
	let Some(cert_pubkey) = meta.ec_p256_public_key else {
		return Err(TlsCertError::KeyCertMismatch);
	};
	let signing_key =
		SigningKey::from_slice(private_key).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	let derived = signing_key.verifying_key().to_encoded_point(false);
	if derived.as_bytes() == cert_pubkey {
		Ok(())
	} else {
		Err(TlsCertError::KeyCertMismatch)
	}
}

/// Common TBSCertificate builder shared by ECDSA P-256 and RSA-2048.
///
/// Strict X.509 v3 field order (RFC 5280):
/// `version [0] -> serialNumber -> signature(AlgId) -> issuer -> validity ->
///  subject -> subjectPublicKeyInfo -> extensions [3]`.
/// To add or edit SANs, KeyUsage, or EKU, update [`build_extensions`].
fn build_tbs_certificate_with_alg(
	spec: &X509CertSpec<'_>,
	sig_alg_der: &[u8],
	spki_der: &[u8],
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let mut pos = 0usize;

	// version: [0] EXPLICIT INTEGER 2 (X.509 v3)
	let version_int = [TAG_INTEGER, 1, 2];
	pos = write_tlv(out, pos, TAG_CTX_0, &version_int)?;

	// Positive non-zero serial number (clear sign bit, ensure non-zero).
	let mut serial_entropy = spec.serial_entropy;
	serial_entropy[0] &= 0x7F;
	if serial_entropy[0] == 0 {
		serial_entropy[0] = 0x01;
	}
	pos = write_tlv(out, pos, TAG_INTEGER, &serial_entropy)?;

	// signature AlgorithmIdentifier
	pos = append_slice(out, pos, sig_alg_der)?;

	// issuer & subject: CN=<hostname>
	let mut name_buf = [0u8; 128];
	let name_len = build_cn_name(spec.hostname, &mut name_buf)?;
	pos = append_slice(out, pos, &name_buf[..name_len])?; // issuer

	// validity
	let mut val_buf = [0u8; 48];
	let mut vpos = 0usize;
	vpos = write_asn1_time(&mut val_buf, vpos, spec.not_before_utc)?;
	vpos = write_asn1_time(&mut val_buf, vpos, spec.not_after_utc)?;
	pos = write_tlv(out, pos, TAG_SEQUENCE, &val_buf[..vpos])?;

	// subject
	pos = append_slice(out, pos, &name_buf[..name_len])?;

	// subjectPublicKeyInfo
	pos = append_slice(out, pos, spki_der)?;

	// extensions [3]
	let mut ext_seq = [0u8; 384];
	let epos = build_extensions(spec.hostname, spec.ips, &mut ext_seq)?;
	let mut ext_wrap = [0u8; 400];
	let ew_len = write_tlv(&mut ext_wrap, 0, TAG_SEQUENCE, &ext_seq[..epos])?;
	pos = write_tlv(out, pos, TAG_CTX_3, &ext_wrap[..ew_len])?;

	let mut tbs_copy = [0u8; 1280];
	if pos > tbs_copy.len() {
		return Err(TlsCertError::BufferTooSmall);
	}
	tbs_copy[..pos].copy_from_slice(&out[..pos]);
	write_tlv(out, 0, TAG_SEQUENCE, &tbs_copy[..pos])
}

fn encode_p256_spki_der(pubkey_bytes: &[u8], out: &mut [u8]) -> Result<usize, TlsCertError> {
	let mut spki_alg_buf = [0u8; 32];
	let mut apos = 0usize;
	apos = write_tlv(&mut spki_alg_buf, apos, TAG_OID, OID_EC_PUBLIC_KEY)?;
	apos = write_tlv(&mut spki_alg_buf, apos, TAG_OID, OID_PRIME256V1)?;
	let mut spki_buf = [0u8; 128];
	let mut spos = 0usize;
	spos = write_tlv(&mut spki_buf, spos, TAG_SEQUENCE, &spki_alg_buf[..apos])?;
	spos = write_bit_string(&mut spki_buf, spos, pubkey_bytes)?;
	write_tlv(out, 0, TAG_SEQUENCE, &spki_buf[..spos])
}

fn encode_rsa_pubkey_seq(
	modulus_be: &[u8],
	exponent_be: &[u8],
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let mut body = [0u8; 300];
	let mut pos = 0usize;
	pos = write_positive_int(&mut body, pos, modulus_be)?;
	pos = write_positive_int(&mut body, pos, exponent_be)?;
	write_tlv(out, 0, TAG_SEQUENCE, &body[..pos])
}

/// Encodes an unsigned big-endian integer as a strict DER positive `INTEGER`.
///
/// DER forbids redundant leading `0x00` bytes *and* requires a single leading
/// `0x00` whenever the most-significant bit is `1` (`>= 0x80`); otherwise
/// decoders interpret an RSA modulus or exponent as a negative two's-complement
/// number and reject the certificate.
fn write_positive_int(out: &mut [u8], pos: usize, be_bytes: &[u8]) -> Result<usize, TlsCertError> {
	let mut trimmed = be_bytes;
	while trimmed.len() > 1 && trimmed[0] == 0 {
		trimmed = &trimmed[1..];
	}
	let needs_zero = trimmed.first().is_some_and(|b| (b & 0x80) != 0);
	let mut buf = [0u8; 272];
	let len = trimmed.len() + usize::from(needs_zero);
	if len > buf.len() {
		return Err(TlsCertError::BufferTooSmall);
	}
	let start = usize::from(needs_zero);
	if needs_zero {
		buf[0] = 0;
	}
	buf[start..start + trimmed.len()].copy_from_slice(trimmed);
	write_tlv(out, pos, TAG_INTEGER, &buf[..len])
}

fn build_cn_name(hostname: &str, out: &mut [u8]) -> Result<usize, TlsCertError> {
	let mut atv = [0u8; 96];
	let mut apos = 0usize;
	apos = write_tlv(&mut atv, apos, TAG_OID, OID_COMMON_NAME)?;
	apos = write_tlv(&mut atv, apos, TAG_UTF8_STRING, hostname.as_bytes())?;
	let mut rdn_seq = [0u8; 104];
	let rdn_seq_len = write_tlv(&mut rdn_seq, 0, TAG_SEQUENCE, &atv[..apos])?;
	let mut rdn_set = [0u8; 112];
	let rdn_set_len = write_tlv(&mut rdn_set, 0, TAG_SET, &rdn_seq[..rdn_seq_len])?;
	write_tlv(out, 0, TAG_SEQUENCE, &rdn_set[..rdn_set_len])
}

fn build_extensions(
	hostname: &str,
	ips: &[[u8; 4]],
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let mut pos = 0usize;

	// BasicConstraints: critical, CA:FALSE -> SEQUENCE {}
	pos = write_extension(out, pos, OID_BASIC_CONSTRAINTS, true, &[TAG_SEQUENCE, 0])?;

	// KeyUsage: critical, digitalSignature (bit 0 -> 0x80, 7 unused bits)
	let ku = [TAG_BIT_STRING, 2, 0x07, 0x80];
	pos = write_extension(out, pos, OID_KEY_USAGE, true, &ku)?;

	// ExtendedKeyUsage: serverAuth
	let mut eku_body = [0u8; 16];
	let eku_oid_len = write_tlv(&mut eku_body, 0, TAG_OID, OID_SERVER_AUTH)?;
	let mut eku_seq = [0u8; 24];
	let eku_len = write_tlv(&mut eku_seq, 0, TAG_SEQUENCE, &eku_body[..eku_oid_len])?;
	pos = write_extension(out, pos, OID_EXT_KEY_USAGE, false, &eku_seq[..eku_len])?;

	// SubjectAlternativeName: DNS:<hostname>, DNS:<hostname>, IP:...
	let mut san_items = [0u8; 256];
	let mut ipos = 0usize;
	ipos = write_tlv(&mut san_items, ipos, 0x82, hostname.as_bytes())?;
	let mut local_name = String::<72>::new();
	let _ = local_name.push_str(hostname);
	ipos = write_tlv(&mut san_items, ipos, 0x82, local_name.as_bytes())?;
	for ip in ips.iter().take(MAX_SAN_IPS) {
		ipos = write_tlv(&mut san_items, ipos, 0x87, ip)?;
	}
	let mut san_seq = [0u8; 272];
	let san_len = write_tlv(&mut san_seq, 0, TAG_SEQUENCE, &san_items[..ipos])?;
	write_extension(out, pos, OID_SUBJECT_ALT_NAME, false, &san_seq[..san_len])
}

fn write_extension(
	out: &mut [u8],
	pos: usize,
	oid: &[u8],
	critical: bool,
	value: &[u8],
) -> Result<usize, TlsCertError> {
	let mut body = [0u8; 300];
	let mut bpos = 0usize;
	bpos = write_tlv(&mut body, bpos, TAG_OID, oid)?;
	if critical {
		bpos = write_tlv(&mut body, bpos, TAG_BOOLEAN, &[0xFF])?;
	}
	bpos = write_tlv(&mut body, bpos, TAG_OCTET_STRING, value)?;
	write_tlv(out, pos, TAG_SEQUENCE, &body[..bpos])
}

// RFC 5758: `ecdsa-with-SHA256` AlgorithmIdentifier MUST omit the parameters
// field (no trailing ASN.1 NULL).
fn write_ecdsa_sha256_alg_id(out: &mut [u8], pos: usize) -> Result<usize, TlsCertError> {
	let mut body = [0u8; 16];
	let oid_len = write_tlv(&mut body, 0, TAG_OID, OID_ECDSA_SHA256)?;
	write_tlv(out, pos, TAG_SEQUENCE, &body[..oid_len])
}

// RFC 8017 / RFC 3279: RSA AlgorithmIdentifiers (`rsaEncryption` and
// `sha256WithRSAEncryption`) MUST carry an explicit ASN.1 NULL (`05 00`)
// parameters field; browsers reject certs where it is omitted.
fn write_rsa_encryption_alg_id(out: &mut [u8], pos: usize) -> Result<usize, TlsCertError> {
	let mut body = [0u8; 20];
	let mut bpos = write_tlv(&mut body, 0, TAG_OID, OID_RSA_ENCRYPTION)?;
	bpos = write_tlv(&mut body, bpos, TAG_NULL, &[])?;
	write_tlv(out, pos, TAG_SEQUENCE, &body[..bpos])
}

fn write_rsa_sha256_alg_id(out: &mut [u8], pos: usize) -> Result<usize, TlsCertError> {
	let mut body = [0u8; 20];
	let mut bpos = write_tlv(&mut body, 0, TAG_OID, OID_SHA256_WITH_RSA)?;
	bpos = write_tlv(&mut body, bpos, TAG_NULL, &[])?;
	write_tlv(out, pos, TAG_SEQUENCE, &body[..bpos])
}

// Writes `BIT STRING` directly into `out` (avoiding a fixed temp buffer that
// could overflow for 256 B RSA-2048 signatures or ~270 B RSA SPKI payloads).
// The leading `0x00` byte encodes "0 unused bits" in the final octet.
fn write_bit_string(out: &mut [u8], pos: usize, data: &[u8]) -> Result<usize, TlsCertError> {
	let len = data
		.len()
		.checked_add(1)
		.ok_or(TlsCertError::BufferTooSmall)?;
	let len_bytes = if len < 128 {
		1
	} else if len < 256 {
		2
	} else if len < 65_536 {
		3
	} else {
		return Err(TlsCertError::BufferTooSmall);
	};
	if pos + 1 + len_bytes + len > out.len() {
		return Err(TlsCertError::BufferTooSmall);
	}
	let mut idx = pos;
	out[idx] = TAG_BIT_STRING;
	idx += 1;
	if len < 128 {
		out[idx] = len as u8;
		idx += 1;
	} else if len < 256 {
		out[idx] = 0x81;
		out[idx + 1] = len as u8;
		idx += 2;
	} else {
		out[idx] = 0x82;
		out[idx + 1] = (len >> 8) as u8;
		out[idx + 2] = len as u8;
		idx += 3;
	}
	out[idx] = 0; // 0 unused bits
	idx += 1;
	out[idx..idx + data.len()].copy_from_slice(data);
	Ok(idx + data.len())
}

fn write_tlv(out: &mut [u8], pos: usize, tag: u8, value: &[u8]) -> Result<usize, TlsCertError> {
	let len = value.len();
	let len_bytes = if len < 128 {
		1
	} else if len < 256 {
		2
	} else if len < 65_536 {
		3
	} else {
		return Err(TlsCertError::BufferTooSmall);
	};
	let needed = 1 + len_bytes + len;
	if pos + needed > out.len() {
		return Err(TlsCertError::BufferTooSmall);
	}
	let mut idx = pos;
	out[idx] = tag;
	idx += 1;
	if len < 128 {
		out[idx] = len as u8;
		idx += 1;
	} else if len < 256 {
		out[idx] = 0x81;
		out[idx + 1] = len as u8;
		idx += 2;
	} else {
		out[idx] = 0x82;
		out[idx + 1] = (len >> 8) as u8;
		out[idx + 2] = len as u8;
		idx += 3;
	}
	out[idx..idx + len].copy_from_slice(value);
	Ok(idx + len)
}

fn append_slice(out: &mut [u8], pos: usize, data: &[u8]) -> Result<usize, TlsCertError> {
	if pos + data.len() > out.len() {
		return Err(TlsCertError::BufferTooSmall);
	}
	out[pos..pos + data.len()].copy_from_slice(data);
	Ok(pos + data.len())
}

fn read_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), TlsCertError> {
	let &tag = input.first().ok_or(TlsCertError::InvalidCertificate)?;
	let &first_len = input.get(1).ok_or(TlsCertError::InvalidCertificate)?;
	let (len, header_len) = if (first_len & 0x80) == 0 {
		(usize::from(first_len), 2usize)
	} else {
		let count = usize::from(first_len & 0x7F);
		if count == 0 || count > 2 {
			return Err(TlsCertError::InvalidCertificate);
		}
		let mut value = 0usize;
		for idx in 0..count {
			let &b = input.get(2 + idx).ok_or(TlsCertError::InvalidCertificate)?;
			value = (value << 8) | usize::from(b);
		}
		(value, 2 + count)
	};
	let end = header_len
		.checked_add(len)
		.ok_or(TlsCertError::InvalidCertificate)?;
	let value = input
		.get(header_len..end)
		.ok_or(TlsCertError::InvalidCertificate)?;
	Ok((tag, value, &input[end..]))
}

fn read_tlv_expect(input: &[u8], expected_tag: u8) -> Result<(&[u8], &[u8]), TlsCertError> {
	let (tag, value, rest) = read_tlv(input)?;
	if tag != expected_tag {
		return Err(TlsCertError::InvalidCertificate);
	}
	Ok((value, rest))
}

fn parse_ec_private_key_der(der: &[u8]) -> Result<[u8; 32], TlsCertError> {
	let (seq_body, rest) =
		read_tlv_expect(der, TAG_SEQUENCE).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	if !rest.is_empty() {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	// Version INTEGER (0 for PKCS#8, 1 for SEC1).
	let (ver, after_ver) =
		read_tlv_expect(seq_body, TAG_INTEGER).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	if ver == [0] {
		// PKCS#8 PrivateKeyInfo: version(0), algId, OCTET STRING(ECPrivateKey)
		let (alg_body, after_alg) = read_tlv_expect(after_ver, TAG_SEQUENCE)
			.map_err(|_| TlsCertError::InvalidPrivateKey)?;
		let (alg_oid, after_oid) =
			read_tlv_expect(alg_body, TAG_OID).map_err(|_| TlsCertError::InvalidPrivateKey)?;
		if alg_oid != OID_EC_PUBLIC_KEY {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		let (curve_oid, _) =
			read_tlv_expect(after_oid, TAG_OID).map_err(|_| TlsCertError::InvalidPrivateKey)?;
		if curve_oid != OID_PRIME256V1 {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		let (inner_octets, _) = read_tlv_expect(after_alg, TAG_OCTET_STRING)
			.map_err(|_| TlsCertError::InvalidPrivateKey)?;
		parse_sec1_ec_private_key(inner_octets)
	} else if ver == [1] {
		parse_sec1_ec_private_key(der)
	} else {
		Err(TlsCertError::InvalidPrivateKey)
	}
}

fn parse_sec1_ec_private_key(der: &[u8]) -> Result<[u8; 32], TlsCertError> {
	let (seq_body, _) =
		read_tlv_expect(der, TAG_SEQUENCE).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	let (ver, after_ver) =
		read_tlv_expect(seq_body, TAG_INTEGER).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	if ver != [1] {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	let (key_octets, mut rest) = read_tlv_expect(after_ver, TAG_OCTET_STRING)
		.map_err(|_| TlsCertError::InvalidPrivateKey)?;
	if key_octets.len() > 32 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	// If optional parameters [0] are present, confirm prime256v1.
	while !rest.is_empty() {
		let (tag, val, next) = read_tlv(rest).map_err(|_| TlsCertError::InvalidPrivateKey)?;
		if tag == TAG_CTX_0 {
			let (curve_oid, _) =
				read_tlv_expect(val, TAG_OID).map_err(|_| TlsCertError::InvalidPrivateKey)?;
			if curve_oid != OID_PRIME256V1 {
				return Err(TlsCertError::InvalidPrivateKey);
			}
		} else if tag != TAG_CTX_1 {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		rest = next;
	}
	let mut scalar = [0u8; 32];
	scalar[32 - key_octets.len()..].copy_from_slice(key_octets);
	Ok(scalar)
}

fn extract_common_name(name_body: &[u8]) -> String<MAX_CN_BYTES> {
	let mut out = String::new();
	let mut cursor = name_body;
	while let Ok((rdn_body, rest)) = read_tlv_expect(cursor, TAG_SET) {
		let mut rdn_cursor = rdn_body;
		while let Ok((atv_body, rdn_rest)) = read_tlv_expect(rdn_cursor, TAG_SEQUENCE) {
			if let Ok((oid, val_raw)) = read_tlv_expect(atv_body, TAG_OID)
				&& oid == OID_COMMON_NAME
				&& let Ok((tag, val, _)) = read_tlv(val_raw)
				&& matches!(tag, TAG_UTF8_STRING | TAG_PRINTABLE_STRING | TAG_IA5_STRING)
				&& let Ok(text) = core::str::from_utf8(val)
			{
				out.clear();
				let _ = out.push_str(text);
			}
			rdn_cursor = rdn_rest;
		}
		cursor = rest;
	}
	out
}

/// Decoded `SubjectPublicKeyInfo` payload.
///
/// Using an enum makes algorithm/key mismatches unrepresentable compared to a
/// tuple of `Option`s.
enum ParsedSpki {
	EcdsaP256([u8; P256_UNCOMPRESSED_PUBKEY_LEN]),
	Rsa2048([u8; 32]),
}

// Distinguishes EC P-256 and RSA SPKIs. For RSA, hashes the inner `BIT STRING`
// payload (`SEQUENCE { INTEGER n, INTEGER e }`) so
// `verify_rsa_key_matches_cert` can compare it identically via
// `rsa_spki_payload_sha256`.
fn parse_spki(spki_body: &[u8]) -> Result<ParsedSpki, TlsCertError> {
	let (alg_body, after_alg) = read_tlv_expect(spki_body, TAG_SEQUENCE)?;
	let (alg_oid, after_oid) = read_tlv_expect(alg_body, TAG_OID)?;
	if alg_oid == OID_EC_PUBLIC_KEY {
		let (curve_oid, _) = read_tlv_expect(after_oid, TAG_OID)?;
		if curve_oid != OID_PRIME256V1 {
			return Err(TlsCertError::InvalidCertificate);
		}
		let (bit_str, _) = read_tlv_expect(after_alg, TAG_BIT_STRING)?;
		if bit_str.len() != 1 + P256_UNCOMPRESSED_PUBKEY_LEN || bit_str[0] != 0 {
			return Err(TlsCertError::InvalidCertificate);
		}
		let mut key = [0u8; P256_UNCOMPRESSED_PUBKEY_LEN];
		key.copy_from_slice(&bit_str[1..]);
		return Ok(ParsedSpki::EcdsaP256(key));
	}
	if alg_oid == OID_RSA_ENCRYPTION {
		let (bit_str, _) = read_tlv_expect(after_alg, TAG_BIT_STRING)?;
		if bit_str.len() < 2 || bit_str[0] != 0 {
			return Err(TlsCertError::InvalidCertificate);
		}
		let digest = Sha256::digest(&bit_str[1..]);
		let mut sha = [0u8; 32];
		sha.copy_from_slice(&digest);
		return Ok(ParsedSpki::Rsa2048(sha));
	}
	Err(TlsCertError::InvalidCertificate)
}

fn parse_extensions(
	ctx_body: &[u8],
	san_dns: &mut Vec<String<MAX_CN_BYTES>, MAX_SAN_DNS>,
	san_ips: &mut Vec<[u8; 4], MAX_SAN_IPS>,
) -> Result<(), TlsCertError> {
	let (seq_body, _) = read_tlv_expect(ctx_body, TAG_SEQUENCE)?;
	let mut cursor = seq_body;
	while !cursor.is_empty() {
		let (ext_body, next) = read_tlv_expect(cursor, TAG_SEQUENCE)?;
		let (oid, mut rest) = read_tlv_expect(ext_body, TAG_OID)?;
		if let Some(&TAG_BOOLEAN) = rest.first() {
			let (_, after_crit) = read_tlv_expect(rest, TAG_BOOLEAN)?;
			rest = after_crit;
		}
		let (ext_val, _) = read_tlv_expect(rest, TAG_OCTET_STRING)?;
		if oid == OID_SUBJECT_ALT_NAME {
			let (san_body, _) = read_tlv_expect(ext_val, TAG_SEQUENCE)?;
			let mut san_cur = san_body;
			while !san_cur.is_empty() {
				let (tag, val, san_next) = read_tlv(san_cur)?;
				if tag == 0x82 {
					if let Ok(text) = core::str::from_utf8(val) {
						let mut s = String::new();
						if s.push_str(text).is_ok() {
							let _ = san_dns.push(s);
						}
					}
				} else if tag == 0x87 && val.len() == 4 {
					let _ = san_ips.push([val[0], val[1], val[2], val[3]]);
				}
				san_cur = san_next;
			}
		}
		cursor = next;
	}
	Ok(())
}

fn write_asn1_time(out: &mut [u8], pos: usize, unix_seconds: i64) -> Result<usize, TlsCertError> {
	let (year, month, day, hour, minute, second) = unix_to_civil(unix_seconds);
	if year <= 2049 {
		let yy = (year % 100) as u8;
		let buf = [
			b'0' + (yy / 10),
			b'0' + (yy % 10),
			b'0' + (month / 10),
			b'0' + (month % 10),
			b'0' + (day / 10),
			b'0' + (day % 10),
			b'0' + (hour / 10),
			b'0' + (hour % 10),
			b'0' + (minute / 10),
			b'0' + (minute % 10),
			b'0' + (second / 10),
			b'0' + (second % 10),
			b'Z',
		];
		write_tlv(out, pos, TAG_UTC_TIME, &buf)
	} else {
		let buf = [
			b'0' + ((year / 1000) % 10) as u8,
			b'0' + ((year / 100) % 10) as u8,
			b'0' + ((year / 10) % 10) as u8,
			b'0' + (year % 10) as u8,
			b'0' + (month / 10),
			b'0' + (month % 10),
			b'0' + (day / 10),
			b'0' + (day % 10),
			b'0' + (hour / 10),
			b'0' + (hour % 10),
			b'0' + (minute / 10),
			b'0' + (minute % 10),
			b'0' + (second / 10),
			b'0' + (second % 10),
			b'Z',
		];
		write_tlv(out, pos, TAG_GEN_TIME, &buf)
	}
}

fn parse_asn1_time(tag: u8, val: &[u8]) -> Result<i64, TlsCertError> {
	let (year, rest) = if tag == TAG_UTC_TIME {
		if val.len() != 13 || val[12] != b'Z' {
			return Err(TlsCertError::InvalidCertificate);
		}
		let yy = parse_two_digits(val[0], val[1])? as i64;
		let full_year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
		(full_year, &val[2..12])
	} else if tag == TAG_GEN_TIME {
		if val.len() != 15 || val[14] != b'Z' {
			return Err(TlsCertError::InvalidCertificate);
		}
		let century = parse_two_digits(val[0], val[1])? as i64;
		let yy = parse_two_digits(val[2], val[3])? as i64;
		(century * 100 + yy, &val[4..14])
	} else {
		return Err(TlsCertError::InvalidCertificate);
	};
	let month = parse_two_digits(rest[0], rest[1])?;
	let day = parse_two_digits(rest[2], rest[3])?;
	let hour = parse_two_digits(rest[4], rest[5])?;
	let minute = parse_two_digits(rest[6], rest[7])?;
	let second = parse_two_digits(rest[8], rest[9])?;
	if !(1..=12).contains(&month)
		|| !(1..=31).contains(&day)
		|| hour > 23
		|| minute > 59
		|| second > 59
	{
		return Err(TlsCertError::InvalidCertificate);
	}
	Ok(civil_to_unix(year, month, day, hour, minute, second))
}

fn parse_two_digits(hi: u8, lo: u8) -> Result<u8, TlsCertError> {
	if !hi.is_ascii_digit() || !lo.is_ascii_digit() {
		return Err(TlsCertError::InvalidCertificate);
	}
	Ok((hi - b'0') * 10 + (lo - b'0'))
}

/// Howard Hinnant's civil-from-days algorithm (UTC).
fn unix_to_civil(unix_seconds: i64) -> (i64, u8, u8, u8, u8, u8) {
	let days = unix_seconds.div_euclid(86_400);
	let sod = unix_seconds.rem_euclid(86_400);
	let z = days + 719_468;
	let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
	let doe = (z - era * 146_097) as u64;
	let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
	let y = yoe as i64 + era * 400;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let d = doy - (153 * mp + 2) / 5 + 1;
	let m = if mp < 10 { mp + 3 } else { mp - 9 };
	let year = y + i64::from(m <= 2);
	let hour = (sod / 3600) as u8;
	let minute = ((sod % 3600) / 60) as u8;
	let second = (sod % 60) as u8;
	(year, m as u8, d as u8, hour, minute, second)
}

/// Howard Hinnant's days-from-civil algorithm (UTC).
fn civil_to_unix(year: i64, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> i64 {
	let y = year - i64::from(month <= 2);
	let era = if y >= 0 { y } else { y - 399 } / 400;
	let yoe = (y - era * 400) as u64;
	let m = u64::from(month);
	let d = u64::from(day);
	let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	let days = era * 146_097 + doe as i64 - 719_468;
	days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
	while let Some(&first) = bytes.first() {
		if first.is_ascii_whitespace() {
			bytes = &bytes[1..];
		} else {
			break;
		}
	}
	while let Some(&last) = bytes.last() {
		if last.is_ascii_whitespace() {
			bytes = &bytes[..bytes.len() - 1];
		} else {
			break;
		}
	}
	bytes
}

fn decode_first_pem_block(pem: &[u8], out: &mut [u8]) -> Result<usize, TlsCertError> {
	let begin_end = find_bytes(pem, b"-----", 11).ok_or(TlsCertError::InvalidCertificate)?;
	let body_start = begin_end + 5;
	let end_marker =
		find_bytes(&pem[body_start..], b"-----END ", 0).ok_or(TlsCertError::InvalidCertificate)?;
	let b64_slice = &pem[body_start..body_start + end_marker];

	let mut quad = [0u8; 4];
	let mut qlen = 0usize;
	let mut written = 0usize;
	let mut saw_pad = false;
	for &byte in b64_slice {
		if byte.is_ascii_whitespace() {
			continue;
		}
		if byte == b'=' {
			saw_pad = true;
			quad[qlen] = 64;
			qlen += 1;
		} else if saw_pad {
			return Err(TlsCertError::InvalidCertificate);
		} else {
			quad[qlen] = decode_b64_char(byte)?;
			qlen += 1;
		}
		if qlen == 4 {
			if written + 1 > out.len() {
				return Err(TlsCertError::BufferTooSmall);
			}
			out[written] = (quad[0] << 2) | (quad[1] >> 4);
			written += 1;
			if quad[2] != 64 {
				if written + 1 > out.len() {
					return Err(TlsCertError::BufferTooSmall);
				}
				out[written] = (quad[1] << 4) | (quad[2] >> 2);
				written += 1;
				if quad[3] != 64 {
					if written + 1 > out.len() {
						return Err(TlsCertError::BufferTooSmall);
					}
					out[written] = (quad[2] << 6) | quad[3];
					written += 1;
				}
			}
			qlen = 0;
		}
	}
	if qlen != 0 {
		return Err(TlsCertError::InvalidCertificate);
	}
	Ok(written)
}

fn decode_b64_char(byte: u8) -> Result<u8, TlsCertError> {
	match byte {
		b'A'..=b'Z' => Ok(byte - b'A'),
		b'a'..=b'z' => Ok(byte - b'a' + 26),
		b'0'..=b'9' => Ok(byte - b'0' + 52),
		b'+' => Ok(62),
		b'/' => Ok(63),
		_ => Err(TlsCertError::InvalidCertificate),
	}
}

fn find_bytes(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
	if start + needle.len() > haystack.len() {
		return None;
	}
	let mut idx = start;
	while idx + needle.len() <= haystack.len() {
		if &haystack[idx..idx + needle.len()] == needle {
			return Some(idx);
		}
		idx += 1;
	}
	None
}
