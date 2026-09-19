//! Opaque reference to a run of physically contiguous blocks, produced by
//! [`super::PsramArena::acquire_contiguous`].

use super::size_class::SizeClass;

/// Reference to [`Self::block_count`] contiguous blocks of one class, usable as a single flat
/// byte range (e.g. for a slice, a small array, or a DMA-bound buffer) via
/// [`super::PsramArena::write_contiguous`]/[`super::PsramArena::read_contiguous`].
///
/// Unlike [`super::BlockHandle`], this does **not** carry a generation: reusing one after
/// [`super::PsramArena::release_contiguous`], or releasing it twice, is not detected the way
/// single-block handles are. Keep contiguous runs short-lived and don't let a stale one linger —
/// see this module's `HOW_TO.md`.
#[derive(Clone, Copy, Debug)]
pub struct ContiguousBlocks {
    pub(super) first_index: u32,
    pub(super) count: u32,
    pub(super) class: SizeClass,
    pub(super) generation: u32,
    pub(super) owner: super::handle::PoolId,
}

impl ContiguousBlocks {
    /// The class every block in this run belongs to.
    pub fn class(&self) -> SizeClass {
        self.class
    }

    /// How many contiguous blocks this run spans.
    pub fn block_count(&self) -> u32 {
        self.count
    }

    /// Total payload bytes across the whole run (`block_count() * class().payload_len()`).
    pub fn len(&self) -> usize {
        self.count as usize * self.class.payload_len()
    }

    /// Whether this run spans zero blocks. Always `false`: [`super::PsramArena::acquire_contiguous`]
    /// never returns a zero-block run.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}
