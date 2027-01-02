//! Hardware-agnostic ECDSA P-256 and optional RSA-2048 TLS certificate
//! lifecycle helpers.
//!
//! Provides zero-allocation `no_std` self-signed X.509 v3 generation, hot
//! hostname re-signing, custom PEM/DER upload validation (with key-to-cert
//! matching), rotation (refused while a custom certificate is active), reset
//! back to self-signed, CRC32-protected binary encoding (`ATLS` v2, backwards
//! compatible with v1), and a two-phase RTC/NTP validity policy compliant with
//! the 398-day browser limit.

pub mod manager;
#[cfg(feature = "net-tls-cert-rsa")]
pub mod rsa;
pub mod x509;

#[cfg(test)]
mod tests;

pub use manager::{
	CertValidityState, MAX_CERT_DER_BYTES, MAX_ENCODED_TLS_CERT_BYTES, MAX_SAN_DNS_ENTRIES,
	MAX_SAN_IP_ENTRIES, PROVISIONAL_NOT_BEFORE_UTC, PROVISIONAL_SPAN_SECONDS,
	RENEW_BEFORE_EXPIRY_SECONDS, SYNCED_BACKDATE_SECONDS, SYNCED_FORWARD_SECONDS, TlsCertError,
	TlsCertMode, TlsCertRecord, TlsCertStatus,
};
#[cfg(feature = "net-tls-cert-rsa")]
pub use rsa::{
	extract_rsa2048_private_key_der, generate_rsa2048_key_der, sign_self_signed_rsa_x509_der,
	verify_rsa_key_matches_cert,
};
pub use x509::{
	MAX_CN_BYTES, MAX_PRIVATE_KEY_DER_BYTES, MAX_SEC1_P256_DER_BYTES, MAX_SERIAL_BYTES,
	RsaPublicKeyRef, TlsKeyAlgorithm, X509CertSpec, X509Metadata, build_self_signed_rsa_x509_der,
	build_self_signed_x509_der, decode_pem_or_der, encode_p256_sec1_der, encode_rsa_spki_der,
	extract_p256_private_key, parse_x509_metadata, rsa_spki_payload_sha256,
	verify_key_matches_cert,
};
