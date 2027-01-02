#[cfg(feature = "wifi-ap")]
pub mod ap;

#[cfg(feature = "wifi-ap")]
pub use ap::*;

#[cfg(feature = "wifi-ap-sta")]
/// Concurrent AP and station interface setup.
pub mod ap_station;

#[cfg(feature = "wifi-ap-sta")]
pub use ap_station::*;

#[cfg(feature = "wifi-provisioning-manager")]
/// Serialized station provisioning operations with AP fallback.
pub mod manager;

#[cfg(feature = "wifi-provisioning-manager")]
pub use manager::*;

#[cfg(feature = "wifi-ap-dns")]
/// Allocation-free DNS responder for the access point hostname.
pub mod dns;

#[cfg(feature = "wifi-ap-dns")]
pub use dns::{DnsConfig, run_dns, run_dns_dynamic};
