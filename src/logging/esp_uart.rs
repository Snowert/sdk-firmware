//! UART logging backend for Espressif chips, built on `esp-println`.
//!
//! Works across any chip `esp-println`/`esp-hal` support (selected through the
//! crate's `chip-*` features); nothing here is specific to one chip.

use super::{LogLevel, is_enabled};
use core::fmt::Arguments;
use embassy_sync::blocking_mutex::Mutex;
use esp_sync::RawMutex;

// ANSI sequences are emitted around every line. They preserve readable levels
// in serial terminals while RESET prevents a log line from changing the colors
// of later boot output.
const RESET: &str = "\x1b[0m";
#[cfg(feature = "trace-logs")]
const TRACE: &str = "\x1b[90m";
#[cfg(feature = "debug-logs")]
const DEBUG: &str = "\x1b[36m";
const SUCCESS: &str = "\x1b[32m";
const INFO: &str = "\x1b[34m";
const WARNING: &str = "\x1b[33m";
const ERROR: &str = "\x1b[31m";
const CYBER: &str = "\x1b[95m";

static LOGGER_LOCK: Mutex<RawMutex, ()> = Mutex::new(());

#[inline]
fn print(level: LogLevel, color: &str, name: &str, message: Arguments<'_>) {
	if is_enabled(level) {
		// A complete line is emitted while locked so output from both cores
		// cannot interleave.
		LOGGER_LOCK.lock(|_| {
			// lint:allow(no-raw-println) — UART logging backend.
			esp_println::println!("{}[{}] {}{}", color, name, message, RESET);
		});
	}
}

/// Logs at [`LogLevel::Success`]. Prefer the [`crate::success!`] macro.
#[inline]
pub fn success(message: Arguments<'_>) {
	print(LogLevel::Success, SUCCESS, "SUCCESS", message);
}

/// Logs at [`LogLevel::Info`]. Prefer the [`crate::info!`] macro.
#[inline]
pub fn info(message: Arguments<'_>) {
	print(LogLevel::Info, INFO, "INFO", message);
}

/// Logs at [`LogLevel::Warning`]. Prefer the [`crate::warning!`] macro.
#[inline]
pub fn warning(message: Arguments<'_>) {
	print(LogLevel::Warning, WARNING, "WARNING", message);
}

/// Logs at [`LogLevel::Error`]. Prefer the [`crate::error!`] macro.
#[inline]
pub fn error(message: Arguments<'_>) {
	print(LogLevel::Error, ERROR, "ERROR", message);
}

/// Logs at [`LogLevel::Cyber`]. Prefer the [`crate::cyber!`] macro.
#[inline]
pub fn cyber(message: Arguments<'_>) {
	print(LogLevel::Cyber, CYBER, "CYBER", message);
}

/// Logs at [`LogLevel::Debug`]. Prefer the [`crate::debug!`] macro.
#[cfg(feature = "debug-logs")]
#[inline]
pub fn debug(message: Arguments<'_>) {
	print(LogLevel::Debug, DEBUG, "DEBUG", message);
}

/// Logs at [`LogLevel::Trace`]. Prefer the [`crate::trace!`] macro.
#[cfg(feature = "trace-logs")]
#[inline]
pub fn trace(message: Arguments<'_>) {
	print(LogLevel::Trace, TRACE, "TRACE", message);
}

// The macros defer formatting through `format_args!`; disabled debug/trace
// variants expand to nothing, so their arguments and formatting code are
// removed at compile time.

/// Logs a formatted line at [`LogLevel::Success`].
#[macro_export]
macro_rules! success {
    ($($arg:tt)*) => {
        $crate::logging::esp_uart::success(core::format_args!($($arg)*))
    };
}

/// Logs a formatted line at [`LogLevel::Info`].
#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {
        $crate::logging::esp_uart::info(core::format_args!($($arg)*))
    };
}

/// Logs a formatted line at [`LogLevel::Warning`].
#[macro_export]
macro_rules! warning {
    ($($arg:tt)*) => {
        $crate::logging::esp_uart::warning(core::format_args!($($arg)*))
    };
}

/// Logs a formatted line at [`LogLevel::Error`].
#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => {
        $crate::logging::esp_uart::error(core::format_args!($($arg)*))
    };
}

/// Logs a formatted line at [`LogLevel::Cyber`].
#[macro_export]
macro_rules! cyber {
    ($($arg:tt)*) => {
        $crate::logging::esp_uart::cyber(core::format_args!($($arg)*))
    };
}

/// Logs a formatted line at [`LogLevel::Debug`]. Compiles to nothing (arguments
/// included) unless the `debug-logs` feature is enabled.
#[cfg(feature = "debug-logs")]
#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => {
        $crate::logging::esp_uart::debug(core::format_args!($($arg)*))
    };
}

/// Logs a formatted line at [`LogLevel::Debug`]. Compiles to nothing (arguments
/// included) unless the `debug-logs` feature is enabled.
#[cfg(not(feature = "debug-logs"))]
#[macro_export]
macro_rules! debug {
	($($arg:tt)*) => {};
}

/// Logs a formatted line at [`LogLevel::Trace`]. Compiles to nothing (arguments
/// included) unless the `trace-logs` feature is enabled.
#[cfg(feature = "trace-logs")]
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        $crate::logging::esp_uart::trace(core::format_args!($($arg)*))
    };
}

/// Logs a formatted line at [`LogLevel::Trace`]. Compiles to nothing (arguments
/// included) unless the `trace-logs` feature is enabled.
#[cfg(not(feature = "trace-logs"))]
#[macro_export]
macro_rules! trace {
	($($arg:tt)*) => {};
}
