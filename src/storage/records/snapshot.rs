//! Two-bank typed snapshots with persistent rollback.

use super::{StorageCodec, ValueError};
use crate::storage::partitions::{DataPartition, PartitionError};

const HEADER_SIZE: usize = 16;
const MAGIC: [u8; 4] = *b"SN01";
const VERSION: u8 = 1;

/// Failure while reading, committing, or rolling back a [`SnapshotStore`].
#[derive(Debug)]
pub enum SnapshotError {
    /// The supplied value does not fit in the store's configured bounded payload.
    ValueTooLarge,
    /// Stored bytes cannot be decoded as the requested typed value.
    InvalidValue,
    /// The partition cannot be split into two equally sized erase-aligned banks.
    InvalidLayout,
    /// No previously committed snapshot is available to restore.
    NoRollback,
    /// The backing data partition returned an I/O or protection error.
    Partition(PartitionError),
}

impl From<PartitionError> for SnapshotError {
    fn from(error: PartitionError) -> Self {
        Self::Partition(error)
    }
}

impl From<ValueError> for SnapshotError {
    fn from(error: ValueError) -> Self {
        match error {
            ValueError::TooLarge => Self::ValueTooLarge,
            ValueError::Invalid => Self::InvalidValue,
        }
    }
}

/// Stores one current typed state plus its immediately preceding committed state.
///
/// A snapshot partition is split into two erase-aligned banks. `save` writes and commits the
/// inactive bank before it becomes current, so a power loss preserves the old committed value.
/// [`Self::rollback`] promotes the preceding bank as a new commit, allowing repeated toggling
/// between the two most recent states. `MAX_BYTES` is the largest encoded application state.
pub struct SnapshotStore<'a, 'd, const MAX_BYTES: usize> {
    partition: DataPartition<'a, 'd>,
}

impl<'a, 'd, const MAX_BYTES: usize> SnapshotStore<'a, 'd, MAX_BYTES> {
    /// Opens a two-bank snapshot store over a dedicated data partition.
    pub fn new(partition: DataPartition<'a, 'd>) -> Result<Self, SnapshotError> {
        let erase_size = DataPartition::erase_size();
        let bank_size = partition.capacity() / 2;
        if partition.capacity() < erase_size * 2
            || partition.capacity() % 2 != 0
            || bank_size % erase_size != 0
            || MAX_BYTES > bank_size.saturating_sub(HEADER_SIZE)
        {
            return Err(SnapshotError::InvalidLayout);
        }
        Ok(Self { partition })
    }

    /// Loads the current committed state, or `None` when both banks are erased or invalid.
    pub fn load<T: StorageCodec>(&mut self) -> Result<Option<T>, SnapshotError> {
        let Some(bank) = self.current_bank()? else {
            return Ok(None);
        };
        self.decode_bank(bank).map(Some)
    }

    /// Commits `value` to the inactive bank while preserving the current value for rollback.
    ///
    /// Re-saving identical encoded bytes performs no flash erase or write.
    pub fn save<T: StorageCodec>(&mut self, value: &T) -> Result<(), SnapshotError> {
        if T::MAX_ENCODED_SIZE > MAX_BYTES {
            return Err(SnapshotError::ValueTooLarge);
        }
        let mut payload = [0_u8; MAX_BYTES];
        let length = value.encode(&mut payload)?;
        if length > MAX_BYTES {
            return Err(SnapshotError::ValueTooLarge);
        }

        let current = self.current_bank()?;
        if let Some(bank) = current
            && self.bank_payload_equals(bank, &payload[..length])?
        {
            return Ok(());
        }
        let generation = match current {
            Some(bank) => self
                .read_header(bank)?
                .expect("current bank was validated")
                .generation
                .wrapping_add(1),
            None => 1,
        };
        self.write_bank(
            current.map_or(0, |bank| 1 - bank),
            generation,
            &payload[..length],
        )
    }

    /// Restores the preceding committed state as a new current commit.
    pub fn rollback<T: StorageCodec>(&mut self) -> Result<T, SnapshotError> {
        let Some(current) = self.current_bank()? else {
            return Err(SnapshotError::NoRollback);
        };
        let previous = 1 - current;
        let previous_header = self
            .read_header(previous)?
            .ok_or(SnapshotError::NoRollback)?;
        let mut payload = [0_u8; MAX_BYTES];
        self.read_payload(previous, previous_header.length, &mut payload)?;
        let value = T::decode(&payload[..previous_header.length as usize])?;

        let generation = self
            .read_header(current)?
            .expect("current bank was validated")
            .generation
            .wrapping_add(1);
        self.write_bank(
            previous,
            generation,
            &payload[..previous_header.length as usize],
        )?;
        Ok(value)
    }

    /// Erases both snapshots.
    pub fn clear(&mut self) -> Result<(), SnapshotError> {
        self.partition.erase(0, self.partition.capacity() as u32)?;
        Ok(())
    }

    /// Largest value payload accepted by this store.
    pub const fn max_payload_size(&self) -> usize {
        MAX_BYTES
    }

    fn bank_size(&self) -> usize {
        self.partition.capacity() / 2
    }

    fn current_bank(&mut self) -> Result<Option<usize>, SnapshotError> {
        let first = self.read_header(0)?;
        let second = self.read_header(1)?;
        Ok(match (first, second) {
            (None, None) => None,
            (Some(_), None) => Some(0),
            (None, Some(_)) => Some(1),
            (Some(first), Some(second)) => Some(usize::from(second.generation > first.generation)),
        })
    }

    fn decode_bank<T: StorageCodec>(&mut self, bank: usize) -> Result<T, SnapshotError> {
        let header = self.read_header(bank)?.expect("current bank was validated");
        let mut payload = [0_u8; MAX_BYTES];
        self.read_payload(bank, header.length, &mut payload)?;
        T::decode(&payload[..header.length as usize]).map_err(Into::into)
    }

    fn bank_payload_equals(&mut self, bank: usize, expected: &[u8]) -> Result<bool, SnapshotError> {
        let Some(header) = self.read_header(bank)? else {
            return Ok(false);
        };
        if header.length as usize != expected.len() {
            return Ok(false);
        }
        let mut payload = [0_u8; MAX_BYTES];
        self.read_payload(bank, header.length, &mut payload)?;
        Ok(payload[..expected.len()] == *expected)
    }

    fn read_header(&mut self, bank: usize) -> Result<Option<Header>, SnapshotError> {
        let mut bytes = [0_u8; HEADER_SIZE];
        self.partition
            .read((bank * self.bank_size()) as u32, &mut bytes)?;
        if bytes.iter().all(|byte| *byte == 0xff) {
            return Ok(None);
        }
        if bytes[..4] != MAGIC || bytes[4] != VERSION {
            return Ok(None);
        }
        let length = u16::from_le_bytes(bytes[6..8].try_into().expect("header length"));
        if length as usize > MAX_BYTES || length as usize > self.bank_size() - HEADER_SIZE {
            return Ok(None);
        }
        let generation = u32::from_le_bytes(bytes[8..12].try_into().expect("header generation"));
        let stored_checksum =
            u32::from_le_bytes(bytes[12..16].try_into().expect("header checksum"));
        let mut payload = [0_u8; MAX_BYTES];
        self.read_payload(bank, length, &mut payload)?;
        if stored_checksum != checksum(&bytes[4..12], &payload[..length as usize]) {
            return Ok(None);
        }
        Ok(Some(Header { generation, length }))
    }

    fn read_payload(
        &mut self,
        bank: usize,
        length: u16,
        output: &mut [u8; MAX_BYTES],
    ) -> Result<(), SnapshotError> {
        self.partition.read(
            (bank * self.bank_size() + HEADER_SIZE) as u32,
            &mut output[..length as usize],
        )?;
        Ok(())
    }

    fn write_bank(
        &mut self,
        bank: usize,
        generation: u32,
        payload: &[u8],
    ) -> Result<(), SnapshotError> {
        let base = (bank * self.bank_size()) as u32;
        self.partition.erase(base, base + self.bank_size() as u32)?;
        let mut header = [0xff_u8; HEADER_SIZE];
        header[4] = VERSION;
        header[6..8].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        header[8..12].copy_from_slice(&generation.to_le_bytes());
        let checksum = checksum(&header[4..12], payload);
        header[12..16].copy_from_slice(&checksum.to_le_bytes());

        self.partition.write(base + 4, &header[4..])?;
        self.partition.write(base + HEADER_SIZE as u32, payload)?;
        self.partition.write(base, &MAGIC)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Header {
    generation: u32,
    length: u16,
}

fn checksum(header: &[u8], payload: &[u8]) -> u32 {
    header
        .iter()
        .chain(payload.iter())
        .fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
        })
}
