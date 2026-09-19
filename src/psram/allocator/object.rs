//! Heterogeneous object pool: different `'static` types share one pool, each remembering how to
//! drop itself (spec section 17.5).
//!
//! Unlike [`super::TypedPool<T>`] (one pool per type), one [`ObjectPool`] can hold values of many
//! types at once — at the cost of a `TypeId` check on every access instead of the compiler
//! enforcing it. Prefer [`super::TypedPool<T>`] when every value has the same type.

use core::any::TypeId;
use core::mem::{align_of, size_of};

use super::arena::PsramArena;
use super::error::PoolError;
use super::handle::BlockHandle;
use super::handle::{PoolId, next_pool_id};
use super::size_class::SizeClass;

/// Reference to one allocated, type-erased value, produced by [`ObjectPool::allocate`].
///
/// Carries the same generation protection as [`BlockHandle`] (it wraps one), plus the type it was
/// constructed with: [`ObjectPool::get`]/[`ObjectPool::get_mut`] reject a mismatched `T` instead of
/// transmuting through it.
pub struct ObjectHandle {
    raw: BlockHandle,
    type_id: TypeId,
    drop_in_place: unsafe fn(*mut u8),
    owner: PoolId,
}

/// Allocates values of any `'static` type into a shared [`PsramArena`], each remembering its own
/// destructor.
///
/// Owns no arena: every method takes one explicitly, the same way [`super::TypedPool`] and the
/// rest of this crate's modules do.
pub struct ObjectPool {
    owner: PoolId,
}

impl Default for ObjectPool {
    fn default() -> Self {
        Self::new()
    }
}

impl ObjectPool {
    /// Creates a heterogeneous pool with its own handle identity.
    pub fn new() -> Self {
        Self {
            owner: next_pool_id(),
        }
    }

    /// Picks the smallest class that fits `T`, constructs it in a fresh block, and returns a
    /// handle remembering both its type and how to drop it.
    pub fn allocate<T: 'static>(
        &self,
        arena: &mut PsramArena,
        value: T,
    ) -> Result<ObjectHandle, PoolError> {
        let class = SizeClass::fit(size_of::<T>()).ok_or(PoolError::UnsupportedSize)?;
        if align_of::<T>() > class.payload_len() {
            return Err(PoolError::InvalidAlignment);
        }

        let raw = arena.acquire_for(class, self.owner)?;
        let ptr = match arena.payload_ptr(&raw) {
            Ok(ptr) => ptr.cast::<T>(),
            Err(error) => {
                arena.release_for(raw, self.owner, 4)?;
                return Err(error);
            }
        };
        // SAFETY: the class was just checked to fit `size_of::<T>()`/`align_of::<T>()`, and `raw`
        // was freshly acquired, so nothing else observes this memory yet.
        unsafe { ptr.write(value) };

        Ok(ObjectHandle {
            raw,
            type_id: TypeId::of::<T>(),
            drop_in_place: drop_as::<T>,
            owner: self.owner,
        })
    }

    /// Borrows the value behind `handle` as `T`.
    ///
    /// Fails with [`PoolError::InvalidHandle`] if `T` isn't the type `handle` was allocated with.
    pub fn get<'a, T: 'static>(
        &self,
        arena: &'a PsramArena,
        handle: &ObjectHandle,
    ) -> Result<&'a T, PoolError> {
        self.check_type::<T>(handle)?;
        self.check_owner(handle)?;
        let ptr = arena.payload_ptr(&handle.raw)?.cast::<T>();
        // SAFETY: `check_type` confirmed this block holds a live `T`.
        Ok(unsafe { &*ptr })
    }

    /// Mutably borrows the value behind `handle` as `T`. See [`Self::get`] for the type check.
    pub fn get_mut<'a, T: 'static>(
        &self,
        arena: &'a mut PsramArena,
        handle: &ObjectHandle,
    ) -> Result<&'a mut T, PoolError> {
        self.check_type::<T>(handle)?;
        self.check_owner(handle)?;
        let ptr = arena.payload_ptr(&handle.raw)?.cast::<T>();
        // SAFETY: same as `get`.
        Ok(unsafe { &mut *ptr })
    }

    /// Drops the value behind `handle` (using the destructor recorded at [`Self::allocate`] time,
    /// regardless of which `T` the caller has in scope here), then releases its block.
    pub fn free(&self, arena: &mut PsramArena, handle: ObjectHandle) -> Result<(), PoolError> {
        self.check_owner(&handle)?;
        let ptr = arena.payload_ptr(&handle.raw)?;
        // SAFETY: `ptr` addresses a live value of the type `drop_in_place` was generated for
        // (see `allocate`), not yet dropped; nothing reads it after this.
        unsafe { (handle.drop_in_place)(ptr) };
        arena.release_for(handle.raw, self.owner, 4)
    }

    fn check_type<T: 'static>(&self, handle: &ObjectHandle) -> Result<(), PoolError> {
        if handle.type_id == TypeId::of::<T>() {
            Ok(())
        } else {
            Err(PoolError::InvalidHandle)
        }
    }

    fn check_owner(&self, handle: &ObjectHandle) -> Result<(), PoolError> {
        if handle.owner == self.owner {
            Ok(())
        } else {
            Err(PoolError::InvalidHandle)
        }
    }
}

unsafe fn drop_as<T>(ptr: *mut u8) {
    // SAFETY: caller (`ObjectPool::free`) guarantees `ptr` addresses a live, not-yet-dropped `T`.
    unsafe { core::ptr::drop_in_place(ptr.cast::<T>()) };
}
