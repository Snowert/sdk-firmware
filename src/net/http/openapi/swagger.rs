//! Dynamic Swagger UI serving backed by a read-only `AWBP` flash partition.
//!
//! No Swagger HTML, CSS, or JavaScript bytes are embedded in firmware `.rodata`.
//! Package `resources/swagger/dist` into an `AWBP` v1 partition (either merged
//! into `web` under `/docs` or in a dedicated `swagger` partition) and stream
//! requests with [`try_send_with_assets`] or the built-in
//! [`crate::net::http::server::serve_streaming_with_swagger`] helper.

use super::doc::{OpenApiDoc, is_docs_spec_path, strip_trailing_slash};
use crate::net::http::server::ResponseSender;
use crate::net::http::web_assets::{
	MAX_ROUTE_LEN, WebAssetEntry, WebAssetError, WebAssetReader, find_web_asset,
};
use crate::net::http::{
	HEADER_NOT_FOUND, HEADER_SERVICE_UNAVAILABLE, ParsedRequest, ResponseError, StreamResponseError,
};
use core::fmt::Write as _;

/// Supplies a read-only `AWBP` reader on demand for built-in Swagger UI routes.
///
/// Implementing this trait lets `OpenApiDoc::wrap_streaming_with_swagger` and
/// `serve_streaming_with_swagger` serve `/docs` and `/docs/*` automatically
/// without opening the flash partition on unrelated API requests.
pub trait SwaggerAssets {
	/// Reader type backed by the read-only `AWBP` partition containing
	/// `resources/swagger/dist`.
	type Reader<'r>: WebAssetReader
	where
		Self: 'r;

	/// Opens the `AWBP` reader for a Swagger UI request, or returns `None` if
	/// the partition is currently unavailable.
	fn open_swagger_reader(&mut self) -> Option<Self::Reader<'_>>;
}

/// Outcome returned by [`try_send_with_assets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwaggerServeResult {
	/// The OpenAPI spec, redirect, or Swagger UI asset was sent.
	Served,
	/// The request path did not target the OpenAPI spec or Swagger UI.
	NotMatched,
	/// The request targeted the Swagger UI prefix, but the asset was missing
	/// from the `AWBP` pack.
	AssetNotFound,
}

/// Returns the normalized `docs_path` prefix when a `GET <docs_path>` request
/// is missing its trailing slash and should be redirected to `<docs_base>/` so
/// relative `./swagger-ui.css` and `./swagger-ui-bundle.js` URLs resolve.
pub fn swagger_redirect_location<'a>(request_path: &str, docs_path: &'a str) -> Option<&'a str> {
	let base = strip_trailing_slash(docs_path);
	if base == "/" {
		return None;
	}
	if request_path == base {
		Some(base)
	} else {
		None
	}
}

/// Maps an HTTP request path under `docs_path` to its route inside an `AWBP`
/// web asset pack without heap allocation.
pub fn resolve_swagger_asset_path<'a>(
	request_path: &'a str,
	docs_path: &str,
	out: &'a mut heapless::String<MAX_ROUTE_LEN>,
) -> Option<&'a str> {
	let base = strip_trailing_slash(docs_path);
	if base == "/" {
		return match request_path {
			"/" => Some("/"),
			"/index.html" | "/swagger-ui.css" | "/swagger-ui-bundle.js" => Some(request_path),
			_ => None,
		};
	}

	let rest = request_path.strip_prefix(base)?;
	let rest = rest.strip_prefix('/')?;
	if rest.is_empty() {
		out.clear();
		out.push_str(base).ok()?;
		out.push_str("/index.html").ok()?;
		return Some(out.as_str());
	}
	Some(request_path)
}

/// Reports whether `request_path` targets a Swagger UI asset under `docs_path`
/// (excluding `<docs_path>/openapi.json`, which is served directly by
/// [`OpenApiDoc::match_request`]).
pub fn is_swagger_asset_request(request_path: &str, docs_path: &str) -> bool {
	if is_docs_spec_path(request_path, docs_path) {
		return false;
	}
	let mut route_buf = heapless::String::<MAX_ROUTE_LEN>::new();
	resolve_swagger_asset_path(request_path, docs_path, &mut route_buf).is_some()
}

/// Sends a `302 Found` redirect from `<docs_base>` to `<docs_base>/` so
/// relative Swagger UI stylesheet and script URLs resolve properly.
pub async fn send_swagger_redirect(
	docs_base: &str,
	sender: ResponseSender<'_, '_>,
) -> Result<(), ResponseError> {
	let mut header = heapless::String::<192>::new();
	let _ = write!(
		&mut header,
		"HTTP/1.1 302 Found\r\nLocation: {docs_base}/\r\nConnection: close\r\nContent-Length: "
	);
	sender.send(header.as_bytes(), b"").await
}

/// Streams a Swagger UI asset using an optional `AWBP` reader, sending `503`
/// when the reader is unavailable or corrupted and `404` when the asset is
/// missing.
pub async fn send_swagger_asset_from_reader<R: WebAssetReader>(
	doc: &OpenApiDoc,
	reader: Option<R>,
	request: &ParsedRequest<'_>,
	response_body: &mut [u8],
	sender: ResponseSender<'_, '_>,
) {
	let Some(mut reader) = reader else {
		let _ = sender
			.send(HEADER_SERVICE_UNAVAILABLE, b"Swagger assets unavailable")
			.await;
		return;
	};

	match find_swagger_asset(doc, &mut reader, request) {
		Some(Ok(entry)) => {
			let _ = sender
				.send_web_asset_entry(&mut reader, entry, response_body)
				.await;
		}
		Some(Err(WebAssetError::NotFound)) => {
			let _ = sender.send(HEADER_NOT_FOUND, b"Not found").await;
		}
		Some(Err(_)) | None => {
			let _ = sender
				.send(HEADER_SERVICE_UNAVAILABLE, b"Swagger assets unavailable")
				.await;
		}
	}
}

/// Looks up a Swagger UI asset for `request` in the supplied `AWBP` reader.
///
/// Returns `None` if `request` is not a `GET` targeting `doc.docs_path()`.
pub fn find_swagger_asset(
	doc: &OpenApiDoc,
	reader: &mut impl WebAssetReader,
	request: &ParsedRequest<'_>,
) -> Option<Result<WebAssetEntry, WebAssetError>> {
	if request.method != "GET" {
		return None;
	}
	let mut route_buf = heapless::String::<MAX_ROUTE_LEN>::new();
	let asset_path = resolve_swagger_asset_path(request.path, doc.docs_path(), &mut route_buf)?;
	Some(find_web_asset(reader, asset_path))
}

/// Serves the static OpenAPI JSON spec, trailing-slash redirect, or streamed
/// `AWBP` Swagger UI asset matching `request`.
pub async fn try_send_with_assets<R: WebAssetReader>(
	doc: &OpenApiDoc,
	reader: &mut R,
	request: &ParsedRequest<'_>,
	chunk_buffer: &mut [u8],
	sender: ResponseSender<'_, '_>,
) -> Result<SwaggerServeResult, StreamResponseError<WebAssetError>> {
	if let Some((header, body)) = doc.match_request(request) {
		sender
			.send(header, body)
			.await
			.map_err(StreamResponseError::Transport)?;
		return Ok(SwaggerServeResult::Served);
	}

	if request.method == "GET"
		&& let Some(base) = swagger_redirect_location(request.path, doc.docs_path())
	{
		send_swagger_redirect(base, sender)
			.await
			.map_err(StreamResponseError::Transport)?;
		return Ok(SwaggerServeResult::Served);
	}

	match find_swagger_asset(doc, reader, request) {
		Some(Ok(entry)) => {
			sender
				.send_web_asset_entry(reader, entry, chunk_buffer)
				.await?;
			Ok(SwaggerServeResult::Served)
		}
		Some(Err(WebAssetError::NotFound)) => Ok(SwaggerServeResult::AssetNotFound),
		Some(Err(err)) => Err(StreamResponseError::Source(err)),
		None => Ok(SwaggerServeResult::NotMatched),
	}
}
