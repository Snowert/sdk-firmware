//! Named data-partition access and the development partition-table template.

use esp_bootloader_esp_idf::partitions::{
	Error as EspPartitionError, FlashRegion, FlashStorage, PARTITION_TABLE_MAX_LEN, PartitionType,
	read_partition_table,
};

/// Label reserved for the versioned Wi-Fi provisioning credential record.
pub const WIFI_CREDENTIALS_PARTITION: &str = "wifi_cred";
/// Default label reserved for the read-only packaged web application.
pub const WEB_ASSETS_PARTITION: &str = "web";
/// Default label reserved for a dedicated read-only Swagger UI `AWBP`
/// partition.
pub const SWAGGER_ASSETS_PARTITION: &str = "swagger";

/// ESP-IDF CSV partition table for a 4 MiB development flash layout.
///
/// Convert this string with `espflash partition-table --to-binary`, then flash
/// it alongside the ESP-IDF bootloader/application image. The application
/// partition ends at `0x300000`; the final 1 MiB is intentionally left
/// available for future data partitions.
pub const DEVELOPMENT_PARTITION_TABLE_CSV: &str =
	include_str!("../../resources/partitions/development.csv");

/// Returns the ESP-IDF CSV template for the SDK's 4 MiB development partition
/// layout.
///
/// Build tooling can write this content to its project partition-table file
/// before invoking `espflash partition-table`. The runtime storage APIs always
/// read the table flashed on-device.
pub const fn development_partition_table_csv() -> &'static str {
	DEVELOPMENT_PARTITION_TABLE_CSV
}

/// Errors while locating or accessing a project-owned data partition.
#[derive(Debug)]
pub enum PartitionError {
	/// The ESP-IDF partition table could not be read or validated.
	Table(EspPartitionError),
	/// No partition with the requested label exists in the table.
	Missing,
	/// The requested partition is not a data partition.
	NotData,
	/// The requested partition is not a writable data partition.
	NotWritableData,
	/// A read, write, or erase operation failed.
	Access(EspPartitionError),
}

/// A writable view of a named project-owned data partition.
pub struct DataPartition<'a, 'd> {
	region: FlashRegion<'a, 'd>,
}

impl<'a, 'd> DataPartition<'a, 'd> {
	/// Number of bytes available in this partition.
	pub fn capacity(&self) -> usize {
		self.region.capacity()
	}

	/// Smallest erasable unit of the underlying flash device, in bytes.
	pub const fn erase_size() -> usize {
		#[cfg(any(target_arch = "riscv32", target_arch = "xtensa"))]
		{
			FlashStorage::SECTOR_SIZE as usize
		}
		#[cfg(not(any(target_arch = "riscv32", target_arch = "xtensa")))]
		{
			4096
		}
	}

	/// Reads bytes at an offset relative to the partition start.
	pub fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), PartitionError> {
		self.region
			.read(offset, bytes)
			.map_err(PartitionError::Access)
	}

	/// Writes bytes at an offset relative to the partition start.
	pub fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), PartitionError> {
		self.region
			.write(offset, bytes)
			.map_err(PartitionError::Access)
	}

	/// Erases bytes in the half-open range relative to the partition start.
	pub fn erase(&mut self, from: u32, to: u32) -> Result<(), PartitionError> {
		self.region.erase(from, to).map_err(PartitionError::Access)
	}
}

/// A read-only view of a named project-owned data partition.
///
/// This type intentionally exposes no write or erase methods so immutable
/// partitions (such as packaged web UIs or media assets) cannot be mutated at
/// runtime.
pub struct ReadOnlyDataPartition<'a, 'd> {
	region: FlashRegion<'a, 'd>,
	read_only: bool,
}

impl<'a, 'd> ReadOnlyDataPartition<'a, 'd> {
	/// Number of bytes available in this partition.
	pub fn capacity(&self) -> usize {
		self.region.capacity()
	}

	/// Reports whether the partition table marked this partition `readonly`.
	pub const fn is_read_only(&self) -> bool {
		self.read_only
	}

	/// Reads bytes at an offset relative to the partition start.
	pub fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), PartitionError> {
		self.region
			.read(offset, bytes)
			.map_err(PartitionError::Access)
	}
}

/// Opens a writable data partition by its label.
///
/// `table_buffer` must be at least [`PARTITION_TABLE_MAX_LEN`] bytes and lives
/// only during this lookup. The returned partition keeps its borrow of `flash`,
/// not of the table buffer.
pub fn open_data_partition<'a, 'd>(
	flash: &'a mut FlashStorage<'d>,
	table_buffer: &mut [u8; PARTITION_TABLE_MAX_LEN],
	label: &str,
) -> Result<DataPartition<'a, 'd>, PartitionError> {
	let entry = read_partition_table(flash, table_buffer)
		.map_err(PartitionError::Table)?
		.iter()
		.find(|entry| entry.label_as_str() == label)
		.ok_or(PartitionError::Missing)?;

	if !matches!(entry.partition_type(), PartitionType::Data(_)) || entry.is_read_only() {
		return Err(PartitionError::NotWritableData);
	}

	Ok(DataPartition {
		region: entry
			.as_flash_region(flash)
			.map_err(PartitionError::Table)?,
	})
}

/// Opens a data partition for read-only access by its label.
///
/// Accepts both normal and `readonly`-flagged data partitions, returning a
/// [`ReadOnlyDataPartition`] that exposes only read operations.
pub fn open_readonly_data_partition<'a, 'd>(
	flash: &'a mut FlashStorage<'d>,
	table_buffer: &mut [u8; PARTITION_TABLE_MAX_LEN],
	label: &str,
) -> Result<ReadOnlyDataPartition<'a, 'd>, PartitionError> {
	let entry = read_partition_table(flash, table_buffer)
		.map_err(PartitionError::Table)?
		.iter()
		.find(|entry| entry.label_as_str() == label)
		.ok_or(PartitionError::Missing)?;

	if !matches!(entry.partition_type(), PartitionType::Data(_)) {
		return Err(PartitionError::NotData);
	}

	let read_only = entry.is_read_only();
	Ok(ReadOnlyDataPartition {
		region: entry
			.as_flash_region(flash)
			.map_err(PartitionError::Table)?,
		read_only,
	})
}
