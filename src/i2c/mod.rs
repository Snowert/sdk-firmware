//! Shared blocking I2C bus arbitration for multi-peripheral firmwares.

pub mod shared;

pub use shared::{SharedI2c, SharedI2cDevice, SharedI2cError, SharedI2cGuard};
