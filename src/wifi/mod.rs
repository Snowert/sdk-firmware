//! Wi-Fi functionality, grouped by role (access point today; station/scan could follow the same
//! pattern in sibling files).

#[cfg(feature = "wifi-ap")]
#[path = "access-point.rs"]
pub mod access_point;
