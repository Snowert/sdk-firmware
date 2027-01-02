//! Fixed-memory sequential HTTP server for small embedded control interfaces.

#[cfg(feature = "net-http-openapi")]
use super::openapi::OpenApiDoc;
#[cfg(feature = "net-http-swagger")]
use super::openapi::SwaggerAssets;
#[cfg(any(feature = "net-http-assets-brotli", feature = "net-http-assets-gzip"))]
use super::web_assets::{
	WebAssetEntry, WebAssetError, WebAssetReader, etag_matches, format_asset_header,
	format_not_modified_header, is_immutable_asset_path,
};
use super::{
	HEADER_BAD_REQUEST, HEADER_NOT_FOUND, HEADER_PAYLOAD_TOO_LARGE, HEADER_REQUEST_TIMEOUT,
	ParsedRequest, RequestError, ResponseError, StreamResponseError, parse_request, read_request,
	send_response, send_response_stream,
};
#[cfg(feature = "net-https-server")]
use super::{send_response_io_configured, send_response_stream_io_configured};
use core::future::Future;
use embassy_net::{Stack, tcp::TcpSocket};
use embassy_time::{Duration, Timer};

/// Configuration for [`serve`] and [`serve_streaming`].
#[derive(Debug, Clone, Copy)]
pub struct ServerConfig {
	/// TCP port to accept connections on.
	pub port: u16,
	/// Maximum inactivity interval while reading or writing a request.
	pub idle_timeout: Duration,
}

impl Default for ServerConfig {
	fn default() -> Self {
		Self {
			port: 80,
			idle_timeout: Duration::from_secs(5),
		}
	}
}

/// A handler's response. `header` must be a status/header prefix ending before
/// `Content-Length: `, as expected by [`super::send_response`].
pub struct Response<'a> {
	/// Static HTTP status and header prefix.
	pub header: &'static [u8],
	/// Bounded response body, usually borrowed from the handler's scratch
	/// slice.
	pub body: &'a [u8],
}

enum ResponseTransport<'a, 'sock> {
	Plain(&'a mut TcpSocket<'sock>),
	#[cfg(feature = "net-https-server")]
	Tls {
		session: &'a mut mbedtls_rs::Session<'static, TcpSocket<'sock>>,
		io_timeout: Duration,
		keep_alive: bool,
		keep_alive_ok: &'a mut bool,
	},
}

/// One-shot response writer supplied to [`StreamingHandler::handle`].
pub struct ResponseSender<'a, 'sock> {
	transport: ResponseTransport<'a, 'sock>,
}

impl<'a, 'sock> ResponseSender<'a, 'sock> {
	#[cfg(feature = "net-https-server")]
	pub(crate) fn from_tls(
		session: &'a mut mbedtls_rs::Session<'static, TcpSocket<'sock>>,
		io_timeout: Duration,
		keep_alive: bool,
		keep_alive_ok: &'a mut bool,
	) -> Self {
		Self {
			transport: ResponseTransport::Tls {
				session,
				io_timeout,
				keep_alive,
				keep_alive_ok,
			},
		}
	}

	/// Writes a complete bounded response from memory.
	pub async fn send(self, header: &[u8], body: &[u8]) -> Result<(), ResponseError> {
		match self.transport {
			ResponseTransport::Plain(socket) => send_response(socket, header, body).await,
			#[cfg(feature = "net-https-server")]
			ResponseTransport::Tls {
				session,
				io_timeout,
				keep_alive,
				keep_alive_ok,
			} => {
				let honored =
					send_response_io_configured(session, header, body, io_timeout, keep_alive)
						.await?;
				*keep_alive_ok = honored;
				Ok(())
			}
		}
	}

	/// Writes a [`Response`] produced by a buffered handler helper.
	pub async fn send_response(self, response: Response<'_>) -> Result<(), ResponseError> {
		self.send(response.header, response.body).await
	}

	/// Streams a response body sequentially using `chunk_buffer` so large
	/// assets can be served directly from flash without keeping them in RAM.
	pub async fn send_stream<E, F>(
		self,
		header: &[u8],
		body_len: usize,
		chunk_buffer: &mut [u8],
		read_chunk: F,
	) -> Result<(), StreamResponseError<E>>
	where
		F: FnMut(usize, &mut [u8]) -> Result<(), E>,
	{
		match self.transport {
			ResponseTransport::Plain(socket) => {
				send_response_stream(socket, header, body_len, chunk_buffer, read_chunk).await
			}
			#[cfg(feature = "net-https-server")]
			ResponseTransport::Tls {
				session,
				io_timeout,
				keep_alive,
				keep_alive_ok,
			} => {
				let honored = send_response_stream_io_configured(
					session,
					header,
					body_len,
					chunk_buffer,
					io_timeout,
					keep_alive,
					read_chunk,
				)
				.await?;
				*keep_alive_ok = honored;
				Ok(())
			}
		}
	}

	/// Streams one validated `AWBP` web asset entry directly from `reader`.
	#[cfg(any(feature = "net-http-assets-brotli", feature = "net-http-assets-gzip"))]
	pub async fn send_web_asset_entry<R: WebAssetReader>(
		self,
		reader: &mut R,
		entry: WebAssetEntry,
		chunk_buffer: &mut [u8],
	) -> Result<(), StreamResponseError<WebAssetError>> {
		self.send_stream(
			entry.http_header(),
			entry.data_len as usize,
			chunk_buffer,
			|offset, destination| {
				reader.read_into(entry.data_offset.wrapping_add(offset as u32), destination)
			},
		)
		.await
	}

	/// Serves one validated `AWBP` web asset entry with strong `ETag` caching
	/// based on its CRC32, replying `304 Not Modified` when `If-None-Match`
	/// matches, and adding `Cache-Control: immutable` for content-hashed static
	/// assets.
	#[cfg(any(feature = "net-http-assets-brotli", feature = "net-http-assets-gzip"))]
	pub async fn send_web_asset_entry_cached<R: WebAssetReader>(
		self,
		request: &ParsedRequest<'_>,
		reader: &mut R,
		entry: WebAssetEntry,
		chunk_buffer: &mut [u8],
	) -> Result<(), StreamResponseError<WebAssetError>> {
		if etag_matches(request.headers, entry.crc32) {
			let mut header = heapless::String::<256>::new();
			if format_not_modified_header(&mut header, entry.crc32) {
				return self
					.send(header.as_bytes(), b"")
					.await
					.map_err(StreamResponseError::Transport);
			}
		}
		let immutable = is_immutable_asset_path(request.path);
		let mut header = heapless::String::<384>::new();
		let has_etag =
			format_asset_header(&mut header, entry.http_header(), entry.crc32, immutable);
		let status_header = if has_etag {
			header.as_bytes()
		} else {
			entry.http_header()
		};
		self.send_stream(
			status_header,
			entry.data_len as usize,
			chunk_buffer,
			|offset, destination| {
				reader.read_into(entry.data_offset.wrapping_add(offset as u32), destination)
			},
		)
		.await
	}
}

/// Handles a single validated request using caller-owned bounded response
/// space.
pub trait Handler {
	/// Produces a response. The future must not retain the request or response
	/// buffer after it completes.
	fn handle<'a>(
		&'a mut self,
		request: ParsedRequest<'a>,
		response_body: &'a mut [u8],
	) -> impl Future<Output = Response<'a>> + 'a;
}

/// Handles a single validated request and writes either a buffered response or
/// a chunked stream directly to the socket via [`ResponseSender`].
pub trait StreamingHandler {
	/// Produces and sends the HTTP response for `request`.
	///
	/// `response_body` and `sender` are intentionally distinct borrows so
	/// buffered routes can borrow `response_body` into a [`Response`] and pass
	/// it to [`ResponseSender::send_response`].
	fn handle<'a, 'sock>(
		&'a mut self,
		request: ParsedRequest<'a>,
		response_body: &'a mut [u8],
		sender: ResponseSender<'a, 'sock>,
	) -> impl Future<Output = ()> + 'a
	where
		'sock: 'a;
}

struct BufferedHandler<H>(H);

impl<H: Handler> StreamingHandler for BufferedHandler<H> {
	async fn handle<'a, 'sock>(
		&'a mut self,
		request: ParsedRequest<'a>,
		response_body: &'a mut [u8],
		sender: ResponseSender<'a, 'sock>,
	) where
		'sock: 'a,
	{
		let response = self.0.handle(request, response_body).await;
		let _ = sender.send_response(response).await;
	}
}

/// Accepts and serves HTTP requests sequentially with fixed request, response,
/// and TCP buffers, allowing handlers to stream large bodies directly from
/// flash.
///
/// `REQUEST_BYTES`, `RESPONSE_BYTES`, and `TX_BYTES` must be non-zero and large
/// enough for the application's largest request, response/chunk, and TCP
/// writes.
pub async fn serve_streaming<
	H: StreamingHandler,
	const REQUEST_BYTES: usize,
	const RESPONSE_BYTES: usize,
	const SOCKET_RX_BYTES: usize,
	const TX_BYTES: usize,
>(
	stack: Stack<'static>,
	config: ServerConfig,
	mut handler: H,
) -> ! {
	assert!(REQUEST_BYTES > 0 && RESPONSE_BYTES > 0 && SOCKET_RX_BYTES > 0 && TX_BYTES > 0);
	let mut request_buffer = [0; REQUEST_BYTES];
	let mut response_buffer = [0; RESPONSE_BYTES];
	let mut socket_rx_buffer = [0; SOCKET_RX_BYTES];
	let mut tx_buffer = [0; TX_BYTES];

	loop {
		let mut socket = TcpSocket::new(stack, &mut socket_rx_buffer, &mut tx_buffer);
		socket.set_timeout(Some(config.idle_timeout));
		if socket.accept(config.port).await.is_err() {
			socket.close();
			Timer::after(Duration::from_millis(100)).await;
			continue;
		}

		match read_request(&mut socket, &mut request_buffer, config.idle_timeout).await {
			Ok(length) => match parse_request(&request_buffer[..length]) {
				Ok(request) => {
					let sender = ResponseSender {
						transport: ResponseTransport::Plain(&mut socket),
					};
					handler.handle(request, &mut response_buffer, sender).await;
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

/// Accepts and serves HTTP requests sequentially with fixed request, response,
/// and TCP buffers.
///
/// This deliberately has one active connection: a slow or stalled request is
/// bounded by `idle_timeout`, and the next connection is accepted only after
/// the current one is closed. Applications requiring concurrency should run
/// multiple independently provisioned server instances or use a future pooled
/// server API. No heap allocation is performed by this service.
///
/// `REQUEST_BYTES`, `RESPONSE_BYTES`, and `TX_BYTES` must be non-zero and large
/// enough for the application's largest request, response, and TCP writes.
pub async fn serve<
	H: Handler,
	const REQUEST_BYTES: usize,
	const RESPONSE_BYTES: usize,
	const SOCKET_RX_BYTES: usize,
	const TX_BYTES: usize,
>(
	stack: Stack<'static>,
	config: ServerConfig,
	handler: H,
) -> ! {
	serve_streaming::<_, REQUEST_BYTES, RESPONSE_BYTES, SOCKET_RX_BYTES, TX_BYTES>(
		stack,
		config,
		BufferedHandler(handler),
	)
	.await
}

/// Serves HTTP requests sequentially with built-in `/openapi.json` (and
/// `<docs_path>/openapi.json`) routing supplied by `doc`.
#[cfg(feature = "net-http-openapi")]
pub async fn serve_with_openapi<
	H: Handler,
	const REQUEST_BYTES: usize,
	const RESPONSE_BYTES: usize,
	const SOCKET_RX_BYTES: usize,
	const TX_BYTES: usize,
>(
	stack: Stack<'static>,
	config: ServerConfig,
	doc: &'static OpenApiDoc,
	handler: H,
) -> ! {
	serve::<_, REQUEST_BYTES, RESPONSE_BYTES, SOCKET_RX_BYTES, TX_BYTES>(
		stack,
		config,
		doc.wrap(handler),
	)
	.await
}

/// Serves streaming HTTP requests sequentially with built-in `/openapi.json`
/// (and `<docs_path>/openapi.json`) routing supplied by `doc`.
#[cfg(feature = "net-http-openapi")]
pub async fn serve_streaming_with_openapi<
	H: StreamingHandler,
	const REQUEST_BYTES: usize,
	const RESPONSE_BYTES: usize,
	const SOCKET_RX_BYTES: usize,
	const TX_BYTES: usize,
>(
	stack: Stack<'static>,
	config: ServerConfig,
	doc: &'static OpenApiDoc,
	handler: H,
) -> ! {
	serve_streaming::<_, REQUEST_BYTES, RESPONSE_BYTES, SOCKET_RX_BYTES, TX_BYTES>(
		stack,
		config,
		doc.wrap_streaming(handler),
	)
	.await
}

/// Serves streaming HTTP requests sequentially with built-in `/openapi.json`,
/// `<docs_path>/openapi.json`, `<docs_path>` trailing-slash redirect, and
/// `AWBP`-streamed Swagger UI routes supplied by `doc` and `handler`'s
/// [`SwaggerAssets`] implementation.
#[cfg(feature = "net-http-swagger")]
pub async fn serve_streaming_with_swagger<
	H: StreamingHandler + SwaggerAssets,
	const REQUEST_BYTES: usize,
	const RESPONSE_BYTES: usize,
	const SOCKET_RX_BYTES: usize,
	const TX_BYTES: usize,
>(
	stack: Stack<'static>,
	config: ServerConfig,
	doc: &'static OpenApiDoc,
	handler: H,
) -> ! {
	serve_streaming::<_, REQUEST_BYTES, RESPONSE_BYTES, SOCKET_RX_BYTES, TX_BYTES>(
		stack,
		config,
		doc.wrap_streaming_with_swagger(handler),
	)
	.await
}

/// Sends a 404 response for an unmatched route.
pub fn not_found<'a>() -> Response<'a> {
	Response {
		header: HEADER_NOT_FOUND,
		body: b"Not found",
	}
}
