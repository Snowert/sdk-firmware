//! Zero-dependency build-time generator for `sdk-firmware` declarative GPIO
//! mappings (`pins.json` -> `$OUT_DIR/board_pins.rs`).
//!
//! Call [`generate_from_file`] from a firmware's `build.rs`:
//! ```rust,ignore
//! fn main() {
//!     esp_metadata_generated::Chip::Esp32s3.define_cfgs();
//!     sdk_pins_build::generate_from_file("resources/pins.json", "esp32s3");
//! }
//! ```

mod generator;

pub use generator::{
	PinEntry, generate_from_file, generate_from_json, parse_pins_json, validate_entries,
};
