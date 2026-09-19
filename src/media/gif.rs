//! Hardware-agnostic GIF playback: decodes into any `embedded-graphics` `DrawTarget`.
//!
//! This module knows nothing about displays, buses, or chips. Pair it with a display driver's
//! graphics adapter (e.g. [`crate::display::ssd1306_mono::GraphicsAdapter`]) to animate on
//! specific hardware.

use embedded_graphics::{draw_target::DrawTarget, image::ImageDrawable, pixelcolor::Rgb888};
use embedded_hal::delay::DelayNs;

/// Failures returned by [`animate`].
#[derive(Debug)]
pub enum GifError {
    /// `gif_bytes` was not a valid GIF, or used a feature this decoder does not support.
    InvalidData,
}

/// Decodes `gif_bytes` and loops its frames on `target` forever, waiting `delay` between frames
/// according to each frame's declared duration.
///
/// Returns only if the input cannot be decoded; a successful decode loops indefinitely.
pub fn animate<D>(
    gif_bytes: &[u8],
    target: &mut D,
    delay: &mut impl DelayNs,
) -> Result<(), GifError>
where
    D: DrawTarget<Color = Rgb888>,
{
    let gif = tinygif::Gif::<Rgb888>::from_slice(gif_bytes).map_err(|_| GifError::InvalidData)?;

    loop {
        for frame in gif.frames() {
            let _ = frame.draw(target);
            delay.delay_ms(u32::from(frame.delay_centis) * 10);
        }
    }
}
