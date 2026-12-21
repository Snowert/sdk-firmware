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
pub const HEADER_OK_HTML_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with a `text/css` content type.
pub const HEADER_OK_CSS: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/css; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `text/css`.
pub const HEADER_OK_CSS_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/css; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with a `text/javascript` content type.
pub const HEADER_OK_JS: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `text/javascript`.
pub const HEADER_OK_JS_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with an `application/json` content type.
pub const HEADER_OK_JSON: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `application/json`.
pub const HEADER_OK_JSON_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with an `image/svg+xml` content type.
pub const HEADER_OK_SVG: &[u8] =
	b"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `image/svg+xml`.
pub const HEADER_OK_SVG_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `text/plain`.
pub const HEADER_OK_TEXT_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with an `application/octet-stream` content type.
pub const HEADER_OK_OCTET_STREAM: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\nContent-Length: ";
/// `200 OK` with gzip-encoded `application/octet-stream`.
pub const HEADER_OK_OCTET_STREAM_GZIP: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Encoding: gzip\r\nVary: Accept-Encoding\r\nConnection: close\r\nContent-Length: ";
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
