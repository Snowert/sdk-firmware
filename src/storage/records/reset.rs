//! `ResetAction` adapters over the typed storage collections, gated on
//! `system-reset-button` so `storage-records` has no dependency on it by
//! default.

use super::{KvStore, RecordTable, SnapshotStore};
use crate::system::{ResetAction, ResetActionError};

/// A [`ResetAction`] that erases every entry in a [`KvStore`].
pub struct KvStoreResetAction<'a, 'p, 'd> {
	name: &'static str,
	store: &'a mut KvStore<'p, 'd>,
}

impl<'a, 'p, 'd> KvStoreResetAction<'a, 'p, 'd> {
	/// Wraps a `KvStore` so it can be listed alongside other `ResetAction`s.
	/// `name` identifies this store in a reported [`ResetActionError`].
	pub fn new(name: &'static str, store: &'a mut KvStore<'p, 'd>) -> Self {
		Self { name, store }
	}
}

impl ResetAction for KvStoreResetAction<'_, '_, '_> {
	fn name(&self) -> &'static str {
		self.name
	}

	fn execute(&mut self) -> Result<(), ResetActionError> {
		self.store
			.clear()
			.map_err(|_| ResetActionError { action: self.name })
	}
}

/// A [`ResetAction`] that erases every record in a [`RecordTable`].
pub struct RecordTableResetAction<'a, 'p, 'd> {
	name: &'static str,
	table: &'a mut RecordTable<'p, 'd>,
}

impl<'a, 'p, 'd> RecordTableResetAction<'a, 'p, 'd> {
	/// Wraps a `RecordTable` so it can be listed alongside other
	/// `ResetAction`s. `name` identifies this table in a reported
	/// [`ResetActionError`].
	pub fn new(name: &'static str, table: &'a mut RecordTable<'p, 'd>) -> Self {
		Self { name, table }
	}
}

impl ResetAction for RecordTableResetAction<'_, '_, '_> {
	fn name(&self) -> &'static str {
		self.name
	}

	fn execute(&mut self) -> Result<(), ResetActionError> {
		self.table
			.clear()
			.map_err(|_| ResetActionError { action: self.name })
	}
}

/// A [`ResetAction`] that erases both banks of a [`SnapshotStore`], dropping
/// the current and rollback state.
pub struct SnapshotStoreResetAction<'a, 'p, 'd, const MAX_BYTES: usize> {
	name: &'static str,
	store: &'a mut SnapshotStore<'p, 'd, MAX_BYTES>,
}

impl<'a, 'p, 'd, const MAX_BYTES: usize> SnapshotStoreResetAction<'a, 'p, 'd, MAX_BYTES> {
	/// Wraps a `SnapshotStore` so it can be listed alongside other
	/// `ResetAction`s. `name` identifies this store in a reported
	/// [`ResetActionError`].
	pub fn new(name: &'static str, store: &'a mut SnapshotStore<'p, 'd, MAX_BYTES>) -> Self {
		Self { name, store }
	}
}

impl<const MAX_BYTES: usize> ResetAction for SnapshotStoreResetAction<'_, '_, '_, MAX_BYTES> {
	fn name(&self) -> &'static str {
		self.name
	}

	fn execute(&mut self) -> Result<(), ResetActionError> {
		self.store
			.clear()
			.map_err(|_| ResetActionError { action: self.name })
	}
}
