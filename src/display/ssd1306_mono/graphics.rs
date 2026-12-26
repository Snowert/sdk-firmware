//! Buffered graphics-mode drawing: an `embedded-graphics` adapter over the
//! panel's on/off pixels.

use super::driver::GraphicsDisplay;
use embedded_graphics::{
	Pixel,
	draw_target::DrawTarget,
	geometry::{OriginDimensions, Size},
	pixelcolor::{BinaryColor, Rgb888, RgbColor},
};

use esp_hal::{Blocking, i2c::master::I2c};

/// Adapts this monochrome panel to the RGB888 `embedded-graphics` `DrawTarget`
/// used by generic graphics/animation code (e.g.
/// [`crate::media::gif::animate`]), thresholding each pixel's luma into on/off.
pub struct GraphicsAdapter<'a, I = I2c<'static, Blocking>> {
	/// The buffered display being adapted.
	pub display: &'a mut GraphicsDisplay<I>,
}

impl<I: embedded_hal::i2c::I2c> OriginDimensions for GraphicsAdapter<'_, I> {
	fn size(&self) -> Size {
		self.display.size()
	}
}

impl<I: embedded_hal::i2c::I2c> DrawTarget for GraphicsAdapter<'_, I> {
	type Color = Rgb888;
	type Error = core::convert::Infallible;

	fn draw_iter<It>(&mut self, pixels: It) -> Result<(), Self::Error>
	where
		It: IntoIterator<Item = Pixel<Rgb888>>,
	{
		for Pixel(point, color) in pixels {
			if point.x < 0 || point.y < 0 {
				continue;
			}
			let luma =
				(u32::from(color.r()) * 30 + u32::from(color.g()) * 59 + u32::from(color.b()) * 11)
					/ 100;
			self.display
				.set_pixel(point.x as u32, point.y as u32, luma > 127);
		}
		Ok(())
	}
}

/// Clears the panel and flushes it to hardware.
pub fn clear<I: embedded_hal::i2c::I2c>(display: &mut GraphicsDisplay<I>) {
	let _ = display.clear(BinaryColor::Off);
	let _ = display.flush();
}

/// Flushes buffered graphics content to hardware.
pub fn flush<I: embedded_hal::i2c::I2c>(display: &mut GraphicsDisplay<I>) {
	let _ = display.flush();
}
