//! SSD1306 I2C bring-up: bus configuration and the two supported drawing modes.

use esp_hal::Blocking;
use esp_hal::gpio::interconnect::{PeripheralInput, PeripheralOutput};
use esp_hal::i2c::master::{Config as I2cConfig, I2c, Instance};
use ssd1306::{
    I2CDisplayInterface, Ssd1306,
    mode::{BufferedGraphicsMode, TerminalMode},
    prelude::*,
};

/// Bufferless SSD1306 driver bound to an I2C bus, for text output.
pub type TextDisplay =
    Ssd1306<I2CInterface<I2c<'static, Blocking>>, DisplaySize128x64, TerminalMode>;

/// Buffered SSD1306 driver bound to an I2C bus, for pixel graphics (e.g. GIF playback via
/// [`super::graphics::GraphicsAdapter`]).
pub type GraphicsDisplay = Ssd1306<
    I2CInterface<I2c<'static, Blocking>>,
    DisplaySize128x64,
    BufferedGraphicsMode<DisplaySize128x64>,
>;

/// Configures the I2C bus and starts the SSD1306 driver in bufferless text mode.
pub fn init_text(
    i2c0: impl Instance + 'static,
    sda: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
    scl: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
) -> Result<TextDisplay, DisplayError> {
    let i2c = new_i2c(i2c0, sda, scl)?;
    let interface = I2CDisplayInterface::new(i2c);
    let mut display =
        Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0).into_terminal_mode();
    display.init().map_err(|_| DisplayError::InitFailed)?;
    let _ = display.clear();
    Ok(display)
}

/// Configures the I2C bus and starts the SSD1306 driver in buffered graphics mode.
pub fn init_graphics(
    i2c0: impl Instance + 'static,
    sda: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
    scl: impl PeripheralInput<'static> + PeripheralOutput<'static> + 'static,
) -> Result<GraphicsDisplay, DisplayError> {
    let i2c = new_i2c(i2c0, sda, scl)?;
    let interface = I2CDisplayInterface::new(i2c);
    let mut display =
        Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0)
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
