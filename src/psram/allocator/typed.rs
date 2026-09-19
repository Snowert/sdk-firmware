//! Typed pools: bind a Rust type to a size class, constructing/destroying values in place instead
//! of exposing raw payload bytes.

use core::marker::PhantomData;
use core::mem::{align_of, size_of};

use super::arena::PsramArena;
use super::error::PoolError;
use super::handle::BlockHandle;
use super::handle::{PoolId, next_pool_id};
use super::size_class::SizeClass;

/// Reference to one allocated `T`, produced by [`TypedPool::allocate`].
///
/// Carries the same generation protection as [`BlockHandle`] (reuse after [`TypedPool::free`] is
/// always rejected), plus the `T` it was constructed with, so it can't be handed to a
/// [`TypedPool`] of a different type.
pub struct TypedHandle<T> {
    raw: BlockHandle,
    marker: PhantomData<T>,
}

// Manual impls: a handle is just an index/generation pair, so it must stay `Copy` regardless of
// whether `T` is — `#[derive(Clone, Copy)]` would incorrectly add a `T: Clone`/`T: Copy` bound.
impl<T> Clone for TypedHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for TypedHandle<T> {}

/// Binds a Rust type `T` to a [`SizeClass`], constructing/destroying `T` values directly in a
/// [`PsramArena`]'s payload bytes.
///
/// Owns no arena: every method takes one explicitly, the same way the rest of this crate's
/// modules take already-configured hardware/state instead of holding onto it.
pub struct TypedPool<T> {
    class: SizeClass,
    owner: PoolId,
    cache_limit: u32,
    marker: PhantomData<T>,
}

impl<T> TypedPool<T> {
    /// Picks the smallest class that fits `T`.
    ///
    /// Fails if `T` is larger than the largest class (1024 bytes), or needs more alignment than
    /// its class guarantees: every class's blocks are aligned to their own payload size, since
    /// [`PsramArena::new`] lays classes out largest-to-smallest.
    pub fn new() -> Result<Self, PoolError> {
        let class = SizeClass::fit(size_of::<T>()).ok_or(PoolError::UnsupportedSize)?;
        if align_of::<T>() > class.payload_len() {
            return Err(PoolError::InvalidAlignment);
        }
        Ok(Self {
            class,
            owner: next_pool_id(),
            cache_limit: 4,
            marker: PhantomData,
        })
    }

    /// Selects how many released blocks this pool keeps warm for reuse.
    pub fn with_cache_limit(mut self, cache_limit: u32) -> Self {
        self.cache_limit = cache_limit;
        self
    }

    /// Acquires a block from `arena` and moves `value` into it.
    pub fn allocate(&self, arena: &mut PsramArena, value: T) -> Result<TypedHandle<T>, PoolError> {
        let raw = arena.acquire_for(self.class, self.owner)?;
        let ptr = match arena.payload_ptr(&raw) {
            Ok(ptr) => ptr.cast::<T>(),
            Err(error) => {
                arena.release_for(raw, self.owner, self.cache_limit)?;
                return Err(error);
            }
        };
        // SAFETY: `new()` checked this class's payload is at least `size_of::<T>()` bytes and
        // aligned to `align_of::<T>()`; `raw` was just freshly acquired, so nothing else observes
        // this memory yet.
        unsafe { ptr.write(value) };
        Ok(TypedHandle {
            raw,
            marker: PhantomData,
        })
    }

    /// Borrows the `T` behind `handle`.
    pub fn get<'a>(
        &self,
        arena: &'a PsramArena,
        handle: &TypedHandle<T>,
    ) -> Result<&'a T, PoolError> {
        self.validate_owner(handle)?;
        let ptr = arena.payload_ptr(&handle.raw)?.cast::<T>();
        // SAFETY: `ptr` was written by `allocate` and, per the handle discipline this whole
        // module follows, is only ever read/written through this pool while `handle` stays valid.
        Ok(unsafe { &*ptr })
    }

    /// Mutably borrows the `T` behind `handle`.
    pub fn get_mut<'a>(
        &self,
        arena: &'a mut PsramArena,
        handle: &TypedHandle<T>,
    ) -> Result<&'a mut T, PoolError> {
        self.validate_owner(handle)?;
        let ptr = arena.payload_ptr(&handle.raw)?.cast::<T>();
        // SAFETY: same as `get`.
        Ok(unsafe { &mut *ptr })
    }

    /// Drops the `T` behind `handle`, then releases its block back to `arena`.
    pub fn free(&self, arena: &mut PsramArena, handle: TypedHandle<T>) -> Result<(), PoolError> {
        self.validate_owner(&handle)?;
        let ptr = arena.payload_ptr(&handle.raw)?.cast::<T>();
        // SAFETY: `ptr` addresses a live `T` written by `allocate` and not yet dropped; nothing
        // reads it after this, since `release` immediately follows.
        unsafe { core::ptr::drop_in_place(ptr) };
        arena.release_for(handle.raw, self.owner, self.cache_limit)
    }

    /// Moves the `T` behind `handle` out (without dropping it) and releases its block back to
    /// `arena`. Useful when replacing a value in place would otherwise need a drop-then-write
    /// (e.g. [`super::MapPool::insert`] returning the value it replaced).
    pub fn take(&self, arena: &mut PsramArena, handle: TypedHandle<T>) -> Result<T, PoolError> {
        self.validate_owner(&handle)?;
        let ptr = arena.payload_ptr(&handle.raw)?.cast::<T>();
        // SAFETY: `ptr` addresses a live `T` written by `allocate` and not yet read out or
        // dropped; nothing reads it after this, since `release` immediately follows.
        let value = unsafe { ptr.read() };
        arena.release_for(handle.raw, self.owner, self.cache_limit)?;
        Ok(value)
    }

    fn validate_owner(&self, handle: &TypedHandle<T>) -> Result<(), PoolError> {
        if handle.raw.owner == self.owner {
            Ok(())
        } else {
            Err(PoolError::InvalidHandle)
        }
    }
}
