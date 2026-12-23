//! Static OpenAPI 3.0.3 document descriptor, schema trait, and HTTP helpers.

#[cfg(feature = "net-http-swagger")]
use super::super::StreamResponseError;
#[cfg(feature = "net-http-server")]
use super::super::server::{Handler, Response, ResponseSender, StreamingHandler};
#[cfg(feature = "net-http-swagger")]
use super::super::web_assets::{WebAssetEntry, WebAssetError, WebAssetReader};
use super::super::{HEADER_OK_JSON, ParsedRequest, ResponseError, send_response};
#[cfg(feature = "net-http-swagger")]
use super::swagger::{
	SwaggerAssets, SwaggerServeResult, is_swagger_asset_request, send_swagger_asset_from_reader,
	send_swagger_redirect, swagger_redirect_location,
};
use embassy_net::tcp::TcpSocket;

/// Compile-time OpenAPI 3.0.3 schema definition implemented via
/// `#[derive(OpenApiSchema)]`.
pub trait OpenApiSchema {
	/// Schema identifier registered under `#/components/schemas/<SCHEMA_NAME>`.
	const SCHEMA_NAME: &'static str;
	/// Pre-encoded JSON object describing this type's OpenAPI 3.0.3 schema.
	const SCHEMA_JSON: &'static str;
}

/// Computes the combined byte length of `parts` at compile time.
#[doc(hidden)]
pub const fn concat_len(parts: &[&[u8]]) -> usize {
	let mut total = 0;
	let mut i = 0;
	while i < parts.len() {
		total += parts[i].len();
		i += 1;
	}
	total
}

/// Copies all byte slices in `parts` sequentially into a fixed-size array at
/// compile time.
#[doc(hidden)]
pub const fn concat_bytes<const N: usize>(parts: &[&[u8]]) -> [u8; N] {
	let mut out = [0u8; N];
	let mut pos = 0;
	let mut i = 0;
	while i < parts.len() {
		let part = parts[i];
		let mut j = 0;
		while j < part.len() {
			out[pos] = part[j];
			pos += 1;
			j += 1;
		}
		i += 1;
	}
	out
}

/// Converts compile-time concatenated UTF-8 JSON bytes into `&'static str`
/// without panicking.
#[doc(hidden)]
pub const fn const_str_from_bytes(bytes: &'static [u8]) -> &'static str {
	match core::str::from_utf8(bytes) {
		Ok(s) => s,
		Err(_) => "",
	}
}

/// Immutable, compile-time generated OpenAPI 3.0.3 document descriptor.
///
/// The OpenAPI JSON bytes live in `.rodata` (`&'static [u8]`). Swagger UI
/// assets are never embedded in the binary; when `net-http-swagger` is enabled,
/// stream `resources/swagger/dist` dynamically from a read-only `AWBP` flash
/// partition via [`OpenApiDoc::try_send_with_assets`].
#[derive(Debug, Clone, Copy)]
pub struct OpenApiDoc {
	spec_json: &'static [u8],
	spec_path: &'static str,
	docs_path: &'static str,
}

impl OpenApiDoc {
	/// Creates a static OpenAPI document descriptor from pre-encoded JSON
	/// bytes.
	pub const fn new_static(
		spec_json: &'static [u8],
		spec_path: &'static str,
		docs_path: &'static str,
	) -> Self {
		Self {
			spec_json,
			spec_path,
			docs_path,
		}
	}

	/// Returns the static OpenAPI 3.0.3 JSON specification bytes.
	pub const fn spec_bytes(&self) -> &'static [u8] {
		self.spec_json
	}

	/// Returns the static OpenAPI 3.0.3 JSON specification as UTF-8 text.
	pub fn spec_str(&self) -> &'static str {
		core::str::from_utf8(self.spec_json).unwrap_or("")
	}

	/// Returns the configured path serving the OpenAPI JSON specification.
	pub const fn spec_path(&self) -> &'static str {
		self.spec_path
	}

	/// Returns the configured path prefix serving the Swagger UI from `AWBP`.
	pub const fn docs_path(&self) -> &'static str {
		self.docs_path
	}

	/// Matches `GET` requests targeting the OpenAPI JSON spec at either
	/// `spec_path` or `<docs_path>/openapi.json`, returning
	/// `(http_header_prefix, static_body)`.
	///
	/// Serving the spec at `<docs_path>/openapi.json` guarantees the dynamic
	/// Swagger UI can always locate it regardless of custom routing paths.
	pub fn match_request(
		&self,
		request: &ParsedRequest<'_>,
	) -> Option<(&'static [u8], &'static [u8])> {
		if request.method != "GET" {
			return None;
		}
		if request.path == self.spec_path || is_docs_spec_path(request.path, self.docs_path) {
			return Some((HEADER_OK_JSON, self.spec_json));
		}
		None
	}

	/// Sends the OpenAPI spec response directly on `socket` if `request`
	/// matches. Returns `Ok(true)` if handled, `Ok(false)` otherwise.
	pub async fn try_send(
		&self,
		socket: &mut TcpSocket<'_>,
		request: &ParsedRequest<'_>,
	) -> Result<bool, ResponseError> {
		let Some((header, body)) = self.match_request(request) else {
			return Ok(false);
		};
		send_response(socket, header, body).await?;
		Ok(true)
	}

	/// Looks up a Swagger UI asset matching `request` in a read-only `AWBP`
	/// pack.
	#[cfg(feature = "net-http-swagger")]
	pub fn find_swagger_asset(
		&self,
		reader: &mut impl WebAssetReader,
		request: &ParsedRequest<'_>,
	) -> Option<Result<WebAssetEntry, WebAssetError>> {
		super::swagger::find_swagger_asset(self, reader, request)
	}

	/// Serves the static OpenAPI JSON spec, trailing-slash redirect, or
	/// streamed `AWBP` Swagger UI asset matching `request`.
	#[cfg(feature = "net-http-swagger")]
	pub async fn try_send_with_assets<R: WebAssetReader>(
		&self,
		reader: &mut R,
		request: &ParsedRequest<'_>,
		chunk_buffer: &mut [u8],
		sender: ResponseSender<'_, '_>,
	) -> Result<SwaggerServeResult, StreamResponseError<WebAssetError>> {
		super::swagger::try_send_with_assets(self, reader, request, chunk_buffer, sender).await
	}

	/// Returns a buffered [`Response`] if `request` matches the OpenAPI spec.
	#[cfg(feature = "net-http-server")]
	pub fn try_handle(&self, request: &ParsedRequest<'_>) -> Option<Response<'static>> {
		self.match_request(request)
			.map(|(header, body)| Response { header, body })
	}

	/// Wraps an existing [`Handler`] so it automatically serves the OpenAPI
	/// spec before forwarding other requests.
	#[cfg(feature = "net-http-server")]
	pub const fn wrap<H: Handler>(&'static self, inner: H) -> OpenApiHandler<H> {
		OpenApiHandler { doc: self, inner }
	}

	/// Wraps an existing [`StreamingHandler`] so it automatically serves the
	/// OpenAPI spec before forwarding other requests.
	#[cfg(feature = "net-http-server")]
	pub const fn wrap_streaming<H: StreamingHandler>(
		&'static self,
		inner: H,
	) -> OpenApiStreamingHandler<H> {
		OpenApiStreamingHandler { doc: self, inner }
	}

	/// Wraps an existing [`StreamingHandler`] implementing [`SwaggerAssets`] so
	/// it automatically serves the OpenAPI JSON spec (`spec_path` and
	/// `<docs_path>/openapi.json`), redirects `<docs_path>` to `<docs_path>/`,
	/// and streams Swagger UI assets from the `AWBP` flash partition on demand.
	#[cfg(feature = "net-http-swagger")]
	pub const fn wrap_streaming_with_swagger<H: StreamingHandler + SwaggerAssets>(
		&'static self,
		inner: H,
	) -> OpenApiSwaggerHandler<H> {
		OpenApiSwaggerHandler { doc: self, inner }
	}
}

/// [`Handler`] adapter serving an [`OpenApiDoc`] ahead of an inner handler.
#[cfg(feature = "net-http-server")]
pub struct OpenApiHandler<H> {
	doc: &'static OpenApiDoc,
	inner: H,
}

#[cfg(feature = "net-http-server")]
impl<H> OpenApiHandler<H> {
	/// Returns a shared reference to the attached [`OpenApiDoc`].
	pub const fn doc(&self) -> &'static OpenApiDoc {
		self.doc
	}

	/// Returns a shared reference to the wrapped handler.
	pub const fn inner(&self) -> &H {
		&self.inner
	}

	/// Returns a mutable reference to the wrapped handler.
	pub fn inner_mut(&mut self) -> &mut H {
		&mut self.inner
	}

	/// Unwraps and returns the inner handler.
	pub fn into_inner(self) -> H {
		self.inner
	}
}

#[cfg(feature = "net-http-server")]
impl<H: Handler> Handler for OpenApiHandler<H> {
	async fn handle<'a>(
		&'a mut self,
		request: ParsedRequest<'a>,
		response_body: &'a mut [u8],
	) -> Response<'a> {
		if let Some(response) = self.doc.try_handle(&request) {
			return response;
		}
		self.inner.handle(request, response_body).await
	}
}

/// [`StreamingHandler`] adapter serving an [`OpenApiDoc`] ahead of an inner
/// streaming handler.
#[cfg(feature = "net-http-server")]
pub struct OpenApiStreamingHandler<H> {
	doc: &'static OpenApiDoc,
	inner: H,
}

#[cfg(feature = "net-http-server")]
impl<H> OpenApiStreamingHandler<H> {
	/// Returns a shared reference to the attached [`OpenApiDoc`].
	pub const fn doc(&self) -> &'static OpenApiDoc {
		self.doc
	}

	/// Returns a shared reference to the wrapped streaming handler.
	pub const fn inner(&self) -> &H {
		&self.inner
	}

	/// Returns a mutable reference to the wrapped streaming handler.
	pub fn inner_mut(&mut self) -> &mut H {
		&mut self.inner
	}

	/// Unwraps and returns the inner streaming handler.
	pub fn into_inner(self) -> H {
		self.inner
	}
}

#[cfg(feature = "net-http-server")]
impl<H: StreamingHandler> StreamingHandler for OpenApiStreamingHandler<H> {
	async fn handle<'a, 'sock>(
		&'a mut self,
		request: ParsedRequest<'a>,
		response_body: &'a mut [u8],
		sender: ResponseSender<'a, 'sock>,
	) where
		'sock: 'a,
	{
		if let Some((header, body)) = self.doc.match_request(&request) {
			let _ = sender.send(header, body).await;
			return;
		}
		self.inner.handle(request, response_body, sender).await;
	}
}

/// [`StreamingHandler`] adapter automatically serving both the static
/// OpenAPI JSON specification and dynamic `AWBP`-backed Swagger UI routes.
#[cfg(feature = "net-http-swagger")]
pub struct OpenApiSwaggerHandler<H> {
	doc: &'static OpenApiDoc,
	inner: H,
}

#[cfg(feature = "net-http-swagger")]
impl<H> OpenApiSwaggerHandler<H> {
	/// Returns a shared reference to the attached [`OpenApiDoc`].
	pub const fn doc(&self) -> &'static OpenApiDoc {
		self.doc
	}

	/// Returns a shared reference to the wrapped streaming handler.
	pub const fn inner(&self) -> &H {
		&self.inner
	}

	/// Returns a mutable reference to the wrapped streaming handler.
	pub fn inner_mut(&mut self) -> &mut H {
		&mut self.inner
	}

	/// Unwraps and returns the inner streaming handler.
	pub fn into_inner(self) -> H {
		self.inner
	}
}

#[cfg(feature = "net-http-swagger")]
impl<H: StreamingHandler + SwaggerAssets> StreamingHandler for OpenApiSwaggerHandler<H> {
	async fn handle<'a, 'sock>(
		&'a mut self,
		request: ParsedRequest<'a>,
		response_body: &'a mut [u8],
		sender: ResponseSender<'a, 'sock>,
	) where
		'sock: 'a,
	{
		if let Some((header, body)) = self.doc.match_request(&request) {
			let _ = sender.send(header, body).await;
			return;
		}
		if request.method == "GET"
			&& let Some(base) = swagger_redirect_location(request.path, self.doc.docs_path())
		{
			let _ = send_swagger_redirect(base, sender).await;
			return;
		}
		if request.method == "GET" && is_swagger_asset_request(request.path, self.doc.docs_path()) {
			let reader = self.inner.open_swagger_reader();
			send_swagger_asset_from_reader(self.doc, reader, &request, response_body, sender).await;
			return;
		}
		self.inner.handle(request, response_body, sender).await;
	}
}

pub(crate) fn strip_trailing_slash(path: &str) -> &str {
	match path.strip_suffix('/') {
		Some(stripped) if !stripped.is_empty() => stripped,
		_ => path,
	}
}

pub(crate) fn is_docs_spec_path(request_path: &str, docs_path: &str) -> bool {
	let base = strip_trailing_slash(docs_path);
	if base == "/" {
		return request_path == "/openapi.json";
	}
	request_path
		.strip_prefix(base)
		.is_some_and(|rest| rest == "/openapi.json")
}
