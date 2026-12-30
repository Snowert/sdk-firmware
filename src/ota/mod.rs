//! Dual-slot ESP-IDF over-the-air (OTA) update engine with SHA-256 read-back
//! verification, ESP-IDF image structure validation, Ed25519 signature checks,
//! and HTTPS manifest/binary orchestration.

pub mod error;
pub mod image;
pub mod manifest;
pub mod session;
pub mod storage;
pub mod verify;

#[cfg(feature = "ota-http")]
pub mod http;

pub use error::{ManifestError, OtaError};
#[cfg(feature = "ota-http")]
pub use error::OtaHttpError;

pub use image::{
	ESP_IMAGE_HASH_LEN, ESP_IMAGE_HEADER_LEN, ESP_IMAGE_HEADER_MAGIC, ESP_IMAGE_MAX_SEGMENTS,
	EspImageLayout, validate_image_header_prefix, verify_image_structure_and_internal_hash,
};

pub use manifest::{
	MAX_MANIFEST_CHIP_LEN, MAX_MANIFEST_URL_LEN, MAX_MANIFEST_VERSION_LEN, OtaManifest, SemVer,
	parse_manifest_json, parse_semver, validate_manifest_for_device,
};

pub use session::{OtaSession, OtaVerification, OtaVerifiedImage};

pub use storage::{
	EspOtaFlashRegion, OTA_4M_PARTITION_TABLE_CSV, OTA_SECTOR_SIZE, OTA_WRITE_ALIGN,
	OtaFlashTarget, OtaSlot, OtaState, RunningSlotInfo, activate_verified_slot,
	confirm_running_image, mark_running_invalid_and_rollback, open_ota_updater, running_slot_info,
};

pub use verify::{Sha256Hasher, ct_eq_32, parse_hex_32, parse_hex_64};
#[cfg(feature = "ota-verify-ed25519")]
pub use verify::verify_ed25519_digest;

#[cfg(feature = "ota-http")]
pub use http::{
	OtaBinaryTarget, OtaHttpBuffers, OtaHttpConfig, OtaProgress, OtaUpdateOutcome, fetch_manifest,
	update_from_binary_url, update_from_manifest_url,
};

#[cfg(test)]
mod tests;
