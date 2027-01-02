//! Networking protocol helpers. Everything here builds only on
//! `embassy-net`/`embassy-time`, so it has no chip or vendor dependency at all.

#[cfg(feature = "net-http")]
/// Bounded HTTP/1.1 request and response helpers.
pub mod http;

#[cfg(feature = "net-dhcp")]
/// Configurable bounded DHCP responder for static IPv4 networks.
pub mod dhcp;

#[cfg(feature = "net-mdns")]
/// Allocation-free RFC 6762 mDNS responder for IPv4 hostnames.
pub mod mdns;

#[cfg(feature = "net-ntp")]
/// Bounded NTPv4 client and packet codec.
pub mod ntp;

#[cfg(feature = "net-tls-cert")]
/// Hardware-agnostic ECDSA P-256 TLS certificate lifecycle helpers.
pub mod tls_cert;
