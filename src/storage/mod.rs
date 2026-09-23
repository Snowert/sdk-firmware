//! Safe access to named ESP-IDF data partitions and their bounded contents.

pub mod partitions;

pub use partitions::{
	DEVELOPMENT_PARTITION_TABLE_CSV, DataPartition, PartitionError, WIFI_CREDENTIALS_PARTITION,
	development_partition_table_csv, open_data_partition,
};

#[cfg(feature = "wifi-provisioning")]
pub mod wifi_credentials;

#[cfg(feature = "wifi-provisioning")]
pub use wifi_credentials::{
	CredentialError, CredentialStore, WifiCredentials, open_wifi_credential_store,
};

#[cfg(all(feature = "wifi-provisioning", feature = "system-reset-button"))]
pub use wifi_credentials::WifiCredentialsResetAction;

#[cfg(feature = "storage-records")]
/// Bounded typed key-value and numeric record-table stores.
pub mod records;

#[cfg(feature = "storage-records")]
pub use records::{
	KvError, KvStore, RecordCodec, RecordError, RecordTable, SnapshotError, SnapshotStore,
	StorageCodec, ValueError,
};

#[cfg(all(feature = "storage-records", feature = "system-reset-button"))]
pub use records::{KvStoreResetAction, RecordTableResetAction, SnapshotStoreResetAction};
