//! Declarative board GPIO mapping helpers.
//!
//! Firmwares declare logical pin roles in `pins.json`, generate
//! `$OUT_DIR/board_pins.rs` via `sdk_firmware::pins::generate_from_file` in
//! `build.rs` (with `features = ["pins-build"]`), and include the generated
//! `BoardPins` struct and `take_board_pins!` macro with [`board_pins!`] (with
//! `features = ["board-pins"]`).

#[cfg(feature = "pins-build")]
pub mod generator;

#[cfg(feature = "pins-build")]
pub use generator::{
	PinEntry, generate_from_file, generate_from_json, parse_pins_json, validate_entries,
};

/// Includes the compile-time generated `BoardPins` struct and
/// `take_board_pins!` macro from `$OUT_DIR/board_pins.rs`.
#[cfg(feature = "board-pins")]
#[macro_export]
macro_rules! board_pins {
	() => {
		include!(concat!(env!("OUT_DIR"), "/board_pins.rs"));
	};
}
