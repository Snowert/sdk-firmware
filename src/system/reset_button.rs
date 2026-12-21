//! GPIO-driven factory-reset gesture detection over an application-configured
//! `esp-hal` input, plus a best-effort reset-action registry and reboot delay.
//!
//! The button, its pull configuration, and which GPIO it is wired to (e.g. the
//! `GPIO0`/BOOT strap pin) are entirely the firmware's choice: this module only
//! consumes an already-constructed [`Input`]. Detection is interrupt-driven
//! (`wait_for_*_edge`), not polled, so an idle button costs no CPU time.

use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::gpio::{Input, Level};

/// Timing thresholds for the three gestures this module recognizes.
///
/// A hold between `short_press_threshold` and `long_press_threshold` is a dead
/// zone: it produces no event and clears any in-progress multiple-press streak,
/// so an ambiguous medium-length hold can never be misread as a short click.
#[derive(Debug, Clone, Copy)]
pub struct ResetButtonConfig {
	/// GPIO level that means "pressed" (e.g. `Level::Low` for a button wired
	/// to ground through the BOOT strap's pull-up).
	pub active_level: Level,
	/// Anti-bounce settle time applied after the pressed edge.
	pub debounce: Duration,
	/// Minimum continuous hold to fire [`ResetEvent::LongPress`].
	pub long_press_threshold: Duration,
	/// Releases held shorter than this qualify as a short click.
	pub short_press_threshold: Duration,
	/// Number of short clicks within `multiple_press_window` that fire
	/// [`ResetEvent::MultiplePress`] instead of individual short presses.
	pub multiple_press_count: u8,
	/// Maximum gap between consecutive short clicks for them to count toward
	/// the same multiple-press streak.
	pub multiple_press_window: Duration,
}

impl Default for ResetButtonConfig {
	fn default() -> Self {
		Self {
			active_level: Level::Low,
			debounce: Duration::from_millis(30),
			long_press_threshold: Duration::from_secs(5),
			short_press_threshold: Duration::from_secs(3),
			multiple_press_count: 3,
			multiple_press_window: Duration::from_millis(1500),
		}
	}
}

/// A gesture recognized on the button, carrying the measured value that
/// qualified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetEvent {
	/// Held for at least the configured long-press threshold.
	LongPress(Duration),
	/// Released before the long-press threshold, faster than the short-press
	/// threshold, and not the final click of a multiple-press streak.
	ShortPress(Duration),
	/// The Nth short click of a streak reached `multiple_press_count`.
	MultiplePress(u8),
}

/// Result of one [`ResetButton::progress`] step, for callers that want to show
/// their own feedback (screen, LED, log) while the button is held. The SDK
/// renders nothing by default; use this only if the application opts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetProgress {
	/// Still held; `elapsed` is time-since-press, `threshold` is the
	/// long-press target.
	Holding {
		/// Time held so far.
		elapsed: Duration,
		/// Long-press target for this hold.
		threshold: Duration,
	},
	/// A gesture completed.
	Triggered(ResetEvent),
	/// Released without completing any gesture (debounce bounce or dead zone).
	Released,
}

/// Interrupt-driven gesture recognizer over one already-configured GPIO input.
pub struct ResetButton<'d> {
	input: Input<'d>,
	config: ResetButtonConfig,
	current_press_start: Option<Instant>,
	press_count: u8,
	window_start: Option<Instant>,
}

impl<'d> ResetButton<'d> {
	/// Wraps an `esp-hal` input already configured (pin, pull) by the caller.
	pub fn new(input: Input<'d>, config: ResetButtonConfig) -> Self {
		Self {
			input,
			config,
			current_press_start: None,
			press_count: 0,
			window_start: None,
		}
	}

	fn is_active(&self) -> bool {
		match self.config.active_level {
			Level::High => self.input.is_high(),
			Level::Low => self.input.is_low(),
		}
	}

	async fn wait_for_press(&mut self) {
		match self.config.active_level {
			Level::High => self.input.wait_for_rising_edge().await,
			Level::Low => self.input.wait_for_falling_edge().await,
		}
	}

	async fn wait_for_release(&mut self) {
		match self.config.active_level {
			Level::High => self.input.wait_for_falling_edge().await,
			Level::Low => self.input.wait_for_rising_edge().await,
		}
	}

	fn reset_streak(&mut self) {
		self.press_count = 0;
		self.window_start = None;
	}

	fn register_short_press(&mut self, held: Duration) -> ResetEvent {
		let now = Instant::now();
		let continues_streak = self
			.window_start
			.is_some_and(|start| now - start <= self.config.multiple_press_window);
		self.press_count = if continues_streak {
			self.press_count + 1
		} else {
			1
		};
		self.window_start = Some(now);
		if self.press_count >= self.config.multiple_press_count {
			let count = self.press_count;
			self.reset_streak();
			ResetEvent::MultiplePress(count)
		} else {
			ResetEvent::ShortPress(held)
		}
	}

	/// Waits for the next completed gesture, ignoring bounces and dead-zone
	/// holds along the way.
	pub async fn watch(&mut self) -> ResetEvent {
		loop {
			if let ResetProgress::Triggered(event) =
				self.progress(self.config.long_press_threshold).await
			{
				return event;
			}
		}
	}

	/// Waits for the next progress step: either a `Holding` tick at most
	/// `interval` apart, or a final `Triggered`/`Released` outcome.
	///
	/// Callers that want feedback during a hold (e.g. a countdown on a
	/// display) poll this in a loop instead of [`ResetButton::watch`].
	pub async fn progress(&mut self, interval: Duration) -> ResetProgress {
		loop {
			if self.current_press_start.is_none() {
				self.wait_for_press().await;
				Timer::after(self.config.debounce).await;
				if !self.is_active() {
					continue; // debounced away, not a real press
				}
				self.current_press_start = Some(Instant::now());
			}
			let press_start = match self.current_press_start {
				Some(start) => start,
				None => {
					let now = Instant::now();
					self.current_press_start = Some(now);
					now
				}
			};
			let elapsed = Instant::now() - press_start;
			let remaining_to_long_press = self
				.config
				.long_press_threshold
				.checked_sub(elapsed)
				.unwrap_or(Duration::MIN);
			let tick = interval.min(remaining_to_long_press);

			match with_timeout(tick, self.wait_for_release()).await {
				Err(_) => {
					let elapsed = Instant::now() - press_start;
					if elapsed >= self.config.long_press_threshold {
						self.wait_for_release().await; // avoid retriggering while still held
						self.current_press_start = None;
						self.reset_streak();
						return ResetProgress::Triggered(ResetEvent::LongPress(
							self.config.long_press_threshold,
						));
					}
					return ResetProgress::Holding {
						elapsed,
						threshold: self.config.long_press_threshold,
					};
				}
				Ok(()) => {
					let held = Instant::now() - press_start;
					self.current_press_start = None;
					if held >= self.config.short_press_threshold {
						self.reset_streak(); // dead zone: neither short nor long
						return ResetProgress::Released;
					}
					return ResetProgress::Triggered(self.register_short_press(held));
				}
			}
		}
	}
}

/// One unit of state to clear or reset when a [`ResetEvent`] fires.
///
/// The SDK does not register any action by default; the application decides
/// what a reset means (Wi-Fi credentials, other stored settings, ...) by
/// listing its own actions.
pub trait ResetAction {
	/// Short name used for error reporting.
	fn name(&self) -> &'static str;
	/// Performs the reset. Errors are reported to the caller but do not stop
	/// the remaining actions in the list.
	fn execute(&mut self) -> Result<(), ResetActionError>;
}

/// A [`ResetAction`] that failed, identified by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResetActionError {
	/// The failing action's [`ResetAction::name`].
	pub action: &'static str,
}

/// Runs every action in order, best-effort: one failure does not prevent the
/// remaining actions from running. Returns the first error encountered, if
/// any.
pub fn execute_reset_actions(actions: &mut [&mut dyn ResetAction]) -> Option<ResetActionError> {
	let mut first_error = None;
	for action in actions.iter_mut() {
		if let Err(error) = action.execute() {
			first_error.get_or_insert(error);
		}
	}
	first_error
}

/// Reboot behavior after reset actions have run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RebootConfig {
	/// Whether to reboot automatically. Default `true`.
	pub enabled: bool,
	/// Delay before rebooting, giving the application time to show a warning
	/// (screen, LED, log) before power is cut to the running state. Default
	/// 10 seconds.
	pub delay: Duration,
}

impl Default for RebootConfig {
	fn default() -> Self {
		Self {
			enabled: true,
			delay: Duration::from_secs(10),
		}
	}
}

/// Waits `config.delay`, then triggers a software reset if `config.enabled`.
///
/// Does nothing if `config.enabled` is `false`, leaving reboot entirely to the
/// application. Callers that want to show a countdown during the delay should
/// not call this directly; instead await their own ticks against
/// `config.delay` and call `esp_hal::system::software_reset()` themselves.
pub async fn reboot_after_delay(config: &RebootConfig) {
	if !config.enabled {
		return;
	}
	Timer::after(config.delay).await;
	esp_hal::system::software_reset();
}

/// A step of [`run_reset_sequence`], reported through its `on_stage` callback
/// so the application can render its own feedback (progress bar, message,
/// icon, GIF, ...). The SDK renders nothing itself: it only tells the
/// application what is happening and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetStage {
	/// About to run the action at `index` (0-based) out of `total`.
	RunningAction {
		/// 0-based position of this action in the list.
		index: usize,
		/// Total number of actions in the list.
		total: usize,
		/// The action's [`ResetAction::name`].
		name: &'static str,
	},
	/// The action at `index` failed; the sequence continues regardless.
	ActionFailed {
		/// 0-based position of the failing action in the list.
		index: usize,
		/// Total number of actions in the list.
		total: usize,
		/// The action's [`ResetAction::name`].
		name: &'static str,
	},
	/// All actions ran; waiting `remaining` more out of `total` before reboot.
	WaitingForReboot {
		/// Time left before the reboot happens.
		remaining: Duration,
		/// The full delay this countdown started from (`RebootConfig::delay`).
		total: Duration,
	},
	/// The reboot delay elapsed; a software reset is about to happen.
	Rebooting,
}

/// Runs every action, then waits and reboots, reporting each step through
/// `on_stage` at most `tick_interval` apart during the reboot countdown.
///
/// This is the building block for a factory-reset screen: the application
/// supplies `on_stage` to update a progress bar with the remaining action
/// count, print a message per step, or swap an icon/GIF; the SDK only drives
/// the sequence and never draws anything itself. Returns the first action
/// error encountered, if any; does not return at all if `reboot.enabled` is
/// `true` (the board resets instead).
pub async fn run_reset_sequence(
	actions: &mut [&mut dyn ResetAction],
	reboot: &RebootConfig,
	tick_interval: Duration,
	mut on_stage: impl FnMut(ResetStage),
) -> Option<ResetActionError> {
	let total = actions.len();
	let mut first_error = None;
	for (index, action) in actions.iter_mut().enumerate() {
		on_stage(ResetStage::RunningAction {
			index,
			total,
			name: action.name(),
		});
		if let Err(error) = action.execute() {
			on_stage(ResetStage::ActionFailed {
				index,
				total,
				name: action.name(),
			});
			first_error.get_or_insert(error);
		}
	}

	if reboot.enabled {
		let mut remaining = reboot.delay;
		while remaining > Duration::MIN {
			on_stage(ResetStage::WaitingForReboot {
				remaining,
				total: reboot.delay,
			});
			let tick = tick_interval.min(remaining);
			Timer::after(tick).await;
			remaining = remaining.checked_sub(tick).unwrap_or(Duration::MIN);
		}
		on_stage(ResetStage::Rebooting);
		esp_hal::system::software_reset();
	}
	first_error
}
