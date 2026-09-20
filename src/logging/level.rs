//! Log level enum, parsing, and runtime filtering state — the model shared by every backend.

use core::sync::atomic::{AtomicU8, Ordering};

/// Log levels accepted by firmware-defined runtime controls (e.g. an HTTP `/log` route).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LogLevel {
    /// Most verbose level, for step-by-step diagnostics.
    Trace = 0,
    /// Development-time diagnostics, more verbose than normal operation.
    Debug = 1,
    /// Notable positive outcome (e.g. a peripheral finished initializing).
    Success = 2,
    /// Normal operational message.
    Info = 3,
    /// Unexpected but recoverable condition.
    Warning = 4,
    /// Failure that a caller should act on.
    Error = 5,
    /// Severity equal to [`LogLevel::Error`], reserved for a distinctly styled/branded log line.
    Cyber = 6,
}

// Accessed atomically since either CPU core, or any backend, may read/write it concurrently.
static CURRENT_LEVEL: AtomicU8 = AtomicU8::new(LogLevel::Info.priority());

impl LogLevel {
    /// Parses a case-insensitive level name.
    pub fn from_name(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("trace") {
            Some(Self::Trace)
        } else if value.eq_ignore_ascii_case("debug") {
            Some(Self::Debug)
        } else if value.eq_ignore_ascii_case("success") {
            Some(Self::Success)
        } else if value.eq_ignore_ascii_case("info") {
            Some(Self::Info)
        } else if value.eq_ignore_ascii_case("warning") || value.eq_ignore_ascii_case("warn") {
            Some(Self::Warning)
        } else if value.eq_ignore_ascii_case("error") {
            Some(Self::Error)
        } else if value.eq_ignore_ascii_case("cyber") {
            Some(Self::Cyber)
        } else {
            None
        }
    }

    /// Lowercase name of this level, as accepted by [`LogLevel::from_name`].
    pub const fn name(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Success => "success",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Cyber => "cyber",
        }
    }

    /// Numeric filtering priority: lower is more verbose. Not a display order (see
    /// [`LogLevel::Cyber`]'s doc).
    pub const fn priority(self) -> u8 {
        // Priority controls filtering, not display order. Success and info are equally verbose;
        // error and cyber are equally severe.
        match self {
            Self::Trace => 0,
            Self::Debug => 1,
            Self::Success | Self::Info => 2,
            Self::Warning => 3,
            Self::Error | Self::Cyber => 4,
        }
    }
}

/// Changes the minimum runtime log priority.
pub fn set_level(level: LogLevel) {
    CURRENT_LEVEL.store(level.priority(), Ordering::Relaxed);
}

/// Convenience conversion for callers with a string level (e.g. an HTTP form field). Invalid
/// strings leave the current level untouched.
pub fn set_level_from_name(value: &str) -> Option<LogLevel> {
    let level = LogLevel::from_name(value)?;
    set_level(level);
    Some(level)
}

/// Current minimum runtime log priority, as set by [`set_level`]/[`set_level_from_name`].
pub fn current_level_priority() -> u8 {
    CURRENT_LEVEL.load(Ordering::Relaxed)
}

/// Whether a line at `level` should currently be emitted. Used by output backends.
pub fn is_enabled(level: LogLevel) -> bool {
    // Lower numeric priorities are more verbose. A line is emitted only at or above the selected
    // runtime threshold.
    level.priority() >= CURRENT_LEVEL.load(Ordering::Relaxed)
}

#[cfg(test)]
#[path = "level_tests.rs"]
mod tests;
