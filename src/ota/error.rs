//! Error types for OTA storage, verification, manifest parsing, and HTTPS
//! updates.

#[cfg(feature = "ota-http")]
use crate::net::http::client::HttpClientError;

/// Errors returned by dual-slot OTA writing, verification, and slot activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaError {
	/// A flash read, write, or erase operation failed.
	FlashError,
	/// The ESP-IDF partition table could not be read or validated.
	PartitionTableInvalid,
	/// No `otadata` partition or fewer than two OTA app slots were found.
	NoOtaPartition,
	/// The firmware image exceeds the target OTA slot capacity.
	ImageTooLarge {
		/// Requested or received image size in bytes.
		size: usize,
		/// Capacity of the inactive OTA slot in bytes.
		capacity: usize,
	},
	/// The first bytes do not match a valid ESP-IDF app image header (`0xE9`).
	InvalidImageHeader,
	/// Segment layout, checksum padding, or appended internal hash is invalid.
	InvalidImageStructure,
	/// The received byte count did not match the expected size.
	SizeMismatch {
		/// Expected image size in bytes.
		expected: usize,
		/// Actual bytes written in bytes.
		actual: usize,
	},
	/// Streaming or flash read-back SHA-256 digest did not match the expected
	/// value.
	Sha256Mismatch,
	/// Ed25519 signature verification failed.
	SignatureInvalid,
	/// The provided Ed25519 public key bytes are invalid.
	PublicKeyInvalid,
	/// A caller-supplied buffer does not meet alignment or minimum size
	/// requirements.
	InvalidBufferSize,
	/// The requested OTA state transition is invalid for the current slot
	/// state.
	StateTransitionInvalid,
	/// The running firmware has not been confirmed as valid.
	NotConfirmed,
}

/// Errors returned when parsing or validating an OTA release manifest JSON
/// document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestError {
	/// The document is not valid UTF-8 or valid flat JSON object syntax.
	InvalidJson,
	/// A required manifest field is missing.
	MissingField(&'static str),
	/// A field has the wrong JSON type or invalid value/format.
	InvalidField(&'static str),
	/// A string field exceeded its fixed-capacity buffer.
	FieldTooLong(&'static str),
	/// The manifest targets a different chip family.
	ChipMismatch,
	/// The manifest version is not newer than the currently running version.
	VersionNotNewer,
	/// The declared image size exceeds the target OTA slot capacity.
	ImageTooLarge,
}

/// Errors returned by the end-to-end HTTPS OTA orchestrator.
#[cfg(feature = "ota-http")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaHttpError {
	/// Underlying HTTP/HTTPS transport error.
	Http(HttpClientError),
	/// Manifest parsing or device compatibility error.
	Manifest(ManifestError),
	/// Flash write, image validation, SHA-256, signature, or activation error.
	Ota(OtaError),
	/// The manifest did not include the required Ed25519 signature.
	MissingSignature,
	/// A plaintext `http://` URL was supplied without `allow_insecure_http`.
	InsecureSchemeNotAllowed,
	/// A hex-encoded SHA-256 digest was malformed.
	InvalidHexDigest,
	/// A hex-encoded Ed25519 signature was malformed.
	InvalidHexSignature,
	/// The manifest download exceeded the caller's `manifest_buf` capacity.
	ManifestTooLarge,
}

#[cfg(feature = "ota-http")]
impl From<HttpClientError> for OtaHttpError {
	fn from(err: HttpClientError) -> Self {
		Self::Http(err)
	}
}

#[cfg(feature = "ota-http")]
impl From<ManifestError> for OtaHttpError {
	fn from(err: ManifestError) -> Self {
		Self::Manifest(err)
	}
}

#[cfg(feature = "ota-http")]
impl From<OtaError> for OtaHttpError {
	fn from(err: OtaError) -> Self {
		Self::Ota(err)
	}
}
