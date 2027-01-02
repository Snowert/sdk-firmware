//! Blocking `embedded_hal::i2c::I2c` driver for the DS3231 real-time clock.

use super::datetime::{DateTimeError, UtcDateTime};
use embedded_hal::i2c::I2c;

/// Default 7-bit I2C address of the DS3231.
pub const DEFAULT_ADDRESS: u8 = 0x68;

const REG_SECONDS: u8 = 0x00;
const REG_CONTROL: u8 = 0x0e;
const REG_STATUS: u8 = 0x0f;
const REG_TEMP_MSB: u8 = 0x11;

const CONTROL_EOSC: u8 = 0x80;
const STATUS_OSF: u8 = 0x80;

/// Failure returned by [`Ds3231`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtcError<E> {
	/// Underlying I2C bus failure.
	Bus(E),
	/// The oscillator stop flag (`OSF`) is set; the stored time is not
	/// trustworthy until a valid time is written.
	OscillatorStopped,
	/// One or more registers decoded to an invalid date/time or invalid BCD.
	InvalidTime,
	/// Timestamp or year is outside the supported `2000..=2099` range.
	OutOfRange,
}

impl<E> From<DateTimeError> for RtcError<E> {
	fn from(error: DateTimeError) -> Self {
		match error {
			DateTimeError::OutOfRange => Self::OutOfRange,
			DateTimeError::InvalidDateTime | DateTimeError::InvalidBcd => Self::InvalidTime,
		}
	}
}

/// Hardware-agnostic driver for the DS3231 I2C RTC.
///
/// The driver holds no timers, interrupts, or vendor types. It works equally
/// well with a dedicated I2C bus or a shared bus handle such as
/// [`crate::i2c::SharedI2cDevice`].
pub struct Ds3231<I> {
	i2c: I,
	address: u8,
}

impl<I> Ds3231<I> {
	/// Creates a driver targeting [`DEFAULT_ADDRESS`] (`0x68`).
	pub const fn new(i2c: I) -> Self {
		Self {
			i2c,
			address: DEFAULT_ADDRESS,
		}
	}

	/// Creates a driver targeting a custom 7-bit I2C `address`.
	pub const fn with_address(i2c: I, address: u8) -> Self {
		Self { i2c, address }
	}

	/// Consumes the driver and returns the underlying I2C interface.
	pub fn release(self) -> I {
		self.i2c
	}
}

impl<I: I2c> Ds3231<I> {
	/// Returns `true` if the DS3231 oscillator stop flag (`OSF`) is set.
	pub fn has_oscillator_stopped(&mut self) -> Result<bool, RtcError<I::Error>> {
		let status = self.read_register(REG_STATUS)?;
		Ok((status & STATUS_OSF) != 0)
	}

	/// Reads the current UTC date/time from the DS3231.
	///
	/// Checks `OSF` first and returns [`RtcError::OscillatorStopped`] if the
	/// oscillator stopped since the last valid write.
	pub fn read_datetime(&mut self) -> Result<UtcDateTime, RtcError<I::Error>> {
		if self.has_oscillator_stopped()? {
			return Err(RtcError::OscillatorStopped);
		}
		let mut regs = [0u8; 7];
		self.i2c
			.write_read(self.address, &[REG_SECONDS], &mut regs)
			.map_err(RtcError::Bus)?;
		UtcDateTime::from_registers(&regs).map_err(RtcError::from)
	}

	/// Reads the current UTC time as Unix seconds.
	pub fn read_utc_seconds(&mut self) -> Result<i64, RtcError<I::Error>> {
		let dt = self.read_datetime()?;
		dt.to_unix_seconds().map_err(RtcError::from)
	}

	/// Writes `dt` to the DS3231 in 24-hour BCD format, ensures the oscillator
	/// is enabled (`EOSC = 0`), and clears the oscillator stop flag (`OSF =
	/// 0`).
	pub fn set_datetime(&mut self, dt: UtcDateTime) -> Result<(), RtcError<I::Error>> {
		let regs = dt.to_registers()?;
		let mut payload = [0u8; 8];
		payload[0] = REG_SECONDS;
		payload[1..].copy_from_slice(&regs);
		self.i2c
			.write(self.address, &payload)
			.map_err(RtcError::Bus)?;

		let control = self.read_register(REG_CONTROL)?;
		if (control & CONTROL_EOSC) != 0 {
			self.write_register(REG_CONTROL, control & !CONTROL_EOSC)?;
		}
		let status = self.read_register(REG_STATUS)?;
		if (status & STATUS_OSF) != 0 {
			self.write_register(REG_STATUS, status & !STATUS_OSF)?;
		}
		Ok(())
	}

	/// Converts `unix_seconds` to UTC and stores it in the DS3231.
	pub fn set_utc_seconds(&mut self, unix_seconds: i64) -> Result<(), RtcError<I::Error>> {
		let dt = UtcDateTime::from_unix_seconds(unix_seconds)?;
		self.set_datetime(dt)
	}

	/// Reads the DS3231 internal temperature sensor in quarter-degrees Celsius
	/// (0.25 °C resolution).
	pub fn read_temperature_quarter_c(&mut self) -> Result<i16, RtcError<I::Error>> {
		let mut regs = [0u8; 2];
		self.i2c
			.write_read(self.address, &[REG_TEMP_MSB], &mut regs)
			.map_err(RtcError::Bus)?;
		let whole = i16::from(regs[0] as i8);
		let fraction = i16::from(regs[1] >> 6);
		Ok((whole << 2) | fraction)
	}

	fn read_register(&mut self, reg: u8) -> Result<u8, RtcError<I::Error>> {
		let mut buf = [0u8; 1];
		self.i2c
			.write_read(self.address, &[reg], &mut buf)
			.map_err(RtcError::Bus)?;
		Ok(buf[0])
	}

	fn write_register(&mut self, reg: u8, value: u8) -> Result<(), RtcError<I::Error>> {
		self.i2c
			.write(self.address, &[reg, value])
			.map_err(RtcError::Bus)
	}
}

#[cfg(test)]
mod tests {
	use super::{
		CONTROL_EOSC, DEFAULT_ADDRESS, Ds3231, REG_CONTROL, REG_STATUS, REG_TEMP_MSB, RtcError,
		STATUS_OSF,
	};
	use embedded_hal::i2c::{Error, ErrorKind, ErrorType, I2c, Operation};

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	struct MockBusError;

	impl Error for MockBusError {
		fn kind(&self) -> ErrorKind {
			ErrorKind::Other
		}
	}

	struct MockDs3231 {
		regs: [u8; 0x13],
		fail_next: bool,
	}

	impl MockDs3231 {
		fn new() -> Self {
			let mut regs = [0u8; 0x13];
			regs[usize::from(REG_CONTROL)] = CONTROL_EOSC;
			regs[usize::from(REG_STATUS)] = STATUS_OSF;
			Self {
				regs,
				fail_next: false,
			}
		}
	}

	impl ErrorType for MockDs3231 {
		type Error = MockBusError;
	}

	impl I2c for MockDs3231 {
		fn transaction(
			&mut self,
			address: u8,
			operations: &mut [Operation<'_>],
		) -> Result<(), Self::Error> {
			if self.fail_next || address != DEFAULT_ADDRESS {
				self.fail_next = false;
				return Err(MockBusError);
			}
			let mut pointer = 0usize;
			for op in operations {
				match op {
					Operation::Write(bytes) => {
						if let Some((&reg, data)) = bytes.split_first() {
							pointer = usize::from(reg);
							for &b in data {
								if pointer < self.regs.len() {
									self.regs[pointer] = b;
									pointer += 1;
								}
							}
						}
					}
					Operation::Read(buf) => {
						for slot in buf.iter_mut() {
							*slot = if pointer < self.regs.len() {
								self.regs[pointer]
							} else {
								0
							};
							pointer += 1;
						}
					}
				}
			}
			Ok(())
		}
	}

	#[test]
	fn rejects_read_when_oscillator_stopped() {
		let mut rtc = Ds3231::new(MockDs3231::new());
		assert_eq!(rtc.has_oscillator_stopped(), Ok(true));
		assert_eq!(rtc.read_utc_seconds(), Err(RtcError::OscillatorStopped));
	}

	#[test]
	fn set_clears_osf_and_eosc_and_round_trips() {
		let mut rtc = Ds3231::new(MockDs3231::new());
		let ts = 1_798_300_246; // 2026-12-26T15:50:46Z
		assert_eq!(rtc.set_utc_seconds(ts), Ok(()));
		assert_eq!(rtc.has_oscillator_stopped(), Ok(false));
		assert_eq!(rtc.read_utc_seconds(), Ok(ts));

		let bus = rtc.release();
		assert_eq!(bus.regs[usize::from(REG_CONTROL)] & CONTROL_EOSC, 0);
		assert_eq!(bus.regs[usize::from(REG_STATUS)] & STATUS_OSF, 0);
	}

	#[test]
	fn corrupted_register_reports_invalid_time() {
		let mut mock = MockDs3231::new();
		mock.regs[usize::from(REG_STATUS)] = 0;
		mock.regs[0] = 0x99; // Invalid seconds
		let mut rtc = Ds3231::new(mock);
		assert_eq!(rtc.read_utc_seconds(), Err(RtcError::InvalidTime));
	}

	#[test]
	fn bus_error_is_propagated() {
		let mut mock = MockDs3231::new();
		mock.fail_next = true;
		let mut rtc = Ds3231::new(mock);
		assert_eq!(rtc.read_utc_seconds(), Err(RtcError::Bus(MockBusError)));
	}

	#[test]
	fn temperature_decodes_positive_and_negative_quarters() {
		let mut mock = MockDs3231::new();
		// +22.50 °C -> 90 quarter-degrees
		mock.regs[usize::from(REG_TEMP_MSB)] = 22;
		mock.regs[usize::from(REG_TEMP_MSB) + 1] = 0x80;
		let mut rtc = Ds3231::new(mock);
		assert_eq!(rtc.read_temperature_quarter_c(), Ok(90));

		// -0.25 °C -> -1 quarter-degree (two's complement 0xFF, fraction
		// 0b11_000000)
		let mut bus = rtc.release();
		bus.regs[usize::from(REG_TEMP_MSB)] = 0xff;
		bus.regs[usize::from(REG_TEMP_MSB) + 1] = 0xc0;
		let mut rtc = Ds3231::new(bus);
		assert_eq!(rtc.read_temperature_quarter_c(), Ok(-1));
	}
}
