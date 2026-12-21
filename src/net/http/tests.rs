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
	let request = b"GET /alarm/status?full=1 HTTP/1.1\r\nHost: clock.local\r\n\r\n";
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
	let malformed = b"GET http://clock.local/ HTTP/1.1\r\n\r\n";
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
