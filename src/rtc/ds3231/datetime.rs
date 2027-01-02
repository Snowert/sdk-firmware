//! UTC calendar conversion and DS3231 BCD register encoding/decoding.
//!
//! Uses pure integer calendar arithmetic (Howard Hinnant's `days_from_civil` /
//! `civil_from_days`) covering years 2000 through 2099 inclusive with no
//! floating point and no heap allocation.

/// Earliest supported Unix timestamp: `2000-01-01T00:00:00Z`.
pub const MIN_UNIX_SECONDS: i64 = 946_684_800;
/// Latest supported Unix timestamp: `2099-12-31T23:59:59Z`.
pub const MAX_UNIX_SECONDS: i64 = 4_102_444_799;

const SECONDS_PER_DAY: i64 = 86_400;
const HOUR_12_BIT: u8 = 0x40;
const HOUR_PM_BIT: u8 = 0x20;
const MONTH_MASK: u8 = 0x1f;
const CENTURY_BIT: u8 = 0x80;

/// Failure converting between Unix timestamps, calendar fields, and DS3231 BCD
/// registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimeError {
	/// Timestamp or year is outside the supported `2000..=2099` range.
	OutOfRange,
	/// Calendar fields do not represent a valid date or time.
	InvalidDateTime,
	/// A DS3231 register contained a non-BCD nibble (`> 9`).
	InvalidBcd,
}

/// Broken-down UTC date and time matching the DS3231 calendar range
/// (`2000..=2099`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UtcDateTime {
	/// Full Gregorian year (`2000..=2099`).
	pub year: u16,
	/// Month of year (`1..=12`).
	pub month: u8,
	/// Day of month (`1..=31`).
	pub day: u8,
	/// Day of week (`1` = Monday through `7` = Sunday).
	pub weekday: u8,
	/// Hour in 24-hour format (`0..=23`).
	pub hour: u8,
	/// Minute (`0..=59`).
	pub minute: u8,
	/// Second (`0..=59`).
	pub second: u8,
}

impl UtcDateTime {
	/// Converts a Unix UTC timestamp (seconds since `1970-01-01T00:00:00Z`) to
	/// a [`UtcDateTime`] in `2000..=2099`.
	pub fn from_unix_seconds(unix_seconds: i64) -> Result<Self, DateTimeError> {
		if !(MIN_UNIX_SECONDS..=MAX_UNIX_SECONDS).contains(&unix_seconds) {
			return Err(DateTimeError::OutOfRange);
		}
		let days = unix_seconds.div_euclid(SECONDS_PER_DAY);
		let secs_of_day = unix_seconds.rem_euclid(SECONDS_PER_DAY);
		let (year, month, day) = civil_from_days(days);
		let year = u16::try_from(year).map_err(|_| DateTimeError::OutOfRange)?;
		// 1970-01-01 (day 0) was Thursday (4 with Monday = 1 .. Sunday = 7).
		let weekday = ((days + 3).rem_euclid(7) + 1) as u8;
		let hour = (secs_of_day / 3_600) as u8;
		let minute = ((secs_of_day % 3_600) / 60) as u8;
		let second = (secs_of_day % 60) as u8;
		Ok(Self {
			year,
			month,
			day,
			weekday,
			hour,
			minute,
			second,
		})
	}

	/// Validates this date/time and converts it to a Unix UTC timestamp.
	pub fn to_unix_seconds(&self) -> Result<i64, DateTimeError> {
		self.validate()?;
		let days = days_from_civil(i64::from(self.year), self.month, self.day);
		let secs_of_day =
			i64::from(self.hour) * 3_600 + i64::from(self.minute) * 60 + i64::from(self.second);
		let unix_seconds = days * SECONDS_PER_DAY + secs_of_day;
		if !(MIN_UNIX_SECONDS..=MAX_UNIX_SECONDS).contains(&unix_seconds) {
			return Err(DateTimeError::OutOfRange);
		}
		Ok(unix_seconds)
	}

	/// Encodes this date/time into the 7 consecutive DS3231 registers
	/// (`0x00..=0x06`) in 24-hour BCD format with the century bit cleared.
	pub fn to_registers(&self) -> Result<[u8; 7], DateTimeError> {
		self.validate()?;
		let year_offset = (self.year - 2000) as u8;
		Ok([
			encode_bcd(self.second),
			encode_bcd(self.minute),
			encode_bcd(self.hour),
			self.weekday,
			encode_bcd(self.day),
			encode_bcd(self.month),
			encode_bcd(year_offset),
		])
	}

	/// Decodes the 7 consecutive DS3231 registers (`0x00..=0x06`).
	///
	/// Accepts both 24-hour and 12-hour AM/PM formats on read and validates
	/// every BCD nibble and resulting calendar field.
	pub fn from_registers(regs: &[u8; 7]) -> Result<Self, DateTimeError> {
		let second = decode_bcd(regs[0] & 0x7f)?;
		let minute = decode_bcd(regs[1] & 0x7f)?;
		let hour_reg = regs[2];
		let hour = if (hour_reg & HOUR_12_BIT) != 0 {
			let raw_hour = decode_bcd(hour_reg & 0x1f)?;
			if !(1..=12).contains(&raw_hour) {
				return Err(DateTimeError::InvalidDateTime);
			}
			let is_pm = (hour_reg & HOUR_PM_BIT) != 0;
			match (is_pm, raw_hour) {
				(false, 12) => 0,
				(false, h) => h,
				(true, 12) => 12,
				(true, h) => h + 12,
			}
		} else {
			decode_bcd(hour_reg & 0x3f)?
		};
		let weekday = regs[3] & 0x07;
		let day = decode_bcd(regs[4] & 0x3f)?;
		if (regs[5] & CENTURY_BIT) != 0 {
			return Err(DateTimeError::OutOfRange);
		}
		let month = decode_bcd(regs[5] & MONTH_MASK)?;
		let year_offset = decode_bcd(regs[6])?;
		let dt = Self {
			year: 2000 + u16::from(year_offset),
			month,
			day,
			weekday,
			hour,
			minute,
			second,
		};
		dt.validate()?;
		Ok(dt)
	}

	fn validate(&self) -> Result<(), DateTimeError> {
		if !(2000..=2099).contains(&self.year) {
			return Err(DateTimeError::OutOfRange);
		}
		if !(1..=12).contains(&self.month)
			|| !(1..=7).contains(&self.weekday)
			|| self.hour > 23
			|| self.minute > 59
			|| self.second > 59
		{
			return Err(DateTimeError::InvalidDateTime);
		}
		let max_day = days_in_month(self.year, self.month);
		if self.day < 1 || self.day > max_day {
			return Err(DateTimeError::InvalidDateTime);
		}
		Ok(())
	}
}

fn encode_bcd(value: u8) -> u8 {
	((value / 10) << 4) | (value % 10)
}

fn decode_bcd(bcd: u8) -> Result<u8, DateTimeError> {
	let tens = bcd >> 4;
	let ones = bcd & 0x0f;
	if tens > 9 || ones > 9 {
		return Err(DateTimeError::InvalidBcd);
	}
	Ok(tens * 10 + ones)
}

fn is_leap_year(year: u16) -> bool {
	(year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u16, month: u8) -> u8 {
	match month {
		1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
		4 | 6 | 9 | 11 => 30,
		2 if is_leap_year(year) => 29,
		2 => 28,
		_ => 0,
	}
}

/// Howard Hinnant's `days_from_civil`: returns days since `1970-01-01`.
fn days_from_civil(year: i64, month: u8, day: u8) -> i64 {
	let m = i64::from(month);
	let y = year - if m <= 2 { 1 } else { 0 };
	let era = y.div_euclid(400);
	let yoe = y - era * 400;
	let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	era * 146_097 + doe - 719_468
}

/// Howard Hinnant's `civil_from_days`: converts days since `1970-01-01` to
/// `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, u8, u8) {
	let z = days + 719_468;
	let era = z.div_euclid(146_097);
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
	let y = yoe + era * 400;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let d = doy - (153 * mp + 2) / 5 + 1;
	let m = if mp < 10 { mp + 3 } else { mp - 9 };
	let year = y + if m <= 2 { 1 } else { 0 };
	(year, m as u8, d as u8)
}

#[cfg(test)]
mod tests {
	use super::{DateTimeError, MAX_UNIX_SECONDS, MIN_UNIX_SECONDS, UtcDateTime};

	#[test]
	fn unix_boundary_round_trip() {
		let start = UtcDateTime::from_unix_seconds(MIN_UNIX_SECONDS).unwrap();
		assert_eq!(
			start,
			UtcDateTime {
				year: 2000,
				month: 1,
				day: 1,
				weekday: 6, // Saturday
				hour: 0,
				minute: 0,
				second: 0,
			}
		);
		assert_eq!(start.to_unix_seconds(), Ok(MIN_UNIX_SECONDS));

		let end = UtcDateTime::from_unix_seconds(MAX_UNIX_SECONDS).unwrap();
		assert_eq!(
			end,
			UtcDateTime {
				year: 2099,
				month: 12,
				day: 31,
				weekday: 4, // Thursday
				hour: 23,
				minute: 59,
				second: 59,
			}
		);
		assert_eq!(end.to_unix_seconds(), Ok(MAX_UNIX_SECONDS));
	}

	#[test]
	fn rejects_out_of_range_timestamps() {
		assert_eq!(
			UtcDateTime::from_unix_seconds(MIN_UNIX_SECONDS - 1),
			Err(DateTimeError::OutOfRange)
		);
		assert_eq!(
			UtcDateTime::from_unix_seconds(MAX_UNIX_SECONDS + 1),
			Err(DateTimeError::OutOfRange)
		);
	}

	#[test]
	fn leap_year_handling() {
		let leap_2000 = UtcDateTime {
			year: 2000,
			month: 2,
			day: 29,
			weekday: 2, // Tuesday
			hour: 12,
			minute: 30,
			second: 45,
		};
		let ts_2000 = leap_2000.to_unix_seconds().unwrap();
		assert_eq!(UtcDateTime::from_unix_seconds(ts_2000), Ok(leap_2000));

		let leap_2024 = UtcDateTime {
			year: 2024,
			month: 2,
			day: 29,
			weekday: 4, // Thursday
			hour: 8,
			minute: 15,
			second: 0,
		};
		let ts_2024 = leap_2024.to_unix_seconds().unwrap();
		assert_eq!(UtcDateTime::from_unix_seconds(ts_2024), Ok(leap_2024));

		let non_leap = UtcDateTime {
			year: 2025,
			month: 2,
			day: 29,
			weekday: 6,
			hour: 0,
			minute: 0,
			second: 0,
		};
		assert_eq!(
			non_leap.to_unix_seconds(),
			Err(DateTimeError::InvalidDateTime)
		);
	}

	#[test]
	fn bcd_register_round_trip_and_invalid_nibbles() {
		let dt = UtcDateTime {
			year: 2026,
			month: 12,
			day: 26,
			weekday: 6,
			hour: 16,
			minute: 50,
			second: 46,
		};
		let regs = dt.to_registers().unwrap();
		assert_eq!(regs, [0x46, 0x50, 0x16, 0x06, 0x26, 0x12, 0x26]);
		assert_eq!(UtcDateTime::from_registers(&regs), Ok(dt));

		let mut bad = regs;
		bad[0] = 0x0a;
		assert_eq!(
			UtcDateTime::from_registers(&bad),
			Err(DateTimeError::InvalidBcd)
		);

		let mut century_set = regs;
		century_set[5] |= 0x80;
		assert_eq!(
			UtcDateTime::from_registers(&century_set),
			Err(DateTimeError::OutOfRange)
		);
	}

	#[test]
	fn decodes_12_hour_am_pm_format() {
		// 12:00:00 AM -> 00:00:00
		let am12 =
			UtcDateTime::from_registers(&[0x00, 0x00, 0x52, 0x01, 0x01, 0x01, 0x26]).unwrap();
		assert_eq!(am12.hour, 0);
		// 12:00:00 PM -> 12:00:00
		let pm12 =
			UtcDateTime::from_registers(&[0x00, 0x00, 0x72, 0x01, 0x01, 0x01, 0x26]).unwrap();
		assert_eq!(pm12.hour, 12);
		// 11:00:00 PM -> 23:00:00
		let pm11 =
			UtcDateTime::from_registers(&[0x00, 0x00, 0x71, 0x01, 0x01, 0x01, 0x26]).unwrap();
		assert_eq!(pm11.hour, 23);
	}

	#[test]
	fn known_timestamp_matches_expected_calendar() {
		// 2026-12-26T15:50:46Z
		let expected = UtcDateTime {
			year: 2026,
			month: 12,
			day: 26,
			weekday: 6,
			hour: 15,
			minute: 50,
			second: 46,
		};
		let ts = expected.to_unix_seconds().unwrap();
		assert_eq!(UtcDateTime::from_unix_seconds(ts), Ok(expected));
	}
}
