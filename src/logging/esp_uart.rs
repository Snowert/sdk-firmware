//! UART logging backend for Espressif chips, built on `esp-println`.
//!
//! Works across any chip `esp-println`/`esp-hal` support (selected through the
//! crate's `chip-*` features); nothing here is specific to one chip.

use super::{
	LogLevel,
	clock::{TIMESTAMP_BUF_LEN, format_uptime_ms, format_wall_time_ms},
	is_enabled,
};
use core::{cell::RefCell, fmt::Arguments};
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

struct LogClockState {
	uptime_provider: Option<fn() -> u64>,
	anchor_utc_ms: Option<i64>,
	anchor_uptime_ms: u64,
	utc_offset_minutes: i16,
}

impl LogClockState {
	const fn new() -> Self {
		Self {
			uptime_provider: None,
			anchor_utc_ms: None,
			anchor_uptime_ms: 0,
			utc_offset_minutes: 0,
		}
	}
}

static LOGGER_LOCK: Mutex<RawMutex, ()> = Mutex::new(());
static LOG_CLOCK: Mutex<RawMutex, RefCell<LogClockState>> =
	Mutex::new(RefCell::new(LogClockState::new()));

/// Registers the monotonic millisecond clock source used to prefix log lines
/// (`[+MM:SS.mmm]` before wall-clock sync, `[YYYY-MM-DD HH:MM:SS.mmm]`
/// afterwards).
pub fn set_uptime_provider(provider: fn() -> u64) {
	LOG_CLOCK.lock(|cell| {
		cell.borrow_mut().uptime_provider = Some(provider);
	});
}

/// Anchors the logger wall clock to `utc_seconds` and `utc_offset_minutes`.
///
/// Requires [`set_uptime_provider`] to be registered so subsequent log lines
/// advance smoothly with millisecond resolution between RTC/NTP updates.
pub fn set_wall_clock(utc_seconds: i64, utc_offset_minutes: i16) {
	LOG_CLOCK.lock(|cell| {
		let mut state = cell.borrow_mut();
		state.anchor_utc_ms = utc_seconds.checked_mul(1000);
		state.anchor_uptime_ms = state.uptime_provider.map_or(0, |f| f());
		state.utc_offset_minutes = utc_offset_minutes;
	});
}

/// Updates the local timezone offset applied to wall-clock log timestamps.
pub fn set_utc_offset_minutes(utc_offset_minutes: i16) {
	LOG_CLOCK.lock(|cell| {
		cell.borrow_mut().utc_offset_minutes = utc_offset_minutes;
	});
}

#[inline]
fn sample_timestamp(buf: &mut [u8; TIMESTAMP_BUF_LEN]) -> Option<&str> {
	let (provider, anchor_utc_ms, anchor_uptime_ms, offset_min) = LOG_CLOCK.lock(|cell| {
		let state = cell.borrow();
		(
			state.uptime_provider,
			state.anchor_utc_ms,
			state.anchor_uptime_ms,
			state.utc_offset_minutes,
		)
	});
	let uptime_ms = provider?();
	if let Some(base_utc_ms) = anchor_utc_ms {
		let elapsed_ms = i64::try_from(uptime_ms.saturating_sub(anchor_uptime_ms)).unwrap_or(0);
		let offset_ms = i64::from(offset_min) * 60_000;
		let local_ms = base_utc_ms
			.saturating_add(elapsed_ms)
			.saturating_add(offset_ms);
		Some(format_wall_time_ms(local_ms, buf))
	} else {
		Some(format_uptime_ms(uptime_ms, buf))
	}
}

#[inline]
fn print(level: LogLevel, color: &str, name: &str, message: Arguments<'_>) {
	if is_enabled(level) {
		let mut ts_buf = [0u8; TIMESTAMP_BUF_LEN];
		let ts = sample_timestamp(&mut ts_buf);
		// A complete line is emitted while locked so output from both cores
		// cannot interleave.
		LOGGER_LOCK.lock(|_| match ts {
			Some(stamp) => {
				// lint:allow(no-raw-println) — UART logging backend.
				esp_println::println!("{}[{}] [{}] {}{}", color, stamp, name, message, RESET);
			}
			None => {
				// lint:allow(no-raw-println) — UART logging backend.
				esp_println::println!("{}[{}] {}{}", color, name, message, RESET);
			}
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
