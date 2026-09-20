//! Prometheus-style metric primitives: `Counter`, `Gauge`, and text formatting helpers.

use core::fmt::Write;
use portable_atomic::{AtomicU32, Ordering};

/// Monotonically increasing counter, exposed as a Prometheus `counter` metric.
pub struct Counter(AtomicU32);

impl Counter {
    /// Creates a counter starting at zero.
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Increments the counter by one.
    pub fn inc(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    /// Increments the counter by `value`.
    pub fn add(&self, value: u32) {
        self.0.fetch_add(value, Ordering::Relaxed);
    }

    /// Current counter value.
    pub fn get(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Default for Counter {
    fn default() -> Self {
        Self::new()
    }
}

/// Point-in-time value that also tracks its own high-water mark, exposed as a Prometheus `gauge`.
pub struct Gauge {
    value: AtomicU32,
    max: AtomicU32,
}

impl Gauge {
    /// Creates a gauge starting at zero.
    pub const fn new() -> Self {
        Self {
            value: AtomicU32::new(0),
            max: AtomicU32::new(0),
        }
    }

    /// Sets the current value and updates the high-water mark if it is a new maximum.
    pub fn set(&self, value: u32) {
        self.value.store(value, Ordering::Relaxed);
        self.max.fetch_max(value, Ordering::Relaxed);
    }

    /// Current value, as last set by [`Self::set`].
    pub fn get(&self) -> u32 {
        self.value.load(Ordering::Relaxed)
    }

    /// Highest value observed since boot.
    pub fn max(&self) -> u32 {
        self.max.load(Ordering::Relaxed)
    }
}

impl Default for Gauge {
    fn default() -> Self {
        Self::new()
    }
}

/// Writes one `counter` metric block, formatted as `# HELP`, `# TYPE`, then the sample line.
pub fn write_counter(output: &mut impl Write, name: &str, help: &str, value: u32) {
    let _ = writeln!(
        output,
        "# HELP {name} {help}\n# TYPE {name} counter\n{name} {value}"
    );
}

/// Writes one `gauge` metric block.
pub fn write_gauge(output: &mut impl Write, name: &str, help: &str, value: usize) {
    let _ = writeln!(
        output,
        "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}"
    );
}

/// Writes one `gauge` metric block for a percentage stored as hundredths of a percent.
pub fn write_percent(output: &mut impl Write, name: &str, help: &str, value_x100: u32) {
    let _ = writeln!(
        output,
        "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {}.{:02}",
        value_x100 / 100,
        value_x100 % 100
    );
}

#[cfg(test)]
#[path = "primitives_tests.rs"]
mod tests;
