//! Maxim/Analog Devices DS3231 I2C real-time clock driver (hardware-agnostic).

pub mod datetime;
pub mod driver;

pub use datetime::{DateTimeError, MAX_UNIX_SECONDS, MIN_UNIX_SECONDS, UtcDateTime};
pub use driver::{DEFAULT_ADDRESS, Ds3231, RtcError};
