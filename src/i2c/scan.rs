//! Hardware-agnostic 7-bit I2C bus scanner and expected-address comparison.
//!
//! Uses only `core` and [`embedded_hal::i2c::I2c`], so it works with any HAL
//! driver, with [`crate::i2c::SharedI2c`], and in host unit tests.

use core::fmt;
use embedded_hal::i2c::I2c;

/// First non-reserved 7-bit I2C address scanned by [`scan_bus`].
pub const DEFAULT_SCAN_START: u8 = 0x08;

/// Last non-reserved 7-bit I2C address scanned by [`scan_bus`].
pub const DEFAULT_SCAN_END: u8 = 0x77;

/// Highest valid 7-bit I2C address.
pub const MAX_7BIT_ADDRESS: u8 = 0x7F;

/// Wire operation used to probe each candidate 7-bit I2C address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProbeMode {
	/// Issues a zero-length write (`i2c.write(addr, &[])`), matching standard
	/// `i2cdetect` quick-write probing without modifying device registers.
	///
	/// Confirmed compatible with `esp-hal`; some HALs or read-only slaves may
	/// reject zero-length writes, in which case use [`Self::ReadByte`].
	#[default]
	EmptyWrite,
	/// Issues a single-byte read (`i2c.read(addr, &mut [0u8; 1])`).
	///
	/// Useful on HALs that reject zero-length writes or with read-only
	/// devices. Avoid on peripherals whose reads clear latched status flags.
	ReadByte,
}

/// Compact, sorted, deduplicated set of 7-bit I2C addresses (`0x00..=0x7F`).
///
/// Stored as a 128-bit bitmask (16 bytes) with no heap allocation and O(1)
/// membership and set-difference operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddressSet(u128);

impl AddressSet {
	/// Empty address set.
	pub const EMPTY: Self = Self(0);

	/// Creates an empty [`AddressSet`].
	pub const fn new() -> Self {
		Self::EMPTY
	}

	/// Builds an [`AddressSet`] from a slice of 7-bit addresses.
	///
	/// Values greater than [`MAX_7BIT_ADDRESS`] are ignored without panicking.
	/// Duplicate entries are deduplicated automatically.
	pub const fn from_slice(addresses: &[u8]) -> Self {
		let mut bits = 0u128;
		let mut idx = 0usize;
		while idx < addresses.len() {
			let addr = addresses[idx];
			if addr <= MAX_7BIT_ADDRESS {
				bits |= 1u128 << addr;
			}
			idx += 1;
		}
		Self(bits)
	}

	/// Inserts a 7-bit `address` into the set.
	///
	/// Returns `false` if `address` exceeds [`MAX_7BIT_ADDRESS`] or was already
	/// present in the set.
	pub fn insert(&mut self, address: u8) -> bool {
		if address > MAX_7BIT_ADDRESS {
			return false;
		}
		let mask = 1u128 << address;
		if (self.0 & mask) != 0 {
			return false;
		}
		self.0 |= mask;
		true
	}

	/// Returns `true` if `address` is present in the set.
	pub const fn contains(&self, address: u8) -> bool {
		if address > MAX_7BIT_ADDRESS {
			return false;
		}
		(self.0 & (1u128 << address)) != 0
	}

	/// Returns the number of addresses stored in the set.
	pub const fn len(&self) -> usize {
		self.0.count_ones() as usize
	}

	/// Returns `true` if the set contains no addresses.
	pub const fn is_empty(&self) -> bool {
		self.0 == 0
	}

	/// Returns an iterator yielding stored addresses in ascending order.
	pub const fn iter(&self) -> AddressSetIter {
		AddressSetIter(self.0)
	}

	/// Compares detected addresses (`self`) against an `expected` set.
	pub const fn diff(&self, expected: Self) -> I2cScanDiff {
		I2cScanDiff {
			matched: Self(self.0 & expected.0),
			missing: Self(expected.0 & !self.0),
			unexpected: Self(self.0 & !expected.0),
		}
	}

	/// Compares detected addresses (`self`) against an `expected` slice.
	///
	/// Values greater than [`MAX_7BIT_ADDRESS`] in `expected` are ignored.
	pub const fn diff_slice(&self, expected: &[u8]) -> I2cScanDiff {
		self.diff(Self::from_slice(expected))
	}
}

impl IntoIterator for AddressSet {
	type Item = u8;
	type IntoIter = AddressSetIter;

	fn into_iter(self) -> Self::IntoIter {
		self.iter()
	}
}

impl IntoIterator for &AddressSet {
	type Item = u8;
	type IntoIter = AddressSetIter;

	fn into_iter(self) -> Self::IntoIter {
		self.iter()
	}
}

impl fmt::Display for AddressSet {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		if self.is_empty() {
			return f.write_str("none");
		}
		for (idx, addr) in self.iter().enumerate() {
			if idx > 0 {
				f.write_str(", ")?;
			}
			write!(f, "0x{addr:02X}")?;
		}
		Ok(())
	}
}

/// Ascending iterator over the addresses stored in an [`AddressSet`].
#[derive(Clone, Copy, Debug)]
pub struct AddressSetIter(u128);

impl Iterator for AddressSetIter {
	type Item = u8;

	fn next(&mut self) -> Option<Self::Item> {
		if self.0 == 0 {
			return None;
		}
		let addr = self.0.trailing_zeros() as u8;
		self.0 &= self.0 - 1;
		Some(addr)
	}

	fn size_hint(&self) -> (usize, Option<usize>) {
		let remaining = self.0.count_ones() as usize;
		(remaining, Some(remaining))
	}
}

impl ExactSizeIterator for AddressSetIter {}

/// Comparison between detected I2C addresses and a caller-supplied expected
/// set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2cScanDiff {
	/// Expected addresses that responded during the scan.
	pub matched: AddressSet,
	/// Expected addresses that did not respond during the scan.
	pub missing: AddressSet,
	/// Responding addresses that were not listed as expected.
	pub unexpected: AddressSet,
}

impl I2cScanDiff {
	/// Returns `true` when every expected address responded and no unexpected
	/// address was detected.
	pub const fn is_exact_match(&self) -> bool {
		self.missing.is_empty() && self.unexpected.is_empty()
	}

	/// Returns `true` when every expected address responded, ignoring extra
	/// detected devices.
	pub const fn all_expected_present(&self) -> bool {
		self.missing.is_empty()
	}

	/// Returns `true` when at least one expected address did not respond.
	pub const fn has_missing(&self) -> bool {
		!self.missing.is_empty()
	}

	/// Returns `true` when at least one unexpected address responded.
	pub const fn has_unexpected(&self) -> bool {
		!self.unexpected.is_empty()
	}
}

impl fmt::Display for I2cScanDiff {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"matched=[{}] missing=[{}] unexpected=[{}]",
			self.matched, self.missing, self.unexpected
		)
	}
}

/// Scans standard 7-bit I2C addresses (`0x08..=0x77`) using
/// [`ProbeMode::EmptyWrite`].
pub fn scan_bus<I: I2c>(i2c: &mut I) -> AddressSet {
	scan_bus_range(
		i2c,
		DEFAULT_SCAN_START,
		DEFAULT_SCAN_END,
		ProbeMode::EmptyWrite,
	)
}

/// Scans standard 7-bit I2C addresses (`0x08..=0x77`) using the given `mode`.
pub fn scan_bus_with_mode<I: I2c>(i2c: &mut I, mode: ProbeMode) -> AddressSet {
	scan_bus_range(i2c, DEFAULT_SCAN_START, DEFAULT_SCAN_END, mode)
}

/// Scans an inclusive range of 7-bit I2C addresses (`start..=end`) using the
/// given `mode`.
///
/// Returns [`AddressSet::EMPTY`] if `start > MAX_7BIT_ADDRESS` or
/// `start > end`. If `end` exceeds [`MAX_7BIT_ADDRESS`], it is clamped to
/// [`MAX_7BIT_ADDRESS`].
pub fn scan_bus_range<I: I2c>(i2c: &mut I, start: u8, end: u8, mode: ProbeMode) -> AddressSet {
	if start > MAX_7BIT_ADDRESS || start > end {
		return AddressSet::EMPTY;
	}
	let clamped_end = if end > MAX_7BIT_ADDRESS {
		MAX_7BIT_ADDRESS
	} else {
		end
	};
	let mut found = AddressSet::EMPTY;
	for addr in start..=clamped_end {
		let responded = match mode {
			ProbeMode::EmptyWrite => i2c.write(addr, &[]).is_ok(),
			ProbeMode::ReadByte => {
				let mut byte = [0u8; 1];
				i2c.read(addr, &mut byte).is_ok()
			}
		};
		if responded {
			found.insert(addr);
		}
	}
	found
}

/// Compares `detected` addresses from a bus scan against a caller-supplied
/// `expected` slice.
///
/// Values greater than [`MAX_7BIT_ADDRESS`] in `expected` are ignored.
pub const fn compare_scan(detected: AddressSet, expected: &[u8]) -> I2cScanDiff {
	detected.diff_slice(expected)
}

#[cfg(test)]
mod tests {
	#[cfg(feature = "i2c-shared")]
	use crate::i2c::SharedI2c;
	use crate::i2c::scan::{
		AddressSet, DEFAULT_SCAN_END, DEFAULT_SCAN_START, MAX_7BIT_ADDRESS, ProbeMode,
		compare_scan, scan_bus, scan_bus_range, scan_bus_with_mode,
	};
	use core::fmt::{self, Write as _};
	use embedded_hal::i2c::{Error, ErrorKind, ErrorType, I2c, NoAcknowledgeSource, Operation};

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	struct MockNack;

	impl Error for MockNack {
		fn kind(&self) -> ErrorKind {
			ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address)
		}
	}

	struct MockBus {
		present: AddressSet,
		probed: AddressSet,
		write_count: usize,
		empty_write_count: usize,
		read_count: usize,
		one_byte_read_count: usize,
	}

	impl MockBus {
		const fn with_devices(devices: &[u8]) -> Self {
			Self {
				present: AddressSet::from_slice(devices),
				probed: AddressSet::EMPTY,
				write_count: 0,
				empty_write_count: 0,
				read_count: 0,
				one_byte_read_count: 0,
			}
		}
	}

	impl ErrorType for MockBus {
		type Error = MockNack;
	}

	impl I2c for MockBus {
		fn transaction(
			&mut self,
			address: u8,
			operations: &mut [Operation<'_>],
		) -> Result<(), Self::Error> {
			self.probed.insert(address);
			for op in operations {
				match op {
					Operation::Write(bytes) => {
						self.write_count += 1;
						if bytes.is_empty() {
							self.empty_write_count += 1;
						}
					}
					Operation::Read(buf) => {
						self.read_count += 1;
						if buf.len() == 1 {
							self.one_byte_read_count += 1;
						}
					}
				}
			}
			if self.present.contains(address) {
				Ok(())
			} else {
				Err(MockNack)
			}
		}
	}

	struct FmtBuf<const N: usize> {
		buf: [u8; N],
		len: usize,
	}

	impl<const N: usize> FmtBuf<N> {
		const fn new() -> Self {
			Self {
				buf: [0u8; N],
				len: 0,
			}
		}

		fn as_str(&self) -> &str {
			match core::str::from_utf8(&self.buf[..self.len]) {
				Ok(text) => text,
				Err(_) => "",
			}
		}
	}

	impl<const N: usize> fmt::Write for FmtBuf<N> {
		fn write_str(&mut self, text: &str) -> fmt::Result {
			let bytes = text.as_bytes();
			if self.len + bytes.len() > N {
				return Err(fmt::Error);
			}
			self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
			self.len += bytes.len();
			Ok(())
		}
	}

	fn collect_addresses(set: AddressSet) -> ([u8; 8], usize) {
		let mut out = [0u8; 8];
		let mut count = 0usize;
		for addr in set {
			if count < out.len() {
				out[count] = addr;
			}
			count += 1;
		}
		(out, count)
	}

	#[test]
	fn scan_bus_finds_present_devices_and_skips_reserved_ranges() {
		let mut bus = MockBus::with_devices(&[0x03, 0x3C, 0x57, 0x68, 0x7A]);
		let detected = scan_bus(&mut bus);

		assert_eq!(detected, AddressSet::from_slice(&[0x3C, 0x57, 0x68]));
		assert_eq!(detected.len(), 3);
		let (items, count) = collect_addresses(detected);
		assert_eq!(count, 3);
		assert_eq!(&items[..count], &[0x3C, 0x57, 0x68]);

		let expected_probes = usize::from(DEFAULT_SCAN_END - DEFAULT_SCAN_START + 1);
		assert_eq!(bus.probed.len(), expected_probes);
		assert_eq!(bus.write_count, expected_probes);
		assert_eq!(bus.empty_write_count, expected_probes);
		assert_eq!(bus.read_count, 0);

		for addr in 0x00u8..DEFAULT_SCAN_START {
			assert!(!bus.probed.contains(addr));
		}
		for addr in (DEFAULT_SCAN_END + 1)..=MAX_7BIT_ADDRESS {
			assert!(!bus.probed.contains(addr));
		}
	}

	#[test]
	fn scan_bus_with_read_byte_mode_issues_single_byte_reads() {
		let mut bus = MockBus::with_devices(&[0x3C, 0x68]);
		let detected = scan_bus_with_mode(&mut bus, ProbeMode::ReadByte);

		let expected_probes = usize::from(DEFAULT_SCAN_END - DEFAULT_SCAN_START + 1);
		assert_eq!(detected, AddressSet::from_slice(&[0x3C, 0x68]));
		assert_eq!(bus.write_count, 0);
		assert_eq!(bus.read_count, expected_probes);
		assert_eq!(bus.one_byte_read_count, expected_probes);
	}

	#[test]
	fn scan_bus_range_handles_custom_inverted_and_clamped_bounds() {
		let mut bus = MockBus::with_devices(&[0x3C, 0x57, 0x68, 0x7F]);
		let sub = scan_bus_range(&mut bus, 0x50, 0x6F, ProbeMode::EmptyWrite);
		assert_eq!(sub, AddressSet::from_slice(&[0x57, 0x68]));
		assert_eq!(bus.probed.len(), usize::from(0x6Fu8 - 0x50u8 + 1));

		let mut inverted_bus = MockBus::with_devices(&[0x3C]);
		let inverted = scan_bus_range(&mut inverted_bus, 0x60, 0x50, ProbeMode::EmptyWrite);
		assert!(inverted.is_empty());
		assert!(inverted_bus.probed.is_empty());

		let mut oob_bus = MockBus::with_devices(&[0x3C]);
		let oob = scan_bus_range(&mut oob_bus, 0x80, 0xFF, ProbeMode::EmptyWrite);
		assert!(oob.is_empty());
		assert!(oob_bus.probed.is_empty());

		let mut clamp_bus = MockBus::with_devices(&[0x7D, 0x7F, 0x80]);
		let clamped = scan_bus_range(&mut clamp_bus, 0x7C, 0xFF, ProbeMode::EmptyWrite);
		assert_eq!(clamped, AddressSet::from_slice(&[0x7D, 0x7F]));
		assert_eq!(clamp_bus.probed.len(), 4);
		assert!(clamp_bus.probed.contains(0x7F));
	}

	#[test]
	fn compare_scan_reports_exact_extra_missing_and_mixed_diffs() {
		let detected = AddressSet::from_slice(&[0x3C, 0x57, 0x68]);

		let exact = compare_scan(detected, &[0x68, 0x3C, 0x57]);
		assert!(exact.is_exact_match());
		assert!(exact.all_expected_present());
		assert!(!exact.has_missing());
		assert!(!exact.has_unexpected());
		assert_eq!(exact.matched, detected);
		assert!(exact.missing.is_empty());
		assert!(exact.unexpected.is_empty());

		let extra = compare_scan(detected, &[0x3C, 0x68]);
		assert!(!extra.is_exact_match());
		assert!(extra.all_expected_present());
		assert!(!extra.has_missing());
		assert!(extra.has_unexpected());
		assert_eq!(extra.matched, AddressSet::from_slice(&[0x3C, 0x68]));
		assert_eq!(extra.unexpected, AddressSet::from_slice(&[0x57]));

		let missing_only = compare_scan(AddressSet::from_slice(&[0x3C]), &[0x3C, 0x68]);
		assert!(!missing_only.is_exact_match());
		assert!(!missing_only.all_expected_present());
		assert!(missing_only.has_missing());
		assert!(!missing_only.has_unexpected());
		assert_eq!(missing_only.matched, AddressSet::from_slice(&[0x3C]));
		assert_eq!(missing_only.missing, AddressSet::from_slice(&[0x68]));

		let mixed = detected.diff_slice(&[0x3C, 0x3C, 0x76, 0x80, 0xFF]);
		assert!(!mixed.is_exact_match());
		assert!(!mixed.all_expected_present());
		assert!(mixed.has_missing());
		assert!(mixed.has_unexpected());
		assert_eq!(mixed.matched, AddressSet::from_slice(&[0x3C]));
		assert_eq!(mixed.missing, AddressSet::from_slice(&[0x76]));
		assert_eq!(mixed.unexpected, AddressSet::from_slice(&[0x57, 0x68]));

		let by_set = detected.diff(AddressSet::from_slice(&[0x3C, 0x76]));
		assert_eq!(by_set, mixed);
	}

	#[test]
	fn address_set_operations_and_display_formatting() {
		let mut set = AddressSet::new();
		assert!(set.is_empty());
		assert_eq!(set.len(), 0);
		assert!(!set.contains(0x3C));
		assert!(!set.contains(0x80));
		assert!(!set.insert(0x80));
		assert!(!set.insert(0xFF));
		assert!(set.insert(0x68));
		assert!(set.insert(0x3C));
		assert!(!set.insert(0x3C));
		assert!(set.insert(0x57));
		assert_eq!(set.len(), 3);
		assert!(set.contains(0x3C));
		assert!(set.contains(0x57));
		assert!(set.contains(0x68));

		let mut iter = set.iter();
		assert_eq!(iter.len(), 3);
		assert_eq!(iter.next(), Some(0x3C));
		assert_eq!(iter.len(), 2);
		assert_eq!(iter.next(), Some(0x57));
		assert_eq!(iter.len(), 1);
		assert_eq!(iter.next(), Some(0x68));
		assert_eq!(iter.len(), 0);
		assert_eq!(iter.next(), None);

		let mut empty_text = FmtBuf::<16>::new();
		assert!(write!(empty_text, "{}", AddressSet::EMPTY).is_ok());
		assert_eq!(empty_text.as_str(), "none");

		let mut list_text = FmtBuf::<32>::new();
		assert!(write!(list_text, "{set}").is_ok());
		assert_eq!(list_text.as_str(), "0x3C, 0x57, 0x68");

		let diff = compare_scan(set, &[0x3C, 0x68]);
		let mut diff_text = FmtBuf::<80>::new();
		assert!(write!(diff_text, "{diff}").is_ok());
		assert_eq!(
			diff_text.as_str(),
			"matched=[0x3C, 0x68] missing=[none] unexpected=[0x57]"
		);
	}

	#[cfg(feature = "i2c-shared")]
	#[test]
	fn scans_through_shared_i2c_blocking_and_device_handle() {
		let shared = SharedI2c::new(MockBus::with_devices(&[0x3C, 0x57, 0x68]));
		let via_blocking = shared.with_bus_blocking(scan_bus);
		assert_eq!(
			via_blocking,
			Ok(AddressSet::from_slice(&[0x3C, 0x57, 0x68]))
		);

		let mut dev = shared.device();
		let via_device = scan_bus(&mut dev);
		assert_eq!(via_device, AddressSet::from_slice(&[0x3C, 0x57, 0x68]));
	}
}
