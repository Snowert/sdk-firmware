//! Read-only flash adapter bridging [`ReadOnlyDataPartition`] to
//! [`WebAssetReader`].

use super::{PartitionError, ReadOnlyDataPartition, open_readonly_data_partition};
use crate::net::http::web_assets::{WebAssetError, WebAssetReader};
use esp_bootloader_esp_idf::partitions::{FlashStorage, PARTITION_TABLE_MAX_LEN};

/// Read-only `AWBP` web asset reader backed by a dedicated ESP-IDF data
/// partition.
///
/// Holds only a [`ReadOnlyDataPartition`], so web asset files can never be
/// modified or erased at runtime.
pub struct FlashWebAssetReader<'a, 'd> {
	partition: ReadOnlyDataPartition<'a, 'd>,
}

impl<'a, 'd> FlashWebAssetReader<'a, 'd> {
	/// Wraps an already-opened read-only data partition.
	pub const fn new(partition: ReadOnlyDataPartition<'a, 'd>) -> Self {
		Self { partition }
	}

	/// Locates and opens the named read-only data partition containing an
	/// `AWBP` pack.
	pub fn open(
		flash: &'a mut FlashStorage<'d>,
		table_buffer: &mut [u8; PARTITION_TABLE_MAX_LEN],
		label: &str,
	) -> Result<Self, PartitionError> {
		let partition = open_readonly_data_partition(flash, table_buffer, label)?;
		Ok(Self { partition })
	}

	/// Reports whether the partition table marked this partition `readonly`.
	pub const fn is_read_only(&self) -> bool {
		self.partition.is_read_only()
	}

	/// Returns the wrapped read-only partition.
	pub fn into_partition(self) -> ReadOnlyDataPartition<'a, 'd> {
		self.partition
	}
}

impl WebAssetReader for FlashWebAssetReader<'_, '_> {
	fn capacity(&self) -> usize {
		self.partition.capacity()
	}

	fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), WebAssetError> {
		self.partition
			.read(offset, destination)
			.map_err(|_| WebAssetError::Storage)
	}
}
