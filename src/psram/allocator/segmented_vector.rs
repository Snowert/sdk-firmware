//! Non-contiguous, chunked typed vector from spec section 17.2.

use core::marker::PhantomData;
use core::mem::{align_of, size_of};

use super::arena::PsramArena;
use super::error::PoolError;
use super::handle::{BlockHandle, PoolId, next_pool_id};
use super::size_class::SizeClass;

/// A growable vector split across at most `MAX_CHUNKS` independently allocated blocks.
///
/// Unlike [`super::ContiguousVector`], growth does not require a larger contiguous run. The
/// tradeoff is that the vector cannot expose one contiguous slice.
pub struct SegmentedVector<T, const MAX_CHUNKS: usize> {
    chunks: [Option<BlockHandle>; MAX_CHUNKS],
    len: usize,
    chunk_len: usize,
    class: SizeClass,
    owner: PoolId,
    marker: PhantomData<T>,
}

impl<T, const MAX_CHUNKS: usize> SegmentedVector<T, MAX_CHUNKS> {
    /// Creates an empty vector whose chunks hold `chunk_len` elements each.
    pub fn new(chunk_len: usize) -> Result<Self, PoolError> {
        if chunk_len == 0 || MAX_CHUNKS == 0 {
            return Err(PoolError::InvalidArena);
        }
        let bytes = chunk_len
            .checked_mul(size_of::<T>())
            .ok_or(PoolError::UnsupportedSize)?
            .max(1);
        let class = SizeClass::fit(bytes).ok_or(PoolError::UnsupportedSize)?;
        if align_of::<T>() > class.payload_len() {
            return Err(PoolError::InvalidAlignment);
        }
        Ok(Self {
            chunks: [None; MAX_CHUNKS],
            len: 0,
            chunk_len,
            class,
            owner: next_pool_id(),
            marker: PhantomData,
        })
    }

    /// Number of initialized elements.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the vector contains no initialized elements.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Maximum number of elements before `push` returns [`PoolError::OutOfMemory`].
    pub fn capacity(&self) -> usize {
        self.chunk_len.saturating_mul(MAX_CHUNKS)
    }

    /// Appends an element, allocating another chunk when the current one is full.
    pub fn push(&mut self, arena: &mut PsramArena, value: T) -> Result<(), PoolError> {
        let chunk_index = self.len / self.chunk_len;
        if chunk_index >= MAX_CHUNKS {
            return Err(PoolError::OutOfMemory);
        }
        if self.chunks[chunk_index].is_none() {
            let handle = arena.acquire_for(self.class, self.owner)?;
            if let Err(error) = arena.payload_ptr(&handle) {
                arena.release_for(handle, self.owner, 4)?;
                return Err(error);
            }
            self.chunks[chunk_index] = Some(handle);
        }
        let handle = self.chunks[chunk_index].ok_or(PoolError::InvalidHandle)?;
        let ptr = arena.payload_ptr(&handle)?.cast::<T>();
        // SAFETY: the chunk class was sized for `chunk_len` elements and this slot is new.
        unsafe { ptr.add(self.len % self.chunk_len).write(value) };
        self.len += 1;
        Ok(())
    }

    /// Borrows an initialized element.
    pub fn get<'a>(&self, arena: &'a PsramArena, index: usize) -> Result<&'a T, PoolError> {
        if index >= self.len {
            return Err(PoolError::OutOfBounds);
        }
        let handle = self.chunks[index / self.chunk_len].ok_or(PoolError::InvalidHandle)?;
        if handle.owner != self.owner {
            return Err(PoolError::InvalidHandle);
        }
        let ptr = arena.payload_ptr(&handle)?.cast::<T>();
        // SAFETY: `index < len`, so the element was initialized by `push`.
        Ok(unsafe { &*ptr.add(index % self.chunk_len) })
    }

    /// Mutably borrows an initialized element.
    pub fn get_mut<'a>(
        &self,
        arena: &'a mut PsramArena,
        index: usize,
    ) -> Result<&'a mut T, PoolError> {
        if index >= self.len {
            return Err(PoolError::OutOfBounds);
        }
        let handle = self.chunks[index / self.chunk_len].ok_or(PoolError::InvalidHandle)?;
        if handle.owner != self.owner {
            return Err(PoolError::InvalidHandle);
        }
        let ptr = arena.payload_ptr(&handle)?.cast::<T>();
        // SAFETY: `index < len`, so the element was initialized by `push`.
        Ok(unsafe { &mut *ptr.add(index % self.chunk_len) })
    }

    /// Removes and returns the last element.
    pub fn pop(&mut self, arena: &mut PsramArena) -> Result<Option<T>, PoolError> {
        if self.len == 0 {
            return Ok(None);
        }
        self.len -= 1;
        let chunk_index = self.len / self.chunk_len;
        let handle = self.chunks[chunk_index].ok_or(PoolError::InvalidHandle)?;
        let ptr = arena.payload_ptr(&handle)?.cast::<T>();
        // SAFETY: the decremented length identifies the last initialized element.
        let value = unsafe { ptr.add(self.len % self.chunk_len).read() };
        if self.len.is_multiple_of(self.chunk_len) {
            let handle = self.chunks[chunk_index]
                .take()
                .ok_or(PoolError::InvalidHandle)?;
            arena.release_for(handle, self.owner, 4)?;
        }
        Ok(Some(value))
    }

    /// Drops all initialized elements and releases every allocated chunk.
    pub fn free(mut self, arena: &mut PsramArena) -> Result<(), PoolError> {
        while self.pop(arena)?.is_some() {}
        Ok(())
    }
}
