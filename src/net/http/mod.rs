#[allow(clippy::module_inception)]
pub mod http;

pub use http::*;

#[cfg(feature = "net-http-server")]
/// Fixed-memory, single-connection HTTP server.
pub mod server;

#[cfg(test)]
mod tests;
