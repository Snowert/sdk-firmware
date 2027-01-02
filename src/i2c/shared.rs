//! Task-safe sharing of a single blocking `embedded_hal::i2c::I2c` bus.
//!
//! Interrupts stay enabled during I2C transfers: only moving the bus handle in
//! and out of its `Option` slot runs inside a short critical section. Async
//! tasks coordinate through an `embassy_sync` mutex so multi-step operations
//! (such as a full OLED frame refresh) can hold exclusive access without
//! interleaving with another peripheral.

use core::cell::RefCell;
use embassy_sync::{
	blocking_mutex::{Mutex as BlockingMutex, raw::CriticalSectionRawMutex},
	mutex::{Mutex as AsyncMutex, MutexGuard},
};
use embedded_hal::i2c::{Error as I2cError, ErrorKind, ErrorType, I2c, Operation};

/// Error returned by [`SharedI2c`] and [`SharedI2cDevice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedI2cError<E> {
	/// The bus handle is currently borrowed by another operation on the same
	/// task or before initialization completed.
	Busy,
	/// The underlying I2C peripheral returned an error.
	Bus(E),
}

impl<E: I2cError> I2cError for SharedI2cError<E> {
	fn kind(&self) -> ErrorKind {
		match self {
			Self::Busy => ErrorKind::Other,
			Self::Bus(err) => err.kind(),
		}
	}
}

/// Async-coordinated owner of a single blocking I2C bus.
///
/// Store this in a `StaticCell` (or equivalent `'static` owner) and hand out
/// lightweight [`SharedI2cDevice`] handles to drivers that need an owned
/// `embedded_hal::i2c::I2c` implementation.
pub struct SharedI2c<I> {
	gate: AsyncMutex<CriticalSectionRawMutex, ()>,
	slot: BlockingMutex<CriticalSectionRawMutex, RefCell<Option<I>>>,
}

impl<I> SharedI2c<I> {
	/// Creates a new shared bus wrapper taking ownership of `bus`.
	pub const fn new(bus: I) -> Self {
		Self {
			gate: AsyncMutex::new(()),
			slot: BlockingMutex::new(RefCell::new(Some(bus))),
		}
	}

	/// Acquires exclusive async access to the bus until the guard is dropped.
	///
	/// Hold this guard across a sequence of operations (for example several
	/// [`crate::display::ssd1306_mono::write_row`] calls) so another task
	/// cannot interleave transactions on the same bus.
	pub async fn acquire(&self) -> SharedI2cGuard<'_> {
		let _guard = self.gate.lock().await;
		SharedI2cGuard { _guard }
	}

	/// Creates a lightweight `embedded_hal::i2c::I2c` handle bound to this bus.
	///
	/// Callers sharing the bus across multiple async tasks should hold
	/// [`Self::acquire`] around multi-transfer sequences.
	pub const fn device(&self) -> SharedI2cDevice<'_, I> {
		SharedI2cDevice { bus: self }
	}

	/// Runs `f` with exclusive async access to the underlying bus.
	///
	/// The bus handle is moved out of its slot for the duration of `f` so
	/// interrupts remain enabled while the I2C transfer executes, and is
	/// restored on return or panic-unwind via an RAII drop guard.
	pub async fn with_bus<R>(&self, f: impl FnOnce(&mut I) -> R) -> Result<R, SharedI2cError<()>> {
		let _guard = self.gate.lock().await;
		self.with_bus_blocking(f)
	}

	/// Runs `f` synchronously against the underlying bus without awaiting.
	///
	/// Intended for single-core pre-RTOS boot paths (or while holding
	/// [`Self::acquire`]). Returns [`SharedI2cError::Busy`] if the bus is
	/// currently checked out elsewhere.
	pub fn with_bus_blocking<R>(
		&self,
		f: impl FnOnce(&mut I) -> R,
	) -> Result<R, SharedI2cError<()>> {
		let bus = self.slot.lock(|cell| cell.borrow_mut().take());
		let Some(bus) = bus else {
			return Err(SharedI2cError::Busy);
		};
		let mut restore = RestoreOnDrop {
			slot: &self.slot,
			bus: Some(bus),
		};
		match restore.bus.as_mut() {
			Some(bus_ref) => Ok(f(bus_ref)),
			None => Err(SharedI2cError::Busy),
		}
	}
}

/// RAII guard returned by [`SharedI2c::acquire`].
pub struct SharedI2cGuard<'a> {
	_guard: MutexGuard<'a, CriticalSectionRawMutex, ()>,
}

/// Lightweight handle implementing `embedded_hal::i2c::I2c` over a
/// [`SharedI2c`].
pub struct SharedI2cDevice<'a, I> {
	bus: &'a SharedI2c<I>,
}

impl<'a, I> Clone for SharedI2cDevice<'a, I> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<'a, I> Copy for SharedI2cDevice<'a, I> {}

impl<I: ErrorType> ErrorType for SharedI2cDevice<'_, I> {
	type Error = SharedI2cError<I::Error>;
}

impl<I: I2c> I2c for SharedI2cDevice<'_, I> {
	fn transaction(
		&mut self,
		address: u8,
		operations: &mut [Operation<'_>],
	) -> Result<(), Self::Error> {
		let result = self
			.bus
			.with_bus_blocking(|bus| bus.transaction(address, operations));
		match result {
			Ok(Ok(())) => Ok(()),
			Ok(Err(err)) => Err(SharedI2cError::Bus(err)),
			Err(SharedI2cError::Busy) | Err(SharedI2cError::Bus(())) => Err(SharedI2cError::Busy),
		}
	}
}

struct RestoreOnDrop<'a, I> {
	slot: &'a BlockingMutex<CriticalSectionRawMutex, RefCell<Option<I>>>,
	bus: Option<I>,
}

impl<I> Drop for RestoreOnDrop<'_, I> {
	fn drop(&mut self) {
		if let Some(bus) = self.bus.take() {
			self.slot.lock(|cell| {
				*cell.borrow_mut() = Some(bus);
			});
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{SharedI2c, SharedI2cError};
	use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
	use embedded_hal::i2c::{Error, ErrorKind, ErrorType, I2c, Operation};

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	struct MockError;

	impl Error for MockError {
		fn kind(&self) -> ErrorKind {
			ErrorKind::NoAcknowledge(embedded_hal::i2c::NoAcknowledgeSource::Data)
		}
	}

	struct MockBus {
		last_address: u8,
		last_write: [u8; 8],
		last_write_len: usize,
		next_read: [u8; 4],
		fail_next: bool,
	}

	impl MockBus {
		fn new() -> Self {
			Self {
				last_address: 0,
				last_write: [0; 8],
				last_write_len: 0,
				next_read: [0x12, 0x34, 0x56, 0x78],
				fail_next: false,
			}
		}
	}

	impl ErrorType for MockBus {
		type Error = MockError;
	}

	impl I2c for MockBus {
		fn transaction(
			&mut self,
			address: u8,
			operations: &mut [Operation<'_>],
		) -> Result<(), Self::Error> {
			if self.fail_next {
				self.fail_next = false;
				return Err(MockError);
			}
			self.last_address = address;
			for op in operations {
				match op {
					Operation::Write(bytes) => {
						let len = bytes.len().min(self.last_write.len());
						self.last_write[..len].copy_from_slice(&bytes[..len]);
						self.last_write_len = len;
					}
					Operation::Read(buf) => {
						for (dst, src) in buf.iter_mut().zip(self.next_read.iter().copied()) {
							*dst = src;
						}
					}
				}
			}
			Ok(())
		}
	}

	fn noop_waker() -> Waker {
		fn noop(_: *const ()) {}
		fn clone(ptr: *const ()) -> RawWaker {
			RawWaker::new(ptr, &VTABLE)
		}
		static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
		// SAFETY: no-op vtable never dereferences the null pointer.
		unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) }
	}

	fn poll_ready<F: core::future::Future>(mut future: F) -> F::Output {
		let waker = noop_waker();
		let mut cx = Context::from_waker(&waker);
		// SAFETY: `future` is stack-pinned and never moved after this point.
		let pinned = unsafe { core::pin::Pin::new_unchecked(&mut future) };
		match pinned.poll(&mut cx) {
			Poll::Ready(out) => out,
			Poll::Pending => panic!("unexpected Pending in synchronous mock test"),
		}
	}

	#[test]
	fn device_reads_and_writes_share_underlying_bus() {
		let shared = SharedI2c::new(MockBus::new());
		let mut dev_a = shared.device();
		let mut dev_b = shared.device();

		assert_eq!(dev_a.write(0x3c, &[0x00, 0xaf]), Ok(()));
		let mut buf = [0u8; 2];
		assert_eq!(dev_b.write_read(0x68, &[0x0f], &mut buf), Ok(()));
		assert_eq!(buf, [0x12, 0x34]);

		let addr = shared.with_bus_blocking(|bus| bus.last_address);
		assert_eq!(addr, Ok(0x68));
	}

	#[test]
	fn bus_is_restored_after_error() {
		let shared = SharedI2c::new(MockBus::new());
		let _ = shared.with_bus_blocking(|bus| bus.fail_next = true);

		let mut dev = shared.device();
		let err = dev.write(0x68, &[0x01]);
		assert_eq!(err, Err(SharedI2cError::Bus(MockError)));

		// Bus must remain usable after the failed transaction.
		assert_eq!(dev.write(0x68, &[0x02]), Ok(()));
	}

	#[test]
	fn reentrant_borrow_reports_busy_without_losing_bus() {
		let shared = SharedI2c::new(MockBus::new());
		let nested = shared.with_bus_blocking(|_bus| shared.with_bus_blocking(|_| 42));
		assert_eq!(nested, Ok(Err(SharedI2cError::Busy)));

		// Once outer call finishes, the bus is restored.
		assert_eq!(shared.with_bus_blocking(|_| 7), Ok(7));
	}

	#[test]
	fn async_with_bus_and_acquire_work() {
		let shared = SharedI2c::new(MockBus::new());
		let out = poll_ready(shared.with_bus(|bus| {
			bus.last_address = 0x55;
			bus.last_address
		}));
		assert_eq!(out, Ok(0x55));

		let guard = poll_ready(shared.acquire());
		let mut dev = shared.device();
		assert_eq!(dev.write(0x3c, &[0xae]), Ok(()));
		drop(guard);
	}
}
