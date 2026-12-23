#[allow(clippy::module_inception)]
pub mod http;

pub use http::*;

#[cfg(feature = "net-http-server")]
/// Fixed-memory, single-connection HTTP server.
pub mod server;

#[cfg(feature = "net-http-assets")]
/// Read-only `AWBP` web asset pack reader and route lookup.
pub mod web_assets;

#[cfg(feature = "net-http-openapi")]
/// Compile-time static OpenAPI 3.0.3 documentation and embedded Swagger UI.
pub mod openapi;

#[cfg(test)]
mod tests;
