//! Fixed-block allocator over an already-mapped PSRAM (or other external
//! memory) region.
//!
//! Hardware-agnostic: this only manages a raw byte range, given as a `&mut
//! [u8]` — it has no `esp_hal`/`Psram` dependency at all. Map memory yourself
//! (and confirm doing so is safe on your specific board first, see
//! [`crate::psram::probe`]) and pass the resulting slice in.

mod arena;
mod concurrent;
mod contiguous;
mod error;
mod handle;
mod map;
mod object;
mod segmented_string;
mod segmented_vector;
mod size_class;
mod string;
mod typed;
mod vector;

pub use arena::{BlockMeta, ClassSpec, ClassStats, PsramArena};
pub use concurrent::SharedPsramArena;
pub use contiguous::ContiguousBlocks;
pub use error::PoolError;
pub use handle::BlockHandle;
pub use handle::PoolId;
pub use map::{MapPool, Slot};
pub use object::{ObjectHandle, ObjectPool};
pub use segmented_string::SegmentedString;
pub use segmented_vector::SegmentedVector;
pub use size_class::SizeClass;
pub use string::{StringHandle, StringPool};
pub use typed::{TypedHandle, TypedPool};
pub use vector::ContiguousVector;

#[cfg(test)]
mod tests;
