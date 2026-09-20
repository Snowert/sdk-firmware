//! Bounded, append-only typed storage collections over a data partition.

pub mod codec;
pub mod kv;
pub mod snapshot;
pub mod table;

pub use codec::{StorageCodec, ValueError};
pub use kv::{KvError, KvStore};
pub use snapshot::{SnapshotError, SnapshotStore};
pub use table::{RecordCodec, RecordError, RecordTable};
