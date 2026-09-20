//! Prometheus-style metric primitives, independent of any hardware or
//! allocator.
//!
//! Hardware-derived metrics (heap, CPU) live in their own opt-in submodules
//! ([`heap`], [`cpu_xtensa`]) so a firmware only pulls in the dependencies it
//! actually needs. A firmware declares its own `static` [`Counter`]/[`Gauge`]
//! instances next to the code that updates them, then formats a response body
//! with [`write_counter`]/[`write_gauge`].

mod primitives;

#[cfg(feature = "metrics-heap")]
pub mod heap;

#[cfg(feature = "metrics-cpu-xtensa")]
pub mod cpu_xtensa;

pub use primitives::{Counter, Gauge, write_counter, write_gauge, write_percent};
