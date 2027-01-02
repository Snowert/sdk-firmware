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

/// `200 OK` with gzip-encoded `text/html`.
#[cfg(feature = "net-http-assets-gzip")]
pub const HEADER_OK_HTML_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with Brotli-encoded `text/html`.
#[cfg(feature = "net-http-assets-brotli")]
pub const HEADER_OK_HTML_BR: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Encoding: br\r\nVary: Accept-Encoding\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with a `text/css` content type.
pub const HEADER_OK_CSS: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/css; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `text/css`.
#[cfg(feature = "net-http-assets-gzip")]
pub const HEADER_OK_CSS_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/css; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with Brotli-encoded `text/css`.
#[cfg(feature = "net-http-assets-brotli")]
pub const HEADER_OK_CSS_BR: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/css; charset=utf-8\r\nContent-Encoding: br\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with a `text/javascript` content type.
pub const HEADER_OK_JS: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `text/javascript`.
#[cfg(feature = "net-http-assets-gzip")]
pub const HEADER_OK_JS_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with Brotli-encoded `text/javascript`.
#[cfg(feature = "net-http-assets-brotli")]
pub const HEADER_OK_JS_BR: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript; charset=utf-8\r\nContent-Encoding: br\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with an `application/json` content type.
pub const HEADER_OK_JSON: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `application/json`.
#[cfg(feature = "net-http-assets-gzip")]
pub const HEADER_OK_JSON_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with Brotli-encoded `application/json`.
#[cfg(feature = "net-http-assets-brotli")]
pub const HEADER_OK_JSON_BR: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Encoding: br\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with an `image/svg+xml` content type.
pub const HEADER_OK_SVG: &[u8] =
	b"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `image/svg+xml`.
#[cfg(feature = "net-http-assets-gzip")]
pub const HEADER_OK_SVG_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with Brotli-encoded `image/svg+xml`.
#[cfg(feature = "net-http-assets-brotli")]
pub const HEADER_OK_SVG_BR: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Encoding: br\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `text/plain`.
#[cfg(feature = "net-http-assets-gzip")]
pub const HEADER_OK_TEXT_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with Brotli-encoded `text/plain`.
#[cfg(feature = "net-http-assets-brotli")]
pub const HEADER_OK_TEXT_BR: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Encoding: br\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with an `application/octet-stream` content type.
pub const HEADER_OK_OCTET_STREAM: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `application/octet-stream`.
#[cfg(feature = "net-http-assets-gzip")]
pub const HEADER_OK_OCTET_STREAM_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with Brotli-encoded `application/octet-stream`.
#[cfg(feature = "net-http-assets-brotli")]
pub const HEADER_OK_OCTET_STREAM_BR: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Encoding: br\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `503 Service Unavailable`.
pub const HEADER_SERVICE_UNAVAILABLE: &[u8] =
    b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\nContent-Length: ";

/// Failures while writing a response.
#[derive(Debug)]
pub enum ResponseError {
	/// The socket returned an error, or closed, while writing.
	Write,
	/// The socket returned an error while flushing.
	Flush,
}

/// Failures while streaming a response body from an external reader.
#[derive(Debug)]
pub enum StreamResponseError<E> {
	/// Reading the next chunk from the backing source failed.
	Source(E),
	/// Writing or flushing the TCP socket failed.
	Transport(ResponseError),
	/// A non-empty body was requested with a zero-length chunk buffer.
	EmptyBuffer,
}

/// A validated, borrowed HTTP/1.x request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedRequest<'a> {
	/// Request method, such as `GET` or `POST`.
	pub method: &'a str,
	/// Complete origin-form request target, including an optional query.
	pub target: &'a str,
	/// Request path without the query string.
	pub path: &'a str,
	/// Query string without the leading `?`, if present.
	pub query: Option<&'a str>,
	/// Protocol version (`HTTP/1.0` or `HTTP/1.1`).
	pub version: &'a str,
	/// Header block without the request line or terminating CRLF pair.
	pub headers: &'a str,
	/// Body limited to the declared `Content-Length`.
	pub body: &'a [u8],
}

/// Failure while validating an HTTP request already present in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseRequestError {
	/// The request line or header block is malformed or unsupported.
	Invalid,
	/// The supplied byte slice does not contain the complete declared body.
	Incomplete,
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

		// Parse only the ASCII header block; the body may contain arbitrary
		// bytes. Content-Length determines the request completion boundary.
		if body_end.is_none()
			&& let Some(separator) = find_header_end(&buffer[..length])
		{
			let header_text = match core::str::from_utf8(&buffer[..separator]) {
				Ok(headers) if headers.is_ascii() => headers,
				_ => return Err(RequestError::Invalid),
			};
			let content_length = match parse_content_length(header_text) {
				Ok(content_length) => content_length.unwrap_or(0),
				Err(()) => return Err(RequestError::Invalid),
			};
			if separator + 4 + content_length > buffer.len() {
				return Err(RequestError::TooLarge);
			}
			body_end = Some(separator + 4 + content_length);
		}

		if let Some(end) = body_end
			&& length >= end
		{
			return Ok(end);
		}
	}

	Err(RequestError::TooLarge)
}

/// Parses and validates a complete HTTP/1.0 or HTTP/1.1 request.
///
/// Only origin-form targets (`/path?query`) and `Content-Length` bodies are
/// supported. Duplicate content lengths and transfer encodings are rejected.
pub fn parse_request(request: &[u8]) -> Result<ParsedRequest<'_>, ParseRequestError> {
	let separator = find_header_end(request).ok_or(ParseRequestError::Incomplete)?;
	let headers =
		core::str::from_utf8(&request[..separator]).map_err(|_| ParseRequestError::Invalid)?;
	if !headers.is_ascii() {
		return Err(ParseRequestError::Invalid);
	}
	let request_line_end = headers.find("\r\n").unwrap_or(headers.len());
	let request_line = &headers[..request_line_end];
	let mut parts = request_line.split(' ');
	let method = parts.next().ok_or(ParseRequestError::Invalid)?;
	let target = parts.next().ok_or(ParseRequestError::Invalid)?;
	let version = parts.next().ok_or(ParseRequestError::Invalid)?;
	if method.is_empty()
		|| !method.bytes().all(is_token_byte)
		|| target.is_empty()
		|| !target.starts_with('/')
		|| target.contains('#')
		|| parts.next().is_some()
		|| !matches!(version, "HTTP/1.0" | "HTTP/1.1")
	{
		return Err(ParseRequestError::Invalid);
	}
	let (path, query) = match target.split_once('?') {
		Some((path, query)) => (path, Some(query)),
		None => (target, None),
	};
	if path.is_empty() {
		return Err(ParseRequestError::Invalid);
	}
	let header_fields = if request_line_end == headers.len() {
		""
	} else {
		&headers[request_line_end + 2..]
	};
	let content_length = parse_content_length(headers).map_err(|()| ParseRequestError::Invalid)?;
	let body_start = separator + 4;
	let body_length = content_length.unwrap_or(0);
	let body_end = body_start
		.checked_add(body_length)
		.ok_or(ParseRequestError::Invalid)?;
	if request.len() < body_end {
		return Err(ParseRequestError::Incomplete);
	}
	Ok(ParsedRequest {
		method,
		target,
		path,
		query,
		version,
		headers: header_fields,
		body: &request[body_start..body_end],
	})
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

/// Writes an HTTP response whose body is fetched sequentially into
/// `chunk_buffer` so large flash assets never need to reside in RAM or
/// `.rodata`.
pub async fn send_response_stream<E, F>(
	socket: &mut TcpSocket<'_>,
	header: &[u8],
	body_len: usize,
	chunk_buffer: &mut [u8],
	mut read_chunk: F,
) -> Result<(), StreamResponseError<E>>
where
	F: FnMut(usize, &mut [u8]) -> Result<(), E>,
{
	if body_len > 0 && chunk_buffer.is_empty() {
		return Err(StreamResponseError::EmptyBuffer);
	}
	write_all(socket, header)
		.await
		.map_err(StreamResponseError::Transport)?;
	let mut content_length = heapless::String::<16>::new();
	let _ = write!(&mut content_length, "{body_len}\r\n\r\n");
	write_all(socket, content_length.as_bytes())
		.await
		.map_err(StreamResponseError::Transport)?;

	let mut offset = 0;
	while offset < body_len {
		let to_read = (body_len - offset).min(chunk_buffer.len());
		read_chunk(offset, &mut chunk_buffer[..to_read]).map_err(StreamResponseError::Source)?;
		write_all(socket, &chunk_buffer[..to_read])
			.await
			.map_err(StreamResponseError::Transport)?;
		offset += to_read;
	}
	socket
		.flush()
		.await
		.map_err(|_| StreamResponseError::Transport(ResponseError::Flush))
}

/// Returns whether `request` starts with the given HTTP method and path.
pub fn matches_request(request: &str, method: &str, path: &str) -> bool {
	parse_request(request.as_bytes())
		.is_ok_and(|parsed| parsed.method == method && parsed.path == path)
}

/// Decodes one `application/x-www-form-urlencoded` field into a fixed-capacity
/// string.
pub fn form_value<const N: usize>(
	request: &[u8],
	key: &str,
	output: &mut heapless::String<N>,
) -> bool {
	let Ok(parsed) = parse_request(request) else {
		return false;
	};
	form_value_parsed(parsed, key, output)
}

/// Decodes one form field from a request that has already been parsed.
///
/// This avoids parsing the same bounded request twice in an HTTP `Handler`.
/// Percent-decoded field bytes must form valid UTF-8 and fit the output's byte
/// capacity. Duplicate fields, malformed escapes, and non-form content types
/// are rejected.
pub fn form_value_parsed<const N: usize>(
	parsed: ParsedRequest<'_>,
	key: &str,
	output: &mut heapless::String<N>,
) -> bool {
	output.clear();
	let Some(content_type) = header_value(parsed.headers, "Content-Type") else {
		return false;
	};
	if !content_type.split(';').next().is_some_and(|value| {
		value
			.trim()
			.eq_ignore_ascii_case("application/x-www-form-urlencoded")
	}) {
		return false;
	}
	let Ok(body) = core::str::from_utf8(parsed.body) else {
		return false;
	};
	let mut found_value = None;
	for field in body.split('&') {
		let Some((encoded_key, encoded_value)) = field.split_once('=') else {
			return false;
		};
		if decoded_eq(encoded_key, key) {
			if found_value.is_some() {
				return false;
			}
			found_value = Some(encoded_value);
		}
	}
	let Some(value) = found_value else {
		return false;
	};

	let mut decoded = heapless::Vec::<u8, N>::new();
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
		if decoded.push(byte).is_err() {
			return false;
		}
		index += 1;
	}
	let Ok(value) = core::str::from_utf8(&decoded) else {
		return false;
	};
	output.push_str(value).is_ok() && !output.is_empty()
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
	bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_content_length(headers: &str) -> Result<Option<usize>, ()> {
	let mut content_length = None;
	for line in headers.lines().skip(1) {
		let Some((name, value)) = line.split_once(':') else {
			return Err(());
		};
		if name.is_empty() || !name.bytes().all(is_token_byte) {
			return Err(());
		}
		if name.eq_ignore_ascii_case("Transfer-Encoding") {
			return Err(());
		}
		if name.eq_ignore_ascii_case("Content-Length") {
			if content_length.is_some() {
				return Err(());
			}
			content_length = Some(value.trim().parse::<usize>().map_err(|_| ())?);
		}
	}
	Ok(content_length)
}

fn header_value<'a>(headers: &'a str, wanted: &str) -> Option<&'a str> {
	let mut value = None;
	for line in headers.lines() {
		let (name, candidate) = line.split_once(':')?;
		if name.eq_ignore_ascii_case(wanted) {
			if value.is_some() {
				return None;
			}
			value = Some(candidate.trim());
		}
	}
	value
}

fn decoded_eq(encoded: &str, expected: &str) -> bool {
	let encoded = encoded.as_bytes();
	let expected = expected.as_bytes();
	let mut encoded_index = 0;
	let mut expected_index = 0;
	while encoded_index < encoded.len() {
		let byte = match encoded[encoded_index] {
			b'+' => b' ',
			b'%' if encoded_index + 2 < encoded.len() => {
				let (Some(high), Some(low)) = (
					hex_digit(encoded[encoded_index + 1]),
					hex_digit(encoded[encoded_index + 2]),
				) else {
					return false;
				};
				encoded_index += 2;
				high * 16 + low
			}
			b'%' => return false,
			byte => byte,
		};
		if expected.get(expected_index) != Some(&byte) {
			return false;
		}
		encoded_index += 1;
		expected_index += 1;
	}
	expected_index == expected.len()
}

fn is_token_byte(byte: u8) -> bool {
	byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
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

/// Reads an HTTP/1.x request from any `embedded-io-async` stream (such as a
/// TLS session) using the same framing rules as [`read_request`].
#[cfg(feature = "net-https-server")]
pub async fn read_request_io<R: embedded_io_async::Read>(
	stream: &mut R,
	buffer: &mut [u8],
	idle_timeout: Duration,
) -> Result<usize, RequestError> {
	let mut length = 0;
	let mut body_end = None;

	while length < buffer.len() {
		let read = with_timeout(idle_timeout, stream.read(&mut buffer[length..])).await;
		let bytes_read = match read {
			Ok(Ok(bytes_read)) => bytes_read,
			Ok(Err(_)) => return Err(RequestError::Invalid),
			Err(TimeoutError) => return Err(RequestError::Timeout),
		};
		if bytes_read == 0 {
			return Err(RequestError::Invalid);
		}
		length += bytes_read;

		if body_end.is_none()
			&& let Some(separator) = find_header_end(&buffer[..length])
		{
			let header_text = match core::str::from_utf8(&buffer[..separator]) {
				Ok(headers) if headers.is_ascii() => headers,
				_ => return Err(RequestError::Invalid),
			};
			let content_length = match parse_content_length(header_text) {
				Ok(content_length) => content_length.unwrap_or(0),
				Err(()) => return Err(RequestError::Invalid),
			};
			if separator + 4 + content_length > buffer.len() {
				return Err(RequestError::TooLarge);
			}
			body_end = Some(separator + 4 + content_length);
		}

		if let Some(end) = body_end
			&& length >= end
		{
			return Ok(end);
		}
	}

	Err(RequestError::TooLarge)
}

/// Returns `true` when the client requested (or defaulted to) a persistent
/// HTTP connection that can be reused for another request.
#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
pub(crate) fn request_wants_keep_alive(request: &ParsedRequest<'_>) -> bool {
	let mut has_close = false;
	let mut has_keep_alive = false;
	if let Some(value) = header_value(request.headers, "Connection") {
		for token in value.split(',') {
			let token = token.trim();
			if token.eq_ignore_ascii_case("close") {
				has_close = true;
			} else if token.eq_ignore_ascii_case("keep-alive") {
				has_keep_alive = true;
			}
		}
	}
	if has_close {
		return false;
	}
	match request.version {
		"HTTP/1.1" => true,
		"HTTP/1.0" => has_keep_alive,
		_ => false,
	}
}

/// Formats an HTTP response header prefix plus `"{body_len}\r\n\r\n"` into
/// `out`, upgrading `Connection: close\r\n` to `Connection: keep-alive\r\n`
/// when `keep_alive` is `true`. Returns `None` if the formatted header does
/// not fit in `out`.
#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
pub(crate) fn format_response_header<const N: usize>(
	out: &mut [u8; N],
	header: &[u8],
	body_len: usize,
	keep_alive: bool,
) -> Option<usize> {
	const CLOSE: &[u8] = b"Connection: close\r\n";
	const KEEP_ALIVE: &[u8] = b"Connection: keep-alive\r\n";

	let mut content_length = heapless::String::<16>::new();
	write!(&mut content_length, "{body_len}\r\n\r\n").ok()?;
	let suffix = content_length.as_bytes();

	if keep_alive && let Some(pos) = header.windows(CLOSE.len()).position(|w| w == CLOSE) {
		let after_start = pos + CLOSE.len();
		let total = pos
			.checked_add(KEEP_ALIVE.len())?
			.checked_add(header.len() - after_start)?
			.checked_add(suffix.len())?;
		if total > N {
			return None;
		}
		out[..pos].copy_from_slice(&header[..pos]);
		let mut cursor = pos;
		out[cursor..cursor + KEEP_ALIVE.len()].copy_from_slice(KEEP_ALIVE);
		cursor += KEEP_ALIVE.len();
		out[cursor..cursor + (header.len() - after_start)].copy_from_slice(&header[after_start..]);
		cursor += header.len() - after_start;
		out[cursor..cursor + suffix.len()].copy_from_slice(suffix);
		return Some(total);
	}

	let total = header.len().checked_add(suffix.len())?;
	if total > N {
		return None;
	}
	out[..header.len()].copy_from_slice(header);
	out[header.len()..total].copy_from_slice(suffix);
	Some(total)
}

/// Reads an HTTP/1.x request over any `embedded-io-async` stream for a
/// keep-alive loop.
///
/// Returns `Ok(None)` on clean EOF before any bytes of the next request arrive,
/// and `Ok(Some((end, exact_boundary)))` once a complete request is buffered,
/// where `exact_boundary` is `false` if extra pipelined bytes followed `end`.
#[cfg(feature = "net-https-server")]
pub(crate) async fn read_request_io_keepalive<R: embedded_io_async::Read>(
	stream: &mut R,
	buffer: &mut [u8],
	idle_timeout: Duration,
) -> Result<Option<(usize, bool)>, RequestError> {
	let mut length = 0;
	let mut body_end = None;

	while length < buffer.len() {
		let read = with_timeout(idle_timeout, stream.read(&mut buffer[length..])).await;
		let bytes_read = match read {
			Ok(Ok(bytes_read)) => bytes_read,
			Ok(Err(_)) => return Err(RequestError::Invalid),
			Err(TimeoutError) => return Err(RequestError::Timeout),
		};
		if bytes_read == 0 {
			return if length == 0 {
				Ok(None)
			} else {
				Err(RequestError::Invalid)
			};
		}
		length += bytes_read;

		if body_end.is_none()
			&& let Some(separator) = find_header_end(&buffer[..length])
		{
			let header_text = match core::str::from_utf8(&buffer[..separator]) {
				Ok(headers) if headers.is_ascii() => headers,
				_ => return Err(RequestError::Invalid),
			};
			let content_length = match parse_content_length(header_text) {
				Ok(content_length) => content_length.unwrap_or(0),
				Err(()) => return Err(RequestError::Invalid),
			};
			if separator + 4 + content_length > buffer.len() {
				return Err(RequestError::TooLarge);
			}
			body_end = Some(separator + 4 + content_length);
		}

		if let Some(end) = body_end
			&& length >= end
		{
			return Ok(Some((end, length == end)));
		}
	}

	Err(RequestError::TooLarge)
}

#[cfg(feature = "net-https-server")]
const TLS_WRITE_CHUNK_BYTES: usize = 4096;
#[cfg(feature = "net-https-server")]
const TLS_HEADER_COALESCE_BYTES: usize = 512;
#[cfg(feature = "net-https-server")]
const DEFAULT_TLS_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Writes a complete HTTP response over any `embedded-io-async` writer using
/// bounded chunk writes and a default timeout.
#[cfg(feature = "net-https-server")]
pub async fn send_response_io<W: embedded_io_async::Write>(
	stream: &mut W,
	header: &[u8],
	body: &[u8],
) -> Result<(), ResponseError> {
	send_response_io_timeout(stream, header, body, DEFAULT_TLS_IO_TIMEOUT).await
}

/// Writes a complete HTTP response over any `embedded-io-async` writer,
/// chunking large bodies and guarding every write/flush with `io_timeout`.
#[cfg(feature = "net-https-server")]
pub async fn send_response_io_timeout<W: embedded_io_async::Write>(
	stream: &mut W,
	header: &[u8],
	body: &[u8],
	io_timeout: Duration,
) -> Result<(), ResponseError> {
	let _ = send_response_io_configured(stream, header, body, io_timeout, false).await?;
	Ok(())
}

/// Writes a complete HTTP response over any `embedded-io-async` writer,
/// optionally upgrading `Connection: close` to `keep-alive`, and returns
/// whether keep-alive was honored.
#[cfg(feature = "net-https-server")]
pub(crate) async fn send_response_io_configured<W: embedded_io_async::Write>(
	stream: &mut W,
	header: &[u8],
	body: &[u8],
	io_timeout: Duration,
	keep_alive: bool,
) -> Result<bool, ResponseError> {
	let honored =
		write_header_io_timeout(stream, header, body.len(), io_timeout, keep_alive).await?;
	for chunk in body.chunks(TLS_WRITE_CHUNK_BYTES) {
		write_all_io_timeout(stream, chunk, io_timeout).await?;
	}
	with_timeout(io_timeout, stream.flush())
		.await
		.map_err(|_| ResponseError::Flush)?
		.map_err(|_| ResponseError::Flush)?;
	Ok(honored)
}

/// Streams an HTTP response body over any `embedded-io-async` writer using
/// `chunk_buffer` and a default timeout.
#[cfg(feature = "net-https-server")]
pub async fn send_response_stream_io<W: embedded_io_async::Write, E, F>(
	stream: &mut W,
	header: &[u8],
	body_len: usize,
	chunk_buffer: &mut [u8],
	read_chunk: F,
) -> Result<(), StreamResponseError<E>>
where
	F: FnMut(usize, &mut [u8]) -> Result<(), E>,
{
	send_response_stream_io_timeout(
		stream,
		header,
		body_len,
		chunk_buffer,
		DEFAULT_TLS_IO_TIMEOUT,
		read_chunk,
	)
	.await
}

/// Streams an HTTP response body over any `embedded-io-async` writer using
/// `chunk_buffer`, guarding every write and flush with `io_timeout`.
#[cfg(feature = "net-https-server")]
pub async fn send_response_stream_io_timeout<W: embedded_io_async::Write, E, F>(
	stream: &mut W,
	header: &[u8],
	body_len: usize,
	chunk_buffer: &mut [u8],
	io_timeout: Duration,
	read_chunk: F,
) -> Result<(), StreamResponseError<E>>
where
	F: FnMut(usize, &mut [u8]) -> Result<(), E>,
{
	let _ = send_response_stream_io_configured(
		stream,
		header,
		body_len,
		chunk_buffer,
		io_timeout,
		false,
		read_chunk,
	)
	.await?;
	Ok(())
}

/// Streams an HTTP response body over any `embedded-io-async` writer,
/// optionally upgrading `Connection: close` to `keep-alive`, and returns
/// whether keep-alive was honored.
#[cfg(feature = "net-https-server")]
pub(crate) async fn send_response_stream_io_configured<W: embedded_io_async::Write, E, F>(
	stream: &mut W,
	header: &[u8],
	body_len: usize,
	chunk_buffer: &mut [u8],
	io_timeout: Duration,
	keep_alive: bool,
	mut read_chunk: F,
) -> Result<bool, StreamResponseError<E>>
where
	F: FnMut(usize, &mut [u8]) -> Result<(), E>,
{
	if body_len > 0 && chunk_buffer.is_empty() {
		return Err(StreamResponseError::EmptyBuffer);
	}
	let honored = write_header_io_timeout(stream, header, body_len, io_timeout, keep_alive)
		.await
		.map_err(StreamResponseError::Transport)?;

	let mut offset = 0;
	while offset < body_len {
		let to_read = (body_len - offset).min(chunk_buffer.len());
		read_chunk(offset, &mut chunk_buffer[..to_read]).map_err(StreamResponseError::Source)?;
		write_all_io_timeout(stream, &chunk_buffer[..to_read], io_timeout)
			.await
			.map_err(StreamResponseError::Transport)?;
		offset += to_read;
	}
	with_timeout(io_timeout, stream.flush())
		.await
		.map_err(|_| StreamResponseError::Transport(ResponseError::Flush))?
		.map_err(|_| StreamResponseError::Transport(ResponseError::Flush))?;
	Ok(honored)
}

#[cfg(feature = "net-https-server")]
async fn write_header_io_timeout<W: embedded_io_async::Write>(
	stream: &mut W,
	header: &[u8],
	body_len: usize,
	io_timeout: Duration,
	keep_alive: bool,
) -> Result<bool, ResponseError> {
	let mut combined = [0u8; TLS_HEADER_COALESCE_BYTES];
	if let Some(total) = format_response_header(&mut combined, header, body_len, keep_alive) {
		write_all_io_timeout(stream, &combined[..total], io_timeout).await?;
		let upgraded = keep_alive
			&& combined[..total]
				.windows(b"Connection: keep-alive\r\n".len())
				.any(|w| w == b"Connection: keep-alive\r\n");
		Ok(upgraded)
	} else {
		let mut content_length = heapless::String::<16>::new();
		let _ = write!(&mut content_length, "{body_len}\r\n\r\n");
		write_all_io_timeout(stream, header, io_timeout).await?;
		write_all_io_timeout(stream, content_length.as_bytes(), io_timeout).await?;
		Ok(false)
	}
}

#[cfg(feature = "net-https-server")]
async fn write_all_io_timeout<W: embedded_io_async::Write>(
	stream: &mut W,
	data: &[u8],
	io_timeout: Duration,
) -> Result<(), ResponseError> {
	let mut written = 0;
	while written < data.len() {
		match with_timeout(io_timeout, stream.write(&data[written..])).await {
			Ok(Ok(sent)) if sent > 0 => written += sent,
			_ => return Err(ResponseError::Write),
		}
	}
	Ok(())
}

/// Maximum accepted hostname length when formatting HTTPS redirect headers.
#[cfg(feature = "net-http-server")]
pub const MAX_REDIRECT_HOST_LEN: usize = 64;
#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
const MAX_REDIRECT_TARGET_LEN: usize = 192;

/// Reads only the `\r\n\r\n`-terminated HTTP/1.x request header block without
/// buffering any body bytes (for `308 Permanent Redirect` responses).
#[cfg(feature = "net-https-server")]
pub(crate) async fn read_request_head(
	socket: &mut TcpSocket<'_>,
	buffer: &mut [u8],
	idle_timeout: Duration,
) -> Result<usize, RequestError> {
	let mut length = 0;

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

		if let Some(separator) = find_header_end(&buffer[..length]) {
			return Ok(separator + 4);
		}
	}

	Err(RequestError::TooLarge)
}

/// Validates an HTTP/1.x request header block for redirecting to HTTPS,
/// returning `(target, host)` while ignoring any `Content-Length` body.
#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
pub(crate) fn parse_redirect_head(head: &[u8]) -> Result<(&str, Option<&str>), ParseRequestError> {
	let separator = find_header_end(head).ok_or(ParseRequestError::Incomplete)?;
	let headers =
		core::str::from_utf8(&head[..separator]).map_err(|_| ParseRequestError::Invalid)?;
	if !headers.is_ascii() {
		return Err(ParseRequestError::Invalid);
	}
	let request_line_end = headers.find("\r\n").unwrap_or(headers.len());
	let request_line = &headers[..request_line_end];
	let mut parts = request_line.split(' ');
	let method = parts.next().ok_or(ParseRequestError::Invalid)?;
	let target = parts.next().ok_or(ParseRequestError::Invalid)?;
	let version = parts.next().ok_or(ParseRequestError::Invalid)?;
	if method.is_empty()
		|| !method.bytes().all(is_token_byte)
		|| target.is_empty()
		|| !target.starts_with('/')
		|| target.contains('#')
		|| parts.next().is_some()
		|| !matches!(version, "HTTP/1.0" | "HTTP/1.1")
	{
		return Err(ParseRequestError::Invalid);
	}
	let header_fields = if request_line_end == headers.len() {
		""
	} else {
		&headers[request_line_end + 2..]
	};
	for line in header_fields.lines() {
		let Some((name, _)) = line.split_once(':') else {
			return Err(ParseRequestError::Invalid);
		};
		if name.is_empty() || !name.bytes().all(is_token_byte) {
			return Err(ParseRequestError::Invalid);
		}
	}
	Ok((target, extract_redirect_host(header_fields)))
}

/// Extracts and sanitizes the hostname portion of a `Host` header, stripping
/// any trailing `:port` and rejecting empty, duplicate, or unsafe characters.
#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
pub(crate) fn extract_redirect_host(headers: &str) -> Option<&str> {
	let mut found = None;
	for line in headers.lines() {
		let (name, raw_value) = line.split_once(':')?;
		if name.eq_ignore_ascii_case("Host") {
			if found.is_some() {
				return None;
			}
			found = Some(raw_value.trim());
		}
	}
	let raw = found?;
	if raw.is_empty() {
		return None;
	}
	let host = if raw.starts_with('[') {
		let close = raw.find(']')?;
		&raw[..=close]
	} else {
		raw.split_once(':').map_or(raw, |(name, _)| name)
	};
	if host.is_empty() || host.len() > MAX_REDIRECT_HOST_LEN || !is_safe_host(host) {
		return None;
	}
	Some(host)
}

/// Formats a `308 Permanent Redirect` header prefix targeting
/// `https://<host>[:<https_port>]<target>`.
#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
pub(crate) fn format_https_redirect_header<const N: usize>(
	out: &mut heapless::String<N>,
	host: &str,
	https_port: u16,
	target: &str,
) -> bool {
	out.clear();
	if host.is_empty() || !is_safe_host(host) {
		return false;
	}
	if !target.starts_with('/') || target.len() > MAX_REDIRECT_TARGET_LEN || !is_safe_target(target)
	{
		return false;
	}
	if https_port == 443 {
		write!(
			out,
			"HTTP/1.1 308 Permanent Redirect\r\nLocation: https://{host}{target}\r\nConnection: close\r\nContent-Length: "
		)
		.is_ok()
	} else {
		write!(
			out,
			"HTTP/1.1 308 Permanent Redirect\r\nLocation: https://{host}:{https_port}{target}\r\nConnection: close\r\nContent-Length: "
		)
		.is_ok()
	}
}

#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
fn is_safe_host(host: &str) -> bool {
	host.bytes()
		.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':' | b'[' | b']'))
}

#[cfg(all(feature = "net-http-server", any(feature = "net-https-server", test)))]
fn is_safe_target(target: &str) -> bool {
	target
		.bytes()
		.all(|b| (0x21..=0x7E).contains(&b) && b != b'\\')
}
