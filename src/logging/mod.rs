//! Shared log-level model: priorities, parsing, and runtime filtering state.
//!
//! This module has no hardware dependency. Output backends (e.g. [`esp_uart`])
//! build on top of it and are selected independently through their own Cargo
//! feature, so a firmware can add a different backend later without touching
//! this file.

mod level;

#[cfg(feature = "logging-esp-uart")]
#[macro_use]
pub mod esp_uart;

pub use level::{LogLevel, current_level_priority, is_enabled, set_level, set_level_from_name};
