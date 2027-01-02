//! Fixed-memory, sequential HTTPS/1.1 server (TLS 1.3 / 1.2) over
//! `mbedtls-rs` and `embassy-net`.
//!
//! Hardware-agnostic: depends only on `embassy-net`, `embassy-time`,
//! `heapless`, and `mbedtls-rs` (zero `esp-*` imports and zero logging-backend
//! dependency). Pair with `mbedtls-rs-sys-esp` in the firmware binary to
//! enable hardware crypto acceleration on Espressif chips.
//!
//! Certificates and private keys are fetched on each accepted connection via
//! [`TlsCertProvider`], so hot hostname re-signs, custom certificate uploads,
//! rotations, resets, and RTC/NTP validity updates take effect immediately
//! without rebooting.

use super::{
	HEADER_BAD_REQUEST, HEADER_PAYLOAD_TOO_LARGE, HEADER_REQUEST_TIMEOUT, MAX_REDIRECT_HOST_LEN,
	RequestError, format_https_redirect_header, parse_redirect_head, parse_request,
	read_request_head, read_request_io_keepalive, request_wants_keep_alive, send_response,
	send_response_io_timeout,
	server::{ResponseSender, ServerConfig, StreamingHandler},
};
use crate::net::tls_cert::{MAX_CERT_DER_BYTES, MAX_PRIVATE_KEY_DER_BYTES, TlsCertError};
use core::{ffi::CStr, future::Future, ops::DerefMut};
use embassy_net::{Stack, tcp::TcpSocket};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use heapless::String;
use mbedtls_rs::{
	AuthMode, Authentication, Certificate, Credentials, PrivateKey, ServerSessionConfig, Session,
	SessionConfig, X509,
};
pub use mbedtls_rs::{Tls, TlsError, TlsReference, TlsVersion, sys as mbedtls_sys};
pub use rand_core::CryptoRng;

const ALPN_HTTP_1_1: [&CStr; 1] = [c"http/1.1"];
const TLS_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// Configuration for [`serve_https_streaming`].
#[derive(Debug, Clone, Copy)]
pub struct HttpsServerConfig {
	/// TCP port to accept TLS connections on (defaults to `443`).
	pub port: u16,
	/// Maximum inactivity interval while reading or writing an HTTP message.
	pub idle_timeout: Duration,
	/// Maximum duration allowed for the TLS handshake.
	pub handshake_timeout: Duration,
	/// Maximum idle wait for a subsequent request on a keep-alive TLS session.
	pub keep_alive_timeout: Duration,
	/// Maximum number of sequential HTTP requests served per TLS session.
	pub max_keep_alive_requests: u8,
	/// Minimum accepted TLS version (TLS 1.3 is negotiated automatically when
	/// supported by the client).
	pub min_version: TlsVersion,
}

impl Default for HttpsServerConfig {
	fn default() -> Self {
		Self {
			port: 443,
			idle_timeout: Duration::from_secs(10),
			handshake_timeout: Duration::from_secs(10),
			keep_alive_timeout: Duration::from_millis(1500),
			max_keep_alive_requests: 16,
			min_version: TlsVersion::Tls1_2,
		}
	}
}

/// Reusable scratch buffers shared across HTTPS listeners so only one set of
/// request, response, certificate, and key buffers lives in RAM.
#[repr(C)]
pub struct HttpsScratch<const REQUEST_BYTES: usize, const RESPONSE_BYTES: usize> {
	request: [u8; REQUEST_BYTES],
	response: [u8; RESPONSE_BYTES],
	cert_der: [u8; MAX_CERT_DER_BYTES],
	key_der: [u8; MAX_PRIVATE_KEY_DER_BYTES],
}

impl<const REQUEST_BYTES: usize, const RESPONSE_BYTES: usize>
	HttpsScratch<REQUEST_BYTES, RESPONSE_BYTES>
{
	/// Creates zero-initialized scratch buffers for one active HTTPS
	/// connection.
	pub const fn new() -> Self {
		Self {
			request: [0u8; REQUEST_BYTES],
			response: [0u8; RESPONSE_BYTES],
			cert_der: [0u8; MAX_CERT_DER_BYTES],
			key_der: [0u8; MAX_PRIVATE_KEY_DER_BYTES],
		}
	}

	/// Initializes a zeroed `HttpsScratch` directly inside a caller-provided
	/// byte slice (for example carved from PSRAM) so large TLS/HTTP scratch
	/// buffers do not consume internal SRAM `.bss` or stack frames.
	///
	/// Soundness relies on `#[repr(C)]` plus the compile-time assertion that
	/// alignment is `1` (every field is a `[u8; N]` array, so any slice address
	/// is valid and all-zero bytes are always initialized).
	///
	/// Returns `None` if `backing.len() < core::mem::size_of::<Self>()`.
	pub fn init_in_slice(backing: &mut [u8]) -> Option<&mut Self> {
		const {
			assert!(core::mem::align_of::<Self>() == 1);
		}
		let size = core::mem::size_of::<Self>();
		if backing.len() < size {
			return None;
		}
		backing[..size].fill(0);
		// SAFETY: `Self` is `#[repr(C)]` and contains only `[u8; N]` byte
		// arrays with alignment 1, all-zero is a valid representation, and
		// `backing` provides exclusive mutable access to at least `size` bytes.
		Some(unsafe { &mut *(backing.as_mut_ptr().cast::<Self>()) })
	}
}

impl<const REQUEST_BYTES: usize, const RESPONSE_BYTES: usize> Default
	for HttpsScratch<REQUEST_BYTES, RESPONSE_BYTES>
{
	fn default() -> Self {
		Self::new()
	}
}

/// Supplies the active DER leaf certificate and SEC1 DER EC P-256 private key
/// whenever a new TLS connection is accepted.
pub trait TlsCertProvider {
	/// Writes the active DER certificate into `cert_der_out` and the matching
	/// RFC 5915 SEC1 DER EC P-256 private key into `key_der_out`, returning
	/// `(cert_len, key_len)`.
	fn load_tls_credentials(
		&mut self,
		cert_der_out: &mut [u8],
		key_der_out: &mut [u8],
	) -> impl Future<Output = Result<(usize, usize), TlsCertError>>;
}

/// Timing breakdown captured for one completed TLS server handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsHandshakeMetrics {
	/// Milliseconds spent waiting for a [`SessionGate`] slot.
	pub gate_wait_ms: u32,
	/// Milliseconds spent loading the DER cert/key and creating the TLS
	/// session.
	pub cert_load_ms: u32,
	/// Milliseconds spent inside `session.connect()` (TLS handshake).
	pub handshake_ms: u32,
	/// Negotiated TLS protocol version, when reported by MbedTLS.
	pub tls_version: Option<TlsVersion>,
}

/// Mutual-exclusion gate across HTTPS listener tasks (for example AP and
/// station) that also grants exclusive access to the shared [`HttpsScratch`]
/// buffers so at most one MbedTLS session allocates heap at a time.
pub trait SessionGate<const REQUEST_BYTES: usize, const RESPONSE_BYTES: usize> {
	/// Guard held until the TLS session is closed and dropped.
	type Guard<'g>: DerefMut<Target = HttpsScratch<REQUEST_BYTES, RESPONSE_BYTES>>
	where
		Self: 'g;

	/// Acquires exclusive permission and scratch buffers for one TLS session.
	fn acquire(&self) -> impl Future<Output = Self::Guard<'_>>;

	/// Returns `true` when another listener has accepted a connection and is
	/// waiting for this gate, allowing an idle keep-alive loop to yield.
	fn has_waiter(&self) -> bool {
		false
	}

	/// Resolves as soon as another listener begins waiting for this gate.
	fn wait_for_waiter(&self) -> impl Future<Output = ()> {
		core::future::pending()
	}

	/// Notifies the gate that an HTTPS connection was accepted or a keep-alive
	/// request arrived, allowing callers to boost Wi-Fi power-save or track
	/// activity before the TLS handshake begins.
	fn on_activity(&self) {}

	/// Called once right after a TLS handshake succeeds with its latency
	/// breakdown for logging or diagnostics.
	fn on_handshake(&self, _metrics: TlsHandshakeMetrics) {}
}

enum RaceResult<A, B> {
	First(A),
	Second(B),
}

async fn race<A, B, FA: Future<Output = A>, FB: Future<Output = B>>(
	first: FA,
	second: FB,
) -> RaceResult<A, B> {
	let mut first = core::pin::pin!(first);
	let mut second = core::pin::pin!(second);
	core::future::poll_fn(|cx| {
		if let core::task::Poll::Ready(value) = first.as_mut().poll(cx) {
			return core::task::Poll::Ready(RaceResult::First(value));
		}
		if let core::task::Poll::Ready(value) = second.as_mut().poll(cx) {
			return core::task::Poll::Ready(RaceResult::Second(value));
		}
		core::task::Poll::Pending
	})
	.await
}

/// Caller-supplied TCP socket RX and TX buffers for an HTTPS listener.
///
/// Grouping both slices prevents accidentally swapping RX and TX when calling
/// [`serve_https_streaming_with_buffers`].
pub struct TcpSocketBuffers<'a> {
	/// Receive ring buffer passed to `TcpSocket::new`.
	pub rx: &'a mut [u8],
	/// Transmit ring buffer passed to `TcpSocket::new` (recommend >= 8 KiB).
	pub tx: &'a mut [u8],
}

/// Accepts and serves HTTPS/1.1 requests sequentially over `mbedtls-rs` using
/// caller-supplied TCP socket RX/TX buffers (for example slices allocated in
/// PSRAM so internal SRAM stays free for stacks and RTOS tasks).
///
/// # Performance & troubleshooting notes
/// - Size `buffers.tx` to at least `8–16 KiB`: each `4096 B` HTTP stream chunk
///   expands to a `~4118 B` TLS record after AEAD header/tag overhead. A `4096
///   B` TCP TX buffer overflows by 22 B, breaking pipelining and causing 40–200
///   ms TCP Delayed-ACK stalls per chunk (~6 KB/s).
/// - `gate.on_activity()` fires immediately after `accept()` (before acquiring
///   a TLS slot or starting the handshake) so Wi-Fi exits `PowerSaveMode`
///   before the client's `ClientHello` processing begins.
/// - Idle keep-alive loops race `read_request_io_keepalive` against
///   `gate.wait_for_waiter()`. When another socket waits for a slot, the idle
///   connection sets `evicted_for_waiter = true` and skips the 500 ms
///   `session.close()` wait so the newcomer starts immediately.
pub async fn serve_https_streaming_with_buffers<
	H: StreamingHandler,
	P: TlsCertProvider,
	G: SessionGate<REQUEST_BYTES, RESPONSE_BYTES>,
	const REQUEST_BYTES: usize,
	const RESPONSE_BYTES: usize,
>(
	stack: Stack<'static>,
	tls: TlsReference<'static>,
	config: HttpsServerConfig,
	gate: &G,
	mut cert_provider: P,
	mut handler: H,
	buffers: TcpSocketBuffers<'_>,
) -> ! {
	assert!(
		!buffers.rx.is_empty() && !buffers.tx.is_empty() && REQUEST_BYTES > 0 && RESPONSE_BYTES > 0
	);

	loop {
		let mut socket = TcpSocket::new(stack, buffers.rx, buffers.tx);
		socket.set_timeout(Some(config.idle_timeout));
		socket.set_nagle_enabled(false);
		if socket.accept(config.port).await.is_err() {
			socket.close();
			Timer::after(Duration::from_millis(100)).await;
			continue;
		}
		gate.on_activity();

		let gate_start = Instant::now();
		let mut scratch_guard = gate.acquire().await;
		let gate_wait_ms = gate_start.elapsed().as_millis().min(u32::MAX as u64) as u32;
		let cert_start = Instant::now();
		let scratch = scratch_guard.deref_mut();
		let Ok((cert_len, key_len)) = cert_provider
			.load_tls_credentials(&mut scratch.cert_der, &mut scratch.key_der)
			.await
		else {
			socket.close();
			continue;
		};
		if cert_len == 0 || key_len == 0 {
			socket.close();
			continue;
		}

		let Ok(certificate) = Certificate::new(X509::DER(&scratch.cert_der[..cert_len])) else {
			socket.close();
			continue;
		};
		let Ok(private_key) = PrivateKey::new(X509::DER(&scratch.key_der[..key_len]), None) else {
			socket.close();
			continue;
		};
		let mut server_cfg = ServerSessionConfig::new(Authentication::Certificate(Credentials {
			certificate,
			private_key,
		}));
		server_cfg.auth_mode = AuthMode::None;
		server_cfg.min_version = config.min_version;
		server_cfg.alpn_protocols = Some(&ALPN_HTTP_1_1);
		let session_cfg = SessionConfig::Server(server_cfg);

		let Ok(mut session) = Session::new(tls, socket, &session_cfg) else {
			continue;
		};
		let cert_load_ms = cert_start.elapsed().as_millis().min(u32::MAX as u64) as u32;

		let handshake_start = Instant::now();
		match with_timeout(config.handshake_timeout, session.connect()).await {
			Ok(Ok(())) => {
				let handshake_ms =
					handshake_start.elapsed().as_millis().min(u32::MAX as u64) as u32;
				gate.on_handshake(TlsHandshakeMetrics {
					gate_wait_ms,
					cert_load_ms,
					handshake_ms,
					tls_version: session.tls_version(),
				});
			}
			Ok(Err(_)) | Err(_) => {
				session.stream().close();
				continue;
			}
		}

		let max_requests = config.max_keep_alive_requests.max(1);
		let mut peer_closed = false;
		let mut evicted_for_waiter = false;
		for served in 0..max_requests {
			if served > 0 && gate.has_waiter() {
				evicted_for_waiter = true;
				break;
			}
			let timeout = if served == 0 {
				config.idle_timeout
			} else {
				config.keep_alive_timeout
			};
			let allow_next = served + 1 < max_requests;

			let read_outcome = if served > 0 {
				match race(
					read_request_io_keepalive(&mut session, &mut scratch.request, timeout),
					gate.wait_for_waiter(),
				)
				.await
				{
					RaceResult::First(outcome) => outcome,
					RaceResult::Second(()) => {
						evicted_for_waiter = true;
						break;
					}
				}
			} else {
				read_request_io_keepalive(&mut session, &mut scratch.request, timeout).await
			};

			match read_outcome {
				Ok(None) => {
					peer_closed = true;
					break;
				}
				Ok(Some((length, exact_boundary))) => {
					gate.on_activity();
					match parse_request(&scratch.request[..length]) {
						Ok(request) => {
							let keep_alive = allow_next
								&& exact_boundary
								&& !gate.has_waiter()
								&& request_wants_keep_alive(&request);
							let mut keep_alive_ok = false;
							let sender = ResponseSender::from_tls(
								&mut session,
								config.idle_timeout,
								keep_alive,
								&mut keep_alive_ok,
							);
							handler.handle(request, &mut scratch.response, sender).await;
							if !keep_alive_ok {
								break;
							}
						}
						Err(_) => {
							let _ = send_response_io_timeout(
								&mut session,
								HEADER_BAD_REQUEST,
								b"Bad request",
								config.idle_timeout,
							)
							.await;
							break;
						}
					}
				}
				Err(RequestError::Timeout) if served > 0 => {
					break;
				}
				Err(RequestError::Timeout) => {
					let _ = send_response_io_timeout(
						&mut session,
						HEADER_REQUEST_TIMEOUT,
						b"Request timeout",
						config.idle_timeout,
					)
					.await;
					break;
				}
				Err(RequestError::TooLarge) => {
					let _ = send_response_io_timeout(
						&mut session,
						HEADER_PAYLOAD_TOO_LARGE,
						b"Payload too large",
						config.idle_timeout,
					)
					.await;
					break;
				}
				Err(RequestError::Invalid) => {
					let _ = send_response_io_timeout(
						&mut session,
						HEADER_BAD_REQUEST,
						b"Bad request",
						config.idle_timeout,
					)
					.await;
					break;
				}
			}
		}

		if !peer_closed && !evicted_for_waiter {
			let _ = with_timeout(TLS_CLOSE_TIMEOUT, session.close()).await;
		}
		session.stream().close();
	}
}

/// Accepts and serves HTTPS/1.1 requests sequentially over `mbedtls-rs`.
///
/// While idle on `socket.accept(config.port)`, zero MbedTLS heap is allocated.
/// On each accepted TCP connection, `gate` is acquired to borrow the shared
/// [`HttpsScratch`] buffers, the latest certificate and private key are fetched
/// from `cert_provider`, a TLS session is negotiated, one HTTP/1.x request is
/// dispatched to `handler`, and the TLS session is closed and freed before
/// releasing `gate`.
pub async fn serve_https_streaming<
	H: StreamingHandler,
	P: TlsCertProvider,
	G: SessionGate<REQUEST_BYTES, RESPONSE_BYTES>,
	const REQUEST_BYTES: usize,
	const RESPONSE_BYTES: usize,
	const SOCKET_RX_BYTES: usize,
	const TX_BYTES: usize,
>(
	stack: Stack<'static>,
	tls: TlsReference<'static>,
	config: HttpsServerConfig,
	gate: &G,
	cert_provider: P,
	handler: H,
) -> ! {
	assert!(REQUEST_BYTES > 0 && RESPONSE_BYTES > 0 && SOCKET_RX_BYTES > 0 && TX_BYTES > 0);
	let mut socket_rx_buffer = [0u8; SOCKET_RX_BYTES];
	let mut tx_buffer = [0u8; TX_BYTES];
	serve_https_streaming_with_buffers(
		stack,
		tls,
		config,
		gate,
		cert_provider,
		handler,
		TcpSocketBuffers {
			rx: &mut socket_rx_buffer,
			tx: &mut tx_buffer,
		},
	)
	.await
}

/// Listens on plaintext HTTP (typically port `80`) and permanently redirects
/// every valid request to `https://<host><target>`.
///
/// The redirect host is taken from the request's `Host` header (port stripped,
/// validated against control/CRLF characters), falling back to `fallback_host`
/// when absent or invalid.
pub async fn serve_http_to_https_redirect<
	F,
	const REQUEST_BYTES: usize,
	const SOCKET_RX_BYTES: usize,
	const TX_BYTES: usize,
>(
	stack: Stack<'static>,
	config: ServerConfig,
	https_port: u16,
	mut fallback_host: F,
) -> !
where
	F: FnMut(&mut String<MAX_REDIRECT_HOST_LEN>),
{
	assert!(REQUEST_BYTES > 0 && SOCKET_RX_BYTES > 0 && TX_BYTES > 0);
	let mut request_buffer = [0u8; REQUEST_BYTES];
	let mut socket_rx_buffer = [0u8; SOCKET_RX_BYTES];
	let mut tx_buffer = [0u8; TX_BYTES];

	loop {
		let mut socket = TcpSocket::new(stack, &mut socket_rx_buffer, &mut tx_buffer);
		socket.set_timeout(Some(config.idle_timeout));
		socket.set_nagle_enabled(false);
		if socket.accept(config.port).await.is_err() {
			socket.close();
			Timer::after(Duration::from_millis(100)).await;
			continue;
		}

		let mut header = String::<384>::new();
		match read_request_head(&mut socket, &mut request_buffer, config.idle_timeout).await {
			Ok(length) => match parse_redirect_head(&request_buffer[..length]) {
				Ok((target, host_opt)) => {
					let mut host = String::<MAX_REDIRECT_HOST_LEN>::new();
					if let Some(sanitized) = host_opt {
						let _ = host.push_str(sanitized);
					} else {
						fallback_host(&mut host);
					}
					if format_https_redirect_header(&mut header, host.as_str(), https_port, target)
					{
						let _ = send_response(&mut socket, header.as_bytes(), b"").await;
					} else {
						let _ =
							send_response(&mut socket, HEADER_BAD_REQUEST, b"Bad request").await;
					}
				}
				Err(_) => {
					let _ = send_response(&mut socket, HEADER_BAD_REQUEST, b"Bad request").await;
				}
			},
			Err(RequestError::Timeout) => {
				let _ =
					send_response(&mut socket, HEADER_REQUEST_TIMEOUT, b"Request timeout").await;
			}
			Err(RequestError::TooLarge) => {
				let _ = send_response(&mut socket, HEADER_PAYLOAD_TOO_LARGE, b"Payload too large")
					.await;
			}
			Err(RequestError::Invalid) => {
				let _ = send_response(&mut socket, HEADER_BAD_REQUEST, b"Bad request").await;
			}
		}

		socket.close();
	}
}

#[cfg(test)]
mod tests {
	use crate::net::tls_cert::{MAX_PRIVATE_KEY_DER_BYTES, MAX_SEC1_P256_DER_BYTES, TlsCertRecord};
	use mbedtls_rs::{Certificate, PrivateKey, X509};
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
	fn mbedtls_parses_generated_x509_der_and_sec1_key() {
		let Ok(record) = TlsCertRecord::generate_self_signed(
			[0x33; 32],
			[0x44; 16],
			"aube",
			&[[192, 168, 4, 1]],
			Some(1_800_000_000),
		) else {
			assert!(false);
			return;
		};
		let mut key_der = [0u8; MAX_SEC1_P256_DER_BYTES];
		let Ok(key_len) = record.private_key_sec1_der(&mut key_der) else {
			assert!(false);
			return;
		};
		assert!(Certificate::new(X509::DER(record.cert_der())).is_ok());
		assert!(PrivateKey::new(X509::DER(&key_der[..key_len]), None).is_ok());
	}

	#[test]
	fn mbedtls_parses_generated_rsa2048_x509_der_and_pkcs1_key() {
		let mut rng = TestRng(0xFEED_FACE_DEAD_BEEF);
		let Ok(record) = TlsCertRecord::generate_self_signed_rsa2048(
			&mut rng,
			"aube",
			&[[192, 168, 4, 1]],
			Some(1_800_000_000),
		) else {
			assert!(false);
			return;
		};
		let mut key_der = [0u8; MAX_PRIVATE_KEY_DER_BYTES];
		let Ok(key_len) = record.private_key_der(&mut key_der) else {
			assert!(false);
			return;
		};
		assert!(Certificate::new(X509::DER(record.cert_der())).is_ok());
		assert!(PrivateKey::new(X509::DER(&key_der[..key_len]), None).is_ok());
	}
}
