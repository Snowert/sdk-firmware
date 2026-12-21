#![no_std]
#![warn(missing_docs)]
//! Modular, feature-gated building blocks for Espressif `no_std` firmwares.
//!
//! Modules are grouped by theme (`logging`, `metrics`, `led`, `display`,
//! `media`, `wifi`, `net`, `psram`), and within a theme, hardware-touching code
//! is split by functional variant (e.g. a monochrome vs. a color display) or by
//! hardware family (e.g. Xtensa vs. RISC-V cycle counting) rather than
//! hardcoded to one chip. A firmware selects exactly one `chip-*` feature plus
//! whichever functional features it needs; see `README.md` for the full list.

#[cfg(any(test, feature = "pins-build"))]
extern crate std;

#[macro_use]
pub mod logging;

pub mod metrics;

pub mod led;

/// Feature-gated MP3 decoding, tone synthesis, volume state, and I2S playback.
#[cfg(any(
	feature = "audio-mp3",
	feature = "audio-i2s-mp3",
	feature = "audio-tone",
	feature = "audio-i2s-tone"
))]
pub mod audio;

#[cfg(any(feature = "display-ssd1306-mono", feature = "display-text-scroll"))]
pub mod display;

#[cfg(any(feature = "media-gif", feature = "media-assets"))]
pub mod media;

#[cfg(feature = "wifi-ap")]
pub mod wifi;

#[cfg(any(feature = "net-http", feature = "net-dhcp", feature = "net-ntp"))]
pub mod net;

#[cfg(feature = "storage-partitions")]
pub mod storage;

#[cfg(any(feature = "psram-probe", feature = "psram-allocator"))]
pub mod psram;

#[cfg(feature = "system-reset-button")]
pub mod system;

#[cfg(any(feature = "board-pins", feature = "pins-build"))]
pub mod pins;
