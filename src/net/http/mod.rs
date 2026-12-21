#[allow(clippy::module_inception)]
pub mod http;

pub use http::*;

#[cfg(feature = "net-http-server")]
/// Fixed-memory, single-connection HTTP server.
pub mod server;

#[cfg(feature = "net-http-assets")]
/// Read-only `AWBP` web asset pack reader and route lookup.
pub mod web_assets;

#[cfg(test)]
mod tests;
