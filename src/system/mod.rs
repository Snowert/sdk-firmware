//! System-level utilities that are not tied to one peripheral theme (buttons,
//! reboot orchestration, and similar cross-cutting concerns).

#[cfg(feature = "system-reset-button")]
/// GPIO-driven factory-reset gesture detection, reset-action registry, and
/// reboot helpers.
pub mod reset_button;

#[cfg(feature = "system-reset-button")]
pub use reset_button::{
	ResetAction, ResetActionError, ResetButton, ResetButtonConfig, ResetEvent, ResetProgress,
	ResetStage, RebootConfig, execute_reset_actions, reboot_after_delay, run_reset_sequence,
};
