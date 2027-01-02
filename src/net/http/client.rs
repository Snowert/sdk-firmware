//! Bounded, allocation-free HTTP/1.1 streaming client over `embassy-net`.
//!
//! Hardware-agnostic: uses only `embassy-net`, `embassy-time`,
//! `embedded-io-async`, and `heapless`. By default, plaintext `http://` URLs and `https://` → `http://`
//! redirects are rejected.

#[cfg(feature = "net-http-client-tls")]
use super::tls::{CryptoProvider, TlsBuffers, open_tls_connection};
use super::url::{ParsedUrl, UrlError, UrlScheme, parse_url, resolve_redirect_url};
use core::fmt::Write as _;
use embassy_net::{Stack, dns::DnsQueryType, tcp::TcpSocket};
use embassy_time::{Duration, with_timeout};
use embedded_io_async::{Read as AsyncRead, Write as AsyncWrite};
use heapless::String;

/// Maximum URL length accepted across initial targets and redirect `Location`
/// headers.
pub const MAX_CLIENT_URL_LEN: usize = 256;

/// Maximum `Location` header value length captured for redirects.
pub const MAX_REDIRECT_LOCATION_LEN: usize = 256;

/// Failures returned by the bounded HTTP/HTTPS streaming client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpClientError {
	/// The target or redirect URL was malformed or unsupported.
	Url(UrlError),
	/// A plaintext `http://` URL was requested without `allow_insecure_http`.
	InsecureSchemeNotAllowed,
	/// DNS resolution failed or returned no addresses.
	DnsFailed,
	/// TCP connection failed.
	ConnectFailed,
	/// TLS handshake failed.
	#[cfg(feature = "net-http-client-tls")]
	TlsFailed,
	/// Connecting, reading, or writing exceeded the configured timeout.
	Timeout,
	/// Writing the HTTP request failed.
	WriteFailed,
	/// Reading the HTTP response failed or ended prematurely.
	ReadFailed,
	/// The status line or headers were malformed.
	InvalidResponse,
	/// The server returned a non-200, non-redirect status code.
	StatusNotOk(u16),
	/// More redirects occurred than `HttpClientConfig::max_redirects`.
	TooManyRedirects,
	/// A redirect attempted to downgrade from `https://` to `http://`.
	RedirectDowngradeNotAllowed,
	/// A 3xx redirect response lacked a `Location` header.
	MissingRedirectLocation,
	/// Response headers did not fit inside the caller's scratch buffer.
	ResponseHeadersTooLarge,
	/// A `Transfer-Encoding: chunked` body was malformed.
	InvalidChunkedEncoding,
	/// The caller's `on_chunk` callback returned an error.
	BodyHandlerFailed,
}

impl From<UrlError> for HttpClientError {
	fn from(err: UrlError) -> Self {
		Self::Url(err)
	}
}

/// Timeouts, redirect limit, and transport security policy for the HTTP client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpClientConfig {
	/// Maximum time allowed for DNS + TCP connect (+ TLS handshake).
	pub connect_timeout: Duration,
	/// Maximum idle time allowed per request write or response read operation.
	pub io_timeout: Duration,
	/// Maximum number of `301`/`302`/`303`/`307`/`308` redirects to follow.
	pub max_redirects: u8,
	/// Allows plaintext `http://` URLs. Defaults to `false` (HTTPS-only).
	pub allow_insecure_http: bool,
	/// Advertises RSA signature schemes during TLS ClientHello.
	pub enable_rsa_signatures: bool,
}

impl Default for HttpClientConfig {
	fn default() -> Self {
		Self {
			connect_timeout: Duration::from_secs(10),
			io_timeout: Duration::from_secs(15),
			max_redirects: 4,
			allow_insecure_http: false,
			enable_rsa_signatures: true,
		}
	}
}

/// Parsed response metadata forwarded before streaming body chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpResponseMeta {
	/// HTTP status code (e.g. `200`).
	pub status: u16,
	/// Declared `Content-Length`, if present.
	pub content_length: Option<u64>,
	/// Whether `Transfer-Encoding: chunked` is active.
	pub chunked: bool,
}

/// Parsed HTTP response head including any redirect `Location`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseHead {
	/// Response status and body framing metadata.
	pub meta: HttpResponseMeta,
	/// Optional `Location` header for redirect handling.
	pub location: Option<String<MAX_REDIRECT_LOCATION_LEN>>,
}

/// Target URL, policy, and optional headers for an HTTP/HTTPS `GET` request.
#[derive(Debug, Clone, Copy)]
pub struct HttpGetRequest<'a> {
	/// Initial HTTP/HTTPS URL (validated before DNS or socket creation).
	pub url: &'a str,
	/// Timeouts, redirect limit, and scheme/TLS policy.
	pub config: &'a HttpClientConfig,
	/// Additional request headers (e.g. `Authorization`; dropped cross-origin).
	pub extra_headers: &'a [(&'a str, &'a str)],
}

/// Caller-owned TCP socket and response-header scratch buffers for the client.
pub struct HttpClientBuffers<'a> {
	/// TCP socket receive ring buffer.
	pub tcp_rx: &'a mut [u8],
	/// TCP socket transmit ring buffer.
	pub tcp_tx: &'a mut [u8],
	/// Scratch buffer used to parse response headers and stream body bytes.
	pub io_buf: &'a mut [u8],
}

fn is_redirect_status(status: u16) -> bool {
	matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
	buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn header_name_eq(name: &str, expected_lower: &str) -> bool {
	name.eq_ignore_ascii_case(expected_lower)
}

fn is_chunked_encoding(value: &str) -> bool {
	value
		.split(',')
		.any(|part| part.trim().eq_ignore_ascii_case("chunked"))
}

fn contains_crlf(s: &str) -> bool {
	s.bytes().any(|b| b == b'\r' || b == b'\n')
}

fn is_sensitive_auth_header(name: &str) -> bool {
	name.eq_ignore_ascii_case("authorization")
		|| name.eq_ignore_ascii_case("proxy-authorization")
		|| name.eq_ignore_ascii_case("cookie")
}

fn is_same_origin(a: &ParsedUrl<'_>, b: &ParsedUrl<'_>) -> bool {
	a.scheme == b.scheme && a.port == b.port && a.host.eq_ignore_ascii_case(b.host)
}

async fn write_all_timeout<W: AsyncWrite>(
	writer: &mut W,
	mut data: &[u8],
	io_timeout: Duration,
) -> Result<(), HttpClientError> {
	while !data.is_empty() {
		let written = with_timeout(io_timeout, writer.write(data))
			.await
			.map_err(|_| HttpClientError::Timeout)?
			.map_err(|_| HttpClientError::WriteFailed)?;
		if written == 0 {
			return Err(HttpClientError::WriteFailed);
		}
		data = &data[written..];
	}
	Ok(())
}

/// Writes an HTTP/1.1 `GET` request, optionally omitting sensitive auth headers
/// (`Authorization`, `Proxy-Authorization`, `Cookie`) on cross-origin
/// redirects.
pub(crate) async fn write_get_request_with_policy<W: AsyncWrite>(
	writer: &mut W,
	url: &ParsedUrl<'_>,
	extra_headers: &[(&str, &str)],
	io_timeout: Duration,
	strip_auth: bool,
) -> Result<(), HttpClientError> {
	let mut line = String::<384>::new();
	write!(line, "GET {} HTTP/1.1\r\n", url.path_and_query)
		.map_err(|_| HttpClientError::Url(UrlError::TooLong))?;
	write_all_timeout(writer, line.as_bytes(), io_timeout).await?;

	line.clear();
	if url.port == url.scheme.default_port() {
		write!(line, "Host: {}\r\n", url.host)
			.map_err(|_| HttpClientError::Url(UrlError::TooLong))?;
	} else {
		write!(line, "Host: {}:{}\r\n", url.host, url.port)
			.map_err(|_| HttpClientError::Url(UrlError::TooLong))?;
	}
	write_all_timeout(writer, line.as_bytes(), io_timeout).await?;

	for &(name, value) in extra_headers {
		if contains_crlf(name) || contains_crlf(value) || name.is_empty() {
			return Err(HttpClientError::InvalidResponse);
		}
		if strip_auth && is_sensitive_auth_header(name) {
			continue;
		}
		write_all_timeout(writer, name.as_bytes(), io_timeout).await?;
		write_all_timeout(writer, b": ", io_timeout).await?;
		write_all_timeout(writer, value.as_bytes(), io_timeout).await?;
		write_all_timeout(writer, b"\r\n", io_timeout).await?;
	}

	write_all_timeout(writer, b"Connection: close\r\n\r\n", io_timeout).await?;
	with_timeout(io_timeout, writer.flush())
		.await
		.map_err(|_| HttpClientError::Timeout)?
		.map_err(|_| HttpClientError::WriteFailed)?;
	Ok(())
}

/// Writes an HTTP/1.1 `GET` request with `Host`, `Connection: close`, and
/// optional headers.
///
/// Header values are never logged. Rejects any header name or value containing
/// CR/LF.
pub async fn write_get_request<W: AsyncWrite>(
	writer: &mut W,
	url: &ParsedUrl<'_>,
	extra_headers: &[(&str, &str)],
	io_timeout: Duration,
) -> Result<(), HttpClientError> {
	write_get_request_with_policy(writer, url, extra_headers, io_timeout, false).await
}

/// Parses an HTTP/1.x status line and headers from a complete header slice.
pub fn parse_response_head(header_bytes: &[u8]) -> Result<ResponseHead, HttpClientError> {
	let text = core::str::from_utf8(header_bytes).map_err(|_| HttpClientError::InvalidResponse)?;
	let mut lines = text.split("\r\n");
	let status_line = lines.next().ok_or(HttpClientError::InvalidResponse)?;
	let mut parts = status_line.split_whitespace();
	let version = parts.next().ok_or(HttpClientError::InvalidResponse)?;
	if version != "HTTP/1.1" && version != "HTTP/1.0" {
		return Err(HttpClientError::InvalidResponse);
	}
	let status_str = parts.next().ok_or(HttpClientError::InvalidResponse)?;
	let status = status_str
		.parse::<u16>()
		.map_err(|_| HttpClientError::InvalidResponse)?;

	let mut content_length: Option<u64> = None;
	let mut chunked = false;
	let mut location: Option<String<MAX_REDIRECT_LOCATION_LEN>> = None;

	for line in lines {
		if line.is_empty() {
			continue;
		}
		let Some((name, raw_value)) = line.split_once(':') else {
			return Err(HttpClientError::InvalidResponse);
		};
		let name = name.trim();
		let value = raw_value.trim();

		if header_name_eq(name, "content-length") {
			let parsed = value
				.parse::<u64>()
				.map_err(|_| HttpClientError::InvalidResponse)?;
			if content_length.is_some_and(|prev| prev != parsed) {
				return Err(HttpClientError::InvalidResponse);
			}
			content_length = Some(parsed);
		} else if header_name_eq(name, "transfer-encoding") {
			if is_chunked_encoding(value) {
				chunked = true;
			}
		} else if header_name_eq(name, "location") && location.is_none() {
			let mut loc = String::<MAX_REDIRECT_LOCATION_LEN>::new();
			loc.push_str(value)
				.map_err(|_| HttpClientError::Url(UrlError::TooLong))?;
			location = Some(loc);
		}
	}

	Ok(ResponseHead {
		meta: HttpResponseMeta {
			status,
			content_length,
			chunked,
		},
		location,
	})
}

/// Reads response headers into `header_buf` and returns the parsed head plus
/// the byte range within `header_buf` containing any body bytes already read
/// with the headers.
pub async fn read_response_headers<R: AsyncRead>(
	reader: &mut R,
	header_buf: &mut [u8],
	io_timeout: Duration,
) -> Result<(ResponseHead, usize, usize), HttpClientError> {
	let mut filled = 0usize;
	loop {
		if let Some(end_idx) = find_header_end(&header_buf[..filled]) {
			let head = parse_response_head(&header_buf[..end_idx])?;
			let body_start = end_idx + 4;
			return Ok((head, body_start, filled));
		}
		if filled == header_buf.len() {
			return Err(HttpClientError::ResponseHeadersTooLarge);
		}
		let n = with_timeout(io_timeout, reader.read(&mut header_buf[filled..]))
			.await
			.map_err(|_| HttpClientError::Timeout)?
			.map_err(|_| HttpClientError::ReadFailed)?;
		if n == 0 {
			return Err(HttpClientError::InvalidResponse);
		}
		filled += n;
	}
}

enum BodyReader<'a, 'p, R> {
	Buffered {
		buf: &'a mut [u8],
		pos: usize,
		len: usize,
		inner: &'a mut R,
		io_timeout: Duration,
	},
	Prefixed {
		prefix: &'p [u8],
		prefix_pos: usize,
		buf: &'a mut [u8],
		pos: usize,
		len: usize,
		inner: &'a mut R,
		io_timeout: Duration,
	},
}

impl<R: AsyncRead> BodyReader<'_, '_, R> {
	async fn fill(&mut self) -> Result<usize, HttpClientError> {
		match self {
			Self::Buffered {
				buf,
				pos,
				len,
				inner,
				io_timeout,
			} => {
				if *pos < *len {
					return Ok(*len - *pos);
				}
				*pos = 0;
				*len = with_timeout(*io_timeout, inner.read(buf))
					.await
					.map_err(|_| HttpClientError::Timeout)?
					.map_err(|_| HttpClientError::ReadFailed)?;
				Ok(*len)
			}
			Self::Prefixed {
				prefix,
				prefix_pos,
				buf,
				pos,
				len,
				inner,
				io_timeout,
			} => {
				if *prefix_pos < prefix.len() {
					return Ok(prefix.len() - *prefix_pos);
				}
				if *pos < *len {
					return Ok(*len - *pos);
				}
				*pos = 0;
				*len = with_timeout(*io_timeout, inner.read(buf))
					.await
					.map_err(|_| HttpClientError::Timeout)?
					.map_err(|_| HttpClientError::ReadFailed)?;
				Ok(*len)
			}
		}
	}

	fn available(&self) -> &[u8] {
		match self {
			Self::Buffered { buf, pos, len, .. } => &buf[*pos..*len],
			Self::Prefixed {
				prefix,
				prefix_pos,
				buf,
				pos,
				len,
				..
			} => {
				if *prefix_pos < prefix.len() {
					&prefix[*prefix_pos..]
				} else {
					&buf[*pos..*len]
				}
			}
		}
	}

	fn consume(&mut self, count: usize) {
		match self {
			Self::Buffered { pos, .. } => {
				*pos += count;
			}
			Self::Prefixed {
				prefix,
				prefix_pos,
				pos,
				..
			} => {
				if *prefix_pos < prefix.len() {
					*prefix_pos += count;
				} else {
					*pos += count;
				}
			}
		}
	}

	async fn read_byte(&mut self) -> Result<Option<u8>, HttpClientError> {
		if self.fill().await? == 0 {
			return Ok(None);
		}
		let b = self.available()[0];
		self.consume(1);
		Ok(Some(b))
	}

	async fn expect_crlf(&mut self) -> Result<(), HttpClientError> {
		let cr = self
			.read_byte()
			.await?
			.ok_or(HttpClientError::InvalidChunkedEncoding)?;
		let lf = self
			.read_byte()
			.await?
			.ok_or(HttpClientError::InvalidChunkedEncoding)?;
		if cr != b'\r' || lf != b'\n' {
			return Err(HttpClientError::InvalidChunkedEncoding);
		}
		Ok(())
	}

	async fn read_chunk_size(&mut self) -> Result<usize, HttpClientError> {
		let mut size: usize = 0;
		let mut saw_digit = false;
		let mut in_ext = false;
		let mut count = 0usize;

		loop {
			if count >= 128 {
				return Err(HttpClientError::InvalidChunkedEncoding);
			}
			let b = self
				.read_byte()
				.await?
				.ok_or(HttpClientError::InvalidChunkedEncoding)?;
			count += 1;

			if b == b'\r' {
				let lf = self
					.read_byte()
					.await?
					.ok_or(HttpClientError::InvalidChunkedEncoding)?;
				if lf != b'\n' || !saw_digit {
					return Err(HttpClientError::InvalidChunkedEncoding);
				}
				return Ok(size);
			}

			if b == b';' {
				in_ext = true;
				continue;
			}
			if in_ext {
				continue;
			}

			let digit = match b {
				b'0'..=b'9' => (b - b'0') as usize,
				b'a'..=b'f' => (b - b'a' + 10) as usize,
				b'A'..=b'F' => (b - b'A' + 10) as usize,
				b' ' | b'\t' if saw_digit => {
					in_ext = true;
					continue;
				}
				_ => return Err(HttpClientError::InvalidChunkedEncoding),
			};
			saw_digit = true;
			size = size
				.checked_mul(16)
				.and_then(|s| s.checked_add(digit))
				.ok_or(HttpClientError::InvalidChunkedEncoding)?;
		}
	}

	async fn consume_trailers(&mut self) -> Result<(), HttpClientError> {
		let mut line_len = 0usize;
		let mut total_trailer = 0usize;
		loop {
			if total_trailer >= 1024 {
				return Err(HttpClientError::InvalidChunkedEncoding);
			}
			let b = self
				.read_byte()
				.await?
				.ok_or(HttpClientError::InvalidChunkedEncoding)?;
			total_trailer += 1;
			if b == b'\n' {
				if line_len == 0 {
					return Ok(());
				}
				line_len = 0;
			} else if b != b'\r' {
				line_len += 1;
			}
		}
	}
}

async fn drive_body_stream<R, F, E>(
	src: &mut BodyReader<'_, '_, R>,
	content_length: Option<u64>,
	chunked: bool,
	mut on_chunk: F,
) -> Result<u64, HttpClientError>
where
	R: AsyncRead,
	F: FnMut(&[u8]) -> Result<(), E>,
{
	let mut total: u64 = 0;

	if chunked {
		loop {
			let mut remaining = src.read_chunk_size().await?;
			if remaining == 0 {
				src.consume_trailers().await?;
				return Ok(total);
			}

			while remaining > 0 {
				if src.fill().await? == 0 {
					return Err(HttpClientError::ReadFailed);
				}
				let avail = src.available();
				let take = remaining.min(avail.len());
				on_chunk(&avail[..take]).map_err(|_| HttpClientError::BodyHandlerFailed)?;
				src.consume(take);
				remaining -= take;
				total = total.saturating_add(take as u64);
			}
			src.expect_crlf().await?;
		}
	}

	if let Some(expected) = content_length {
		while total < expected {
			if src.fill().await? == 0 {
				return Err(HttpClientError::ReadFailed);
			}
			let avail = src.available();
			let rem = expected - total;
			let take = rem.min(avail.len() as u64) as usize;
			on_chunk(&avail[..take]).map_err(|_| HttpClientError::BodyHandlerFailed)?;
			src.consume(take);
			total += take as u64;
		}
		return Ok(total);
	}

	loop {
		if src.fill().await? == 0 {
			return Ok(total);
		}
		let avail = src.available();
		let take = avail.len();
		on_chunk(avail).map_err(|_| HttpClientError::BodyHandlerFailed)?;
		src.consume(take);
		total = total.saturating_add(take as u64);
	}
}

/// Streams an HTTP response body reusing `io_buf`, where `io_buf[prefilled]`
/// already contains body bytes read alongside the response headers.
pub(crate) async fn stream_response_body_buffered<R, F, E>(
	reader: &mut R,
	io_buf: &mut [u8],
	prefilled: core::ops::Range<usize>,
	meta: HttpResponseMeta,
	io_timeout: Duration,
	on_chunk: F,
) -> Result<u64, HttpClientError>
where
	R: AsyncRead,
	F: FnMut(&[u8]) -> Result<(), E>,
{
	if io_buf.is_empty() {
		return Err(HttpClientError::ReadFailed);
	}
	let prefilled_len = prefilled.end.saturating_sub(prefilled.start);
	if prefilled_len > 0 && prefilled.start > 0 {
		io_buf.copy_within(prefilled.start..prefilled.end, 0);
	}
	let mut src = BodyReader::Buffered {
		buf: io_buf,
		pos: 0,
		len: prefilled_len,
		inner: reader,
		io_timeout,
	};
	drive_body_stream(&mut src, meta.content_length, meta.chunked, on_chunk).await
}

/// Streams an HTTP response body into `on_chunk`, handling `Content-Length`,
/// `Transfer-Encoding: chunked`, and connection-close EOF framing.
pub async fn stream_response_body<R, F, E>(
	reader: &mut R,
	leftover: &[u8],
	chunk_buf: &mut [u8],
	content_length: Option<u64>,
	chunked: bool,
	io_timeout: Duration,
	on_chunk: F,
) -> Result<u64, HttpClientError>
where
	R: AsyncRead,
	F: FnMut(&[u8]) -> Result<(), E>,
{
	if chunk_buf.is_empty() {
		return Err(HttpClientError::ReadFailed);
	}
	let mut src = BodyReader::Prefixed {
		prefix: leftover,
		prefix_pos: 0,
		buf: chunk_buf,
		pos: 0,
		len: 0,
		inner: reader,
		io_timeout,
	};
	drive_body_stream(&mut src, content_length, chunked, on_chunk).await
}

async fn connect_tcp<'a>(
	stack: Stack<'a>,
	url: &ParsedUrl<'_>,
	tcp_rx: &'a mut [u8],
	tcp_tx: &'a mut [u8],
	connect_timeout: Duration,
) -> Result<TcpSocket<'a>, HttpClientError> {
	let addrs = with_timeout(connect_timeout, stack.dns_query(url.host, DnsQueryType::A))
		.await
		.map_err(|_| HttpClientError::Timeout)?
		.map_err(|_| HttpClientError::DnsFailed)?;
	let addr = *addrs.first().ok_or(HttpClientError::DnsFailed)?;

	let mut socket = TcpSocket::new(stack, tcp_rx, tcp_tx);
	socket.set_timeout(Some(connect_timeout));
	with_timeout(connect_timeout, socket.connect((addr, url.port)))
		.await
		.map_err(|_| HttpClientError::Timeout)?
		.map_err(|_| HttpClientError::ConnectFailed)?;
	Ok(socket)
}

struct ExchangeContext<'a> {
	url: &'a ParsedUrl<'a>,
	config: &'a HttpClientConfig,
	extra_headers: &'a [(&'a str, &'a str)],
	strip_auth: bool,
}

async fn exchange_over_stream<S, F, E>(
	stream: &mut S,
	ctx: &ExchangeContext<'_>,
	io_buf: &mut [u8],
	on_meta: &mut impl FnMut(HttpResponseMeta),
	on_chunk: &mut F,
) -> Result<Option<String<MAX_REDIRECT_LOCATION_LEN>>, HttpClientError>
where
	S: AsyncRead + AsyncWrite,
	F: FnMut(&[u8]) -> Result<(), E>,
{
	write_get_request_with_policy(
		stream,
		ctx.url,
		ctx.extra_headers,
		ctx.config.io_timeout,
		ctx.strip_auth,
	)
	.await?;
	let (head, body_start, filled) =
		read_response_headers(stream, io_buf, ctx.config.io_timeout).await?;

	if is_redirect_status(head.meta.status) {
		let loc = head
			.location
			.ok_or(HttpClientError::MissingRedirectLocation)?;
		return Ok(Some(loc));
	}

	if head.meta.status != 200 {
		return Err(HttpClientError::StatusNotOk(head.meta.status));
	}

	on_meta(head.meta);

	stream_response_body_buffered(
		stream,
		io_buf,
		body_start..filled,
		head.meta,
		ctx.config.io_timeout,
		|chunk| on_chunk(chunk),
	)
	.await?;
	Ok(None)
}

/// Performs a bounded plaintext HTTP/1.1 `GET` request and streams the response
/// body.
///
/// Requires `request.config.allow_insecure_http == true`; otherwise returns
/// [`HttpClientError::InsecureSchemeNotAllowed`].
pub async fn http_get_stream<F, E>(
	stack: Stack<'_>,
	request: &HttpGetRequest<'_>,
	buffers: &mut HttpClientBuffers<'_>,
	mut on_meta: impl FnMut(HttpResponseMeta),
	mut on_chunk: F,
) -> Result<(), HttpClientError>
where
	F: FnMut(&[u8]) -> Result<(), E>,
{
	if !request.config.allow_insecure_http {
		return Err(HttpClientError::InsecureSchemeNotAllowed);
	}

	let initial_parsed = parse_url(request.url)?;
	let mut current_url = String::<MAX_CLIENT_URL_LEN>::new();
	current_url
		.push_str(request.url)
		.map_err(|_| HttpClientError::Url(UrlError::TooLong))?;

	let mut redirects = 0u8;
	loop {
		let parsed = parse_url(current_url.as_str())?;
		if parsed.scheme != UrlScheme::Http {
			return Err(HttpClientError::Url(UrlError::UnsupportedScheme));
		}
		let ctx = ExchangeContext {
			url: &parsed,
			config: request.config,
			extra_headers: request.extra_headers,
			strip_auth: !is_same_origin(&initial_parsed, &parsed),
		};

		let redirect = {
			let mut socket = connect_tcp(
				stack,
				&parsed,
				&mut *buffers.tcp_rx,
				&mut *buffers.tcp_tx,
				request.config.connect_timeout,
			)
			.await?;
			let res = exchange_over_stream(
				&mut socket,
				&ctx,
				buffers.io_buf,
				&mut on_meta,
				&mut on_chunk,
			)
			.await;
			socket.close();
			res?
		};

		let Some(location) = redirect else {
			return Ok(());
		};
		if redirects >= request.config.max_redirects {
			return Err(HttpClientError::TooManyRedirects);
		}
		let next_url = resolve_redirect_url::<MAX_CLIENT_URL_LEN>(&parsed, location.as_str())?;
		current_url = next_url;
		redirects += 1;
	}
}

/// Performs a bounded HTTPS (TLS 1.3) `GET` request with redirect handling and
/// streaming body.
///
/// Plaintext `http://` URLs are rejected unless `request.config.allow_insecure_http` is `true`.
/// Redirects that attempt to downgrade from `https://` to `http://` are always rejected
/// with [`HttpClientError::RedirectDowngradeNotAllowed`].
#[cfg(feature = "net-http-client-tls")]
pub async fn https_get_stream<P, F, E>(
	stack: Stack<'_>,
	request: &HttpGetRequest<'_>,
	buffers: &mut HttpClientBuffers<'_>,
	tls_bufs: &mut TlsBuffers<'_>,
	provider: &mut P,
	mut on_meta: impl FnMut(HttpResponseMeta),
	mut on_chunk: F,
) -> Result<(), HttpClientError>
where
	P: CryptoProvider,
	P::CipherSuite: 'static,
	F: FnMut(&[u8]) -> Result<(), E>,
{
	let initial_parsed = parse_url(request.url)?;
	let mut current_url = String::<MAX_CLIENT_URL_LEN>::new();
	current_url
		.push_str(request.url)
		.map_err(|_| HttpClientError::Url(UrlError::TooLong))?;

	let mut redirects = 0u8;
	let mut was_https = false;
	loop {
		let parsed = parse_url(current_url.as_str())?;
		match parsed.scheme {
			UrlScheme::Https => {
				was_https = true;
			}
			UrlScheme::Http => {
				if was_https {
					return Err(HttpClientError::RedirectDowngradeNotAllowed);
				}
				if !request.config.allow_insecure_http {
					return Err(HttpClientError::InsecureSchemeNotAllowed);
				}
			}
		}
		let ctx = ExchangeContext {
			url: &parsed,
			config: request.config,
			extra_headers: request.extra_headers,
			strip_auth: !is_same_origin(&initial_parsed, &parsed),
		};

		let redirect = match parsed.scheme {
			UrlScheme::Https => {
				let socket = connect_tcp(
					stack,
					&parsed,
					&mut *buffers.tcp_rx,
					&mut *buffers.tcp_tx,
					request.config.connect_timeout,
				)
				.await?;
				let bufs = TlsBuffers {
					read_record: &mut *tls_bufs.read_record,
					write_record: &mut *tls_bufs.write_record,
				};
				let mut tls = with_timeout(
					request.config.connect_timeout,
					open_tls_connection(
						socket,
						parsed.host,
						bufs,
						provider,
						request.config.enable_rsa_signatures,
					),
				)
				.await
				.map_err(|_| HttpClientError::Timeout)?
				.map_err(|_| HttpClientError::TlsFailed)?;

				let res = exchange_over_stream(
					&mut tls,
					&ctx,
					buffers.io_buf,
					&mut on_meta,
					&mut on_chunk,
				)
				.await;
				let _ = tls.close().await;
				res?
			}
			UrlScheme::Http => {
				let mut socket = connect_tcp(
					stack,
					&parsed,
					&mut *buffers.tcp_rx,
					&mut *buffers.tcp_tx,
					request.config.connect_timeout,
				)
				.await?;
				let res = exchange_over_stream(
					&mut socket,
					&ctx,
					buffers.io_buf,
					&mut on_meta,
					&mut on_chunk,
				)
				.await;
				socket.close();
				res?
			}
		};

		let Some(location) = redirect else {
			return Ok(());
		};
		if redirects >= request.config.max_redirects {
			return Err(HttpClientError::TooManyRedirects);
		}
		let next_url = resolve_redirect_url::<MAX_CLIENT_URL_LEN>(&parsed, location.as_str())?;
		let next_parsed = parse_url(next_url.as_str())?;
		if was_https && next_parsed.scheme == UrlScheme::Http {
			return Err(HttpClientError::RedirectDowngradeNotAllowed);
		}
		current_url = next_url;
		redirects += 1;
	}
}
