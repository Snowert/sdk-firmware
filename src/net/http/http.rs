//! Bounded, allocation-free HTTP/1.1 request read and response write helpers
//! over `embassy-net`.
//!
//! Fully hardware-agnostic: this only depends on
//! `embassy-net`/`embassy-time`/`heapless`, so it works with any `embassy-net`
//! driver, not just esp-radio. It intentionally does not implement
//! routing: firmwares parse the method/path/body from the bytes returned by
//! [`read_request`] and call [`send_response`] with their own status line.

use core::fmt::Write as _;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, TimeoutError, with_timeout};

/// Common status/header prefixes. Firmwares can define more with the same
/// pattern: a status line plus headers, ending right before `Content-Length: `.
pub const HEADER_OK_HTML: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with a `text/plain` content type.
pub const HEADER_OK_TEXT: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with the Prometheus text-exposition content type.
pub const HEADER_OK_METRICS: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `404 Not Found`.
pub const HEADER_NOT_FOUND: &[u8] =
    b"HTTP/1.1 404 Not Found\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `400 Bad Request`.
pub const HEADER_BAD_REQUEST: &[u8] =
    b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `408 Request Timeout`.
pub const HEADER_REQUEST_TIMEOUT: &[u8] =
    b"HTTP/1.1 408 Request Timeout\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `413 Payload Too Large`.
pub const HEADER_PAYLOAD_TOO_LARGE: &[u8] =
    b"HTTP/1.1 413 Payload Too Large\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: ";

/// Failures that map directly to 4xx/408/413 responses.
#[derive(Debug)]
pub enum RequestError {
	/// The request was malformed (unreadable socket data, or headers were not
	/// valid UTF-8).
	Invalid,
	/// No further data arrived within the caller's `idle_timeout`.
	Timeout,
	/// The headers plus declared body would not fit in the caller's buffer.
	TooLarge,
}

/// Failures while writing a response.
#[derive(Debug)]
pub enum ResponseError {
	/// The socket returned an error, or closed, while writing.
	Write,
	/// The socket returned an error while flushing.
	Flush,
}

/// Reads into `buffer` until the headers and the declared body
/// (`Content-Length`) are complete, rejecting overflow, malformed UTF-8, and
/// inactivity beyond `idle_timeout`. Returns the number of valid bytes in
/// `buffer`.
pub async fn read_request(
	socket: &mut TcpSocket<'_>,
	buffer: &mut [u8],
	idle_timeout: Duration,
) -> Result<usize, RequestError> {
	let mut length = 0;
	let mut body_end = None;

	while length < buffer.len() {
		let read = with_timeout(idle_timeout, socket.read(&mut buffer[length..])).await;
		let bytes_read = match read {
			Ok(Ok(bytes_read)) => bytes_read,
			Ok(Err(_)) => return Err(RequestError::Invalid),
			Err(TimeoutError) => return Err(RequestError::Timeout),
		};
		if bytes_read == 0 {
			return Err(RequestError::Invalid);
		}
		length += bytes_read;

		// Header parsing starts only once enough bytes form valid UTF-8. Once
		// the delimiter is present, Content-Length determines the exact
		// request completion boundary.
		if body_end.is_none() {
			let headers = match core::str::from_utf8(&buffer[..length]) {
				Ok(headers) => headers,
				Err(_) => return Err(RequestError::Invalid),
			};
			if let Some(separator) = headers.find("\r\n\r\n") {
				let content_length = headers
					.lines()
					.filter_map(|line| line.split_once(':'))
					.find_map(|(name, value)| {
						name.eq_ignore_ascii_case("Content-Length")
							.then(|| value.trim().parse::<usize>().ok())
							.flatten()
					})
					.unwrap_or(0);
				if separator + 4 + content_length > buffer.len() {
					return Err(RequestError::TooLarge);
				}
				body_end = Some(separator + 4 + content_length);
			}
		}

		if body_end.is_some_and(|end| length >= end) {
			return Ok(length);
		}
	}

	Err(RequestError::TooLarge)
}

/// Writes a complete HTTP response (`header` + computed `Content-Length` +
/// `body`) in bounded chunks sized to the socket's TX buffer.
pub async fn send_response(
	socket: &mut TcpSocket<'_>,
	header: &[u8],
	body: &[u8],
) -> Result<(), ResponseError> {
	write_all(socket, header).await?;
	let mut content_length = heapless::String::<16>::new();
	let _ = write!(&mut content_length, "{}\r\n\r\n", body.len());
	write_all(socket, content_length.as_bytes()).await?;
	write_all(socket, body).await?;
	socket.flush().await.map_err(|_| ResponseError::Flush)
}

/// Returns whether `request` starts with the given HTTP method and path.
pub fn matches_request(request: &str, method: &str, path: &str) -> bool {
	let prefix = request.strip_prefix(method).and_then(|request| {
		request
			.strip_prefix(' ')
			.and_then(|request| request.strip_prefix(path))
	});
	prefix.is_some_and(|remainder| remainder.starts_with(' '))
}

/// Decodes one `application/x-www-form-urlencoded` field into a fixed-capacity
/// string.
pub fn form_value<const N: usize>(
	request: &[u8],
	key: &str,
	output: &mut heapless::String<N>,
) -> bool {
	let Ok(request) = core::str::from_utf8(request) else {
		return false;
	};
	let Some(body_start) = request.find("\r\n\r\n") else {
		return false;
	};
	let Some((_, value)) = request[body_start + 4..]
		.split('&')
		.find_map(|field| field.split_once('=').filter(|(name, _)| *name == key))
	else {
		return false;
	};

	output.clear();
	let bytes = value.as_bytes();
	let mut index = 0;
	while index < bytes.len() {
		let byte = match bytes[index] {
			b'+' => b' ',
			b'%' if index + 2 < bytes.len() => {
				let Some(high) = hex_digit(bytes[index + 1]) else {
					return false;
				};
				let Some(low) = hex_digit(bytes[index + 2]) else {
					return false;
				};
				index += 2;
				high * 16 + low
			}
			byte => byte,
		};
		if !byte.is_ascii() || output.push(byte as char).is_err() {
			return false;
		}
		index += 1;
	}
	!output.is_empty()
}

fn hex_digit(byte: u8) -> Option<u8> {
	match byte {
		b'0'..=b'9' => Some(byte - b'0'),
		b'a'..=b'f' => Some(byte - b'a' + 10),
		b'A'..=b'F' => Some(byte - b'A' + 10),
		_ => None,
	}
}

async fn write_all(socket: &mut TcpSocket<'_>, data: &[u8]) -> Result<(), ResponseError> {
	let mut written = 0;
	while written < data.len() {
		let chunk = &data[written..];
		let sent = socket
			.write_with(|buffer| {
				let length = chunk.len().min(buffer.len());
				buffer[..length].copy_from_slice(&chunk[..length]);
				(length, length)
			})
			.await;
		match sent {
			Ok(sent) if sent > 0 => written += sent,
			_ => return Err(ResponseError::Write),
		}
	}
	Ok(())
}
