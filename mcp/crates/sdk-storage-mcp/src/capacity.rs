//! Capacity and flash-endurance calculations for `sdk-firmware::storage`
//! (`KvStore` and `RecordTable`).

/// Fixed append-only entry size used by `KvStore` and `RecordTable`.
pub const ENTRY_SIZE_BYTES: u64 = 256;

/// Standard NOR flash erase sector size (4 KiB).
pub const SECTOR_SIZE_BYTES: u64 = 4096;

/// Conservative NOR flash erase cycle rating per sector.
pub const FLASH_ENDURANCE_CYCLES: u64 = 100_000;

/// Capacity and wear-leveling estimate for a storage partition.
#[derive(Debug, PartialEq)]
pub struct StorageCapacityReport {
	/// Total partition size in bytes.
	pub partition_bytes: u64,
	/// Number of 4 KiB erase sectors.
	pub sectors: u64,
	/// Total 256-byte append slots in the partition.
	pub total_slots: u64,
	/// Slots available for new appends after subtracting active keys/records.
	pub append_headroom: u64,
	/// Optional estimated days between full-partition wrap/compaction.
	pub days_per_wrap: Option<f64>,
	/// Optional estimated flash lifetime in years at 100k erase cycles/sector.
	pub endurance_years: Option<f64>,
}

/// Computes capacity and endurance metrics for a `KvStore` / `RecordTable`
/// partition.
pub fn estimate_storage_capacity(
	partition_bytes: u64,
	writes_per_day: Option<f64>,
	active_entries: u64,
) -> Result<StorageCapacityReport, String> {
	if partition_bytes < SECTOR_SIZE_BYTES {
		return Err(format!(
			"partition size {partition_bytes} B is smaller than one 4 KiB erase sector"
		));
	}
	let sectors = partition_bytes / SECTOR_SIZE_BYTES;
	let total_slots = partition_bytes / ENTRY_SIZE_BYTES;
	if active_entries >= total_slots {
		return Err(format!(
			"active_entries ({active_entries}) >= total 256-byte slots ({total_slots}); compaction would leave no headroom"
		));
	}
	let append_headroom = total_slots - active_entries;

	let (days_per_wrap, endurance_years) = match writes_per_day {
		Some(w) if w > 0.0 => {
			let dpw = (append_headroom as f64) / w;
			let years = (dpw * FLASH_ENDURANCE_CYCLES as f64) / 365.25;
			(Some(dpw), Some(years))
		}
		_ => (None, None),
	};

	Ok(StorageCapacityReport {
		partition_bytes,
		sectors,
		total_slots,
		append_headroom,
		days_per_wrap,
		endurance_years,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn computes_slots_for_8kib_state_partition() {
		let r = estimate_storage_capacity(0x2000, Some(50.0), 6).expect("valid");
		assert_eq!(r.sectors, 2);
		assert_eq!(r.total_slots, 32);
		assert_eq!(r.append_headroom, 26);
		assert!(r.days_per_wrap.expect("days") > 0.5);
	}
}
