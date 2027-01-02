//! Safe access to named ESP-IDF data partitions and their bounded contents.

pub mod partitions;

pub use partitions::{
	DEVELOPMENT_PARTITION_TABLE_CSV, DataPartition, PartitionError, ReadOnlyDataPartition,
	SWAGGER_ASSETS_PARTITION, WEB_ASSETS_PARTITION, WIFI_CREDENTIALS_PARTITION,
	development_partition_table_csv, open_data_partition, open_readonly_data_partition,
};

#[cfg(feature = "wifi-provisioning")]
pub mod wifi_credentials;

#[cfg(all(feature = "wifi-provisioning", feature = "system-reset-button"))]
pub use wifi_credentials::WifiCredentialsResetAction;
#[cfg(feature = "wifi-provisioning")]
pub use wifi_credentials::{
	CredentialError, CredentialStore, WifiCredentials, open_wifi_credential_store,
};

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

#[cfg(any(feature = "net-http-assets-brotli", feature = "net-http-assets-gzip"))]
/// Read-only flash reader adapter for `AWBP` web asset packs.
pub mod web_assets;

#[cfg(any(feature = "net-http-assets-brotli", feature = "net-http-assets-gzip"))]
pub use web_assets::FlashWebAssetReader;
