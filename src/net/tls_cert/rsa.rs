//! Hardware-acceleratable RSA-2048 key generation, X.509 signing, and custom
//! key validation backed by `mbedtls-rs::sys`.
//!
//! # Architecture (3-stage RSA-2048 pipeline)
//! `mbedtls-rs-sys` compiles with `MBEDTLS_GENPRIME` disabled, so key
//! generation runs directly on top of `mbedtls_mpi_*` in three stages:
//! 1. **Small-prime wheel sieve (`generate_prime_1024`)**: draws a random
//!    1024-bit odd candidate, computes remainders modulo the first 167 odd
//!    primes (`3..=997`), and steps by `+2` (`delta < 4096`). This rejects ~88%
//!    of composites in microseconds with zero MbedTLS calls.
//! 2. **Miller-Rabin primality test (`miller_rabin_is_probable_prime`)**: runs
//!    8 witness bases through `mbedtls_mpi_exp_mod` with a cached `prec_rr`
//!    Montgomery parameter. When `mbedtls-rs-sys-esp` hooks are installed on
//!    ESP32-S3, every 1024-bit exponentiation (`32` limbs) routes straight to
//!    the hardware RSA peripheral (`Op1024`).
//! 3. **CRT completion & DER export (`mbedtls_rsa_complete` +
//!    `write_pk_der`)**: imports `(p, q, e = 65537)`, derives `(n, d, dp, dq,
//!    qinv)`, verifies private-key consistency, and serializes PKCS#1
//!    `RSAPrivateKey` DER.
//!
//! # Tuning knobs & troubleshooting
//! - `SMALL_PRIMES` / `delta < 4096` / `_reseed in 0..32`: control prime-search
//!   speed vs failure probability (failure returns
//!   `TlsCertError::InvalidPrivateKey`).
//! - `MILLER_RABIN_BASES`: 8 bases give negligible composite probability for
//!   random 1024-bit candidates; fewer bases speed up first-boot keygen at the
//!   cost of weaker screening.
//! - If keygen hangs or runs slowly, confirm `EspAccel::start()` and the RSA
//!   `exp_mod` hook were installed *before* calling into this module.

use super::{
	manager::TlsCertError,
	x509::{
		MAX_PRIVATE_KEY_DER_BYTES, RsaPublicKeyRef, X509CertSpec, X509Metadata,
		build_self_signed_rsa_x509_der, decode_pem_or_der, rsa_spki_payload_sha256,
	},
};
use core::ffi::{c_int, c_uchar, c_void};
use mbedtls_rs::sys::{
	mbedtls_md_type_t_MBEDTLS_MD_SHA256, mbedtls_mpi, mbedtls_mpi_add_int, mbedtls_mpi_cmp_int,
	mbedtls_mpi_cmp_mpi, mbedtls_mpi_copy, mbedtls_mpi_exp_mod, mbedtls_mpi_free, mbedtls_mpi_gcd,
	mbedtls_mpi_init, mbedtls_mpi_lsb, mbedtls_mpi_lset, mbedtls_mpi_read_binary,
	mbedtls_mpi_shift_r, mbedtls_mpi_sub_int, mbedtls_pk_context, mbedtls_pk_free,
	mbedtls_pk_info_from_type, mbedtls_pk_init, mbedtls_pk_parse_key, mbedtls_pk_setup,
	mbedtls_pk_type_t_MBEDTLS_PK_RSA, mbedtls_pk_write_key_der, mbedtls_rsa_check_privkey,
	mbedtls_rsa_complete, mbedtls_rsa_context, mbedtls_rsa_export_raw, mbedtls_rsa_get_len,
	mbedtls_rsa_import_raw, mbedtls_rsa_rsassa_pkcs1_v15_sign,
};
use rand_core::CryptoRng;

const RSA_MODULUS_BYTES: usize = 256;
const RSA_PRIME_BYTES: usize = 128;
const RSA_PUBLIC_EXPONENT_BE: [u8; 3] = [0x01, 0x00, 0x01];
const RSA_PUBLIC_EXPONENT_U64: u64 = 65_537;

/// First 167 odd primes (`3..=997`) used to reject ~88% of composite
/// candidates before running Miller-Rabin on the RSA accelerator.
const SMALL_PRIMES: [u16; 167] = [
	3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89, 97,
	101, 103, 107, 109, 113, 127, 131, 137, 139, 149, 151, 157, 163, 167, 173, 179, 181, 191, 193,
	197, 199, 211, 223, 227, 229, 233, 239, 241, 251, 257, 263, 269, 271, 277, 281, 283, 293, 307,
	311, 313, 317, 331, 337, 347, 349, 353, 359, 367, 373, 379, 383, 389, 397, 401, 409, 419, 421,
	431, 433, 439, 443, 449, 457, 461, 463, 467, 479, 487, 491, 499, 503, 509, 521, 523, 541, 547,
	557, 563, 569, 571, 577, 587, 593, 599, 601, 607, 613, 617, 619, 631, 641, 643, 647, 653, 659,
	661, 673, 677, 683, 691, 701, 709, 719, 727, 733, 739, 743, 751, 757, 761, 769, 773, 787, 797,
	809, 811, 821, 823, 827, 829, 839, 853, 857, 859, 863, 877, 881, 883, 887, 907, 911, 919, 929,
	937, 941, 947, 953, 967, 971, 977, 983, 991, 997,
];

const MILLER_RABIN_BASES: [i32; 8] = [2, 3, 5, 7, 11, 13, 17, 19];

struct MpiGuard(mbedtls_mpi);

impl MpiGuard {
	fn new() -> Self {
		let mut mpi = mbedtls_mpi::default();
		// SAFETY: `mpi` is a valid stack slot initialized by MbedTLS.
		unsafe { mbedtls_mpi_init(&mut mpi) };
		Self(mpi)
	}
}

impl Drop for MpiGuard {
	fn drop(&mut self) {
		// SAFETY: `self.0` was initialized by `mbedtls_mpi_init`.
		unsafe { mbedtls_mpi_free(&mut self.0) };
	}
}

struct PkGuard(mbedtls_pk_context);

impl PkGuard {
	fn new() -> Self {
		let mut pk = mbedtls_pk_context::default();
		// SAFETY: `pk` is a valid stack slot initialized by MbedTLS.
		unsafe { mbedtls_pk_init(&mut pk) };
		Self(pk)
	}

	fn as_rsa_mut(&mut self) -> Result<*mut mbedtls_rsa_context, TlsCertError> {
		let rsa_info =
			// SAFETY: Pure lookup of static MbedTLS PK descriptor.
			unsafe { mbedtls_pk_info_from_type(mbedtls_pk_type_t_MBEDTLS_PK_RSA) };
		// Verify the vtable pointer matches `MBEDTLS_PK_RSA` before casting the
		// opaque `private_pk_ctx`; otherwise an uploaded EC/other key would be
		// misinterpreted as an `mbedtls_rsa_context` (memory corruption).
		if self.0.private_pk_info.is_null() || self.0.private_pk_info != rsa_info {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		if self.0.private_pk_ctx.is_null() {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		Ok(self.0.private_pk_ctx.cast::<mbedtls_rsa_context>())
	}
}

impl Drop for PkGuard {
	fn drop(&mut self) {
		// SAFETY: `self.0` was initialized by `mbedtls_pk_init`.
		unsafe { mbedtls_pk_free(&mut self.0) };
	}
}

// SAFETY: C callback ABI invoked synchronously by MbedTLS with caller-owned
// `p_rng` and `output`.
unsafe extern "C" fn crypto_rng_cb<R: CryptoRng>(
	p_rng: *mut c_void,
	output: *mut c_uchar,
	output_len: usize,
) -> c_int {
	if p_rng.is_null() || (output.is_null() && output_len > 0) {
		return -1;
	}
	if output_len == 0 {
		return 0;
	}
	// SAFETY: Caller passes `&mut R` as `p_rng` and a writable `output` buffer
	// valid for the duration of the synchronous MbedTLS call.
	let rng = unsafe { &mut *p_rng.cast::<R>() };
	// SAFETY: `output` is valid for `output_len` writable bytes.
	let slice = unsafe { core::slice::from_raw_parts_mut(output, output_len) };
	rng.fill_bytes(slice);
	0
}

struct XorShiftRng(u64);

impl XorShiftRng {
	fn next_byte(&mut self) -> u8 {
		let mut x = self.0;
		x ^= x << 13;
		x ^= x >> 7;
		x ^= x << 17;
		self.0 = x;
		(x >> 24) as u8
	}
}

// MbedTLS 3.x requires a non-null RNG callback inside `mbedtls_pk_parse_key`
// for RSA blinding (side-channel defense during consistency checks). Callers
// that only validate an uploaded key or compare its SPKI hash without holding
// a hardware TRNG handle pass this deterministic stream. Signing paths always
// pass the real `CryptoRng` via `crypto_rng_cb`.
// SAFETY: C callback ABI invoked synchronously by MbedTLS with caller-owned
// `p_rng` and `output`.
unsafe extern "C" fn deterministic_blinding_cb(
	p_rng: *mut c_void,
	output: *mut c_uchar,
	output_len: usize,
) -> c_int {
	if p_rng.is_null() || (output.is_null() && output_len > 0) {
		return -1;
	}
	if output_len == 0 {
		return 0;
	}
	// SAFETY: Caller passes `&mut XorShiftRng` as `p_rng`.
	let rng = unsafe { &mut *p_rng.cast::<XorShiftRng>() };
	// SAFETY: `output` is valid for `output_len` writable bytes.
	let slice = unsafe { core::slice::from_raw_parts_mut(output, output_len) };
	for byte in slice {
		*byte = rng.next_byte();
	}
	0
}

/// Generates a fresh RSA-2048 private key and encodes it as PKCS#1
/// `RSAPrivateKey` DER into `out`.
///
/// Uses `mbedtls_mpi_exp_mod` for Miller-Rabin primality testing, which
/// automatically dispatches to the ESP32-S3 hardware RSA accelerator (`Op1024`)
/// when `mbedtls-rs-sys-esp` hooks are installed.
pub fn generate_rsa2048_key_der<R: CryptoRng>(
	rng: &mut R,
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let mut p_bytes = [0u8; RSA_PRIME_BYTES];
	let mut q_bytes = [0u8; RSA_PRIME_BYTES];
	generate_prime_1024(rng, &mut p_bytes, None)?;
	generate_prime_1024(rng, &mut q_bytes, Some(&p_bytes[..16]))?;

	let mut pk = PkGuard::new();
	// SAFETY: `mbedtls_pk_info_from_type` returns a static descriptor for RSA.
	let rsa_info = unsafe { mbedtls_pk_info_from_type(mbedtls_pk_type_t_MBEDTLS_PK_RSA) };
	if rsa_info.is_null() {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	// SAFETY: `pk.0` is initialized and empty.
	if unsafe { mbedtls_pk_setup(&mut pk.0, rsa_info) } != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	let rsa = pk.as_rsa_mut()?;
	// SAFETY: `rsa` is a valid initialized `mbedtls_rsa_context` and all input
	// buffers are valid for their exact lengths.
	if unsafe {
		mbedtls_rsa_import_raw(
			rsa,
			core::ptr::null(),
			0,
			p_bytes.as_ptr(),
			p_bytes.len(),
			q_bytes.as_ptr(),
			q_bytes.len(),
			core::ptr::null(),
			0,
			RSA_PUBLIC_EXPONENT_BE.as_ptr(),
			RSA_PUBLIC_EXPONENT_BE.len(),
		)
	} != 0
	{
		return Err(TlsCertError::InvalidPrivateKey);
	}
	// SAFETY: `P`, `Q`, and `E` have been imported into `rsa`.
	if unsafe { mbedtls_rsa_complete(rsa) } != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	// SAFETY: `rsa` is fully completed and ready for consistency verification.
	if unsafe { mbedtls_rsa_check_privkey(rsa) } != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}

	write_pk_der(&pk.0, out)
}

/// Signs a self-signed RSA-2048 X.509 v3 certificate with `key_der` (PKCS#1 or
/// PKCS#8 DER) using the subject and validity parameters in `spec`, and writes
/// the resulting DER certificate into `out`.
pub fn sign_self_signed_rsa_x509_der<R: CryptoRng>(
	key_der: &[u8],
	rng: &mut R,
	spec: &X509CertSpec<'_>,
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let mut pk = parse_rsa2048_pk_with_rng(key_der, rng)?;
	let rsa = pk.as_rsa_mut()?;
	let mut modulus = [0u8; RSA_MODULUS_BYTES];
	let mut exponent = [0u8; 8];
	// SAFETY: `rsa` holds a validated RSA-2048 key and output buffers match.
	if unsafe {
		mbedtls_rsa_export_raw(
			rsa,
			modulus.as_mut_ptr(),
			modulus.len(),
			core::ptr::null_mut(),
			0,
			core::ptr::null_mut(),
			0,
			core::ptr::null_mut(),
			0,
			exponent.as_mut_ptr(),
			exponent.len(),
		)
	} != 0
	{
		return Err(TlsCertError::InvalidPrivateKey);
	}

	let rng_ptr: *mut c_void = (&raw mut *rng).cast::<c_void>();
	build_self_signed_rsa_x509_der(
		RsaPublicKeyRef {
			modulus_be: &modulus,
			exponent_be: &exponent,
		},
		spec,
		|hash, sig_out| {
			if sig_out.len() < RSA_MODULUS_BYTES {
				return Err(TlsCertError::BufferTooSmall);
			}
			// SAFETY: `rsa` is a valid RSA-2048 private key, `hash` has 32
			// bytes, `sig_out` has >= 256 writable bytes, and `rng_ptr` lives
			// for the duration of this synchronous call.
			let rc = unsafe {
				mbedtls_rsa_rsassa_pkcs1_v15_sign(
					rsa,
					Some(crypto_rng_cb::<R>),
					rng_ptr,
					mbedtls_md_type_t_MBEDTLS_MD_SHA256,
					hash.len() as u32,
					hash.as_ptr(),
					sig_out.as_mut_ptr(),
				)
			};
			if rc != 0 {
				return Err(TlsCertError::InvalidPrivateKey);
			}
			Ok(RSA_MODULUS_BYTES)
		},
		out,
	)
}

/// Parses a PEM or DER RSA-2048 private key (PKCS#1 or PKCS#8), validates its
/// consistency, and writes the canonical PKCS#1 `RSAPrivateKey` DER into `out`.
pub fn extract_rsa2048_private_key_der(
	input: &[u8],
	out: &mut [u8],
) -> Result<usize, TlsCertError> {
	let mut der_buf = [0u8; MAX_PRIVATE_KEY_DER_BYTES + 256];
	let der_len =
		decode_pem_or_der(input, &mut der_buf).map_err(|_| TlsCertError::InvalidPrivateKey)?;
	let mut rng = XorShiftRng(0xA0BE_2027_55AA_33CC);
	let mut pk = PkGuard::new();
	// SAFETY: `pk.0` is initialized, `der_buf` is valid for `der_len` bytes,
	// and `deterministic_blinding_cb` only reads/writes `rng` synchronously.
	let rc = unsafe {
		mbedtls_pk_parse_key(
			&mut pk.0,
			der_buf.as_ptr(),
			der_len,
			core::ptr::null(),
			0,
			Some(deterministic_blinding_cb),
			(&raw mut rng).cast::<c_void>(),
		)
	};
	if rc != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	let rsa = pk.as_rsa_mut()?;
	// SAFETY: `rsa` is a valid initialized RSA context.
	if unsafe { mbedtls_rsa_get_len(rsa) } != RSA_MODULUS_BYTES {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	// SAFETY: `rsa` is fully initialized and ready to check.
	if unsafe { mbedtls_rsa_check_privkey(rsa) } != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	write_pk_der(&pk.0, out)
}

/// Verifies that the RSA-2048 DER private key matches the certificate's SPKI
/// hash in `meta`.
pub fn verify_rsa_key_matches_cert(
	key_der: &[u8],
	meta: &X509Metadata,
) -> Result<(), TlsCertError> {
	let Some(expected_sha) = meta.rsa_public_key_sha256 else {
		return Err(TlsCertError::KeyCertMismatch);
	};
	let mut rng = XorShiftRng(0x1357_9BDF_2468_ACE0);
	let mut pk = PkGuard::new();
	// SAFETY: `pk.0` is initialized and `key_der` is valid for its length.
	let rc = unsafe {
		mbedtls_pk_parse_key(
			&mut pk.0,
			key_der.as_ptr(),
			key_der.len(),
			core::ptr::null(),
			0,
			Some(deterministic_blinding_cb),
			(&raw mut rng).cast::<c_void>(),
		)
	};
	if rc != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	let rsa = pk.as_rsa_mut()?;
	let mut modulus = [0u8; RSA_MODULUS_BYTES];
	let mut exponent = [0u8; 8];
	// SAFETY: `rsa` holds a parsed RSA key and buffers are properly sized.
	if unsafe {
		mbedtls_rsa_export_raw(
			rsa,
			modulus.as_mut_ptr(),
			modulus.len(),
			core::ptr::null_mut(),
			0,
			core::ptr::null_mut(),
			0,
			core::ptr::null_mut(),
			0,
			exponent.as_mut_ptr(),
			exponent.len(),
		)
	} != 0
	{
		return Err(TlsCertError::InvalidPrivateKey);
	}
	let actual_sha = rsa_spki_payload_sha256(&modulus, &exponent)?;
	if actual_sha == expected_sha {
		Ok(())
	} else {
		Err(TlsCertError::KeyCertMismatch)
	}
}

fn parse_rsa2048_pk_with_rng<R: CryptoRng>(
	key_der: &[u8],
	rng: &mut R,
) -> Result<PkGuard, TlsCertError> {
	let mut pk = PkGuard::new();
	// SAFETY: `pk.0` is initialized, `key_der` is valid, and `rng` outlives
	// the synchronous call.
	let rc = unsafe {
		mbedtls_pk_parse_key(
			&mut pk.0,
			key_der.as_ptr(),
			key_der.len(),
			core::ptr::null(),
			0,
			Some(crypto_rng_cb::<R>),
			(&raw mut *rng).cast::<c_void>(),
		)
	};
	if rc != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	let rsa = pk.as_rsa_mut()?;
	// SAFETY: `rsa` is a valid initialized RSA context.
	if unsafe { mbedtls_rsa_get_len(rsa) } != RSA_MODULUS_BYTES {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	Ok(pk)
}

fn write_pk_der(pk: &mbedtls_pk_context, out: &mut [u8]) -> Result<usize, TlsCertError> {
	let mut tmp = [0u8; MAX_PRIVATE_KEY_DER_BYTES];
	// SAFETY: `pk` is a valid initialized RSA private key and `tmp` is
	// writable. Note: MbedTLS writes ASN.1 DER *backwards from the end of
	// `tmp`*, so the encoded key lives in `&tmp[tmp.len() - len ..]` (NOT
	// `&tmp[..len]`).
	let written = unsafe { mbedtls_pk_write_key_der(pk, tmp.as_mut_ptr(), tmp.len()) };
	if written <= 0 {
		return Err(TlsCertError::BufferTooSmall);
	}
	let len = written as usize;
	if len > out.len() {
		return Err(TlsCertError::BufferTooSmall);
	}
	let start = tmp.len() - len;
	out[..len].copy_from_slice(&tmp[start..]);
	Ok(len)
}

fn generate_prime_1024<R: CryptoRng>(
	rng: &mut R,
	out: &mut [u8; RSA_PRIME_BYTES],
	avoid_prefix: Option<&[u8]>,
) -> Result<(), TlsCertError> {
	let mut e_mpi = MpiGuard::new();
	// SAFETY: `e_mpi.0` is initialized.
	if unsafe { mbedtls_mpi_read_binary(&mut e_mpi.0, RSA_PUBLIC_EXPONENT_BE.as_ptr(), 3) } != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}

	let mut cand = MpiGuard::new();
	let mut cand_minus_1 = MpiGuard::new();
	let mut gcd = MpiGuard::new();
	let mut remainders = [0u16; SMALL_PRIMES.len()];

	for _reseed in 0..32 {
		rng.fill_bytes(out);
		// Set the two highest bits (`0xC0`) so `p, q >= 2^1023 * 1.5`; their
		// product is then guaranteed to have exact bit-length 2048 (`n >=
		// 2^2047`). Setting bit 0 forces an odd candidate before stepping by
		// `+2`.
		out[0] |= 0xC0;
		out[RSA_PRIME_BYTES - 1] |= 0x01;
		// Keep `q` far from `p` (first 128 bits differ) to avoid Fermat
		// factorization attacks when generating the second prime.
		if let Some(prefix) = avoid_prefix
			&& out[..prefix.len()] == *prefix
		{
			out[0] ^= 0x20;
		}
		// Precompute remainders modulo every small prime once per random seed;
		// advancing the candidate by `+delta` then only needs integer
		// additions.
		for (idx, &prime) in SMALL_PRIMES.iter().enumerate() {
			remainders[idx] = mod_small(out, u32::from(prime));
		}

		// Step candidate by +2 using the small-prime sieve.
		let mut delta = 0u32;
		while delta < 4096 {
			let divisible = SMALL_PRIMES
				.iter()
				.zip(remainders.iter())
				.any(|(&prime, &rem)| (u32::from(rem) + delta).is_multiple_of(u32::from(prime)));
			// Pre-filter `p % 65537 != 1` because RSA requires `gcd(p - 1, e)
			// == 1` so `d = e^-1 mod lcm(p - 1, q - 1)` exists.
			if !divisible
				&& (u32::from(mod_small(out, RSA_PUBLIC_EXPONENT_U64 as u32)) + delta) % 65_537 != 1
			{
				// SAFETY: `cand.0` is initialized and `out` has 128 bytes.
				if unsafe { mbedtls_mpi_read_binary(&mut cand.0, out.as_ptr(), out.len()) } != 0 {
					return Err(TlsCertError::InvalidPrivateKey);
				}
				if delta > 0 {
					// SAFETY: `cand.0` is initialized.
					if unsafe { mbedtls_mpi_add_int(&mut cand.0, &cand.0, delta as i32) } != 0 {
						return Err(TlsCertError::InvalidPrivateKey);
					}
				}
				// SAFETY: `cand.0` and `cand_minus_1.0` are initialized.
				if unsafe { mbedtls_mpi_sub_int(&mut cand_minus_1.0, &cand.0, 1) } != 0 {
					return Err(TlsCertError::InvalidPrivateKey);
				}
				// SAFETY: All MPI contexts are initialized.
				if unsafe { mbedtls_mpi_gcd(&mut gcd.0, &cand_minus_1.0, &e_mpi.0) } != 0 {
					return Err(TlsCertError::InvalidPrivateKey);
				}
				// SAFETY: `gcd.0` is initialized.
				if unsafe { mbedtls_mpi_cmp_int(&gcd.0, 1) } == 0
					&& miller_rabin_is_probable_prime(&cand.0, &cand_minus_1.0)?
				{
					// Write final prime back into `out`.
					// SAFETY: `cand.0` is initialized and fits in `out`.
					let rc = unsafe {
						let write_fn = mbedtls_rs::sys::mbedtls_mpi_write_binary;
						write_fn(&cand.0, out.as_mut_ptr(), out.len())
					};
					if rc != 0 {
						return Err(TlsCertError::InvalidPrivateKey);
					}
					return Ok(());
				}
			}
			delta += 2;
		}
	}
	Err(TlsCertError::InvalidPrivateKey)
}

fn miller_rabin_is_probable_prime(
	n: &mbedtls_mpi,
	n_minus_1: &mbedtls_mpi,
) -> Result<bool, TlsCertError> {
	// Factor `n - 1 = d * 2^s` with `d` odd (`s` = trailing zero bits).
	let mut d = MpiGuard::new();
	// SAFETY: `d.0` and `n_minus_1` are initialized.
	if unsafe { mbedtls_mpi_copy(&mut d.0, n_minus_1) } != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}
	// SAFETY: `d.0` is initialized.
	let s = unsafe { mbedtls_mpi_lsb(&d.0) };
	if s == 0 {
		return Ok(false);
	}
	// SAFETY: `d.0` is initialized.
	if unsafe { mbedtls_mpi_shift_r(&mut d.0, s) } != 0 {
		return Err(TlsCertError::InvalidPrivateKey);
	}

	let mut a = MpiGuard::new();
	let mut x = MpiGuard::new();
	// Cache Montgomery constant `R^2 mod n` once across all 8 bases and every
	// squaring step so hardware `Op1024` skips recomputing it per call.
	let mut prec_rr = MpiGuard::new();

	for &base in &MILLER_RABIN_BASES {
		// SAFETY: `a.0` is initialized.
		if unsafe { mbedtls_mpi_lset(&mut a.0, base) } != 0 {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		// SAFETY: All MPI pointers are valid; `prec_rr.0` caches R^2 mod n
		// across all rounds so the ESP32-S3 hardware RSA peripheral executes
		// every 1024-bit modular exponentiation directly.
		if unsafe { mbedtls_mpi_exp_mod(&mut x.0, &a.0, &d.0, n, &mut prec_rr.0) } != 0 {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		// SAFETY: `x.0` and `n_minus_1` are initialized.
		let is_one = unsafe { mbedtls_mpi_cmp_int(&x.0, 1) } == 0;
		// SAFETY: `x.0` and `n_minus_1` are initialized.
		let is_minus_one = unsafe { mbedtls_mpi_cmp_mpi(&x.0, n_minus_1) } == 0;
		if is_one || is_minus_one {
			continue;
		}
		let mut two = MpiGuard::new();
		// SAFETY: `two.0` is initialized.
		if unsafe { mbedtls_mpi_lset(&mut two.0, 2) } != 0 {
			return Err(TlsCertError::InvalidPrivateKey);
		}
		let mut composite = true;
		let mut next = MpiGuard::new();
		for _ in 1..s {
			// SAFETY: All MPI pointers are valid; squares mod n via exp_mod.
			if unsafe { mbedtls_mpi_exp_mod(&mut next.0, &x.0, &two.0, n, &mut prec_rr.0) } != 0 {
				return Err(TlsCertError::InvalidPrivateKey);
			}
			// SAFETY: `x.0` and `next.0` are initialized.
			if unsafe { mbedtls_mpi_copy(&mut x.0, &next.0) } != 0 {
				return Err(TlsCertError::InvalidPrivateKey);
			}
			// SAFETY: `x.0` and `n_minus_1` are initialized.
			if unsafe { mbedtls_mpi_cmp_mpi(&x.0, n_minus_1) } == 0 {
				composite = false;
				break;
			}
			// SAFETY: `x.0` is initialized.
			if unsafe { mbedtls_mpi_cmp_int(&x.0, 1) } == 0 {
				return Ok(false);
			}
		}
		if composite {
			return Ok(false);
		}
	}
	Ok(true)
}

fn mod_small(be_bytes: &[u8], modulus: u32) -> u16 {
	let mut rem = 0u64;
	let m = u64::from(modulus);
	for &byte in be_bytes {
		rem = ((rem << 8) | u64::from(byte)) % m;
	}
	rem as u16
}
