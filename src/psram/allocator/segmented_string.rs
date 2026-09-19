//! Chunked (non-contiguous) byte-string storage: spec section 17.1's "mode segmente".
//!
//! Unlike [`super::StringPool`], this never needs one large contiguous run — useful for long or
//! growing text (logs, application histories) where reserving a contiguous run up front would be
//! wasteful or might fail under fragmentation. The cost: no direct `&str` over the whole string,
//! only per-chunk access or a copy via [`SegmentedString::copy_to`].

use super::arena::PsramArena;
use super::error::PoolError;
use super::handle::BlockHandle;
use super::handle::{PoolId, next_pool_id};
use super::size_class::SizeClass;

/// A byte string split across up to `MAX_CHUNKS` same-size, independently allocated blocks.
///
/// Owns no arena: every method takes one explicitly, the same way [`super::TypedPool`] and the
/// rest of this crate's modules do.
pub struct SegmentedString<const MAX_CHUNKS: usize> {
    chunks: [Option<BlockHandle>; MAX_CHUNKS],
    chunk_count: usize,
    length: usize,
    class: SizeClass,
    owner: PoolId,
}

impl<const MAX_CHUNKS: usize> SegmentedString<MAX_CHUNKS> {
    /// Creates an empty string that allocates `class`-sized chunks as text is pushed.
    pub fn new(class: SizeClass) -> Self {
        Self {
            chunks: [None; MAX_CHUNKS],
            chunk_count: 0,
            length: 0,
            class,
            owner: next_pool_id(),
        }
    }

    /// Bytes currently pushed, across every chunk.
    pub fn len(&self) -> usize {
        self.length
    }

    /// Whether no bytes have been pushed yet.
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Appends `text`, allocating new chunks as needed.
    ///
    /// Fails with [`PoolError::OutOfMemory`] if `MAX_CHUNKS` would be exceeded.
    pub fn push_str(&mut self, arena: &mut PsramArena, text: &str) -> Result<(), PoolError> {
        let chunk_len = self.class.payload_len();
        let new_length = self
            .length
            .checked_add(text.len())
            .ok_or(PoolError::UnsupportedSize)?;
        let required_chunks = new_length.div_ceil(chunk_len);
        if required_chunks > MAX_CHUNKS {
            return Err(PoolError::OutOfMemory);
        }
        let mut remaining = text.as_bytes();
        while !remaining.is_empty() {
            let used_in_last = self.length % chunk_len;
            if self.chunk_count == 0 || used_in_last == 0 {
                if self.chunk_count == MAX_CHUNKS {
                    return Err(PoolError::OutOfMemory);
                }
                self.chunks[self.chunk_count] = Some(arena.acquire_for(self.class, self.owner)?);
                self.chunk_count += 1;
            }

            let handle = self.chunks[self.chunk_count - 1].expect("just ensured a chunk exists");
            if handle.owner != self.owner {
                return Err(PoolError::InvalidHandle);
            }
            let space = chunk_len - used_in_last;
            let take = remaining.len().min(space);
            arena.write(&handle, used_in_last, &remaining[..take])?;
            self.length += take;
            remaining = &remaining[take..];
        }
        Ok(())
    }

    /// Calls `f` once per chunk, in order, with that chunk's pushed bytes (no copy).
    pub fn for_each_chunk(
        &self,
        arena: &PsramArena,
        mut f: impl FnMut(&[u8]),
    ) -> Result<(), PoolError> {
        let chunk_len = self.class.payload_len();
        let mut remaining = self.length;
        for slot in &self.chunks[..self.chunk_count] {
            let handle = slot.expect("chunk_count only counts populated slots");
            if handle.owner != self.owner {
                return Err(PoolError::InvalidHandle);
            }
            let this_chunk_len = remaining.min(chunk_len);
            let ptr = arena.payload_ptr(&handle)?;
            // SAFETY: `ptr` addresses this chunk's block, and `this_chunk_len` bytes of it were
            // written by `push_str` (chunks before the last are always fully written).
            f(unsafe { core::slice::from_raw_parts(ptr, this_chunk_len) });
            remaining -= this_chunk_len;
        }
        Ok(())
    }

    /// Copies every pushed byte into `output`, which must be at least [`Self::len`] long.
    /// Returns the number of bytes copied.
    pub fn copy_to(&self, arena: &PsramArena, output: &mut [u8]) -> Result<usize, PoolError> {
        if output.len() < self.length {
            return Err(PoolError::OutOfBounds);
        }
        let mut offset = 0;
        self.for_each_chunk(arena, |chunk| {
            output[offset..offset + chunk.len()].copy_from_slice(chunk);
            offset += chunk.len();
        })?;
        Ok(self.length)
    }

    /// Releases every chunk back to `arena`.
    pub fn free(mut self, arena: &mut PsramArena) -> Result<(), PoolError> {
        for slot in &mut self.chunks[..self.chunk_count] {
            if let Some(handle) = slot.take() {
                if handle.owner != self.owner {
                    return Err(PoolError::InvalidHandle);
                }
                arena.release_for(handle, self.owner, 4)?;
            }
        }
        Ok(())
    }
}
