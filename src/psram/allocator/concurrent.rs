//! Cross-core/interrupt-safe wrapper around [`PsramArena`], using a portable `critical_section`
//! instead of any chip-specific mutex (unlike the rest of this crate's `Shared*` types), so the
//! arena stays usable on any platform with a `critical_section` implementation registered (any
//! Espressif chip firmware already has one, via `esp_hal`).

use core::cell::RefCell;

use critical_section::Mutex;

use super::arena::{CLASS_COUNT, ClassStats, PsramArena};
use super::error::PoolError;
use super::handle::BlockHandle;
use super::size_class::SizeClass;

/// [`PsramArena`] guarded for sharing across cores/interrupt contexts.
///
/// Per this crate's memory rules and the spec's own concurrency guidance (section 12), only block
/// state, free/cached-list links, and generations are touched while locked:
/// [`Self::acquire`]/[`Self::release`]/[`Self::reclaim`]/[`Self::stats`] each run inside one brief
/// critical section. [`Self::read`]/[`Self::write`] only take the lock long enough to validate the
/// handle and bounds-check it — the byte copy itself (potentially the slowest part, especially
/// for large payloads) runs unlocked.
///
/// Higher-level pools use [`Self::with`] to execute their complete operation under the same lock.
pub struct SharedPsramArena<'a>(Mutex<RefCell<PsramArena<'a>>>);

impl<'a> SharedPsramArena<'a> {
    /// Wraps an already-built [`PsramArena`] for cross-core/interrupt sharing.
    pub const fn new(arena: PsramArena<'a>) -> Self {
        Self(Mutex::new(RefCell::new(arena)))
    }

    /// Runs a higher-level pool operation while the arena metadata is locked.
    ///
    /// Arena-backed references returned by the callback must not escape this call.
    pub fn with<R>(&self, f: impl FnOnce(&mut PsramArena<'a>) -> R) -> R {
        critical_section::with(|cs| f(&mut self.0.borrow_ref_mut(cs)))
    }

    /// See [`PsramArena::acquire`].
    pub fn acquire(&self, class: SizeClass) -> Result<BlockHandle, PoolError> {
        critical_section::with(|cs| self.0.borrow_ref_mut(cs).acquire(class))
    }

    /// See [`PsramArena::release`].
    pub fn release(&self, handle: BlockHandle) -> Result<(), PoolError> {
        critical_section::with(|cs| self.0.borrow_ref_mut(cs).release(handle))
    }

    /// See [`PsramArena::reclaim`].
    pub fn reclaim(&self, class: SizeClass, budget: u32) -> u32 {
        critical_section::with(|cs| self.0.borrow_ref_mut(cs).reclaim(class, budget))
    }

    /// See [`PsramArena::stats`].
    pub fn stats(&self) -> [ClassStats; CLASS_COUNT] {
        critical_section::with(|cs| self.0.borrow_ref(cs).stats())
    }

    /// See [`PsramArena::write`]. Validation and the byte copy run inside the critical section so
    /// the block cannot be released and reused between those operations.
    pub fn write(&self, handle: &BlockHandle, offset: usize, data: &[u8]) -> Result<(), PoolError> {
        critical_section::with(|cs| {
            let arena = self.0.borrow_ref_mut(cs);
            let payload = arena.payload_ptr_checked(handle, offset, data.len())?;
            // SAFETY: the handle and bounds remain valid while the critical section is held.
            unsafe {
                core::ptr::copy_nonoverlapping(data.as_ptr(), payload.add(offset), data.len())
            };
            Ok(())
        })
    }

    /// See [`PsramArena::read`]. Validation and the byte copy run inside the critical section so
    /// the block cannot be released and reused between those operations.
    pub fn read(
        &self,
        handle: &BlockHandle,
        offset: usize,
        output: &mut [u8],
    ) -> Result<(), PoolError> {
        critical_section::with(|cs| {
            let arena = self.0.borrow_ref_mut(cs);
            let payload = arena.payload_ptr_checked(handle, offset, output.len())?;
            // SAFETY: the handle and bounds remain valid while the critical section is held.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    payload.add(offset),
                    output.as_mut_ptr(),
                    output.len(),
                )
            };
            Ok(())
        })
    }
}
