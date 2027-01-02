//! Hardware-agnostic timestamp formatting helpers for structured firmware logs.
//!
//! Zero external dependencies, `no_std`, and 100% safe Rust so formatting can
//! be unit-tested on the host.

/// Stack buffer length sufficient for both `+HHH:MM:SS.mmm` (14 bytes) and
/// `YYYY-MM-DD HH:MM:SS.mmm` (23 bytes).
pub const TIMESTAMP_BUF_LEN: usize = 24;

/// Formats a monotonic uptime in milliseconds into `out`:
/// - `+MM:SS.mmm` when `< 100` minutes (e.g. `+00:04.250`)
/// - `+HHH:MM:SS.mmm` when `>= 100` minutes (e.g. `+002:05:10.009`, capped at
///   `999` hours)
pub fn format_uptime_ms(uptime_ms: u64, out: &mut [u8; TIMESTAMP_BUF_LEN]) -> &str {
	let ms = (uptime_ms % 1000) as u16;
	let total_s = uptime_ms / 1000;
	let secs = (total_s % 60) as u8;
	let total_m = total_s / 60;
	if total_m < 100 {
		let mins = total_m as u8;
		out[0] = b'+';
		write_2d(out, 1, mins);
		out[3] = b':';
		write_2d(out, 4, secs);
		out[6] = b'.';
		write_3d(out, 7, ms);
		core::str::from_utf8(&out[..10]).unwrap_or("+00:00.000")
	} else {
		let mins = (total_m % 60) as u8;
		let hours = (total_m / 60).min(999) as u16;
		out[0] = b'+';
		write_3d(out, 1, hours);
		out[4] = b':';
		write_2d(out, 5, mins);
		out[7] = b':';
		write_2d(out, 8, secs);
		out[10] = b'.';
		write_3d(out, 11, ms);
		core::str::from_utf8(&out[..14]).unwrap_or("+000:00:00.000")
	}
}

/// Formats a local Unix epoch timestamp in milliseconds as
/// `YYYY-MM-DD HH:MM:SS.mmm` (23 ASCII bytes).
///
/// Uses Euclidean division so timestamps before the Unix epoch (e.g. negative
/// timezone offsets around `1970-01-01 00:00:00Z`) wrap cleanly to the
/// previous calendar day (`1969-12-31`).
pub fn format_wall_time_ms(local_epoch_ms: i64, out: &mut [u8; TIMESTAMP_BUF_LEN]) -> &str {
	const MS_PER_DAY: i64 = 86_400_000;
	let days = local_epoch_ms.div_euclid(MS_PER_DAY);
	let ms_of_day = local_epoch_ms.rem_euclid(MS_PER_DAY) as u32;

	let (year, month, day) = civil_from_days(days);
	let clamped_year = year.clamp(0, 9999) as u16;

	let ms = (ms_of_day % 1000) as u16;
	let total_s = ms_of_day / 1000;
	let secs = (total_s % 60) as u8;
	let total_m = total_s / 60;
	let mins = (total_m % 60) as u8;
	let hours = (total_m / 60) as u8;

	write_4d(out, 0, clamped_year);
	out[4] = b'-';
	write_2d(out, 5, month);
	out[7] = b'-';
	write_2d(out, 8, day);
	out[10] = b' ';
	write_2d(out, 11, hours);
	out[13] = b':';
	write_2d(out, 14, mins);
	out[16] = b':';
	write_2d(out, 17, secs);
	out[19] = b'.';
	write_3d(out, 20, ms);
	core::str::from_utf8(&out[..23]).unwrap_or("1970-01-01 00:00:00.000")
}

/// Converts days since the Unix epoch (`1970-01-01` = `0`) to a proleptic
/// Gregorian `(year, month, day)` tuple using Howard Hinnant's branch-free
/// integer algorithm (exact for all leap years including 100/400 rules).
///
/// The calendar is shifted to start on March 1 so the variable-length February
/// lands at the end of the year, keeping month/day arithmetic strictly linear.
fn civil_from_days(days_since_epoch: i64) -> (i32, u8, u8) {
	// Shift origin from 1970-01-01 to 0000-03-01 (719_468 days earlier).
	let z = days_since_epoch.saturating_add(719_468);
	// 400-year Gregorian cycle = 146_097 days (97 leap years).
	let era = z.div_euclid(146_097);
	let doe = z.rem_euclid(146_097); // [0, 146_096]
	let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
	let mut y = yoe + era * 400;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365], 0 = Mar 1
	let mp = (5 * doy + 2) / 153; // [0, 11] (Mar=0 .. Feb=11)
	let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
	let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
	if m <= 2 {
		y += 1;
	}
	let clamped_y = y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
	(clamped_y, m as u8, d as u8)
}

#[inline]
fn write_2d(out: &mut [u8; TIMESTAMP_BUF_LEN], offset: usize, value: u8) {
	out[offset] = b'0' + (value / 10);
	out[offset + 1] = b'0' + (value % 10);
}

#[inline]
fn write_3d(out: &mut [u8; TIMESTAMP_BUF_LEN], offset: usize, value: u16) {
	out[offset] = b'0' + ((value / 100) as u8);
	out[offset + 1] = b'0' + (((value / 10) % 10) as u8);
	out[offset + 2] = b'0' + ((value % 10) as u8);
}

#[inline]
fn write_4d(out: &mut [u8; TIMESTAMP_BUF_LEN], offset: usize, value: u16) {
	out[offset] = b'0' + ((value / 1000) as u8);
	out[offset + 1] = b'0' + (((value / 100) % 10) as u8);
	out[offset + 2] = b'0' + (((value / 10) % 10) as u8);
	out[offset + 3] = b'0' + ((value % 10) as u8);
}

#[cfg(test)]
mod tests {
	use super::{TIMESTAMP_BUF_LEN, format_uptime_ms, format_wall_time_ms};

	#[test]
	fn formats_uptime_below_and_above_100_minutes() {
		let mut buf = [0u8; TIMESTAMP_BUF_LEN];
		assert_eq!(format_uptime_ms(0, &mut buf), "+00:00.000");
		assert_eq!(format_uptime_ms(1_234, &mut buf), "+00:01.234");
		assert_eq!(format_uptime_ms(5_999_999, &mut buf), "+99:59.999");
		assert_eq!(format_uptime_ms(6_000_000, &mut buf), "+001:40:00.000");
		assert_eq!(format_uptime_ms(7_510_009, &mut buf), "+002:05:10.009");
	}

	#[test]
	fn formats_wall_time_epoch_offsets_and_midnight_wrap() {
		let mut buf = [0u8; TIMESTAMP_BUF_LEN];
		assert_eq!(format_wall_time_ms(0, &mut buf), "1970-01-01 00:00:00.000");
		// Negative wrap across epoch midnight (-500 ms -> 1969-12-31).
		assert_eq!(
			format_wall_time_ms(-500, &mut buf),
			"1969-12-31 23:59:59.500"
		);
		// 2027-01-02T13:22:29.456Z
		let utc_ms: i64 = 1_798_896_149_456;
		assert_eq!(
			format_wall_time_ms(utc_ms, &mut buf),
			"2027-01-02 13:22:29.456"
		);
		// UTC+1 (+3_600_000 ms)
		assert_eq!(
			format_wall_time_ms(utc_ms + 3_600_000, &mut buf),
			"2027-01-02 14:22:29.456"
		);
		// UTC-5 across midnight on 1970-01-01.
		assert_eq!(
			format_wall_time_ms(3_600_000 - 5 * 3_600_000, &mut buf),
			"1969-12-31 20:00:00.000"
		);
	}

	#[test]
	fn formats_year_rollover_and_gregorian_leap_rules() {
		let mut buf = [0u8; TIMESTAMP_BUF_LEN];
		// 2026-12-31T23:30:00.000Z + UTC+1 -> 2027-01-01 00:30:00.000
		let new_year_eve_ms: i64 = 1_798_759_800_000;
		assert_eq!(
			format_wall_time_ms(new_year_eve_ms, &mut buf),
			"2026-12-31 23:30:00.000"
		);
		assert_eq!(
			format_wall_time_ms(new_year_eve_ms + 3_600_000, &mut buf),
			"2027-01-01 00:30:00.000"
		);
		// Leap day 2024-02-29 (divisible by 4)
		let d2024_02_29: i64 = 1_709_164_800_000;
		assert_eq!(
			format_wall_time_ms(d2024_02_29, &mut buf),
			"2024-02-29 00:00:00.000"
		);
		// Leap day 2000-02-29 (divisible by 400)
		let d2000_02_29: i64 = 951_782_400_000;
		assert_eq!(
			format_wall_time_ms(d2000_02_29, &mut buf),
			"2000-02-29 00:00:00.000"
		);
		// Non-leap 2025-02-28 -> 2025-03-01
		let d2025_02_28: i64 = 1_740_700_800_000;
		assert_eq!(
			format_wall_time_ms(d2025_02_28, &mut buf),
			"2025-02-28 00:00:00.000"
		);
		assert_eq!(
			format_wall_time_ms(d2025_02_28 + 86_400_000, &mut buf),
			"2025-03-01 00:00:00.000"
		);
		// Non-leap century 2100-02-28 -> 2100-03-01 (divisible by 100, not 400)
		let d2100_02_28: i64 = 4_107_456_000_000;
		assert_eq!(
			format_wall_time_ms(d2100_02_28, &mut buf),
			"2100-02-28 00:00:00.000"
		);
		assert_eq!(
			format_wall_time_ms(d2100_02_28 + 86_400_000, &mut buf),
			"2100-03-01 00:00:00.000"
		);
	}
}
