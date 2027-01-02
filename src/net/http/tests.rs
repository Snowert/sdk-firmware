use super::{
	HEADER_BAD_REQUEST, HEADER_NOT_FOUND, HEADER_OK_HTML, HEADER_OK_METRICS, HEADER_OK_TEXT,
	HEADER_PAYLOAD_TOO_LARGE, HEADER_REQUEST_TIMEOUT,
};

#[test]
fn http_headers_have_expected_status_and_content_types() {
	assert!(HEADER_OK_HTML.starts_with(b"HTTP/1.1 200 OK"));
	assert!(
		HEADER_OK_TEXT
			.windows(12)
			.any(|window| window == b"text/plain; ")
	);
	assert!(
		HEADER_OK_METRICS
			.windows(11)
			.any(|window| window == b"version=0.0")
	);
	assert!(HEADER_NOT_FOUND.starts_with(b"HTTP/1.1 404"));
	assert!(HEADER_BAD_REQUEST.starts_with(b"HTTP/1.1 400"));
	assert!(HEADER_REQUEST_TIMEOUT.starts_with(b"HTTP/1.1 408"));
	assert!(HEADER_PAYLOAD_TOO_LARGE.starts_with(b"HTTP/1.1 413"));
}

#[test]
fn http_helpers_match_routes_and_decode_form_values() {
	let request = b"POST /color?from=web HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 15\r\n\r\nvalue=%23BB1F11";
	assert!(super::matches_request(
		core::str::from_utf8(request).unwrap(),
		"POST",
		"/color"
	));
	assert!(!super::matches_request(
		"GET /color HTTP/1.1",
		"POST",
		"/color"
	));

	let mut value = heapless::String::<16>::new();
	assert!(super::form_value(request, "value", &mut value));
	assert_eq!(value.as_str(), "#BB1F11");
}

#[test]
fn parsed_request_separates_path_and_query_and_requires_exact_routes() {
	let request = b"GET /alarm/status?full=1 HTTP/1.1\r\nHost: clock\r\n\r\n";
	let parsed = super::parse_request(request).unwrap();
	assert_eq!(parsed.method, "GET");
	assert_eq!(parsed.path, "/alarm/status");
	assert_eq!(parsed.query, Some("full=1"));
	assert!(super::matches_request(
		core::str::from_utf8(request).unwrap(),
		"GET",
		"/alarm/status"
	));
	assert!(!super::matches_request(
		core::str::from_utf8(request).unwrap(),
		"GET",
		"/alarm"
	));
}

#[test]
fn parser_rejects_duplicate_lengths_and_transfer_encoding() {
	let duplicate = b"POST /config HTTP/1.1\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n";
	let chunked = b"POST /config HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
	assert_eq!(
		super::parse_request(duplicate),
		Err(super::ParseRequestError::Invalid)
	);
	assert_eq!(
		super::parse_request(chunked),
		Err(super::ParseRequestError::Invalid)
	);
}

#[test]
fn parser_rejects_incomplete_body_and_malformed_target() {
	let incomplete = b"POST /config HTTP/1.1\r\nContent-Length: 4\r\n\r\nx=1";
	let malformed = b"GET http://clock/ HTTP/1.1\r\n\r\n";
	assert_eq!(
		super::parse_request(incomplete),
		Err(super::ParseRequestError::Incomplete)
	);
	assert_eq!(
		super::parse_request(malformed),
		Err(super::ParseRequestError::Invalid)
	);
}

#[test]
fn form_parser_decodes_keys_and_rejects_duplicates_and_bad_escapes() {
	let encoded_key = b"POST / HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 8\r\n\r\nna%6De=x";
	let duplicate = b"POST / HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 7\r\n\r\nx=1&x=2";
	let malformed = b"POST / HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 5\r\n\r\nx=%Q0";
	let empty = b"POST / HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 2\r\n\r\nx=";
	let mut value = heapless::String::<8>::new();
	assert!(super::form_value(encoded_key, "name", &mut value));
	assert_eq!(value.as_str(), "x");
	let parsed = super::parse_request(encoded_key).unwrap();
	assert!(super::form_value_parsed(parsed, "name", &mut value));
	assert_eq!(value.as_str(), "x");
	assert!(!super::form_value(duplicate, "x", &mut value));
	assert!(!super::form_value(malformed, "x", &mut value));
	assert!(!super::form_value(empty, "x", &mut value));
	let mut too_small = heapless::String::<0>::new();
	assert!(!super::form_value(encoded_key, "name", &mut too_small));
}

#[test]
fn parsed_form_helper_decodes_utf8_and_clears_stale_output_on_failure() {
	let unicode = b"POST / HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 12\r\n\r\nvalue=%C3%A9";
	let parsed = super::parse_request(unicode).unwrap();
	let mut value = heapless::String::<8>::new();
	assert!(value.push_str("stale").is_ok());
	assert!(super::form_value_parsed(parsed, "value", &mut value));
	assert_eq!(value.as_str(), "é");

	let malformed = b"POST / HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 9\r\n\r\nvalue=%FF";
	let parsed = super::parse_request(malformed).unwrap();
	assert!(!super::form_value_parsed(parsed, "value", &mut value));
	assert!(value.is_empty());
}

#[cfg(feature = "net-http-client")]
mod client_tests {
	use crate::net::http::{
		client::{
			HttpClientError, parse_response_head, read_response_headers, stream_response_body,
			stream_response_body_buffered, write_get_request, write_get_request_with_policy,
		},
		url::{UrlError, UrlScheme, parse_url, resolve_redirect_url},
	};
	use core::{
		convert::Infallible,
		future::Future,
		pin::Pin,
		task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
	};
	use embassy_time::Duration;
	use embedded_io_async::{ErrorType, Read as AsyncRead, Write as AsyncWrite};

	struct MemStream {
		rx: std::vec::Vec<u8>,
		rx_pos: usize,
		tx: std::vec::Vec<u8>,
	}

	impl MemStream {
		fn new(rx: &[u8]) -> Self {
			Self {
				rx: rx.to_vec(),
				rx_pos: 0,
				tx: std::vec::Vec::new(),
			}
		}
	}

	impl ErrorType for MemStream {
		type Error = Infallible;
	}

	impl AsyncRead for MemStream {
		async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
			let avail = self.rx.len().saturating_sub(self.rx_pos);
			let n = avail.min(buf.len());
			buf[..n].copy_from_slice(&self.rx[self.rx_pos..self.rx_pos + n]);
			self.rx_pos += n;
			Ok(n)
		}
	}

	impl AsyncWrite for MemStream {
		async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
			self.tx.extend_from_slice(buf);
			Ok(buf.len())
		}

		async fn flush(&mut self) -> Result<(), Self::Error> {
			Ok(())
		}
	}

	fn block_on<F: Future>(fut: F) -> F::Output {
		fn noop(_: *const ()) {}
		fn clone_waker(p: *const ()) -> RawWaker {
			RawWaker::new(p, &VTABLE)
		}
		static VTABLE: RawWakerVTable = RawWakerVTable::new(clone_waker, noop, noop, noop);
		let raw = RawWaker::new(core::ptr::null(), &VTABLE);
		// SAFETY: no-op waker has no backing state and never dereferences the
		// null pointer.
		let waker = unsafe { Waker::from_raw(raw) };
		let mut cx = Context::from_waker(&waker);
		let mut pinned = core::pin::pin!(fut);
		loop {
			if let Poll::Ready(val) = Pin::as_mut(&mut pinned).poll(&mut cx) {
				return val;
			}
		}
	}

	#[test]
	fn parse_url_handles_valid_and_invalid_inputs() {
		let u = parse_url("https://updates.example.com/fw/v1.bin?token=abc").unwrap();
		assert_eq!(u.scheme, UrlScheme::Https);
		assert_eq!(u.host, "updates.example.com");
		assert_eq!(u.port, 443);
		assert_eq!(u.path_and_query, "/fw/v1.bin?token=abc");

		let u2 = parse_url("http://192.168.1.20:8080").unwrap();
		assert_eq!(u2.scheme, UrlScheme::Http);
		assert_eq!(u2.host, "192.168.1.20");
		assert_eq!(u2.port, 8080);
		assert_eq!(u2.path_and_query, "/");

		assert_eq!(
			parse_url("ftp://example.com/a"),
			Err(UrlError::UnsupportedScheme)
		);
		assert_eq!(parse_url("https://"), Err(UrlError::MissingHost));
		assert_eq!(parse_url("https:///path"), Err(UrlError::EmptyHost));
		assert_eq!(
			parse_url("https://example.com:0/a"),
			Err(UrlError::InvalidPort)
		);
		assert_eq!(
			parse_url("https://example.com/a\r\nEvil: 1"),
			Err(UrlError::InvalidCharacter)
		);
		assert_eq!(
			parse_url("https://example.com?bare=1"),
			Err(UrlError::InvalidCharacter)
		);
	}

	#[test]
	fn resolve_redirect_supports_relative_and_absolute_and_bounds() {
		let base = parse_url("https://updates.example.com:8443/v1/manifest.json").unwrap();
		let rel = resolve_redirect_url::<128>(&base, "/cdn/fw.bin").unwrap();
		assert_eq!(rel.as_str(), "https://updates.example.com:8443/cdn/fw.bin");

		let abs = resolve_redirect_url::<128>(&base, "https://cdn.example.net/fw.bin").unwrap();
		assert_eq!(abs.as_str(), "https://cdn.example.net/fw.bin");

		assert_eq!(
			resolve_redirect_url::<8>(&base, "/cdn/fw.bin"),
			Err(UrlError::TooLong)
		);
	}

	#[test]
	fn write_get_request_formats_headers_and_blocks_crlf() {
		let url = parse_url("https://updates.example.com/fw.bin").unwrap();
		let mut stream = MemStream::new(&[]);
		block_on(write_get_request(
			&mut stream,
			&url,
			&[("Authorization", "Bearer tok")],
			Duration::from_secs(5),
		))
		.unwrap();
		let req = core::str::from_utf8(&stream.tx).unwrap();
		assert!(req.starts_with("GET /fw.bin HTTP/1.1\r\n"));
		assert!(req.contains("Host: updates.example.com\r\n"));
		assert!(req.contains("Authorization: Bearer tok\r\n"));
		assert!(req.ends_with("Connection: close\r\n\r\n"));

		let mut bad_stream = MemStream::new(&[]);
		assert_eq!(
			block_on(write_get_request(
				&mut bad_stream,
				&url,
				&[("X-Test", "ok\r\nInjected: 1")],
				Duration::from_secs(5),
			)),
			Err(HttpClientError::InvalidResponse)
		);
	}

	#[test]
	fn parse_and_stream_content_length_body() {
		let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nLocation: /ignored\r\n\r\nhello world";
		let mut stream = MemStream::new(raw);
		let mut hdr_buf = [0u8; 128];
		let (head, start, filled) = block_on(read_response_headers(
			&mut stream,
			&mut hdr_buf,
			Duration::from_secs(5),
		))
		.unwrap();
		assert_eq!(head.meta.status, 200);
		assert_eq!(head.meta.content_length, Some(11));
		assert!(!head.meta.chunked);

		let mut out = std::vec::Vec::new();
		let mut chunk_buf = [0u8; 4];
		let total = block_on(stream_response_body(
			&mut stream,
			&hdr_buf[start..filled],
			&mut chunk_buf,
			head.meta.content_length,
			head.meta.chunked,
			Duration::from_secs(5),
			|c| {
				out.extend_from_slice(c);
				Ok::<(), ()>(())
			},
		))
		.unwrap();
		assert_eq!(total, 11);
		assert_eq!(out, b"hello world");
	}

	#[test]
	fn stream_chunked_body_decodes_multiple_chunks_and_extensions() {
		let raw = b"HTTP/1.1 200 OK\r\ntransfer-encoding: Chunked\r\n\r\n5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\nX-Trailer: 1\r\n\r\n";
		let mut stream = MemStream::new(raw);
		let mut hdr_buf = [0u8; 128];
		let (head, start, filled) = block_on(read_response_headers(
			&mut stream,
			&mut hdr_buf,
			Duration::from_secs(5),
		))
		.unwrap();
		assert!(head.meta.chunked);

		let mut out = std::vec::Vec::new();
		let mut chunk_buf = [0u8; 3];
		let total = block_on(stream_response_body(
			&mut stream,
			&hdr_buf[start..filled],
			&mut chunk_buf,
			head.meta.content_length,
			head.meta.chunked,
			Duration::from_secs(5),
			|c| {
				out.extend_from_slice(c);
				Ok::<(), ()>(())
			},
		))
		.unwrap();
		assert_eq!(total, 11);
		assert_eq!(out, b"hello world");
	}

	#[test]
	fn response_head_rejects_conflicting_content_length_and_oversized_headers() {
		assert_eq!(
			parse_response_head(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nContent-Length: 12"),
			Err(HttpClientError::InvalidResponse)
		);

		let raw = b"HTTP/1.1 200 OK\r\nX-Very-Long: 12345678901234567890\r\n\r\n";
		let mut stream = MemStream::new(raw);
		let mut tiny = [0u8; 16];
		assert_eq!(
			block_on(read_response_headers(
				&mut stream,
				&mut tiny,
				Duration::from_secs(5)
			)),
			Err(HttpClientError::ResponseHeadersTooLarge)
		);
	}

	#[test]
	fn buffered_stream_decodes_large_prefilled_chunked_body_in_single_packet() {
		let chunk1 = std::vec![b'A'; 400];
		let chunk2 = std::vec![b'B'; 350];
		let mut raw = std::vec::Vec::new();
		raw.extend_from_slice(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
		raw.extend_from_slice(b"190\r\n");
		raw.extend_from_slice(&chunk1);
		raw.extend_from_slice(b"\r\n15e\r\n");
		raw.extend_from_slice(&chunk2);
		raw.extend_from_slice(b"\r\n0\r\n\r\n");

		let mut stream = MemStream::new(&raw);
		let mut io_buf = [0u8; 2048];
		let (head, body_start, filled) = block_on(read_response_headers(
			&mut stream,
			&mut io_buf,
			Duration::from_secs(5),
		))
		.unwrap();
		assert!(head.meta.chunked);
		assert!(filled - body_start > 600);

		let mut out = std::vec::Vec::new();
		let total = block_on(stream_response_body_buffered(
			&mut stream,
			&mut io_buf,
			body_start..filled,
			head.meta,
			Duration::from_secs(5),
			|c| {
				out.extend_from_slice(c);
				Ok::<(), ()>(())
			},
		))
		.unwrap();

		let mut expected = chunk1;
		expected.extend_from_slice(&chunk2);
		assert_eq!(total, expected.len() as u64);
		assert_eq!(out, expected);
	}

	#[test]
	fn buffered_stream_enforces_content_length_with_large_prefilled_body_and_trailing_bytes() {
		let body = std::vec![b'Z'; 700];
		let mut raw = std::vec::Vec::new();
		raw.extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Length: 700\r\n\r\n");
		raw.extend_from_slice(&body);
		raw.extend_from_slice(b"TRAILING_GARBAGE_MUST_NOT_BE_EMITTED");

		let mut stream = MemStream::new(&raw);
		let mut io_buf = [0u8; 2048];
		let (head, body_start, filled) = block_on(read_response_headers(
			&mut stream,
			&mut io_buf,
			Duration::from_secs(5),
		))
		.unwrap();
		assert_eq!(head.meta.content_length, Some(700));
		assert!(filled - body_start > 600);

		let mut out = std::vec::Vec::new();
		let total = block_on(stream_response_body_buffered(
			&mut stream,
			&mut io_buf,
			body_start..filled,
			head.meta,
			Duration::from_secs(5),
			|c| {
				out.extend_from_slice(c);
				Ok::<(), ()>(())
			},
		))
		.unwrap();
		assert_eq!(total, 700);
		assert_eq!(out, body);
	}

	#[test]
	fn write_get_request_strips_sensitive_headers_when_cross_origin() {
		let url = parse_url("https://cdn.example.net/fw.bin").unwrap();
		let mut stream = MemStream::new(&[]);
		block_on(write_get_request_with_policy(
			&mut stream,
			&url,
			&[
				("Authorization", "Bearer secret"),
				("Proxy-Authorization", "Basic secret"),
				("Cookie", "session=secret"),
				("User-Agent", "sdk-firmware/0.1"),
				("Accept", "application/octet-stream"),
			],
			Duration::from_secs(5),
			true,
		))
		.unwrap();
		let req = core::str::from_utf8(&stream.tx).unwrap();
		assert!(!req.contains("Authorization"));
		assert!(!req.contains("Proxy-Authorization"));
		assert!(!req.contains("Cookie"));
		assert!(!req.contains("secret"));
		assert!(req.contains("User-Agent: sdk-firmware/0.1\r\n"));
		assert!(req.contains("Accept: application/octet-stream\r\n"));
	}
}

#[cfg(feature = "net-http-server")]
mod redirect_tests {
	use crate::net::http::{
		HEADER_OK_JSON, ParseRequestError, extract_redirect_host, format_https_redirect_header,
		format_response_header, parse_redirect_head, parse_request, request_wants_keep_alive,
	};
	use heapless::String;

	#[test]
	fn redirect_head_parses_browser_headers_and_ignores_large_post_body() {
		let browser_req = concat!(
			"GET /settings?tab=wifi HTTP/1.1\r\n",
			"Host: 192.168.1.152\r\n",
			"Connection: keep-alive\r\n",
			"sec-ch-ua: \"Chromium\";v=\"130\", \"Google Chrome\";v=\"130\", \"Not?A_Brand\";v=\"99\"\r\n",
			"sec-ch-ua-mobile: ?0\r\n",
			"sec-ch-ua-platform: \"Windows\"\r\n",
			"Upgrade-Insecure-Requests: 1\r\n",
			"User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36\r\n",
			"Accept: text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8\r\n",
			"Accept-Encoding: gzip, deflate, br, zstd\r\n",
			"Accept-Language: fr-FR,fr;q=0.9,en-US;q=0.8,en;q=0.7\r\n",
			"Cache-Control: max-age=0\r\n",
			"Sec-Fetch-Site: none\r\n",
			"Sec-Fetch-Mode: navigate\r\n",
			"Sec-Fetch-User: ?1\r\n",
			"Sec-Fetch-Dest: document\r\n",
			"Cookie: theme=dark; session=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\r\n",
			"\r\n",
		);
		assert!(browser_req.len() > 700);
		assert_eq!(
			parse_redirect_head(browser_req.as_bytes()),
			Ok(("/settings?tab=wifi", Some("192.168.1.152")))
		);

		let large_post = concat!(
			"POST /api/tls/upload HTTP/1.1\r\n",
			"Host: aube:80\r\n",
			"Content-Type: application/json\r\n",
			"Content-Length: 65536\r\n",
			"\r\n",
		);
		assert_eq!(
			parse_redirect_head(large_post.as_bytes()),
			Ok(("/api/tls/upload", Some("aube")))
		);

		assert_eq!(
			parse_redirect_head(b"GET / HTTP/1.1\r\nHost: aube\r\n"),
			Err(ParseRequestError::Incomplete)
		);
		assert_eq!(
			parse_redirect_head(b"GET http://aube/ HTTP/1.1\r\nHost: aube\r\n\r\n"),
			Err(ParseRequestError::Invalid)
		);
		assert_eq!(
			parse_redirect_head(b"GET / HTTP/1.1\r\nBad Header\r\n\r\n"),
			Err(ParseRequestError::Invalid)
		);
		assert_eq!(
			parse_redirect_head(b"GET / HTTP/1.1\r\nBad Name: value\r\n\r\n"),
			Err(ParseRequestError::Invalid)
		);
	}

	#[test]
	fn redirect_host_strips_port_and_rejects_unsafe_values() {
		assert_eq!(extract_redirect_host("Host: aube\r\n"), Some("aube"));
		assert_eq!(extract_redirect_host("host: aube:80\r\n"), Some("aube"));
		assert_eq!(
			extract_redirect_host("Host: 192.168.4.1:8080\r\n"),
			Some("192.168.4.1")
		);
		assert_eq!(extract_redirect_host("Host: [::1]:80\r\n"), Some("[::1]"));
		assert_eq!(extract_redirect_host("Host: bad host\r\n"), None);
		assert_eq!(extract_redirect_host("Host: aube\r\nHost: other\r\n"), None);
		assert_eq!(extract_redirect_host("User-Agent: test\r\n"), None);
	}

	#[test]
	fn redirect_header_formats_default_and_custom_https_ports() {
		let mut header = String::<384>::new();
		assert!(format_https_redirect_header(
			&mut header,
			"aube",
			443,
			"/api/status?x=1"
		));
		assert_eq!(
			header.as_str(),
			"HTTP/1.1 308 Permanent Redirect\r\nLocation: https://aube/api/status?x=1\r\nConnection: close\r\nContent-Length: "
		);

		assert!(format_https_redirect_header(
			&mut header,
			"192.168.4.1",
			8443,
			"/"
		));
		assert!(header.contains("Location: https://192.168.4.1:8443/\r\n"));
		assert!(!format_https_redirect_header(
			&mut header,
			"aube",
			443,
			"/bad path"
		));
		assert!(!format_https_redirect_header(
			&mut header,
			"aube\r\nX:1",
			443,
			"/"
		));
	}

	#[test]
	fn keep_alive_detection_and_header_upgrade() {
		let req_11 = parse_request(b"GET /api/status HTTP/1.1\r\nHost: aube\r\n\r\n").unwrap();
		assert!(request_wants_keep_alive(&req_11));

		let req_11_close =
			parse_request(b"GET /api/status HTTP/1.1\r\nHost: aube\r\nConnection: close\r\n\r\n")
				.unwrap();
		assert!(!request_wants_keep_alive(&req_11_close));

		let req_10 = parse_request(b"GET /api/status HTTP/1.0\r\nHost: aube\r\n\r\n").unwrap();
		assert!(!request_wants_keep_alive(&req_10));

		let req_10_ka = parse_request(
			b"GET /api/status HTTP/1.0\r\nHost: aube\r\nConnection: keep-alive\r\n\r\n",
		)
		.unwrap();
		assert!(request_wants_keep_alive(&req_10_ka));

		let mut out = [0u8; 256];
		let len = format_response_header(&mut out, HEADER_OK_JSON, 42, true).unwrap();
		let text = core::str::from_utf8(&out[..len]).unwrap();
		assert!(text.contains("Connection: keep-alive\r\n"));
		assert!(text.ends_with("Content-Length: 42\r\n\r\n"));

		let len_close = format_response_header(&mut out, HEADER_OK_JSON, 42, false).unwrap();
		let text_close = core::str::from_utf8(&out[..len_close]).unwrap();
		assert!(text_close.contains("Connection: close\r\n"));
		assert!(text_close.ends_with("Content-Length: 42\r\n\r\n"));

		let mut tiny = [0u8; 16];
		assert_eq!(
			format_response_header(&mut tiny, HEADER_OK_JSON, 42, true),
			None
		);
	}
}
