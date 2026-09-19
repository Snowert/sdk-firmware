//! Networking protocol helpers. Everything here builds only on `embassy-net`/`embassy-time`, so
//! it has no chip or vendor dependency at all.

#[cfg(feature = "net-http")]
pub mod http;
