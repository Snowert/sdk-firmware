//! SSD1306 I2C bring-up: bus configuration and the two supported drawing modes.

use esp_hal::{
	Blocking,
	gpio::interconnect::{PeripheralInput, PeripheralOutput},
	i2c::master::{Config as I2cConfig, I2c, Instance},
};
use ssd1306::{
	I2CDisplayInterface, Ssd1306,
	mode::{BufferedGraphicsMode, TerminalMode},
	prelude::*,
};

/// Bufferless SSD1306 driver bound to an I2C bus, for text output.
pub type TextDisplay<I = I2c<'static, Blocking>> =
	Ssd1306<I2CInterface<I>, DisplaySize128x64, TerminalMode>;

/// Buffered SSD1306 driver bound to an I2C bus, for pixel graphics (e.g. GIF
/// playback via [`super::graphics::GraphicsAdapter`]).
pub type GraphicsDisplay<I = I2c<'static, Blocking>> =
	Ssd1306<I2CInterface<I>, DisplaySize128x64, BufferedGraphicsMode<DisplaySize128x64>>;

/// Configures the I2C bus and starts the SSD1306 driver in bufferless text
/// mode.
pub fn init_text(
	i2c0: impl Instance + 'static,
	sda: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
	scl: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
) -> Result<TextDisplay, DisplayError> {
	let i2c = new_i2c(i2c0, sda, scl)?;
	init_text_on_i2c(i2c)
}

/// Starts the SSD1306 driver in bufferless text mode over an already
/// configured I2C bus or shared-bus handle (default address `0x3C`).
pub fn init_text_on_i2c<I: embedded_hal::i2c::I2c>(i2c: I) -> Result<TextDisplay<I>, DisplayError> {
	let interface = I2CDisplayInterface::new(i2c);
	init_text_interface(interface)
}

/// Starts the SSD1306 driver in bufferless text mode over an already
/// configured I2C bus or shared-bus handle using a custom 7-bit `address`.
pub fn init_text_on_i2c_with_address<I: embedded_hal::i2c::I2c>(
	i2c: I,
	address: u8,
) -> Result<TextDisplay<I>, DisplayError> {
	let interface = I2CDisplayInterface::new_custom_address(i2c, address);
	init_text_interface(interface)
}

/// Configures the I2C bus and starts the SSD1306 driver in buffered graphics
/// mode.
pub fn init_graphics(
	i2c0: impl Instance + 'static,
	sda: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
	scl: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
) -> Result<GraphicsDisplay, DisplayError> {
	let i2c = new_i2c(i2c0, sda, scl)?;
	init_graphics_on_i2c(i2c)
}

/// Starts the SSD1306 driver in buffered graphics mode over an already
/// configured I2C bus or shared-bus handle (default address `0x3C`).
pub fn init_graphics_on_i2c<I: embedded_hal::i2c::I2c>(
	i2c: I,
) -> Result<GraphicsDisplay<I>, DisplayError> {
	let interface = I2CDisplayInterface::new(i2c);
	init_graphics_interface(interface)
}

/// Starts the SSD1306 driver in buffered graphics mode over an already
/// configured I2C bus or shared-bus handle using a custom 7-bit `address`.
pub fn init_graphics_on_i2c_with_address<I: embedded_hal::i2c::I2c>(
	i2c: I,
	address: u8,
) -> Result<GraphicsDisplay<I>, DisplayError> {
	let interface = I2CDisplayInterface::new_custom_address(i2c, address);
	init_graphics_interface(interface)
}

fn init_text_interface<I: embedded_hal::i2c::I2c>(
	interface: I2CInterface<I>,
) -> Result<TextDisplay<I>, DisplayError> {
	let mut display =
		Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0).into_terminal_mode();
	display.init().map_err(|_| DisplayError::InitFailed)?;
	let _ = display.clear();
	Ok(display)
}

fn init_graphics_interface<I: embedded_hal::i2c::I2c>(
	interface: I2CInterface<I>,
) -> Result<GraphicsDisplay<I>, DisplayError> {
	let mut display = Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0)
		.into_buffered_graphics_mode();
	display.init().map_err(|_| DisplayError::InitFailed)?;
	Ok(display)
}

fn new_i2c(
	i2c0: impl Instance + 'static,
	sda: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
	scl: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
) -> Result<I2c<'static, Blocking>, DisplayError> {
	I2c::new(i2c0, I2cConfig::default())
		.map(|i2c| i2c.with_sda(sda).with_scl(scl))
		.map_err(|_| DisplayError::InvalidI2cConfig)
}

/// Failures returned by [`init_text`] and [`init_graphics`].
#[derive(Debug)]
pub enum DisplayError {
	/// The I2C peripheral rejected the configuration.
	InvalidI2cConfig,
	/// The SSD1306 driver failed to initialize over I2C.
	InitFailed,
}
