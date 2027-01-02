//! TLS 1.3 client transport adapter over `embedded-tls` with caller-provided
//! buffers.
//!
//! No heap allocation is performed. In `no_std` builds without `alloc`,
//! `embedded-tls`'s `rustpki` verifier supports ECDSA P-256 server certificates
//! (pinned to a DER-encoded root or intermediate CA certificate).

use embedded_io_async::{Read as AsyncRead, Write as AsyncWrite};
pub use embedded_tls::{
	Aes128GcmSha256, Certificate, CryptoProvider, NoClock, TlsClock, TlsConfig, TlsConnection,
	TlsContext, TlsError, UnsecureProvider, pki::CertVerifier,
};
use rand_core_06::{CryptoRng, CryptoRngCore, RngCore};

/// Recommended TLS read-record buffer size (maximum TLS 1.3 record size).
pub const RECOMMENDED_TLS_READ_BUF_LEN: usize = 16_640;

/// Recommended TLS write-record buffer size for GET-based HTTP/1.1 requests.
pub const RECOMMENDED_TLS_WRITE_BUF_LEN: usize = 4_096;

/// Caller-owned scratch buffers required to drive a single TLS 1.3 connection.
pub struct TlsBuffers<'a> {
	/// Record read buffer (recommended: [`RECOMMENDED_TLS_READ_BUF_LEN`]
	/// bytes).
	pub read_record: &'a mut [u8],
	/// Record write buffer (recommended: [`RECOMMENDED_TLS_WRITE_BUF_LEN`]
	/// bytes).
	pub write_record: &'a mut [u8],
}

/// [`CryptoProvider`] that verifies server certificates against a pinned DER CA
/// certificate.
///
/// Uses `Aes128GcmSha256` and `embedded_tls::pki::CertVerifier` with zero heap
/// allocation.
pub struct PinnedCaProvider<'a, R, C, const CERT_SIZE: usize = 2048>
where
	R: RngCore + CryptoRng,
	C: TlsClock,
{
	rng: R,
	verifier: CertVerifier<'a, Aes128GcmSha256, C, CERT_SIZE>,
}

impl<'a, R, C, const CERT_SIZE: usize> PinnedCaProvider<'a, R, C, CERT_SIZE>
where
	R: RngCore + CryptoRng,
	C: TlsClock,
{
	/// Creates a pinned-CA provider using a DER-encoded X.509 CA certificate.
	pub fn new(rng: R, ca_der: &'a [u8]) -> Self {
		Self {
			rng,
			verifier: CertVerifier::new(Certificate::X509(ca_der)),
		}
	}

	/// Creates a pinned-CA provider using a caller-constructed [`Certificate`].
	pub fn from_certificate(rng: R, ca: Certificate<&'a [u8]>) -> Self {
		Self {
			rng,
			verifier: CertVerifier::new(ca),
		}
	}
}

impl<R, C, const CERT_SIZE: usize> CryptoProvider for PinnedCaProvider<'_, R, C, CERT_SIZE>
where
	R: RngCore + CryptoRng,
	C: TlsClock,
{
	type CipherSuite = Aes128GcmSha256;
	type Signature = [u8; 0];

	fn rng(&mut self) -> impl CryptoRngCore {
		&mut self.rng
	}

	fn verifier(
		&mut self,
	) -> Result<&mut impl embedded_tls::TlsVerifier<Self::CipherSuite>, TlsError> {
		Ok(&mut self.verifier)
	}
}

/// Opens a TLS 1.3 client session over an already-connected async stream.
///
/// Sets SNI and hostname verification to `host`. When `enable_rsa_signatures`
/// is `true`, RSA signature schemes are advertised in the ClientHello (note
/// that verifying RSA certificates inside `no_std` `embedded-tls` requires its
/// `rsa`/`alloc` feature).
pub async fn open_tls_connection<'a, S, P>(
	socket: S,
	host: &str,
	buffers: TlsBuffers<'a>,
	provider: &mut P,
	enable_rsa_signatures: bool,
) -> Result<TlsConnection<'a, S, P::CipherSuite>, TlsError>
where
	S: AsyncRead + AsyncWrite + 'a,
	P: CryptoProvider,
	P::CipherSuite: 'static,
{
	let mut config = TlsConfig::new().with_server_name(host);
	if enable_rsa_signatures {
		config = config.enable_rsa_signatures();
	}

	let mut tls = TlsConnection::new(socket, buffers.read_record, buffers.write_record);
	tls.open(TlsContext::new(&config, provider)).await?;
	Ok(tls)
}
