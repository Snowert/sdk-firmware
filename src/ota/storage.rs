//! Dual-slot OTA flash abstraction and `esp-bootloader-esp-idf` lifecycle helpers.

use esp_bootloader_esp_idf::ota::OtaImageState;
use esp_bootloader_esp_idf::ota_updater::OtaUpdater;
use esp_bootloader_esp_idf::partitions::{
	AppPartitionSubType, AutoFlashRegion, FlashStorage, PARTITION_TABLE_MAX_LEN,
};

use super::error::OtaError;

/// Flash erase sector size in bytes required by ESP-IDF flash partitions.
pub const OTA_SECTOR_SIZE: usize = 4096;

/// Write alignment in bytes (satisfies both plaintext 4-byte and encrypted 32-byte flash).
pub const OTA_WRITE_ALIGN: usize = 32;

/// Example 4 MiB dual-slot OTA partition table CSV (`nvs`, `phy`, `otadata`, `ota_0`, `ota_1`, `wifi_cred`).
pub const OTA_4M_PARTITION_TABLE_CSV: &str =
	include_str!("../../resources/partitions/ota_4m.csv");

/// Logical application slot identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaSlot {
	/// Factory application partition.
	Factory,
	/// First OTA slot (`ota_0`).
	Ota0,
	/// Second OTA slot (`ota_1`).
	Ota1,
	/// Additional numbered OTA slot (`ota_N`).
	Other(u8),
}

impl From<AppPartitionSubType> for OtaSlot {
	fn from(sub: AppPartitionSubType) -> Self {
		match sub {
			AppPartitionSubType::Factory => Self::Factory,
			AppPartitionSubType::Ota0 => Self::Ota0,
			AppPartitionSubType::Ota1 => Self::Ota1,
			other => Self::Other((other as u8).saturating_sub(AppPartitionSubType::Ota0 as u8)),
		}
	}
}

/// Bootloader verification state of an OTA image slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaState {
	/// Newly activated update awaiting its first boot.
	New,
	/// First boot in progress; bootloader rolls back unless confirmed as [`OtaState::Valid`].
	PendingVerify,
	/// Confirmed working by the running firmware.
	Valid,
	/// Marked non-working; bootloader will skip this slot and roll back.
	Invalid,
	/// Bootloader aborted this slot after failing to verify.
	Aborted,
	/// Undefined slot state (fresh flash / no explicit state written).
	Undefined,
}

impl From<OtaImageState> for OtaState {
	fn from(state: OtaImageState) -> Self {
		match state {
			OtaImageState::New => Self::New,
			OtaImageState::PendingVerify => Self::PendingVerify,
			OtaImageState::Valid => Self::Valid,
			OtaImageState::Invalid => Self::Invalid,
			OtaImageState::Aborted => Self::Aborted,
			OtaImageState::Undefined => Self::Undefined,
		}
	}
}

impl From<OtaState> for OtaImageState {
	fn from(state: OtaState) -> Self {
		match state {
			OtaState::New => Self::New,
			OtaState::PendingVerify => Self::PendingVerify,
			OtaState::Valid => Self::Valid,
			OtaState::Invalid => Self::Invalid,
			OtaState::Aborted => Self::Aborted,
			OtaState::Undefined => Self::Undefined,
		}
	}
}

/// Active slot identifier and bootloader verification state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunningSlotInfo {
	/// Currently selected boot slot.
	pub slot: OtaSlot,
	/// Bootloader verification state of the selected slot.
	pub state: OtaState,
}

/// Flash partition target abstraction used by [`super::session::OtaSession`].
///
/// Allows host unit tests to substitute an in-memory mock flash that enforces
/// erase-before-write and alignment rules.
pub trait OtaFlashTarget {
	/// Total capacity of the inactive OTA slot in bytes.
	fn capacity(&self) -> usize;

	/// Erases one 4 KiB sector beginning at `offset` (relative to the slot start).
	fn erase_sector(&mut self, offset: u32) -> Result<(), OtaError>;

	/// Writes `data` at `offset` (must be aligned to [`OTA_WRITE_ALIGN`]).
	fn write_aligned(&mut self, offset: u32, data: &[u8]) -> Result<(), OtaError>;

	/// Reads bytes starting at `offset` into `out`.
	fn read(&mut self, offset: u32, out: &mut [u8]) -> Result<(), OtaError>;
}

/// Adapter wrapping `esp_bootloader_esp_idf::partitions::AutoFlashRegion`.
///
/// Automatically supports both plaintext and flash-encrypted OTA partitions.
pub struct EspOtaFlashRegion<'a, 'd>(pub AutoFlashRegion<'a, 'd>);

impl OtaFlashTarget for EspOtaFlashRegion<'_, '_> {
	fn capacity(&self) -> usize {
		self.0.capacity()
	}

	fn erase_sector(&mut self, offset: u32) -> Result<(), OtaError> {
		let end = offset
			.checked_add(OTA_SECTOR_SIZE as u32)
			.ok_or(OtaError::FlashError)?;
		self.0.erase(offset, end).map_err(|_| OtaError::FlashError)
	}

	fn write_aligned(&mut self, offset: u32, data: &[u8]) -> Result<(), OtaError> {
		if !offset.is_multiple_of(OTA_WRITE_ALIGN as u32)
			|| !data.len().is_multiple_of(OTA_WRITE_ALIGN)
		{
			return Err(OtaError::InvalidBufferSize);
		}
		self.0.write(offset, data).map_err(|_| OtaError::FlashError)
	}

	fn read(&mut self, offset: u32, out: &mut [u8]) -> Result<(), OtaError> {
		self.0.read(offset, out).map_err(|_| OtaError::FlashError)
	}
}

/// Opens an `OtaUpdater` over `flash` using a caller-owned partition-table buffer.
pub fn open_ota_updater<'a, 'd>(
	flash: &'a mut FlashStorage<'d>,
	table_buffer: &'a mut [u8; PARTITION_TABLE_MAX_LEN],
) -> Result<OtaUpdater<'a, 'd>, OtaError> {
	OtaUpdater::new(flash, table_buffer).map_err(|_| OtaError::NoOtaPartition)
}

/// Reads the currently selected boot slot and its bootloader verification state.
pub fn running_slot_info(
	flash: &mut FlashStorage<'_>,
	table_buffer: &mut [u8; PARTITION_TABLE_MAX_LEN],
) -> Result<RunningSlotInfo, OtaError> {
	let mut updater = open_ota_updater(flash, table_buffer)?;
	let slot = updater
		.selected_partition()
		.map_err(|_| OtaError::PartitionTableInvalid)?;
	let state = updater
		.current_ota_state()
		.map_err(|_| OtaError::StateTransitionInvalid)?;
	Ok(RunningSlotInfo {
		slot: slot.into(),
		state: state.into(),
	})
}

/// Marks the running firmware image as [`OtaState::Valid`] to cancel automatic rollback.
///
/// Safe to call on every boot: if the state is already `Valid` or `Undefined`,
/// no flash write is performed.
pub fn confirm_running_image(
	flash: &mut FlashStorage<'_>,
	table_buffer: &mut [u8; PARTITION_TABLE_MAX_LEN],
) -> Result<(), OtaError> {
	let mut updater = open_ota_updater(flash, table_buffer)?;
	let current = match updater.current_ota_state() {
		Ok(state) => OtaState::from(state),
		Err(_) => return Ok(()),
	};
	match current {
		OtaState::PendingVerify | OtaState::New => updater
			.set_current_ota_state(OtaImageState::Valid)
			.map_err(|_| OtaError::FlashError),
		OtaState::Valid | OtaState::Undefined => Ok(()),
		OtaState::Invalid | OtaState::Aborted => Err(OtaError::StateTransitionInvalid),
	}
}

/// Marks the currently selected slot as [`OtaState::Invalid`] so the bootloader
/// rolls back to the previous working slot on the next reset.
pub fn mark_running_invalid_and_rollback(
	flash: &mut FlashStorage<'_>,
	table_buffer: &mut [u8; PARTITION_TABLE_MAX_LEN],
) -> Result<(), OtaError> {
	let mut updater = open_ota_updater(flash, table_buffer)?;
	updater
		.set_current_ota_state(OtaImageState::Invalid)
		.map_err(|_| OtaError::FlashError)
}

/// Activates the next inactive OTA slot and marks it [`OtaState::New`] for the next boot.
///
/// Only call this after [`super::session::OtaSession::finish_and_verify`] succeeded.
pub fn activate_verified_slot(updater: &mut OtaUpdater<'_, '_>) -> Result<OtaSlot, OtaError> {
	updater
		.activate_next_partition()
		.map_err(|_| OtaError::FlashError)?;
	updater
		.set_current_ota_state(OtaImageState::New)
		.map_err(|_| OtaError::FlashError)?;
	let slot = updater
		.selected_partition()
		.map_err(|_| OtaError::PartitionTableInvalid)?;
	Ok(slot.into())
}
