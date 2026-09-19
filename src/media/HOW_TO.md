# Media (GIF playback) — HOW TO

## When to use it

Any firmware that wants to decode and loop a GIF animation onto a display, LED matrix, or any
other pixel sink — without tying that logic to one specific display driver or chip.

## Why

- [`crate::media::gif::animate`] only depends on `embedded-graphics`'s `DrawTarget` trait and
  `embedded-hal`'s `DelayNs` trait: it has zero knowledge of I2C, SPI, or any Espressif chip. Pair
  it with any display driver's `DrawTarget` implementation (e.g.
  [`crate::display::ssd1306_mono::GraphicsAdapter`] for a monochrome OLED) to run on real
  hardware, or with a software/test target to check playback logic off-device.
- Keeping this decode/animate loop separate from the display driver means adding a new display
  later (color panel, LED matrix, ...) does not require touching this module at all.

## How

1. Enable the feature:

   ```toml
   sdk-firmware = { path = "...", features = ["media-gif"] }
   ```

2. Bundle the GIF bytes (e.g. `include_bytes!("../assets/animation.gif")`) and animate into a
   `DrawTarget`:

   ```rust
   use sdk_firmware::media::gif::animate;

   const ANIMATION: &[u8] = include_bytes!("../assets/animation.gif");

   // `target` is anything implementing `embedded_graphics::draw_target::DrawTarget<Color = Rgb888>`.
   // `delay` is anything implementing `embedded_hal::delay::DelayNs`.
   animate(ANIMATION, &mut target, &mut delay)?;
   ```

3. `animate` loops forever on success (it is meant to own the task/core it runs on); it only
   returns `Err(GifError::InvalidData)` if the input could not be decoded at all. Run it on a
   dedicated core/task with enough stack for the decoder's LZW dictionary (tens of KiB — check
   `tinygif`'s docs for the exact figure for your GIF's color/table depth).

## Notes

- This module never touches hardware, so it never logs; convert `GifError` to whatever your
  firmware's logging/error-reporting looks like at the call site.
