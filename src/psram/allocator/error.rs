//! Failures returned by the PSRAM block allocator.

/// Failures returned by [`super::PsramArena`] operations.
#[derive(Debug)]
pub enum PoolError {
    /// `start`/`size` cannot hold every requested class's blocks.
    InvalidArena,
    /// `start` is not aligned to the largest requested class's payload size, or a
    /// [`super::TypedPool`]'s `T` needs more alignment than its class guarantees.
    InvalidAlignment,
    /// `blocks.len()` did not equal the total block count requested across all `ClassSpec`s.
    MetadataLenMismatch,
    /// The requested byte size (or, for a [`super::TypedPool`], `size_of::<T>()`) does not fit
    /// even the largest class.
    UnsupportedSize,
    /// No free block remains in the requested class.
    OutOfMemory,
    /// `offset`/length would read or write outside the block's payload.
    OutOfBounds,
    /// The handle's index is out of range, its generation is stale, or the block is not
    /// currently allocated.
    InvalidHandle,
    /// The block was already released; releasing it again is rejected instead of corrupting the
    /// free list.
    DoubleFree,
    /// No run of the requested length exists among a class's currently free (not cached) blocks —
    /// either the class doesn't have that many free blocks at all, or it does but they aren't
    /// physically adjacent (external fragmentation; see `ClassStats::largest_free_run`).
    NoContiguousRun,
}
