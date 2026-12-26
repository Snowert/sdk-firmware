//! SSD1306 monochrome OLED (I2C) driver: bufferless terminal-mode text helpers
//! plus a buffered graphics-mode adapter for arbitrary RGB drawing (thresholded
//! to on/off pixels).
//!
//! This is the "monochrome" variant of an SSD1306 driver; a future color panel
//! driver (e.g. an SSD1331) would live in a sibling module instead of branching
//! this one by chip. Internally it is split by concern: [`driver`] (I2C
//! bring-up), [`text`] (terminal-mode grid rendering), and [`graphics`]
//! (buffered pixel drawing) — all re-exported here for a flat public API.

pub mod driver;
pub mod graphics;
pub mod text;

pub use driver::{
	DisplayError, GraphicsDisplay, TextDisplay, init_graphics, init_graphics_on_i2c,
	init_graphics_on_i2c_with_address, init_text, init_text_on_i2c, init_text_on_i2c_with_address,
};
pub use graphics::{GraphicsAdapter, clear, flush};
pub use text::{
	GRID_COLS, GRID_ROWS, HAlign, SharedTextDisplay, write_center, write_left, write_right,
	write_row,
};
