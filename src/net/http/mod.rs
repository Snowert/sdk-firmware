#[allow(clippy::module_inception)]
pub mod http;

pub use http::*;

#[cfg(feature = "net-http-server")]
/// Fixed-memory, single-connection HTTP server.
pub mod server;

#[cfg(feature = "net-https-server")]
/// Fixed-memory, sequential HTTPS server (TLS 1.3 / 1.2) over `mbedtls-rs`.
pub mod https;

#[cfg(any(feature = "net-http-assets-brotli", feature = "net-http-assets-gzip"))]
/// Read-only `AWBP` web asset pack reader and route lookup.
pub mod web_assets;

#[cfg(feature = "net-http-openapi")]
/// Compile-time static OpenAPI 3.0.3 documentation and embedded Swagger UI.
pub mod openapi;

#[cfg(feature = "net-http-client")]
/// Bounded, allocation-free URL parser and redirect resolver.
pub mod url;

#[cfg(feature = "net-http-client")]
/// Bounded, allocation-free HTTP/1.1 streaming client over `embassy-net`.
pub mod client;

#[cfg(feature = "net-http-client-tls")]
/// TLS 1.3 client transport adapter over `embedded-tls`.
pub mod tls;

#[cfg(test)]
mod tests;
