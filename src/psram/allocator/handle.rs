//! Opaque, generation-protected references to allocated blocks.

use super::size_class::SizeClass;

/// Identity of one allocator facade using an arena.
pub type PoolId = u32;

static NEXT_POOL_ID: portable_atomic::AtomicU32 = portable_atomic::AtomicU32::new(1);

pub(super) fn next_pool_id() -> PoolId {
    let id = NEXT_POOL_ID.fetch_add(1, portable_atomic::Ordering::Relaxed);
    if id == 0 { 1 } else { id }
}

/// Reference to one allocated block. Opaque: its index/generation are only meaningful to the
/// [`super::PsramArena`] that produced it.
///
/// Reusing a handle after its block has been released is always rejected: [`super::PsramArena`]
/// bumps the block's generation on every release, and every operation compares it against the
/// generation stored in the handle.
#[derive(Clone, Copy, Debug)]
pub struct BlockHandle {
    pub(super) index: u32,
    pub(super) generation: u32,
    pub(super) class: SizeClass,
    pub(super) owner: PoolId,
}

impl BlockHandle {
    /// Size class this handle's block belongs to.
    pub fn class(&self) -> SizeClass {
        self.class
    }
}
