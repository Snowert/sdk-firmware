//! Hash map with SRAM-resident bucket tables and non-contiguous entries via [`TypedPool`] (spec
//! section 17.3, open-addressing variant).
//!
//! Rehashing is explicit because bucket metadata lives in caller-provided SRAM; use
//! [`MapPool::insert_growing`] when the firmware has a larger SRAM bucket table ready.

use core::hash::{Hash, Hasher};

use super::arena::PsramArena;
use super::error::PoolError;
use super::typed::{TypedHandle, TypedPool};

/// One bucket slot: empty, a tombstone left by [`MapPool::remove`], or occupied.
pub enum Slot<K, V> {
    /// Never occupied, or the table was reset. Probing stops here.
    Empty,
    /// Occupied once, now removed. Probing continues past it (unlike [`Slot::Empty`]), since a
    /// later-inserted key may have probed past this slot when it was still occupied.
    Tombstone,
    /// Holds one key/value entry, stored in the pool's [`TypedPool`].
    Occupied(TypedHandle<(K, V)>),
}

impl<K, V> Slot<K, V> {
    /// An empty slot, for initializing bucket storage (e.g. `core::array::from_fn(|_| Slot::empty())`).
    pub const fn empty() -> Self {
        Self::Empty
    }
}

/// Hash map storing entries in a [`PsramArena`] with caller-managed SRAM buckets.
///
/// Owns no arena: every method takes one explicitly, the same way [`TypedPool`] and the rest of
/// this crate's modules do. `K`/`V` are stored together as one [`TypedPool<(K, V)>`] entry per
/// occupied bucket, so they follow the same size-class/alignment rules as any other typed pool.
pub struct MapPool<'a, K, V> {
    buckets: &'a mut [Slot<K, V>],
    entries: TypedPool<(K, V)>,
}

impl<'a, K: Eq + Hash, V> MapPool<'a, K, V> {
    /// Uses `buckets` as the initial bucket table (its length is the initial map capacity).
    pub fn new(buckets: &'a mut [Slot<K, V>]) -> Result<Self, PoolError> {
        if buckets.is_empty() {
            return Err(PoolError::InvalidArena);
        }
        Ok(Self {
            buckets,
            entries: TypedPool::new()?,
        })
    }

    /// Rebuilds the bucket table in a larger or otherwise caller-selected SRAM slice.
    ///
    /// Entries remain in their existing PSRAM blocks; only the bucket handles are redistributed.
    /// The new slice must be initialized with [`Slot::empty`]. Rehashing also removes tombstones.
    pub fn rehash(
        &mut self,
        arena: &PsramArena,
        new_buckets: &'a mut [Slot<K, V>],
    ) -> Result<(), PoolError> {
        if new_buckets.is_empty() {
            return Err(PoolError::InvalidArena);
        }
        if new_buckets.iter().any(|slot| !matches!(slot, Slot::Empty)) {
            return Err(PoolError::InvalidArena);
        }

        let mut occupied = 0usize;
        for slot in self.buckets.iter() {
            if let Slot::Occupied(handle) = slot {
                self.entries.get(arena, handle)?;
                occupied += 1;
            }
        }
        if occupied > new_buckets.len() {
            return Err(PoolError::OutOfMemory);
        }

        let old_buckets = core::mem::take(&mut self.buckets);
        for slot in old_buckets.iter() {
            let Slot::Occupied(handle) = slot else {
                continue;
            };
            let key = &self.entries.get(arena, handle)?.0;
            let capacity = new_buckets.len();
            let start = (hash_of(key) as usize) % capacity;
            let mut placed = false;
            for probe in 0..capacity {
                let index = (start + probe) % capacity;
                if matches!(new_buckets[index], Slot::Empty) {
                    new_buckets[index] = Slot::Occupied(*handle);
                    placed = true;
                    break;
                }
            }
            if !placed {
                self.buckets = old_buckets;
                return Err(PoolError::OutOfMemory);
            }
        }
        self.buckets = new_buckets;
        Ok(())
    }

    /// Inserts an entry, rehashing into `new_buckets` first when the current table has no slot.
    pub fn insert_growing(
        &mut self,
        arena: &mut PsramArena,
        key: K,
        value: V,
        new_buckets: &'a mut [Slot<K, V>],
    ) -> Result<Option<V>, PoolError> {
        if self.find(arena, &key)?.is_none()
            && self
                .buckets
                .iter()
                .all(|slot| matches!(slot, Slot::Occupied(_)))
        {
            self.rehash(arena, new_buckets)?;
        }
        self.insert(arena, key, value)
    }

    /// Inserts `key`/`value`, returning the previous value if `key` was already present.
    ///
    /// Fails with [`PoolError::OutOfMemory`] if every bucket is occupied or tombstoned (no empty
    /// slot to end the probe sequence).
    pub fn insert(
        &mut self,
        arena: &mut PsramArena,
        key: K,
        value: V,
    ) -> Result<Option<V>, PoolError> {
        let capacity = self.buckets.len();
        let start = (hash_of(&key) as usize) % capacity;
        let mut first_tombstone = None;

        for probe in 0..capacity {
            let index = (start + probe) % capacity;
            match &self.buckets[index] {
                Slot::Empty => {
                    let target = first_tombstone.unwrap_or(index);
                    let handle = self.entries.allocate(arena, (key, value))?;
                    self.buckets[target] = Slot::Occupied(handle);
                    return Ok(None);
                }
                Slot::Tombstone => {
                    first_tombstone.get_or_insert(index);
                }
                Slot::Occupied(handle) => {
                    let handle = *handle;
                    if self.entries.get(arena, &handle)?.0 == key {
                        let old_value =
                            core::mem::replace(&mut self.entries.get_mut(arena, &handle)?.1, value);
                        return Ok(Some(old_value));
                    }
                }
            }
        }
        if let Some(target) = first_tombstone {
            let handle = self.entries.allocate(arena, (key, value))?;
            self.buckets[target] = Slot::Occupied(handle);
            return Ok(None);
        }
        Err(PoolError::OutOfMemory)
    }

    /// Borrows the value for `key`, if present.
    pub fn get<'r>(&self, arena: &'r PsramArena, key: &K) -> Result<Option<&'r V>, PoolError>
    where
        K: 'r,
    {
        match self.find(arena, key)? {
            Some(handle) => Ok(Some(&self.entries.get(arena, &handle)?.1)),
            None => Ok(None),
        }
    }

    /// Mutably borrows the value for `key`, if present.
    pub fn get_mut<'r>(
        &self,
        arena: &'r mut PsramArena,
        key: &K,
    ) -> Result<Option<&'r mut V>, PoolError>
    where
        K: 'r,
    {
        let handle = match self.find(&*arena, key)? {
            Some(handle) => handle,
            None => return Ok(None),
        };
        Ok(Some(&mut self.entries.get_mut(arena, &handle)?.1))
    }

    /// Removes `key`, returning the key and value if it was present.
    pub fn remove(&mut self, arena: &mut PsramArena, key: &K) -> Result<Option<(K, V)>, PoolError> {
        let capacity = self.buckets.len();
        let start = (hash_of(key) as usize) % capacity;

        for probe in 0..capacity {
            let index = (start + probe) % capacity;
            match &self.buckets[index] {
                Slot::Empty => return Ok(None),
                Slot::Tombstone => {}
                Slot::Occupied(handle) => {
                    let handle = *handle;
                    if &self.entries.get(arena, &handle)?.0 == key {
                        let entry = self.entries.take(arena, handle)?;
                        self.buckets[index] = Slot::Tombstone;
                        return Ok(Some(entry));
                    }
                }
            }
        }
        Ok(None)
    }

    fn find(&self, arena: &PsramArena, key: &K) -> Result<Option<TypedHandle<(K, V)>>, PoolError> {
        let capacity = self.buckets.len();
        let start = (hash_of(key) as usize) % capacity;

        for probe in 0..capacity {
            let index = (start + probe) % capacity;
            match &self.buckets[index] {
                Slot::Empty => return Ok(None),
                Slot::Tombstone => {}
                Slot::Occupied(handle) => {
                    if &self.entries.get(arena, handle)?.0 == key {
                        return Ok(Some(*handle));
                    }
                }
            }
        }
        Ok(None)
    }
}

fn hash_of<K: Hash>(key: &K) -> u64 {
    let mut hasher = FnvHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

/// Minimal FNV-1a hasher: `core` has no `Hasher` implementation of its own (the standard library's
/// `DefaultHasher` needs `std`), so this crate provides a tiny one instead of pulling in a hashing
/// dependency for one function.
struct FnvHasher(u64);

impl Default for FnvHasher {
    fn default() -> Self {
        Self(0xcbf29ce484222325)
    }
}

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}
