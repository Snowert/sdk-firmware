//! End-to-end HTTPS OTA orchestrator with mandatory Ed25519 signature
//! verification.
//!
//! Plaintext `http://` URLs and `https://` → `http://` redirects are rejected by
//! default (`HttpClientConfig::allow_insecure_http = false`). Manifest
//! downloads require an Ed25519 signature over the raw 32-byte SHA-256 digest
//! of the `.bin`.

use super::{
	error::OtaHttpError,
	manifest::{OtaManifest, parse_manifest_json, validate_manifest_for_device},
	session::{OtaSession, OtaVerification},
	storage::{
		EspOtaFlashRegion, OTA_SECTOR_SIZE, OtaSlot, activate_verified_slot, open_ota_updater,
	},
};
use crate::net::http::{
	client::{
		HttpClientBuffers, HttpClientConfig, HttpClientError, HttpGetRequest, https_get_stream,
	},
	tls::{CryptoProvider, TlsBuffers},
	url::{UrlScheme, parse_url},
};
use core::cell::Cell;
use embassy_net::Stack;
use esp_bootloader_esp_idf::partitions::{FlashStorage, PARTITION_TABLE_MAX_LEN};

/// Progress events emitted during an HTTPS OTA update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaProgress {
	/// Fetching the release `manifest.json`.
	FetchingManifest,
	/// Manifest parsed and validated against chip, version, signature presence,
	/// and slot size.
	ManifestVerified {
		/// Declared firmware binary size in bytes.
		size: u32,
	},
	/// Connecting to the firmware binary URL.
	Connecting,
	/// Streaming firmware bytes into the inactive OTA slot.
	Downloading {
		/// Logical bytes written to the session so far.
		bytes_written: usize,
		/// Total expected size in bytes, if known from manifest or
		/// `Content-Length`.
		total_bytes: Option<usize>,
	},
	/// Re-reading flash to verify SHA-256, ESP-IDF image layout, and Ed25519
	/// signature.
	Verifying,
	/// Updating `otadata` to select the verified slot for the next boot.
	Activating,
	/// Update completed and activated; the caller may now perform a software
	/// reset.
	ReadyToReboot {
		/// Newly activated OTA slot.
		next_slot: OtaSlot,
		/// Exact firmware size written and verified in bytes.
		bytes_written: usize,
	},
}

/// Configuration for [`update_from_binary_url`], [`fetch_manifest`], and
/// [`update_from_manifest_url`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaHttpConfig {
	/// Underlying HTTP/HTTPS client policy (`allow_insecure_http` defaults to
	/// `false`).
	pub http: HttpClientConfig,
	/// Permits installing a version equal to or older than `current_version`.
	/// Defaults to `false`.
	pub allow_downgrade: bool,
	/// Validates ESP-IDF segment structure and any appended internal hash.
	/// Defaults to `true`.
	pub verify_esp_image_structure: bool,
}

impl Default for OtaHttpConfig {
	fn default() -> Self {
		Self {
			http: HttpClientConfig::default(),
			allow_downgrade: false,
			verify_esp_image_structure: true,
		}
	}
}

/// Caller-owned scratch buffers used throughout an HTTPS OTA update (zero heap
/// allocation).
pub struct OtaHttpBuffers<'a> {
	/// TCP socket receive buffer (e.g. 4096 bytes).
	pub tcp_rx: &'a mut [u8],
	/// TCP socket transmit buffer (e.g. 1024–2048 bytes).
	pub tcp_tx: &'a mut [u8],
	/// TLS read-record buffer (recommended: `RECOMMENDED_TLS_READ_BUF_LEN` =
	/// 16640 bytes).
	pub tls_read: &'a mut [u8],
	/// TLS write-record buffer (recommended: `RECOMMENDED_TLS_WRITE_BUF_LEN` =
	/// 4096 bytes).
	pub tls_write: &'a mut [u8],
	/// HTTP header and streaming chunk buffer (e.g. 2048–4096 bytes).
	pub io_buf: &'a mut [u8],
	/// 4 KiB flash staging sector buffer (also reused during SHA-256 read-back
	/// verification).
	pub sector_buf: &'a mut [u8; OTA_SECTOR_SIZE],
	/// Temporary buffer used to parse the ESP-IDF partition table (3072 bytes).
	pub partition_table_buf: &'a mut [u8; PARTITION_TABLE_MAX_LEN],
}

/// Direct binary download target with mandatory SHA-256 and Ed25519
/// verification metadata.
pub struct OtaBinaryTarget<'a> {
	/// Firmware `.bin` URL (`https://` required unless `config.http.allow_insecure_http` is `true`).
	pub url: &'a str,
	/// Expected SHA-256 digest of the complete `.bin` file.
	pub expected_sha256: [u8; 32],
	/// Optional expected exact size in bytes.
	pub expected_size: Option<usize>,
	/// Trusted Ed25519 public key compiled into the firmware.
	pub ed25519_public_key: &'a [u8; 32],
	/// Ed25519 signature over the raw 32-byte `expected_sha256` digest.
	pub ed25519_signature: &'a [u8; 64],
}

/// Verified and activated OTA update outcome returned to the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaUpdateOutcome {
	/// Newly activated OTA slot selected for the next boot.
	pub next_slot: OtaSlot,
	/// Exact firmware byte length written and verified.
	pub bytes_written: usize,
	/// Verified SHA-256 digest of the installed image.
	pub sha256: [u8; 32],
}

fn check_url_scheme_policy(url: &str, config: &OtaHttpConfig) -> Result<(), OtaHttpError> {
	let parsed = parse_url(url).map_err(HttpClientError::Url)?;
	if parsed.scheme == UrlScheme::Http && !config.http.allow_insecure_http {
		return Err(OtaHttpError::InsecureSchemeNotAllowed);
	}
	Ok(())
}

/// Downloads, verifies (SHA-256 read-back + ESP-IDF structure + Ed25519), and
/// activates a firmware `.bin` from `target.url`.
///
/// Does not automatically reset the chip: once `Ok(outcome)` is returned, the
/// caller may flush logs, update UI/LEDs, disconnect Wi-Fi, and trigger a
/// software reset.
#[allow(clippy::too_many_arguments)]
pub async fn update_from_binary_url<P>(
	stack: Stack<'_>,
	flash: &mut FlashStorage<'_>,
	target: &OtaBinaryTarget<'_>,
	provider: &mut P,
	buffers: &mut OtaHttpBuffers<'_>,
	config: &OtaHttpConfig,
	extra_headers: &[(&str, &str)],
	mut on_progress: impl FnMut(OtaProgress),
) -> Result<OtaUpdateOutcome, OtaHttpError>
where
	P: CryptoProvider,
	P::CipherSuite: 'static,
{
	check_url_scheme_policy(target.url, config)?;

	let mut updater = open_ota_updater(flash, buffers.partition_table_buf)?;
	let (next_region, _slot_sub) = updater
		.next_partition()
		.map_err(|_| super::error::OtaError::NoOtaPartition)?;
	let mut session = OtaSession::new(
		EspOtaFlashRegion(next_region),
		buffers.sector_buf,
		target.expected_size,
	)?;

	on_progress(OtaProgress::Connecting);

	let total_hint = Cell::new(target.expected_size);
	let mut session_err = None;
	let mut tls_bufs = TlsBuffers {
		read_record: buffers.tls_read,
		write_record: buffers.tls_write,
	};

	let request = HttpGetRequest {
		url: target.url,
		config: &config.http,
		extra_headers,
	};
	let mut http_bufs = HttpClientBuffers {
		tcp_rx: buffers.tcp_rx,
		tcp_tx: buffers.tcp_tx,
		io_buf: buffers.io_buf,
	};
	let download_res = https_get_stream(
		stack,
		&request,
		&mut http_bufs,
		&mut tls_bufs,
		provider,
		|meta| {
			if total_hint.get().is_none() {
				total_hint.set(
					meta.content_length
						.and_then(|len| usize::try_from(len).ok()),
				);
			}
		},
		|chunk| {
			if let Err(err) = session.write_chunk(chunk) {
				session_err = Some(err);
				return Err(());
			}
			on_progress(OtaProgress::Downloading {
				bytes_written: session.bytes_written(),
				total_bytes: total_hint.get(),
			});
			Ok(())
		},
	)
	.await;

	if let Some(err) = session_err {
		return Err(OtaHttpError::Ota(err));
	}
	download_res?;

	on_progress(OtaProgress::Verifying);

	let verification = OtaVerification {
		expected_sha256: target.expected_sha256,
		expected_size: target.expected_size,
		ed25519_public_key: target.ed25519_public_key,
		ed25519_signature: target.ed25519_signature,
		verify_esp_image_structure: config.verify_esp_image_structure,
	};
	let verified = session.finish_and_verify(&verification)?;

	on_progress(OtaProgress::Activating);
	let next_slot = activate_verified_slot(&mut updater)?;

	on_progress(OtaProgress::ReadyToReboot {
		next_slot,
		bytes_written: verified.bytes_written,
	});

	Ok(OtaUpdateOutcome {
		next_slot,
		bytes_written: verified.bytes_written,
		sha256: verified.sha256,
	})
}

/// Fetches and parses a bounded `manifest.json` over HTTPS without touching
/// flash.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_manifest<P>(
	stack: Stack<'_>,
	manifest_url: &str,
	provider: &mut P,
	tcp_rx: &mut [u8],
	tcp_tx: &mut [u8],
	tls_read: &mut [u8],
	tls_write: &mut [u8],
	io_buf: &mut [u8],
	manifest_buf: &mut [u8],
	config: &OtaHttpConfig,
	extra_headers: &[(&str, &str)],
) -> Result<OtaManifest, OtaHttpError>
where
	P: CryptoProvider,
	P::CipherSuite: 'static,
{
	check_url_scheme_policy(manifest_url, config)?;

	let mut written = 0usize;
	let mut overflow = false;
	let mut tls_bufs = TlsBuffers {
		read_record: tls_read,
		write_record: tls_write,
	};

	let request = HttpGetRequest {
		url: manifest_url,
		config: &config.http,
		extra_headers,
	};
	let mut http_bufs = HttpClientBuffers {
		tcp_rx,
		tcp_tx,
		io_buf,
	};
	https_get_stream(
		stack,
		&request,
		&mut http_bufs,
		&mut tls_bufs,
		provider,
		|_meta| {},
		|chunk| {
			let Some(end) = written.checked_add(chunk.len()) else {
				overflow = true;
				return Err(());
			};
			if end > manifest_buf.len() {
				overflow = true;
				return Err(());
			}
			manifest_buf[written..end].copy_from_slice(chunk);
			written = end;
			Ok(())
		},
	)
	.await
	.map_err(|err| {
		if overflow {
			OtaHttpError::ManifestTooLarge
		} else {
			OtaHttpError::Http(err)
		}
	})?;

	let manifest = parse_manifest_json(&manifest_buf[..written])?;
	Ok(manifest)
}

/// Fetches a release `manifest.json`, validates compatibility and signature
/// presence, downloads the referenced `.bin` over HTTPS, verifies SHA-256 +
/// ESP-IDF structure + Ed25519 signature, and activates the inactive OTA slot.
#[allow(clippy::too_many_arguments)]
pub async fn update_from_manifest_url<P>(
	stack: Stack<'_>,
	flash: &mut FlashStorage<'_>,
	manifest_url: &str,
	current_version: Option<&str>,
	current_chip: &str,
	ed25519_public_key: &[u8; 32],
	provider: &mut P,
	buffers: &mut OtaHttpBuffers<'_>,
	manifest_buf: &mut [u8],
	config: &OtaHttpConfig,
	extra_headers: &[(&str, &str)],
	mut on_progress: impl FnMut(OtaProgress),
) -> Result<OtaUpdateOutcome, OtaHttpError>
where
	P: CryptoProvider,
	P::CipherSuite: 'static,
{
	on_progress(OtaProgress::FetchingManifest);

	let manifest = fetch_manifest(
		stack,
		manifest_url,
		provider,
		buffers.tcp_rx,
		buffers.tcp_tx,
		buffers.tls_read,
		buffers.tls_write,
		buffers.io_buf,
		manifest_buf,
		config,
		extra_headers,
	)
	.await?;

	let signature = manifest
		.signature
		.as_ref()
		.ok_or(OtaHttpError::MissingSignature)?;

	// Check the inactive slot capacity before starting the binary download.
	let slot_capacity = {
		let mut updater = open_ota_updater(flash, buffers.partition_table_buf)?;
		let (next_region, _slot_sub) = updater
			.next_partition()
			.map_err(|_| super::error::OtaError::NoOtaPartition)?;
		next_region.capacity()
	};

	validate_manifest_for_device(
		&manifest,
		current_version,
		current_chip,
		config.allow_downgrade,
		slot_capacity,
	)?;
	check_url_scheme_policy(manifest.url.as_str(), config)?;

	on_progress(OtaProgress::ManifestVerified {
		size: manifest.size,
	});

	let target = OtaBinaryTarget {
		url: manifest.url.as_str(),
		expected_sha256: manifest.sha256,
		expected_size: Some(manifest.size as usize),
		ed25519_public_key,
		ed25519_signature: signature,
	};

	update_from_binary_url(
		stack,
		flash,
		&target,
		provider,
		buffers,
		config,
		extra_headers,
		on_progress,
	)
	.await
}
