//! Display drivers and driver-independent rendering helpers.
//!
//! `ssd1306_mono` is a concrete driver (hardware/I2C bring-up plus its own text/graphics
//! rendering); `text` holds rendering helpers that work with any driver (e.g. text scrolling).
//! Drivers are grouped by functional variant (monochrome vs. color, text vs. graphics) rather
//! than by chip.

#[cfg(feature = "display-ssd1306-mono")]
pub mod ssd1306_mono;

pub mod text;
