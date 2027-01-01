//! Shared blocking I2C bus arbitration and 7-bit bus scanning utilities.

#[cfg(feature = "i2c-scan")]
pub mod scan;
#[cfg(feature = "i2c-shared")]
pub mod shared;

#[cfg(feature = "i2c-scan")]
pub use scan::{
	AddressSet, AddressSetIter, DEFAULT_SCAN_END, DEFAULT_SCAN_START, I2cScanDiff,
	MAX_7BIT_ADDRESS, ProbeMode, compare_scan, scan_bus, scan_bus_range, scan_bus_with_mode,
};
#[cfg(feature = "i2c-shared")]
pub use shared::{SharedI2c, SharedI2cDevice, SharedI2cError, SharedI2cGuard};
