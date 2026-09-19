//! Contiguous, growable-up-to-capacity typed array, backed by a [`ContiguousBlocks`] run.
//!
//! `ContiguousVector<T>` and its chunked counterpart [`super::SegmentedVector`] from spec section
//! 17.2.

use core::marker::PhantomData;
use core::mem::{align_of, size_of};

use super::arena::PsramArena;
use super::contiguous::ContiguousBlocks;
use super::error::PoolError;
use super::handle::{PoolId, next_pool_id};
use super::size_class::SizeClass;

/// Growable contiguous array of `T`, stored directly in a [`PsramArena`].
///
/// Owns no arena: every method takes one explicitly, the same way [`super::TypedPool`] and the
/// rest of this crate's modules do. Elements are constructed/destroyed in place, the same way
/// [`super::TypedPool`] handles a single `T`.
pub struct ContiguousVector<T> {
    run: ContiguousBlocks,
    len: usize,
    capacity: usize,
    owner: PoolId,
    marker: PhantomData<T>,
}

impl<T> ContiguousVector<T> {
    /// Reserves contiguous storage for up to `capacity` elements.
    ///
    /// Fails with [`PoolError::InvalidAlignment`] if no class can guarantee `T`'s alignment, or
    /// with [`PoolError::NoContiguousRun`] if `capacity * size_of::<T>()` doesn't fit in one
    /// contiguous run right now (see [`super::ClassStats::largest_free_run`]).
    pub fn new(arena: &mut PsramArena, capacity: usize) -> Result<Self, PoolError> {
        let unit = SizeClass::fit(align_of::<T>()).ok_or(PoolError::InvalidAlignment)?;
        let total_bytes = capacity
            .checked_mul(size_of::<T>())
            .ok_or(PoolError::UnsupportedSize)?;
        let blocks_needed = u32::try_from(total_bytes.div_ceil(unit.payload_len()).max(1))
            .map_err(|_| PoolError::UnsupportedSize)?;
        let owner = next_pool_id();
        let run = arena.acquire_contiguous_for(unit, blocks_needed, owner)?;
        Ok(Self {
            run,
            len: 0,
            capacity,
            owner,
            marker: PhantomData,
        })
    }

    /// Number of elements currently pushed.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether no elements have been pushed yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Maximum number of elements this vector can ever hold.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Ensures room for `additional` more elements, growing geometrically when necessary.
    pub fn reserve(&mut self, arena: &mut PsramArena, additional: usize) -> Result<(), PoolError> {
        let required = self
            .len
            .checked_add(additional)
            .ok_or(PoolError::UnsupportedSize)?;
        if required <= self.capacity {
            return Ok(());
        }
        let doubled = self.capacity.saturating_mul(2);
        self.grow(arena, required.max(doubled).max(1))
    }

    /// Moves the initialized elements into a new contiguous run with `new_capacity` slots.
    pub fn grow(&mut self, arena: &mut PsramArena, new_capacity: usize) -> Result<(), PoolError> {
        if new_capacity <= self.capacity {
            return Ok(());
        }
        let old_ptr = arena.contiguous_payload_ptr(&self.run)?.cast::<T>();
        let unit = SizeClass::fit(align_of::<T>()).ok_or(PoolError::InvalidAlignment)?;
        let total_bytes = new_capacity
            .checked_mul(size_of::<T>())
            .ok_or(PoolError::UnsupportedSize)?;
        let blocks_needed = u32::try_from(total_bytes.div_ceil(unit.payload_len()).max(1))
            .map_err(|_| PoolError::UnsupportedSize)?;
        let new_run = arena.acquire_contiguous_for(unit, blocks_needed, self.owner)?;
        let new_ptr = arena.contiguous_payload_ptr(&new_run)?.cast::<T>();
        for index in 0..self.len {
            // SAFETY: both runs are valid for the initialized elements; each element is moved once.
            unsafe { new_ptr.add(index).write(old_ptr.add(index).read()) };
        }
        let old_run = self.run;
        self.run = new_run;
        self.capacity = new_capacity;
        arena.release_contiguous(old_run)
    }

    /// Appends `value`, if under capacity.
    pub fn push(&mut self, arena: &mut PsramArena, value: T) -> Result<(), PoolError> {
        self.validate_owner()?;
        if self.len >= self.capacity {
            self.reserve(arena, 1)?;
        }
        let ptr = arena.contiguous_payload_ptr(&self.run)?.cast::<T>();
        // SAFETY: `new()` sized the run for `capacity` elements of `T`, correctly aligned; `len`
        // is always within `capacity`, and slots at or beyond `len` are never otherwise read.
        unsafe { ptr.add(self.len).write(value) };
        self.len += 1;
        Ok(())
    }

    /// Removes and returns the last element, if any.
    pub fn pop(&mut self, arena: &mut PsramArena) -> Result<Option<T>, PoolError> {
        self.validate_owner()?;
        if self.len == 0 {
            return Ok(None);
        }
        let ptr = arena.contiguous_payload_ptr(&self.run)?.cast::<T>();
        self.len -= 1;
        // SAFETY: index `len` (after decrementing) was written by `push` and not yet read out.
        Ok(Some(unsafe { ptr.add(self.len).read() }))
    }

    /// Borrows the element at `index`.
    pub fn get<'a>(&self, arena: &'a PsramArena, index: usize) -> Result<&'a T, PoolError> {
        self.validate_owner()?;
        if index >= self.len {
            return Err(PoolError::OutOfBounds);
        }
        let ptr = arena.contiguous_payload_ptr(&self.run)?.cast::<T>();
        // SAFETY: `index < self.len`, so this slot was written by `push` and not yet popped.
        Ok(unsafe { &*ptr.add(index) })
    }

    /// Mutably borrows the element at `index`.
    pub fn get_mut<'a>(
        &self,
        arena: &'a mut PsramArena,
        index: usize,
    ) -> Result<&'a mut T, PoolError> {
        self.validate_owner()?;
        if index >= self.len {
            return Err(PoolError::OutOfBounds);
        }
        let ptr = arena.contiguous_payload_ptr(&self.run)?.cast::<T>();
        // SAFETY: same as `get`.
        Ok(unsafe { &mut *ptr.add(index) })
    }

    /// Drops every remaining element, then releases the underlying run back to `arena`.
    pub fn free(mut self, arena: &mut PsramArena) -> Result<(), PoolError> {
        self.validate_owner()?;
        while self.pop(arena)?.is_some() {}
        arena.release_contiguous(self.run)
    }

    fn validate_owner(&self) -> Result<(), PoolError> {
        if self.run.owner == self.owner {
            Ok(())
        } else {
            Err(PoolError::InvalidHandle)
        }
    }
}
