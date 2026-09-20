//! Typed numeric record tables stored as a bounded append-only journal.

use super::{StorageCodec, ValueError};
use crate::storage::partitions::{DataPartition, PartitionError};

const ENTRY_SIZE: usize = 256;
const HEADER_SIZE: usize = 16;
const PAYLOAD_SIZE: usize = ENTRY_SIZE - HEADER_SIZE;
const MAGIC: [u8; 4] = *b"TB01";
const VERSION: u8 = 1;
const FLAG_DELETED: u8 = 1;

/// A typed record format suitable for a [`RecordTable`].
///
/// This is an alias trait over [`StorageCodec`], provided to make table declarations communicate
/// their intent. Implementing `StorageCodec` automatically implements this trait.
pub trait RecordCodec: StorageCodec {}

impl<T: StorageCodec> RecordCodec for T {}

/// Failure while reading or modifying a [`RecordTable`].
#[derive(Debug)]
pub enum RecordError {
    /// The record encoding exceeds the fixed entry payload.
    ValueTooLarge,
    /// Stored bytes cannot be decoded as the requested typed record.
    InvalidValue,
    /// No record with this numeric identifier exists.
    Missing,
    /// A record with this numeric identifier already exists.
    AlreadyExists,
    /// The partition has no remaining erased entry slot; compact or clear it first.
    Full,
    /// The backing data partition returned an I/O or protection error.
    Partition(PartitionError),
}

impl From<PartitionError> for RecordError {
    fn from(error: PartitionError) -> Self {
        Self::Partition(error)
    }
}

impl From<ValueError> for RecordError {
    fn from(error: ValueError) -> Self {
        match error {
            ValueError::TooLarge => Self::ValueTooLarge,
            ValueError::Invalid => Self::InvalidValue,
        }
    }
}

/// A typed table keyed by `u32` identifiers.
///
/// `insert`, `update`, `upsert`, and `delete` append fixed 256-byte journal entries. Reads scan
/// the bounded journal and select the newest valid entry for an identifier. The commit marker is
/// written last, so an interrupted write leaves older records readable.
pub struct RecordTable<'a, 'd> {
    partition: DataPartition<'a, 'd>,
}

impl<'a, 'd> RecordTable<'a, 'd> {
    /// Creates a table over a dedicated writable data partition.
    pub fn new(partition: DataPartition<'a, 'd>) -> Result<Self, RecordError> {
        if partition.capacity() < ENTRY_SIZE {
            return Err(RecordError::Full);
        }
        Ok(Self { partition })
    }

    /// Inserts `value` only when `id` is not already present.
    pub fn insert<T: RecordCodec>(&mut self, id: u32, value: &T) -> Result<(), RecordError> {
        if self.contains(id)? {
            return Err(RecordError::AlreadyExists);
        }
        self.append_value(id, value, false)
    }

    /// Replaces an existing record.
    pub fn update<T: RecordCodec>(&mut self, id: u32, value: &T) -> Result<(), RecordError> {
        if !self.contains(id)? {
            return Err(RecordError::Missing);
        }
        self.append_value(id, value, false)
    }

    /// Inserts or replaces a record without a separate lookup in application code.
    pub fn upsert<T: RecordCodec>(&mut self, id: u32, value: &T) -> Result<(), RecordError> {
        self.append_value(id, value, false)
    }

    /// Reads the newest record for `id` as type `T`.
    pub fn get<T: RecordCodec>(&mut self, id: u32) -> Result<Option<T>, RecordError> {
        let Some((offset, deleted)) = self.latest(id)? else {
            return Ok(None);
        };
        if deleted {
            return Ok(None);
        }
        let mut entry = [0_u8; ENTRY_SIZE];
        self.partition.read(offset, &mut entry)?;
        let length = entry[10] as usize;
        T::decode(&entry[HEADER_SIZE..HEADER_SIZE + length])
            .map(Some)
            .map_err(Into::into)
    }

    /// Appends a deletion marker for `id`. Deleting a missing record is harmless.
    pub fn delete(&mut self, id: u32) -> Result<(), RecordError> {
        self.append(id, &[], true)
    }

    /// Erases every record and releases all fixed journal slots.
    pub fn clear(&mut self) -> Result<(), RecordError> {
        self.partition.erase(0, self.partition.capacity() as u32)?;
        Ok(())
    }

    /// Number of fixed journal slots available in this partition.
    pub fn capacity(&self) -> usize {
        self.partition.capacity() / ENTRY_SIZE
    }

    fn append_value<T: RecordCodec>(
        &mut self,
        id: u32,
        value: &T,
        deleted: bool,
    ) -> Result<(), RecordError> {
        if T::MAX_ENCODED_SIZE > PAYLOAD_SIZE {
            return Err(RecordError::ValueTooLarge);
        }
        let mut payload = [0_u8; PAYLOAD_SIZE];
        let length = value.encode(&mut payload)?;
        if length > PAYLOAD_SIZE {
            return Err(RecordError::ValueTooLarge);
        }
        self.append(id, &payload[..length], deleted)
    }

    fn append(&mut self, id: u32, payload: &[u8], deleted: bool) -> Result<(), RecordError> {
        let offset = self.next_free_offset()?.ok_or(RecordError::Full)?;
        let mut entry = [0xff_u8; ENTRY_SIZE];
        entry[4] = VERSION;
        entry[5] = if deleted { FLAG_DELETED } else { 0 };
        entry[6..10].copy_from_slice(&id.to_le_bytes());
        entry[10] = payload.len() as u8;
        entry[HEADER_SIZE..HEADER_SIZE + payload.len()].copy_from_slice(payload);
        let checksum = checksum(&entry);
        entry[12..16].copy_from_slice(&checksum.to_le_bytes());

        self.partition.write(offset + 4, &entry[4..])?;
        self.partition.write(offset, &MAGIC)?;
        Ok(())
    }

    fn contains(&mut self, id: u32) -> Result<bool, RecordError> {
        Ok(self.latest(id)?.is_some_and(|(_, deleted)| !deleted))
    }

    fn latest(&mut self, id: u32) -> Result<Option<(u32, bool)>, RecordError> {
        let mut entry = [0_u8; ENTRY_SIZE];
        let mut latest = None;
        for index in 0..self.capacity() {
            let offset = (index * ENTRY_SIZE) as u32;
            self.partition.read(offset, &mut entry)?;
            if let Some((stored_id, deleted)) = decode_entry(&entry) {
                if stored_id == id {
                    latest = Some((offset, deleted));
                }
            }
        }
        Ok(latest)
    }

    fn next_free_offset(&mut self) -> Result<Option<u32>, RecordError> {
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

fn decode_entry(entry: &[u8; ENTRY_SIZE]) -> Option<(u32, bool)> {
    if entry[..4] != MAGIC
        || entry[4] != VERSION
        || checksum(entry) != u32::from_le_bytes(entry[12..16].try_into().ok()?)
    {
        return None;
    }
    let length = entry[10] as usize;
    if length > PAYLOAD_SIZE {
        return None;
    }
    Some((
        u32::from_le_bytes(entry[6..10].try_into().ok()?),
        entry[5] & FLAG_DELETED != 0,
    ))
}

fn checksum(entry: &[u8; ENTRY_SIZE]) -> u32 {
    entry[4..12]
        .iter()
        .chain(entry[16..].iter())
        .fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
        })
}
