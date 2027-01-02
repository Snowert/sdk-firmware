//! Shared log-level model: priorities, parsing, and runtime filtering state.
//!
//! This module has no hardware dependency. Output backends (e.g. [`esp_uart`])
//! build on top of it and are selected independently through their own Cargo
//! feature, so a firmware can add a different backend later without touching
//! this file.

pub mod clock;
mod level;

#[cfg(feature = "logging-esp-uart")]
#[macro_use]
pub mod esp_uart;

pub use clock::{TIMESTAMP_BUF_LEN, format_uptime_ms, format_wall_time_ms};
#[cfg(feature = "logging-esp-uart")]
pub use esp_uart::{set_uptime_provider, set_utc_offset_minutes, set_wall_clock};
pub use level::{LogLevel, current_level_priority, is_enabled, set_level, set_level_from_name};
