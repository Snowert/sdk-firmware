//! Direct reads from a project-owned asset data partition.

use super::AssetError;
use crate::storage::{DataPartition, ReadOnlyDataPartition};

/// Reads asset-pack bytes without mapping them as executable application data.
///
/// Implement this trait for a project-specific SPI flash reader when assets
/// live outside an ESP-IDF data partition. The framework only stores metadata
/// in SRAM; large source and decoded buffers remain caller-owned, typically in
/// PSRAM.
pub trait AssetStorage {
	/// Total readable bytes in the asset source.
	fn capacity(&self) -> usize;

	/// Reads bytes at an offset relative to the asset source start.
	fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), AssetError>;
}

/// [`AssetStorage`] adapter over an ESP-IDF project-owned data partition.
///
/// Construct it from a partition labelled `assets` (or another project label)
/// opened with [`crate::storage::open_data_partition`].
pub struct FlashAssetStorage<'a, 'd> {
	partition: DataPartition<'a, 'd>,
}

impl<'a, 'd> FlashAssetStorage<'a, 'd> {
	/// Wraps the dedicated asset data partition.
	pub const fn new(partition: DataPartition<'a, 'd>) -> Self {
		Self { partition }
	}

	/// Returns the wrapped partition to let the caller reuse its flash borrow
	/// elsewhere.
	pub fn into_partition(self) -> DataPartition<'a, 'd> {
		self.partition
	}
}

impl AssetStorage for FlashAssetStorage<'_, '_> {
	fn capacity(&self) -> usize {
		self.partition.capacity()
	}

	fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), AssetError> {
		self.partition.read(offset, destination).map_err(Into::into)
	}
}

/// [`AssetStorage`] adapter over a read-only ESP-IDF data partition.
///
/// Construct it from a partition labelled `assets` (including partitions marked
/// `readonly` in `partitions.csv`) opened with
/// [`crate::storage::open_readonly_data_partition`].
pub struct ReadOnlyFlashAssetStorage<'a, 'd> {
	partition: ReadOnlyDataPartition<'a, 'd>,
}

impl<'a, 'd> ReadOnlyFlashAssetStorage<'a, 'd> {
	/// Wraps the read-only asset data partition.
	pub const fn new(partition: ReadOnlyDataPartition<'a, 'd>) -> Self {
		Self { partition }
	}

	/// Returns the wrapped partition to let the caller reuse its flash borrow
	/// elsewhere.
	pub fn into_partition(self) -> ReadOnlyDataPartition<'a, 'd> {
		self.partition
	}
}

impl AssetStorage for ReadOnlyFlashAssetStorage<'_, '_> {
	fn capacity(&self) -> usize {
		self.partition.capacity()
	}

	fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), AssetError> {
		self.partition.read(offset, destination).map_err(Into::into)
	}
}
