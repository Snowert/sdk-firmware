//! Versioned, CRC-checked Wi-Fi credentials stored in one project-owned data
//! partition.

use super::partitions::{
	DataPartition, PartitionError, WIFI_CREDENTIALS_PARTITION, open_data_partition,
};
use esp_bootloader_esp_idf::partitions::{FlashStorage, PARTITION_TABLE_MAX_LEN};
use heapless::String;

const MAGIC: [u8; 4] = *b"WIFI";
const VERSION: u8 = 1;
const RECORD_SIZE: usize = 128;
const HEADER_SIZE: usize = 12;

/// Validated WPA2-Personal credentials suitable for provisioning.
#[derive(Clone, PartialEq, Eq)]
pub struct WifiCredentials {
	/// SSID, between 1 and 32 UTF-8 bytes.
	pub ssid: String<32>,
	/// WPA2-Personal passphrase, between 8 and 63 UTF-8 bytes.
	pub password: String<63>,
}

impl WifiCredentials {
	/// Validates and stores a pair of UTF-8 credentials without allocation.
	pub fn new(ssid: &str, password: &str) -> Result<Self, CredentialError> {
		if !(1..=32).contains(&ssid.len())
			|| !(8..=63).contains(&password.len())
			|| ssid.contains('\0')
			|| password.contains('\0')
		{
			return Err(CredentialError::Invalid);
		}
		let mut stored_ssid = String::new();
		let mut stored_password = String::new();
		stored_ssid
			.push_str(ssid)
			.map_err(|_| CredentialError::Invalid)?;
		stored_password
			.push_str(password)
			.map_err(|_| CredentialError::Invalid)?;
		Ok(Self {
			ssid: stored_ssid,
			password: stored_password,
		})
	}
}

/// Failures while encoding, validating, or updating the credential record.
#[derive(Debug)]
pub enum CredentialError {
	/// The SSID or passphrase violates the provisioning bounds.
	Invalid,
	/// The record is missing or has invalid magic, version, lengths, UTF-8, or
	/// checksum.
	Corrupt,
	/// The selected partition cannot hold one credential record.
	PartitionTooSmall,
	/// The backing data partition returned an I/O or protection error.
	Partition(PartitionError),
}

impl From<PartitionError> for CredentialError {
	fn from(error: PartitionError) -> Self {
		Self::Partition(error)
	}
}

/// Persists one credential pair in the supplied project-owned data partition.
///
/// The caller owns the [`DataPartition`] borrow, so flash access stays explicit
/// in the firmware and never selects an offset implicitly. Re-saving identical
/// credentials performs no erase or write, preserving flash endurance.
pub struct CredentialStore<'a, 'd> {
	partition: DataPartition<'a, 'd>,
}

/// Opens the credential store from the `wifi_cred` data partition in the active
/// table.
///
/// This is the standard application entry point: callers only provide a flash
/// handle and a temporary partition-table buffer. The table determines the
/// physical offset, so no firmware source code needs a hard-coded flash
/// address.
pub fn open_wifi_credential_store<'a, 'd>(
	flash: &'a mut FlashStorage<'d>,
	table_buffer: &mut [u8; PARTITION_TABLE_MAX_LEN],
) -> Result<CredentialStore<'a, 'd>, CredentialError> {
	CredentialStore::new(open_data_partition(
		flash,
		table_buffer,
		WIFI_CREDENTIALS_PARTITION,
	)?)
}

impl<'a, 'd> CredentialStore<'a, 'd> {
	/// Wraps a writable partition reserved for Wi-Fi credentials.
	pub fn new(partition: DataPartition<'a, 'd>) -> Result<Self, CredentialError> {
		if partition.capacity() < RECORD_SIZE {
			return Err(CredentialError::PartitionTooSmall);
		}
		Ok(Self { partition })
	}

	/// Reads validated credentials. An erased partition returns `Ok(None)`.
	pub fn load(&mut self) -> Result<Option<WifiCredentials>, CredentialError> {
		let mut record = [0_u8; RECORD_SIZE];
		self.partition.read(0, &mut record)?;
		if record.iter().all(|byte| *byte == 0xff) {
			return Ok(None);
		}
		decode(&record).map(Some)
	}

	/// Stores credentials after validation. Identical credentials do not
	/// rewrite flash.
	pub fn save(&mut self, credentials: &WifiCredentials) -> Result<(), CredentialError> {
		if self.load().ok().flatten().as_ref() == Some(credentials) {
			return Ok(());
		}
		let record = encode(credentials);
		self.partition.erase(0, self.partition.capacity() as u32)?;
		self.partition.write(0, &record)?;
		Ok(())
	}

	/// Validates and persists credentials supplied by an HTTP or provisioning
	/// handler.
	pub fn save_from_str(&mut self, ssid: &str, password: &str) -> Result<(), CredentialError> {
		self.save(&WifiCredentials::new(ssid, password)?)
	}

	/// Erases all persisted credentials.
	pub fn clear(&mut self) -> Result<(), CredentialError> {
		self.partition.erase(0, self.partition.capacity() as u32)?;
		Ok(())
	}
}

/// A [`ResetAction`](crate::system::ResetAction) that erases stored Wi-Fi
/// credentials. The reset button module clears nothing on its own; register
/// this explicitly to make a reset gesture erase Wi-Fi provisioning.
#[cfg(feature = "system-reset-button")]
pub struct WifiCredentialsResetAction<'a, 'p, 'd> {
	store: &'a mut CredentialStore<'p, 'd>,
}

#[cfg(feature = "system-reset-button")]
impl<'a, 'p, 'd> WifiCredentialsResetAction<'a, 'p, 'd> {
	/// Wraps a credential store so it can be listed alongside other
	/// [`ResetAction`](crate::system::ResetAction)s.
	pub fn new(store: &'a mut CredentialStore<'p, 'd>) -> Self {
		Self { store }
	}
}

#[cfg(feature = "system-reset-button")]
impl crate::system::ResetAction for WifiCredentialsResetAction<'_, '_, '_> {
	fn name(&self) -> &'static str {
		"wifi_credentials"
	}

	fn execute(&mut self) -> Result<(), crate::system::ResetActionError> {
		self.store
			.clear()
			.map_err(|_| crate::system::ResetActionError {
				action: self.name(),
			})
	}
}

fn encode(credentials: &WifiCredentials) -> [u8; RECORD_SIZE] {
	let mut record = [0xff; RECORD_SIZE];
	record[..4].copy_from_slice(&MAGIC);
	record[4] = VERSION;
	record[5] = credentials.ssid.len() as u8;
	record[6] = credentials.password.len() as u8;
	record[HEADER_SIZE..HEADER_SIZE + credentials.ssid.len()]
		.copy_from_slice(credentials.ssid.as_bytes());
	let password_start = HEADER_SIZE + credentials.ssid.len();
	record[password_start..password_start + credentials.password.len()]
		.copy_from_slice(credentials.password.as_bytes());
	let checksum = checksum(&record[HEADER_SIZE..]);
	record[8..12].copy_from_slice(&checksum.to_le_bytes());
	record
}

fn decode(record: &[u8; RECORD_SIZE]) -> Result<WifiCredentials, CredentialError> {
	if record[..4] != MAGIC
		|| record[4] != VERSION
		|| checksum(&record[HEADER_SIZE..])
			!= u32::from_le_bytes([record[8], record[9], record[10], record[11]])
	{
		return Err(CredentialError::Corrupt);
	}
	let ssid_length = record[5] as usize;
	let password_length = record[6] as usize;
	if !(1..=32).contains(&ssid_length) || !(8..=63).contains(&password_length) {
		return Err(CredentialError::Corrupt);
	}
	let ssid_end = HEADER_SIZE + ssid_length;
	let password_end = ssid_end + password_length;
	let ssid = core::str::from_utf8(&record[HEADER_SIZE..ssid_end])
		.map_err(|_| CredentialError::Corrupt)?;
	let password = core::str::from_utf8(&record[ssid_end..password_end])
		.map_err(|_| CredentialError::Corrupt)?;
	WifiCredentials::new(ssid, password).map_err(|_| CredentialError::Corrupt)
}

fn checksum(bytes: &[u8]) -> u32 {
	bytes.iter().fold(0x811c_9dc5_u32, |hash, byte| {
		(hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
	})
}
