//! Wi-Fi functionality, grouped by role (access point today; station/scan could follow the same
//! pattern in sibling files).

#[cfg(feature = "wifi-ap")]
/// Access point setup and optional local DNS hostname resolution.
pub mod access_point;
