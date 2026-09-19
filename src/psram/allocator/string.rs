//! Contiguous byte-string storage: a `String`-like handle backed by a [`ContiguousBlocks`] run.
//!
//! "Mode contigu" from spec section 17.1: capacity is a run of same-size blocks, so the string is
//! usable as a plain `&str`/`&[u8]` with no copy.

use core::str;

use super::arena::PsramArena;
use super::contiguous::ContiguousBlocks;
use super::error::PoolError;
use super::handle::{PoolId, next_pool_id};
use super::size_class::SizeClass;

/// Class strings are built from; a string's capacity is rounded up to a whole number of these.
const STRING_BLOCK_CLASS: SizeClass = SizeClass::Class32;

/// A byte string, up to a fixed capacity, stored contiguously in a [`PsramArena`].
pub struct StringHandle {
    run: ContiguousBlocks,
    length: usize,
}

impl StringHandle {
    /// Bytes currently pushed.
    pub fn len(&self) -> usize {
        self.length
    }

    /// Whether no bytes have been pushed yet.
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Maximum number of bytes this handle can ever hold.
    pub fn capacity(&self) -> usize {
        self.run.len()
    }
}

/// Allocates and manipulates [`StringHandle`]s directly in a [`PsramArena`].
///
/// Owns no arena: every method takes one explicitly, the same way [`super::TypedPool`] and the
/// rest of this crate's modules do.
pub struct StringPool {
    owner: PoolId,
}

impl Default for StringPool {
    fn default() -> Self {
        Self::new()
    }
}

impl StringPool {
    /// Creates a string pool with its own handle identity.
    pub fn new() -> Self {
        Self {
            owner: next_pool_id(),
        }
    }

    /// Reserves storage for a string of up to `capacity` bytes (rounded up internally to a whole
    /// number of blocks).
    pub fn allocate(
        &self,
        arena: &mut PsramArena,
        capacity: usize,
    ) -> Result<StringHandle, PoolError> {
        let block_len = STRING_BLOCK_CLASS.payload_len();
        let blocks_needed = u32::try_from(capacity.div_ceil(block_len).max(1))
            .map_err(|_| PoolError::UnsupportedSize)?;
        let run = arena.acquire_contiguous_for(STRING_BLOCK_CLASS, blocks_needed, self.owner)?;
        Ok(StringHandle { run, length: 0 })
    }

    /// Appends `text`, if it fits in the remaining capacity.
    pub fn push_str(
        &self,
        arena: &mut PsramArena,
        handle: &mut StringHandle,
        text: &str,
    ) -> Result<(), PoolError> {
        self.validate_owner(handle)?;
        let bytes = text.as_bytes();
        arena.write_contiguous(&handle.run, handle.length, bytes)?;
        handle.length += bytes.len();
        Ok(())
    }

    /// Discards every pushed byte without releasing the underlying storage.
    pub fn clear(&self, handle: &mut StringHandle) -> Result<(), PoolError> {
        self.validate_owner(handle)?;
        handle.length = 0;
        Ok(())
    }

    /// Borrows the pushed bytes.
    pub fn as_bytes<'a>(
        &self,
        arena: &'a PsramArena,
        handle: &StringHandle,
    ) -> Result<&'a [u8], PoolError> {
        self.validate_owner(handle)?;
        let ptr = arena.contiguous_payload_ptr(&handle.run)?;
        // SAFETY: `ptr` addresses `handle.run`'s exclusive payload; `push_str` never writes past
        // `handle.length`, so this range is always initialized.
        Ok(unsafe { core::slice::from_raw_parts(ptr, handle.length) })
    }

    /// Borrows the pushed bytes as `str`.
    pub fn as_str<'a>(
        &self,
        arena: &'a PsramArena,
        handle: &StringHandle,
    ) -> Result<&'a str, PoolError> {
        let bytes = self.as_bytes(arena, handle)?;
        // `push_str` only ever appends whole `&str` fragments, so their concatenation is always
        // valid UTF-8.
        Ok(str::from_utf8(bytes).expect("StringPool only ever pushes whole &str fragments"))
    }

    /// Releases `handle`'s storage back to `arena`.
    pub fn free(&self, arena: &mut PsramArena, handle: StringHandle) -> Result<(), PoolError> {
        self.validate_owner(&handle)?;
        arena.release_contiguous(handle.run)
    }

    fn validate_owner(&self, handle: &StringHandle) -> Result<(), PoolError> {
        if handle.run.owner == self.owner {
            Ok(())
        } else {
            Err(PoolError::InvalidHandle)
        }
    }
}
