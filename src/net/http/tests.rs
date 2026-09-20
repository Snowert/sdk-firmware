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
	let request = b"POST /color HTTP/1.1\r\nContent-Length: 17\r\n\r\nvalue=%23BB1F11";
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
