//! Bufferless terminal-mode text rendering: a fixed character grid over the
//! SSD1306's row/column addressing.

use super::driver::TextDisplay;
use embassy_sync::mutex::Mutex;
use esp_sync::RawMutex;

/// Display guarded by a mutex so it can be shared between tasks/cores.
pub type SharedTextDisplay = Mutex<RawMutex, Option<TextDisplay>>;

/// Runs one complete display update while holding the shared display mutex.
///
/// Keep all writes belonging to one visual update inside `update`. A second
/// task waits until the closure returns, so it cannot interleave rows or
/// individual I2C character writes.
pub async fn with_display<R>(
	shared: &SharedTextDisplay,
	update: impl FnOnce(&mut TextDisplay) -> R,
) -> Option<R> {
	let mut guard = shared.lock().await;
	guard.as_mut().map(update)
}

/// The 128x64 panel exposes an 8x8 glyph grid in terminal mode: 16 columns by 8
/// rows.
pub const GRID_COLS: usize = 16;
/// Number of character rows in the terminal-mode glyph grid (see
/// [`GRID_COLS`]).
pub const GRID_ROWS: u8 = 8;

/// Horizontal text alignment within a character row.
#[derive(Clone, Copy)]
pub enum HAlign {
	/// Aligned to the leftmost column.
	Left,
	/// Centered within the row, padded evenly on both sides.
	Center,
	/// Aligned to the rightmost column.
	Right,
}

/// Overwrites one full character row, aligning and padding `text` to the grid
/// width so leftover characters from a previous, longer line never remain on
/// screen.
pub fn write_row<I: embedded_hal::i2c::I2c>(
	display: &mut TextDisplay<I>,
	row: u8,
	halign: HAlign,
	text: &str,
) {
	let row = row.min(GRID_ROWS - 1);
	let len = text.len().min(GRID_COLS);
	let start = match halign {
		HAlign::Left => 0,
		HAlign::Center => (GRID_COLS - len) / 2,
		HAlign::Right => GRID_COLS - len,
	};

	let _ = display.set_position(0, row);
	let bytes = text.as_bytes();
	for col in 0..GRID_COLS {
		let c = if col >= start && col < start + len {
			bytes[col - start] as char
		} else {
			' '
		};
		let _ = display.print_char(c);
	}
}

/// Writes text left-aligned on the given row.
pub fn write_left<I: embedded_hal::i2c::I2c>(display: &mut TextDisplay<I>, row: u8, text: &str) {
	write_row(display, row, HAlign::Left, text);
}

/// Writes text right-aligned on the given row.
pub fn write_right<I: embedded_hal::i2c::I2c>(display: &mut TextDisplay<I>, row: u8, text: &str) {
	write_row(display, row, HAlign::Right, text);
}

/// Writes text centered on the given row.
pub fn write_center<I: embedded_hal::i2c::I2c>(display: &mut TextDisplay<I>, row: u8, text: &str) {
	write_row(display, row, HAlign::Center, text);
}
