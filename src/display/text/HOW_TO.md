# Text scrolling — HOW TO

## When to use it

Any firmware showing text on a fixed-width character-grid display (e.g.
[`crate::display::ssd1306_mono`]'s text mode) that needs either:

- a **scrolling banner** cycling through several messages, or
- a single line whose content is **too long to fit**, with the overflow scrolled into view.

## Why

- [`crate::display::text::scroll::Scroller`] only reasons about character counts and abstract ticks — it
  never touches I2C/SPI or any display type, so the same scroller drives a monochrome OLED row, a
  future color display, or an LED matrix without changes.
- One state machine covers both use cases from the request: a rotating sequence of phrases (each
  held for a pause, one after another) and a single overflowing line (held at the start, scrolled
  to the end, then looped) — pick which one you need just by how many items you pass to
  [`Scroller::new`].
- Pausing (instead of scrolling continuously) is built in: every item — including a single one
  that loops back to itself — is held still for `pause_ticks` before it starts moving, so text is
  actually readable instead of a blur.

## How

1. Enable the feature:

   ```toml
   sdk-firmware = { path = "...", features = ["display-text-scroll"] }
   ```

2. Rotating banner (pauses between each phrase):

   ```rust
   use sdk_firmware::display::text::scroll::Scroller;
   use sdk_firmware::display::ssd1306_mono::{write_left, GRID_COLS};

   let messages = ["Temp: 21C", "Wi-Fi: connected", "Uptime: 3h12"];
   let mut banner = Scroller::new(&messages, GRID_COLS, 10); // 10 ticks of pause per message

   // once per tick (e.g. every 300 ms via an embassy_time::Ticker):
   banner.advance();
   write_left(&mut display, 0, banner.current());
   ```

3. Single line too long for the row (pauses at the start of each pass, then scrolls):

   ```rust
   let long_line = ["Connect to http://192.168.4.1/ to configure this device"];
   let mut overflow = Scroller::new(&long_line, GRID_COLS, 6);

   overflow.advance();
   write_left(&mut display, 7, overflow.current());
   ```

## Notes

- The tick cadence is entirely up to the caller — drive `advance()` from whatever timer/ticker the
  firmware already uses; `pause_ticks` is expressed in that same unit, so e.g. a 300 ms tick with
  `pause_ticks = 10` holds each item for 3 seconds.
- [`Scroller::current`] returns a byte slice of the original `&str`, so items must be ASCII (like
  the rest of the `display` module's text helpers) — [`Scroller::new`] asserts this in debug
  builds.
- [`write_left`]/[`write_center`]/[`write_right`] in `display::ssd1306_mono` pad the *whole* row,
  so if you need other static content on the same row, compose the full row string yourself before
  writing it instead of calling them directly with a narrower `width`.
