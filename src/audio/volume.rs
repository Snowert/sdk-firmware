//! Hardware-independent software volume and mute state.

/// Maximum software volume level, expressed as a percentage.
pub const MAX_VOLUME: u8 = 100;
/// Default level restored by [`Volume::muted`] when unmuted without a prior
/// level.
pub const DEFAULT_UNMUTE_LEVEL: u8 = 50;

/// Bounded software volume with explicit mute state and remembered restore
/// level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
	level: u8,
	restore_level: u8,
	muted: bool,
}

impl Volume {
	/// Creates an unmuted volume. Values above [`MAX_VOLUME`] are clamped.
	pub const fn new(level: u8) -> Self {
		let level = if level > MAX_VOLUME {
			MAX_VOLUME
		} else {
			level
		};
		Self {
			level,
			restore_level: level,
			muted: false,
		}
	}

	/// Creates a muted volume that restores to [`DEFAULT_UNMUTE_LEVEL`].
	pub const fn muted() -> Self {
		Self {
			level: DEFAULT_UNMUTE_LEVEL,
			restore_level: DEFAULT_UNMUTE_LEVEL,
			muted: true,
		}
	}

	/// Returns the audible level; this is zero while muted.
	pub const fn level(&self) -> u8 {
		if self.muted { 0 } else { self.level }
	}

	/// Returns whether the output is muted.
	pub const fn is_muted(&self) -> bool {
		self.muted
	}

	/// Sets the level, clamping it to [`MAX_VOLUME`]. Zero mutes and remembers
	/// the current level; a nonzero value sets the level and unmutes.
	pub fn set_level(&mut self, level: u8) {
		let level = level.min(MAX_VOLUME);
		if level != 0 {
			self.restore_level = level;
			self.muted = false;
		} else if !self.muted {
			self.restore_level = self.level;
			self.muted = true;
		}
		self.level = if level == 0 {
			self.restore_level
		} else {
			level
		};
	}

	/// Raises the level by `step`, saturating at [`MAX_VOLUME`] and unmuting.
	pub fn increase(&mut self, step: u8) {
		if step == 0 {
			return;
		}
		if self.muted {
			self.level = self.restore_level;
			self.muted = false;
		}
		self.level = self.level.saturating_add(step).min(MAX_VOLUME);
		self.restore_level = self.level;
	}

	/// Lowers the level by `step`, saturating at zero.
	pub fn decrease(&mut self, step: u8) {
		if self.muted {
			return;
		}
		self.level = self.level.saturating_sub(step);
		if self.level == 0 {
			self.restore_level = 0;
			self.muted = true;
		} else {
			self.restore_level = self.level;
		}
	}

	/// Toggles mute, restoring the previous level when unmuting.
	pub fn toggle_mute(&mut self) {
		if self.muted {
			self.level = self.restore_level.min(MAX_VOLUME);
			self.restore_level = self.level;
			self.muted = false;
		} else {
			self.restore_level = self.level;
			self.muted = true;
		}
	}

	/// Returns the linear gain in the inclusive range `0.0..=1.0`.
	pub fn gain(&self) -> f32 {
		f32::from(self.level()) / f32::from(MAX_VOLUME)
	}
}

#[cfg(test)]
mod tests {
	use super::{MAX_VOLUME, Volume};

	#[test]
	fn clamps_levels_and_gain() {
		let mut volume = Volume::new(u8::MAX);
		assert_eq!(volume.level(), MAX_VOLUME);
		assert_eq!(volume.gain(), 1.0);

		volume.increase(1);
		assert_eq!(volume.level(), MAX_VOLUME);
	}

	#[test]
	fn mute_restores_the_previous_level() {
		let mut volume = Volume::new(35);
		volume.toggle_mute();
		assert!(volume.is_muted());
		assert_eq!(volume.gain(), 0.0);

		volume.toggle_mute();
		assert!(!volume.is_muted());
		assert_eq!(volume.level(), 35);
	}

	#[test]
	fn increasing_unmutes_and_decreasing_to_zero_mutes() {
		let mut volume = Volume::muted();
		volume.increase(5);
		assert_eq!(volume.level(), 55);

		volume.decrease(100);
		assert!(volume.is_muted());
		assert_eq!(volume.gain(), 0.0);
	}

	#[test]
	fn zero_step_does_not_unmute_and_zero_level_restores_exactly() {
		let mut volume = Volume::muted();
		volume.increase(0);
		assert!(volume.is_muted());

		let mut silent = Volume::new(0);
		silent.toggle_mute();
		silent.toggle_mute();
		assert_eq!(silent.level(), 0);
	}
}
