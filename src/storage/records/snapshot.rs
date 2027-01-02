//! Two-bank typed snapshots with persistent rollback.

use super::{StorageCodec, ValueError};
use crate::storage::partitions::{DataPartition, PartitionError};

const HEADER_SIZE: usize = 16;
const WRITE_ALIGN: usize = 4;
const STREAM_CHUNK_BYTES: usize = 256;
const FNV1A_OFFSET_BASIS: u32 = 0x811c_9dc5;
const FNV1A_PRIME: u32 = 0x0100_0193;
const MAGIC: [u8; 4] = *b"SN01";
const VERSION: u8 = 1;

const fn align_up(len: usize, align: usize) -> usize {
	(len + align - 1) & !(align - 1)
}

/// Failure while reading, committing, or rolling back a [`SnapshotStore`].
#[derive(Debug)]
pub enum SnapshotError {
	/// The supplied value does not fit in the store's configured bounded
	/// payload.
	ValueTooLarge,
	/// Stored bytes cannot be decoded as the requested typed value.
	InvalidValue,
	/// The partition cannot be split into two equally sized erase-aligned
	/// banks.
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

/// Stores one current typed state plus its immediately preceding committed
/// state.
///
/// A snapshot partition is split into two erase-aligned banks. `save` writes
/// and commits the inactive bank before it becomes current, so a power loss
/// preserves the old committed value. [`Self::rollback`] promotes the preceding
/// bank as a new commit, allowing repeated toggling between the two most recent
/// states. `MAX_BYTES` is the largest encoded application state.
pub struct SnapshotStore<'a, 'd, const MAX_BYTES: usize> {
	partition: DataPartition<'a, 'd>,
}

impl<'a, 'd, const MAX_BYTES: usize> SnapshotStore<'a, 'd, MAX_BYTES> {
	/// Opens a two-bank snapshot store over a dedicated data partition.
	pub fn new(partition: DataPartition<'a, 'd>) -> Result<Self, SnapshotError> {
		let erase_size = DataPartition::erase_size();
		let bank_size = partition.capacity() / 2;
		if partition.capacity() < erase_size * 2
			|| !partition.capacity().is_multiple_of(2)
			|| !bank_size.is_multiple_of(erase_size)
			|| align_up(MAX_BYTES, WRITE_ALIGN) > bank_size.saturating_sub(HEADER_SIZE)
		{
			return Err(SnapshotError::InvalidLayout);
		}
		Ok(Self { partition })
	}

	/// Loads the current committed state, or `None` when both banks are erased
	/// or invalid.
	pub fn load<T: StorageCodec>(&mut self) -> Result<Option<T>, SnapshotError> {
		let Some(bank) = self.current_bank()? else {
			return Ok(None);
		};
		self.decode_bank(bank).map(Some)
	}

	/// Reads the raw bytes of the current committed bank straight into `out`
	/// without allocating a `[u8; MAX_BYTES]` buffer on the stack.
	///
	/// Returns `Ok(None)` when both banks are erased or invalid, or
	/// `Ok(Some(len))` with the payload written into `out[..len]`.
	#[inline(never)]
	pub fn load_raw(&mut self, out: &mut [u8]) -> Result<Option<usize>, SnapshotError> {
		if out.len() < MAX_BYTES {
			return Err(SnapshotError::ValueTooLarge);
		}
		let Some(bank) = self.current_bank()? else {
			return Ok(None);
		};
		let header = self.read_header(bank)?.ok_or(SnapshotError::InvalidValue)?;
		let length = usize::from(header.length);
		self.partition.read(
			(bank * self.bank_size() + HEADER_SIZE) as u32,
			&mut out[..length],
		)?;
		Ok(Some(length))
	}

	/// Commits raw `payload` bytes to the inactive bank without allocating a
	/// `[u8; MAX_BYTES]` buffer on the stack.
	///
	/// Re-saving identical bytes performs no flash erase or write.
	#[inline(never)]
	pub fn save_raw(&mut self, payload: &[u8]) -> Result<(), SnapshotError> {
		if payload.len() > MAX_BYTES {
			return Err(SnapshotError::ValueTooLarge);
		}
		let current = self.current_bank()?;
		if let Some(bank) = current
			&& self.bank_payload_equals(bank, payload)?
		{
			return Ok(());
		}
		let generation = match current {
			Some(bank) => self
				.read_header(bank)?
				.map_or(1, |h| h.generation.wrapping_add(1)),
			None => 1,
		};
		self.write_bank(current.map_or(0, |bank| 1 - bank), generation, payload)
	}

	/// Commits `value` to the inactive bank while preserving the current value
	/// for rollback.
	///
	/// Re-saving identical encoded bytes performs no flash erase or write.
	pub fn save<T: StorageCodec>(&mut self, value: &T) -> Result<(), SnapshotError> {
		if T::MAX_ENCODED_SIZE > MAX_BYTES {
			return Err(SnapshotError::ValueTooLarge);
		}
		let mut payload = [0_u8; MAX_BYTES];
		let length = value.encode(&mut payload)?;
		self.save_raw(&payload[..length])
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
			.ok_or(SnapshotError::NoRollback)?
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

	#[inline(never)]
	fn decode_bank<T: StorageCodec>(&mut self, bank: usize) -> Result<T, SnapshotError> {
		let header = self.read_header(bank)?.ok_or(SnapshotError::InvalidValue)?;
		let mut payload = [0_u8; MAX_BYTES];
		self.read_payload(bank, header.length, &mut payload)?;
		T::decode(&payload[..header.length as usize]).map_err(Into::into)
	}

	#[inline(never)]
	fn bank_payload_equals(&mut self, bank: usize, expected: &[u8]) -> Result<bool, SnapshotError> {
		let Some(header) = self.read_header(bank)? else {
			return Ok(false);
		};
		if header.length as usize != expected.len() {
			return Ok(false);
		}
		let base = (bank * self.bank_size() + HEADER_SIZE) as u32;
		let mut chunk = [0_u8; STREAM_CHUNK_BYTES];
		let mut offset = 0usize;
		while offset < expected.len() {
			let len = (expected.len() - offset).min(STREAM_CHUNK_BYTES);
			self.partition
				.read(base + offset as u32, &mut chunk[..len])?;
			if chunk[..len] != expected[offset..offset + len] {
				return Ok(false);
			}
			offset += len;
		}
		Ok(true)
	}

	#[inline(never)]
	fn read_header(&mut self, bank: usize) -> Result<Option<Header>, SnapshotError> {
		let mut bytes = [0_u8; HEADER_SIZE];
		let base = (bank * self.bank_size()) as u32;
		self.partition.read(base, &mut bytes)?;
		if bytes.iter().all(|byte| *byte == 0xff) {
			return Ok(None);
		}
		if bytes[..4] != MAGIC || bytes[4] != VERSION {
			return Ok(None);
		}
		let length = u16::from_le_bytes([bytes[6], bytes[7]]);
		if length as usize > MAX_BYTES || length as usize > self.bank_size() - HEADER_SIZE {
			return Ok(None);
		}
		let generation = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
		let stored_checksum = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
		let mut hash = fnv1a_update(FNV1A_OFFSET_BASIS, &bytes[4..12]);
		let mut chunk = [0_u8; STREAM_CHUNK_BYTES];
		let total = usize::from(length);
		let mut offset = 0usize;
		while offset < total {
			let len = (total - offset).min(STREAM_CHUNK_BYTES);
			self.partition
				.read(base + HEADER_SIZE as u32 + offset as u32, &mut chunk[..len])?;
			hash = fnv1a_update(hash, &chunk[..len]);
			offset += len;
		}
		if stored_checksum != hash {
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

		let (aligned_prefix, tail) = split_aligned_payload(payload);
		self.partition.write(base + 4, &header[4..])?;
		if !aligned_prefix.is_empty() {
			self.partition
				.write(base + HEADER_SIZE as u32, aligned_prefix)?;
		}
		if let Some(tail_bytes) = tail {
			self.partition.write(
				base + (HEADER_SIZE + aligned_prefix.len()) as u32,
				&tail_bytes,
			)?;
		}
		self.partition.write(base, &MAGIC)?;
		Ok(())
	}
}

#[derive(Clone, Copy)]
struct Header {
	generation: u32,
	length: u16,
}

fn split_aligned_payload(payload: &[u8]) -> (&[u8], Option<[u8; WRITE_ALIGN]>) {
	let full = payload.len() & !(WRITE_ALIGN - 1);
	let prefix = &payload[..full];
	if full == payload.len() {
		return (prefix, None);
	}
	let mut tail = [0xff_u8; WRITE_ALIGN];
	let rem = payload.len() - full;
	tail[..rem].copy_from_slice(&payload[full..]);
	(prefix, Some(tail))
}

fn fnv1a_update(hash: u32, bytes: &[u8]) -> u32 {
	bytes.iter().fold(hash, |acc, byte| {
		(acc ^ u32::from(*byte)).wrapping_mul(FNV1A_PRIME)
	})
}

fn checksum(header: &[u8], payload: &[u8]) -> u32 {
	fnv1a_update(fnv1a_update(FNV1A_OFFSET_BASIS, header), payload)
}

#[cfg(test)]
mod tests {
	use super::{
		FNV1A_OFFSET_BASIS, STREAM_CHUNK_BYTES, WRITE_ALIGN, align_up, checksum, fnv1a_update,
		split_aligned_payload,
	};

	#[test]
	fn align_up_rounds_lengths_to_word_boundary() {
		assert_eq!(align_up(0, WRITE_ALIGN), 0);
		assert_eq!(align_up(1, WRITE_ALIGN), 4);
		assert_eq!(align_up(3, WRITE_ALIGN), 4);
		assert_eq!(align_up(4, WRITE_ALIGN), 4);
		assert_eq!(align_up(5, WRITE_ALIGN), 8);
		assert_eq!(align_up(437, WRITE_ALIGN), 440);
	}

	#[test]
	fn split_aligned_payload_handles_unaligned_lengths_with_erased_padding() {
		for len in [0usize, 1, 2, 3, 4, 5, 437] {
			let mut payload = std::vec![0u8; len];
			for (idx, b) in payload.iter_mut().enumerate() {
				*b = (idx.wrapping_mul(37) ^ len) as u8;
			}
			let (prefix, tail) = split_aligned_payload(&payload);
			assert_eq!(prefix.len() % WRITE_ALIGN, 0);
			let mut reconstructed = std::vec::Vec::from(prefix);
			if let Some(tail_bytes) = tail {
				assert_eq!(tail_bytes.len(), WRITE_ALIGN);
				let rem = len - prefix.len();
				assert!(rem > 0 && rem < WRITE_ALIGN);
				assert!(tail_bytes[rem..].iter().all(|&b| b == 0xff));
				reconstructed.extend_from_slice(&tail_bytes[..rem]);
			} else {
				assert_eq!(prefix.len(), len);
			}
			assert_eq!(reconstructed, payload);
		}
	}

	#[test]
	fn streaming_fnv1a_matches_contiguous_checksum() {
		let header = [1_u8, 0, 56, 2, 7, 0, 0, 0];
		for len in [0usize, 1, 255, 256, 257, 600] {
			let mut payload = std::vec![0u8; len];
			for (idx, b) in payload.iter_mut().enumerate() {
				*b = (idx.wrapping_mul(29) ^ 0xA5) as u8;
			}
			let expected = checksum(&header, &payload);
			let mut streamed = fnv1a_update(FNV1A_OFFSET_BASIS, &header);
			for chunk in payload.chunks(STREAM_CHUNK_BYTES) {
				streamed = fnv1a_update(streamed, chunk);
			}
			assert_eq!(streamed, expected);
		}
	}
}
