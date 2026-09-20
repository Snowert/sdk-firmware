#[cfg(feature = "wifi-ap")]
pub mod ap;

#[cfg(feature = "wifi-ap")]
pub use ap::*;

#[cfg(feature = "wifi-ap-dns")]
/// Allocation-free DNS responder for the access point hostname.
pub mod dns;

#[cfg(feature = "wifi-ap-dns")]
pub use dns::{DnsConfig, run_dns};
