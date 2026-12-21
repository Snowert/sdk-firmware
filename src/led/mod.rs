//! Shared entry point for LED drivers, grouped by functional variant rather
//! than by chip.
//!
//! `color` is a plain RGB type with no hardware dependency, so it is always
//! available; only drivers that turn a `Color` into hardware signaling (e.g.
//! `ws2812`) are feature-gated.

/// RGB color representation and conversions.
pub mod color;

#[cfg(feature = "lighting-gamma")]
/// Hardware-independent brightness curve helpers.
pub mod brightness;

#[cfg(feature = "led-ws2812")]
pub mod ws2812;
