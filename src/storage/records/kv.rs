//! Typed key-value settings stored as a bounded append-only journal.

use super::{StorageCodec, ValueError};
use crate::storage::partitions::{DataPartition, PartitionError};

const ENTRY_SIZE: usize = 256;
const HEADER_SIZE: usize = 12;
const KEY_SIZE: usize = 32;
const VALUE_OFFSET: usize = HEADER_SIZE + KEY_SIZE;
const VALUE_SIZE: usize = ENTRY_SIZE - VALUE_OFFSET;
const MAGIC: [u8; 4] = *b"KV01";
const VERSION: u8 = 1;
const FLAG_DELETED: u8 = 1;

/// Failure while reading or modifying a [`KvStore`].
#[derive(Debug)]
pub enum KvError {
    /// The key is empty, exceeds 32 bytes, or contains a NUL byte.
    InvalidKey,
    /// The encoded value exceeds the fixed entry payload.
    ValueTooLarge,
    /// Stored bytes cannot be decoded as the requested typed value.
    InvalidValue,
    /// The partition has no remaining erased entry slot; compact or clear it first.
    Full,
    /// The backing data partition returned an I/O or protection error.
    Partition(PartitionError),
}

impl From<PartitionError> for KvError {
    fn from(error: PartitionError) -> Self {
        Self::Partition(error)
    }
}

impl From<ValueError> for KvError {
    fn from(error: ValueError) -> Self {
        match error {
            ValueError::TooLarge => Self::ValueTooLarge,
            ValueError::Invalid => Self::InvalidValue,
        }
    }
}

/// A small typed key-value store over one dedicated data partition.
///
/// Every `set` or `delete` appends a fixed 256-byte journal entry. A power loss before its commit
/// marker is written leaves that entry invalid while preserving previous values. Allocate at least
/// one flash erase sector to this store and call [`Self::clear`] when its bounded journal is full.
pub struct KvStore<'a, 'd> {
    partition: DataPartition<'a, 'd>,
}

impl<'a, 'd> KvStore<'a, 'd> {
    /// Creates a store over a dedicated data partition.
    pub fn new(partition: DataPartition<'a, 'd>) -> Result<Self, KvError> {
        if partition.capacity() < ENTRY_SIZE {
            return Err(KvError::Full);
        }
        Ok(Self { partition })
    }

    /// Returns the latest value stored under `key`, or `None` if it is absent or deleted.
    pub fn get<T: StorageCodec>(&mut self, key: &str) -> Result<Option<T>, KvError> {
        validate_key(key)?;
        let Some((offset, deleted)) = self.latest(key)? else {
            return Ok(None);
        };
        if deleted {
            return Ok(None);
        }
        let mut entry = [0_u8; ENTRY_SIZE];
        self.partition.read(offset, &mut entry)?;
        let length = entry[7] as usize;
        T::decode(&entry[VALUE_OFFSET..VALUE_OFFSET + length])
            .map(Some)
            .map_err(Into::into)
    }

    /// Appends a typed value under `key`.
    pub fn set<T: StorageCodec>(&mut self, key: &str, value: &T) -> Result<(), KvError> {
        validate_key(key)?;
        if T::MAX_ENCODED_SIZE > VALUE_SIZE {
            return Err(KvError::ValueTooLarge);
        }
        let mut encoded = [0_u8; VALUE_SIZE];
        let length = value.encode(&mut encoded)?;
        if length > VALUE_SIZE {
            return Err(KvError::ValueTooLarge);
        }
        self.append(key, &encoded[..length], false)
    }

    /// Appends a deletion marker for `key`. Deleting a missing key is harmless.
    pub fn delete(&mut self, key: &str) -> Result<(), KvError> {
        validate_key(key)?;
        self.append(key, &[], true)
    }

    /// Erases every key and releases all fixed journal slots.
    pub fn clear(&mut self) -> Result<(), KvError> {
        self.partition.erase(0, self.partition.capacity() as u32)?;
        Ok(())
    }

    /// Number of fixed journal slots available in this partition.
    pub fn capacity(&self) -> usize {
        self.partition.capacity() / ENTRY_SIZE
    }

    fn append(&mut self, key: &str, value: &[u8], deleted: bool) -> Result<(), KvError> {
        let offset = self.next_free_offset()?.ok_or(KvError::Full)?;
        let mut entry = [0xff_u8; ENTRY_SIZE];
        entry[4] = VERSION;
        entry[5] = if deleted { FLAG_DELETED } else { 0 };
        entry[6] = key.len() as u8;
        entry[7] = value.len() as u8;
        entry[HEADER_SIZE..HEADER_SIZE + key.len()].copy_from_slice(key.as_bytes());
        entry[VALUE_OFFSET..VALUE_OFFSET + value.len()].copy_from_slice(value);
        let checksum = checksum(&entry);
        entry[8..12].copy_from_slice(&checksum.to_le_bytes());

        // The magic marker is written last: incomplete writes never become visible as entries.
        self.partition.write(offset + 4, &entry[4..])?;
        self.partition.write(offset, &MAGIC)?;
        Ok(())
    }

    fn latest(&mut self, key: &str) -> Result<Option<(u32, bool)>, KvError> {
        let mut entry = [0_u8; ENTRY_SIZE];
        let mut latest = None;
        for index in 0..self.capacity() {
            let offset = (index * ENTRY_SIZE) as u32;
            self.partition.read(offset, &mut entry)?;
            if let Some((stored_key, deleted)) = decode_entry(&entry) {
                if stored_key == key.as_bytes() {
                    latest = Some((offset, deleted));
                }
            }
        }
        Ok(latest)
    }

    fn next_free_offset(&mut self) -> Result<Option<u32>, KvError> {
        let mut entry = [0_u8; ENTRY_SIZE];
        for index in 0..self.capacity() {
            let offset = (index * ENTRY_SIZE) as u32;
            self.partition.read(offset, &mut entry)?;
            if entry.iter().all(|byte| *byte == 0xff) {
                return Ok(Some(offset));
            }
        }
        Ok(None)
    }
}

fn validate_key(key: &str) -> Result<(), KvError> {
    if key.is_empty() || key.len() > KEY_SIZE || key.contains('\0') {
        return Err(KvError::InvalidKey);
    }
    Ok(())
}

fn decode_entry(entry: &[u8; ENTRY_SIZE]) -> Option<(&[u8], bool)> {
    if entry[..4] != MAGIC
        || entry[4] != VERSION
        || checksum(entry) != u32::from_le_bytes(entry[8..12].try_into().ok()?)
    {
        return None;
    }
    let key_length = entry[6] as usize;
    let value_length = entry[7] as usize;
    if key_length == 0 || key_length > KEY_SIZE || value_length > VALUE_SIZE {
        return None;
    }
    let key = &entry[HEADER_SIZE..HEADER_SIZE + key_length];
    core::str::from_utf8(key).ok()?;
    Some((key, entry[5] & FLAG_DELETED != 0))
}

fn checksum(entry: &[u8; ENTRY_SIZE]) -> u32 {
    entry[4..8]
        .iter()
        .chain(entry[12..].iter())
        .fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
        })
}
