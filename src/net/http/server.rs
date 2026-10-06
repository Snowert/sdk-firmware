//! Fixed-memory sequential HTTP server for small embedded control interfaces.

use core::future::Future;

use embassy_net::{Stack, tcp::TcpSocket};
use embassy_time::{Duration, Timer};

use super::{
	HEADER_BAD_REQUEST, HEADER_NOT_FOUND, HEADER_PAYLOAD_TOO_LARGE, HEADER_REQUEST_TIMEOUT,
	ParsedRequest, RequestError, parse_request, read_request, send_response,
};

/// Configuration for [`serve`].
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
					let response = handler.handle(request, &mut response_buffer).await;
					let _ = send_response(&mut socket, response.header, response.body).await;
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

/// Sends a 404 response for an unmatched route.
pub fn not_found<'a>() -> Response<'a> {
	Response {
		header: HEADER_NOT_FOUND,
		body: b"Not found",
	}
}

#[cfg(test)]
mod tests {
	use super::{Handler, Response};
	use crate::net::http::{HEADER_OK_TEXT, ParsedRequest, parse_request};
	use core::future::Future;

	struct EchoHandler;

	impl Handler for EchoHandler {
		fn handle<'a>(
			&'a mut self,
			request: ParsedRequest<'a>,
			response_body: &'a mut [u8],
		) -> impl Future<Output = Response<'a>> + 'a {
			async move {
				if request.path == "/" {
					Response {
						header: HEADER_OK_TEXT,
						body: b"ok",
					}
				} else {
					response_body[..2].copy_from_slice(b"no");
					Response {
						header: HEADER_OK_TEXT,
						body: &response_body[..2],
					}
				}
			}
		}
	}

	#[test]
	fn handler_can_return_static_or_scratch_borrowed_bodies() {
		let bytes = b"GET / HTTP/1.1\r\n\r\n";
		let request = parse_request(bytes).unwrap();
		let mut response_body = [0; 8];
		let mut handler = EchoHandler;
		let pending_response = handler.handle(request, &mut response_body);
		drop(pending_response);
	}
}
