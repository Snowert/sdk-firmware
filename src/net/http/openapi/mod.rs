//! Compile-time static OpenAPI 3.0.3 documentation and optional dynamic
//! Swagger UI streaming from a read-only `AWBP` flash partition.
//!
//! OpenAPI specification bytes reside in `.rodata` as `&'static [u8]`. Swagger
//! UI assets are never embedded in firmware `.rodata`; enable
//! `net-http-swagger` (which pulls in `net-http-assets`) and pack
//! `resources/swagger/dist` into a read-only `AWBP` partition instead.

/// Runtime `OpenApiDoc`, `OpenApiSchema` trait, `const` concatenation helpers,
/// and HTTP server wrappers.
pub mod doc;

/// Allocation-free OpenAPI `{param}` path-template matcher.
pub mod path;

#[cfg(feature = "net-http-swagger")]
/// Dynamic Swagger UI lookup and streaming helpers backed by `AWBP`.
pub mod swagger;

#[doc(hidden)]
pub mod __private {
	pub use super::doc::{concat_bytes, concat_len, const_str_from_bytes};
}

#[cfg(feature = "net-http-swagger")]
pub use doc::OpenApiSwaggerHandler;
pub use doc::{OpenApiDoc, OpenApiSchema};
#[cfg(feature = "net-http-server")]
pub use doc::{OpenApiHandler, OpenApiStreamingHandler};
pub use path::match_path_params;
#[cfg(feature = "net-http-server")]
pub use sdk_openapi_macros::openapi_router;
pub use sdk_openapi_macros::{OpenApiSchema, openapi};
#[cfg(feature = "net-http-swagger")]
pub use swagger::{
	SwaggerAssets, SwaggerServeResult, is_swagger_asset_request, resolve_swagger_asset_path,
	send_swagger_asset_from_reader, send_swagger_redirect, swagger_redirect_location,
};

#[cfg(test)]
mod tests;
