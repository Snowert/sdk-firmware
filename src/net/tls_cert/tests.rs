use crate::net::tls_cert::{
	CertValidityState, MAX_ENCODED_TLS_CERT_BYTES, MAX_SEC1_P256_DER_BYTES,
	PROVISIONAL_NOT_BEFORE_UTC, PROVISIONAL_SPAN_SECONDS, SYNCED_BACKDATE_SECONDS,
	SYNCED_FORWARD_SECONDS, TlsCertError, TlsCertMode, TlsCertRecord, build_self_signed_x509_der,
	encode_p256_sec1_der, extract_p256_private_key, parse_x509_metadata,
};

const KEY_A: [u8; 32] = [0x11; 32];
const KEY_B: [u8; 32] = [0x22; 32];
const SERIAL_1: [u8; 16] = [0xA1; 16];
const SERIAL_2: [u8; 16] = [0xB2; 16];
const SYNCED_NOW: i64 = 1_800_000_000;

fn encode_base64(input: &[u8], out: &mut [u8]) -> usize {
	const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
	let mut o = 0usize;
	let mut i = 0usize;
	while i < input.len() {
		let b0 = input[i];
		let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
		let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
		let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
		out[o] = TABLE[((triple >> 18) & 0x3F) as usize];
		out[o + 1] = TABLE[((triple >> 12) & 0x3F) as usize];
		out[o + 2] = if i + 1 < input.len() {
			TABLE[((triple >> 6) & 0x3F) as usize]
		} else {
			b'='
		};
		out[o + 3] = if i + 2 < input.len() {
			TABLE[(triple & 0x3F) as usize]
		} else {
			b'='
		};
		o += 4;
		i += 3;
	}
	o
}

fn wrap_pem(label: &str, der: &[u8], out: &mut [u8]) -> usize {
	let mut pos = 0usize;
	for part in ["-----BEGIN ", label, "-----\n"] {
		out[pos..pos + part.len()].copy_from_slice(part.as_bytes());
		pos += part.len();
	}
	pos += encode_base64(der, &mut out[pos..]);
	out[pos] = b'\n';
	pos += 1;
	for part in ["-----END ", label, "-----\n"] {
		out[pos..pos + part.len()].copy_from_slice(part.as_bytes());
		pos += part.len();
	}
	pos
}

#[test]
fn generates_provisional_self_signed_cert_under_398_days() {
	let record =
		TlsCertRecord::generate_self_signed(KEY_A, SERIAL_1, "Aube", &[[192, 168, 4, 1]], None);
	assert!(record.is_ok());
	let Ok(record) = record else {
		return;
	};
	assert_eq!(record.mode(), TlsCertMode::SelfSigned);
	assert!(record.can_rotate());
	assert!(record.validity_provisional());

	let status = record.status(None);
	assert!(status.is_ok());
	let Ok(status) = status else {
		return;
	};
	assert_eq!(status.validity_state, CertValidityState::Provisional);
	assert_eq!(status.subject_cn.as_str(), "aube");
	assert_eq!(status.issuer_cn.as_str(), "aube");
	assert_eq!(status.not_before_utc, PROVISIONAL_NOT_BEFORE_UTC);
	assert_eq!(
		status.not_after_utc - status.not_before_utc,
		PROVISIONAL_SPAN_SECONDS
	);
	assert!(status.not_after_utc - status.not_before_utc <= 398 * 86_400);
	assert_eq!(status.san_dns.len(), 2);
	assert_eq!(status.san_dns[0].as_str(), "aube");
	assert_eq!(status.san_dns[1].as_str(), "aube");
	assert_eq!(status.san_ips.as_slice(), &[[192, 168, 4, 1]]);
	assert_eq!(status.fingerprint_sha256.len(), 64);
	assert_eq!(status.key_algorithm, "ECDSA-P256");
}

#[test]
fn resigns_on_hostname_change_and_clock_sync_idempotently() {
	let Ok(mut record) =
		TlsCertRecord::generate_self_signed(KEY_A, SERIAL_1, "aube", &[[192, 168, 4, 1]], None)
	else {
		assert!(false);
		return;
	};
	let first_fp = match record.status(None) {
		Ok(s) => s.fingerprint_sha256,
		Err(_) => {
			assert!(false);
			return;
		}
	};

	// Hot hostname change keeps key and updates CN + SANs.
	let changed = record.resign_for_hostname(SERIAL_2, "chambre", &[[192, 168, 4, 1]], None);
	assert_eq!(changed, Ok(true));
	let Ok(after_host) = record.status(None) else {
		assert!(false);
		return;
	};
	assert_eq!(after_host.subject_cn.as_str(), "chambre");
	assert_eq!(after_host.san_dns[1].as_str(), "chambre");
	assert_ne!(after_host.fingerprint_sha256, first_fp);

	// First RTC/NTP sync anchors validity to [now - 24h, now + 365d].
	let synced = record.sync_clock(SERIAL_1, "chambre", &[[192, 168, 4, 1]], SYNCED_NOW);
	assert_eq!(synced, Ok(true));
	let Ok(after_sync) = record.status(Some(SYNCED_NOW)) else {
		assert!(false);
		return;
	};
	assert!(!after_sync.validity_provisional);
	assert_eq!(after_sync.validity_state, CertValidityState::Valid);
	assert_eq!(
		after_sync.not_before_utc,
		SYNCED_NOW - SYNCED_BACKDATE_SECONDS
	);
	assert_eq!(
		after_sync.not_after_utc,
		SYNCED_NOW + SYNCED_FORWARD_SECONDS
	);
	assert!(after_sync.not_after_utc - after_sync.not_before_utc <= 398 * 86_400);

	// Second sync shortly after is a no-op.
	assert_eq!(
		record.sync_clock(SERIAL_2, "chambre", &[[192, 168, 4, 1]], SYNCED_NOW + 60),
		Ok(false)
	);
	// Near expiry (< 30 days remaining) triggers automatic renewal.
	assert_eq!(
		record.sync_clock(
			SERIAL_2,
			"chambre",
			&[[192, 168, 4, 1]],
			SYNCED_NOW + SYNCED_FORWARD_SECONDS - 10 * 86_400
		),
		Ok(true)
	);
}

#[test]
fn custom_upload_blocks_rotate_and_reset_restores_self_signed() {
	let mut der = [0u8; 1024];
	let Ok(der_len) = build_self_signed_x509_der(
		&KEY_A,
		SERIAL_1,
		"aube",
		&[[192, 168, 1, 50]],
		SYNCED_NOW - 86_400,
		SYNCED_NOW + 300 * 86_400,
		&mut der,
	) else {
		assert!(false);
		return;
	};
	let mut pem = [0u8; 2048];
	let pem_len = wrap_pem("CERTIFICATE", &der[..der_len], &mut pem);

	// Mismatched key must be rejected.
	assert_eq!(
		TlsCertRecord::install_custom(&pem[..pem_len], &KEY_B).err(),
		Some(TlsCertError::KeyCertMismatch)
	);

	// Matching PEM cert + raw 32-byte key succeeds.
	let Ok(mut custom) = TlsCertRecord::install_custom(&pem[..pem_len], &KEY_A) else {
		assert!(false);
		return;
	};
	assert_eq!(custom.mode(), TlsCertMode::Custom);
	assert!(!custom.can_rotate());
	assert_eq!(
		custom.resign_for_hostname(SERIAL_2, "other", &[], Some(SYNCED_NOW)),
		Ok(false)
	);
	assert_eq!(
		custom.sync_clock(SERIAL_2, "other", &[], SYNCED_NOW),
		Ok(false)
	);
	assert_eq!(
		custom.rotate(KEY_B, SERIAL_2, "aube", &[], Some(SYNCED_NOW)),
		Err(TlsCertError::CustomCertificateActive)
	);

	// Reset clears custom cert and re-enables rotation.
	let Ok(mut reset) = TlsCertRecord::reset_to_self_signed(
		KEY_B,
		SERIAL_2,
		"aube",
		&[[192, 168, 4, 1]],
		Some(SYNCED_NOW),
	) else {
		assert!(false);
		return;
	};
	assert_eq!(reset.mode(), TlsCertMode::SelfSigned);
	assert!(reset.can_rotate());
	assert_eq!(
		reset.rotate(
			KEY_A,
			SERIAL_1,
			"aube",
			&[[192, 168, 4, 1]],
			Some(SYNCED_NOW)
		),
		Ok(())
	);
}

#[test]
fn encode_decode_roundtrips_and_detects_corruption() {
	let Ok(record) = TlsCertRecord::generate_self_signed(
		KEY_A,
		SERIAL_1,
		"aube",
		&[[192, 168, 4, 1]],
		Some(SYNCED_NOW),
	) else {
		assert!(false);
		return;
	};
	let Ok(parsed_meta) = parse_x509_metadata(record.cert_der()) else {
		assert!(false);
		return;
	};
	let mut buf = [0u8; MAX_ENCODED_TLS_CERT_BYTES];
	let Ok(encoded_len) = record.encode(&mut buf) else {
		assert!(false);
		return;
	};
	let Ok(decoded) = TlsCertRecord::decode(&buf[..encoded_len]) else {
		assert!(false);
		return;
	};
	assert_eq!(decoded.mode(), record.mode());
	assert_eq!(decoded.cert_der(), record.cert_der());
	let Ok(decoded_meta) = parse_x509_metadata(decoded.cert_der()) else {
		assert!(false);
		return;
	};
	assert_eq!(
		decoded_meta.fingerprint_sha256,
		parsed_meta.fingerprint_sha256
	);

	buf[encoded_len - 1] ^= 0x01;
	assert_eq!(
		TlsCertRecord::decode(&buf[..encoded_len]).err(),
		Some(TlsCertError::CorruptedRecord)
	);
}

#[test]
fn sec1_der_private_key_roundtrips_and_checks_buffer_size() {
	let mut key_der = [0u8; MAX_SEC1_P256_DER_BYTES];
	let Ok(len) = encode_p256_sec1_der(&KEY_A, &mut key_der) else {
		assert!(false);
		return;
	};
	assert_eq!(len, 121);
	assert_eq!(key_der[0], 0x30);
	let Ok(decoded) = extract_p256_private_key(&key_der[..len]) else {
		assert!(false);
		return;
	};
	assert_eq!(decoded, KEY_A);

	let mut tiny = [0u8; 64];
	assert_eq!(
		encode_p256_sec1_der(&KEY_A, &mut tiny).err(),
		Some(TlsCertError::BufferTooSmall)
	);

	let Ok(record) = TlsCertRecord::generate_self_signed(
		KEY_B,
		SERIAL_2,
		"aube",
		&[[192, 168, 4, 1]],
		Some(SYNCED_NOW),
	) else {
		assert!(false);
		return;
	};
	let Ok(record_key_len) = record.private_key_sec1_der(&mut key_der) else {
		assert!(false);
		return;
	};
	assert_eq!(
		extract_p256_private_key(&key_der[..record_key_len]),
		Ok(KEY_B)
	);
}

#[cfg(feature = "net-tls-cert-rsa")]
mod rsa_tests {
	use super::*;
	use crate::net::tls_cert::{MAX_PRIVATE_KEY_DER_BYTES, TlsKeyAlgorithm};
	use rand_core::{CryptoRng, Rng};

	struct TestRng(u64);

	impl Rng for TestRng {
		fn next_u32(&mut self) -> u32 {
			self.next_u64() as u32
		}

		fn next_u64(&mut self) -> u64 {
			let mut x = self.0;
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			self.0 = x;
			x
		}

		fn fill_bytes(&mut self, dest: &mut [u8]) {
			for chunk in dest.chunks_mut(8) {
				let bytes = self.next_u64().to_le_bytes();
				chunk.copy_from_slice(&bytes[..chunk.len()]);
			}
		}
	}

	impl CryptoRng for TestRng {}

	#[test]
	fn rsa2048_generate_resign_roundtrip_and_custom_upload() {
		let mut rng = TestRng(0xCAFE_BABE_1234_5678);
		let Ok(mut record) = TlsCertRecord::generate_self_signed_rsa2048(
			&mut rng,
			"aube",
			&[[192, 168, 4, 1]],
			Some(SYNCED_NOW),
		) else {
			assert!(false, "RSA-2048 self-signed generation failed");
			return;
		};
		assert_eq!(record.key_algorithm(), TlsKeyAlgorithm::Rsa2048);
		let Ok(status) = record.status(Some(SYNCED_NOW)) else {
			assert!(false);
			return;
		};
		assert_eq!(status.key_algorithm, "RSA-2048");
		assert_eq!(status.subject_cn.as_str(), "aube");
		assert_eq!(status.san_dns[1].as_str(), "aube");

		let mut key_der = [0u8; MAX_PRIVATE_KEY_DER_BYTES];
		let Ok(key_len) = record.private_key_der(&mut key_der) else {
			assert!(false);
			return;
		};

		// Re-signing reuses the RSA key without re-keygen.
		let old_fp = status.fingerprint_sha256;
		assert_eq!(
			record.resign_for_hostname_with_rng(
				&mut rng,
				"bureau",
				&[[192, 168, 4, 1]],
				Some(SYNCED_NOW),
			),
			Ok(true)
		);
		let Ok(after) = record.status(Some(SYNCED_NOW)) else {
			assert!(false);
			return;
		};
		assert_eq!(after.subject_cn.as_str(), "bureau");
		assert_ne!(after.fingerprint_sha256, old_fp);

		// ATLS v2 encode/decode round-trip.
		let mut encoded = [0u8; MAX_ENCODED_TLS_CERT_BYTES];
		let Ok(enc_len) = record.encode(&mut encoded) else {
			assert!(false);
			return;
		};
		let Ok(decoded) = TlsCertRecord::decode(&encoded[..enc_len]) else {
			assert!(false);
			return;
		};
		assert_eq!(decoded.key_algorithm(), TlsKeyAlgorithm::Rsa2048);
		assert_eq!(decoded.cert_der(), record.cert_der());

		// Custom RSA-2048 PEM upload works with matching key and rejects
		// mismatched key.
		let mut cert_pem = [0u8; 3072];
		let cert_pem_len = wrap_pem("CERTIFICATE", record.cert_der(), &mut cert_pem);
		let mut key_pem = [0u8; 3072];
		let key_pem_len = wrap_pem("RSA PRIVATE KEY", &key_der[..key_len], &mut key_pem);
		let Ok(custom) =
			TlsCertRecord::install_custom(&cert_pem[..cert_pem_len], &key_pem[..key_pem_len])
		else {
			assert!(false, "custom RSA-2048 install failed");
			return;
		};
		assert_eq!(custom.mode(), TlsCertMode::Custom);
		assert_eq!(custom.key_algorithm(), TlsKeyAlgorithm::Rsa2048);
		assert!(!custom.can_rotate());
	}

	#[test]
	fn decodes_legacy_atls_v1_ecdsa_record() {
		let Ok(ec) = TlsCertRecord::generate_self_signed(
			KEY_A,
			SERIAL_1,
			"aube",
			&[[192, 168, 4, 1]],
			Some(SYNCED_NOW),
		) else {
			assert!(false);
			return;
		};
		let cert = ec.cert_der();
		let mut v1 = [0u8; MAX_ENCODED_TLS_CERT_BYTES];
		v1[0..4].copy_from_slice(b"ATLS");
		v1[4] = 1;
		v1[5] = TlsCertMode::SelfSigned as u8;
		v1[6] = 0;
		v1[7] = 0;
		v1[8..40].copy_from_slice(&KEY_A);
		v1[40..42].copy_from_slice(&(cert.len() as u16).to_be_bytes());
		let body_end = 42 + cert.len();
		v1[42..body_end].copy_from_slice(cert);
		let mut crc = 0xFFFF_FFFF_u32;
		for &byte in &v1[..body_end] {
			crc ^= u32::from(byte);
			for _ in 0..8 {
				let mask = (crc & 1).wrapping_neg();
				crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
			}
		}
		v1[body_end..body_end + 4].copy_from_slice(&(!crc).to_be_bytes());
		let Ok(decoded) = TlsCertRecord::decode(&v1[..body_end + 4]) else {
			assert!(false, "legacy ATLS v1 decode failed");
			return;
		};
		assert_eq!(decoded.key_algorithm(), TlsKeyAlgorithm::EcdsaP256);
		assert_eq!(decoded.cert_der(), cert);
	}
}
