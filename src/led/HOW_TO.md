# LED — HOW TO

## When to use it

- `led::color`: any firmware that needs an RGB `Color` type with named/hex parsing (HTTP body,
  CLI, config file, ...) — independent of any specific LED driver.
- `led::ws2812`: any firmware driving one or more WS2812/NeoPixel LEDs over RMT.

## Why

- [`crate::led::color::Color`] has no hardware dependency, so it is always available (no feature
  needed) and centralizes parsing so a firmware doesn't reimplement hex/name parsing for every
  input source — see its `From<&str>`/`From<u32>` impls. A future driver (addressable strips,
  single-color PWM LEDs, ...) reuses it instead of rolling its own.
- The RMT waveform generation and GRB byte ordering are fiddly and easy to get subtly wrong; the
  `ws2812` driver hides them behind [`crate::led::ws2812::set_led_color`], which only needs a
  `Color` — it does not reimplement or re-export color parsing itself.
- Neither module owns a GPIO or RMT channel: `ws2812` only drives a channel the firmware already
  configured, so it works with whatever pin/channel numbering the firmware's board uses.

## How

1. `led::color` is always available, no feature needed. Enable `led-ws2812` for the driver:

   ```toml
   sdk-firmware = { path = "...", features = ["led-ws2812"] }
   ```

2. Configure an RMT TX channel on the desired GPIO (firmware's responsibility, via `esp-hal`),
   then drive it:

   ```rust
   use sdk_firmware::led::color::Color;
   use sdk_firmware::led::ws2812::set_led_color;

   let color: Color = "orange".into(); // also accepts "#ff8800", "#f80", 0xff8800u32
   match set_led_color(channel, color) {
       Ok(channel) => { /* store `channel` for the next update */ }
       Err(err) => { /* transmission failed; `err.0` is the channel, still usable */ }
   }
   ```

3. Run it from a task/core that can afford to block until the frame is transmitted (a few tens of
   microseconds per LED) — don't call it directly from a latency-sensitive path like an HTTP
   handler; hand the color off through a queue to a dedicated worker instead.

## Notes

- `Color::from_rgb`/`BLACK`/`WHITE`/`RED`/`GREEN`/`BLUE` are available for callers that already
  have RGB components and want to skip string parsing.
- Unknown color names or malformed hex fall back to `Color::BLACK` rather than erroring, since
  this is meant to sit behind untrusted user input (see [`crate::led::color::Color`] docs).
