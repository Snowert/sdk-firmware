# Display — HOW TO

## When to use it

Any firmware with a monochrome SSD1306 OLED (128x64, I2C) that wants to show text (status,
readings, IP address, ...) and/or graphics/animations (see the `media-gif` module for GIF
playback), or that needs driver-independent text rendering (see `display::text` and its own
`HOW_TO.md` for scrolling banners/overflow text).

## Why

- Two display modes are exposed because they serve different needs: [`init_text`] gives a
  bufferless, low-RAM terminal-mode display for text (16x8 character grid); [`init_graphics`]
  gives a buffered pixel framebuffer for arbitrary drawing. Use text mode unless you actually need
  pixel graphics — it uses far less RAM and CPU.
- [`GraphicsAdapter`] bridges the monochrome panel to the RGB888 `embedded-graphics::DrawTarget`
  used by generic drawing/animation code (e.g. [`crate::media::gif::animate`]), thresholding each
  pixel's luma into on/off. This is what keeps [`crate::media::gif`] itself free of any display or
  chip dependency.
- This is explicitly the "monochrome" driver; a future color panel (e.g. SSD1331) would be a
  sibling file in this module, not a branch of this one, so callers always know what pixel model
  they are getting.

## How

Text mode:

```rust
use sdk_firmware::display::ssd1306_mono::{init_text, write_center, HAlign, write_row};

let mut display = init_text(peripherals.I2C0, peripherals.GPIO8, peripherals.GPIO9)?;
write_center(&mut display, 3, "Hello");
write_row(&mut display, 7, HAlign::Right, "12:00");
```

Graphics mode, e.g. to play a GIF (needs the `media-gif` feature too):

```rust
use sdk_firmware::display::ssd1306_mono::{init_graphics, GraphicsAdapter};
use sdk_firmware::media::gif::animate;

let mut display = init_graphics(peripherals.I2C0, peripherals.GPIO8, peripherals.GPIO9)?;
let mut adapter = GraphicsAdapter { display: &mut display };
animate(GIF_BYTES, &mut adapter, &mut delay)?;
```

## Notes

- Share a `TextDisplay` between tasks/cores with [`SharedTextDisplay`] (a `Mutex`-guarded
  `Option`), initialized to `None` until [`init_text`] succeeds — display init failure is not
  fatal to the rest of the firmware.
- [`write_left`]/[`write_center`]/[`write_right`] always pad to the full row width, so a shorter
  line never leaves stale characters from a previous, longer one.
- [`clear`]/[`flush`] are the two graphics-mode operations you need after drawing: `clear` also
  flushes, `flush` alone pushes whatever is already in the buffer.
- For a banner that rotates through several messages, or a single line too long for the row, see
  the `display-text-scroll` feature ([`crate::display::text::scroll::Scroller`]) instead of
  writing your own timer logic — it feeds directly into
  [`write_left`]/[`write_center`]/[`write_right`].
- To share the I2C bus with another peripheral (e.g. a DS3231 RTC), enable `i2c-shared` and call
  `init_text_on_i2c(shared_bus.device())` (or `init_text_on_i2c_with_address` for `0x3D`); see
  [`../i2c/HOW_TO.md`](../i2c/HOW_TO.md).
