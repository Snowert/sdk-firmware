//! Bounded, append-only typed storage collections over a data partition.

pub mod codec;
pub mod kv;
pub mod snapshot;
pub mod table;

#[cfg(feature = "system-reset-button")]
pub mod reset;

pub use codec::{StorageCodec, ValueError};
pub use kv::{KvError, KvStore};
pub use snapshot::{SnapshotError, SnapshotStore};
pub use table::{RecordCodec, RecordError, RecordTable};

#[cfg(feature = "system-reset-button")]
pub use reset::{KvStoreResetAction, RecordTableResetAction, SnapshotStoreResetAction};

