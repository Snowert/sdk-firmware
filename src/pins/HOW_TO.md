# Declarative Board Pins — HOW TO

## When to use it

Use `board-pins` (with `pins-build` in `[build-dependencies]`) whenever a firmware needs to reassign ESP32 GPIOs for a new PCB revision without editing Rust source files.

## Why

- **Zero runtime overhead**: `pins.json` is parsed and validated at compile time on the host; no JSON parser or heap allocation is compiled into the `no_std` firmware.
- **Conflict & sharing safety**: two roles cannot accidentally claim the same `GPIOx` unless they explicitly declare the same `"function"` (e.g. `"i2c_sda"` on a shared I2C bus).
- **AI/PCB-ready**: `sdk-pins-mcp` can extract GPIO-to-net connections from KiCad `.kicad_pcb` / `.kicad_sch` files and update/validate `pins.json` directly.

## How

1. Add `sdk-firmware` with `features = ["pins-build"]` to `[build-dependencies]`, and enable `"board-pins"` on `sdk-firmware` in `[dependencies]`.
2. Create `resources/pins.json`:

   ```json
   {
     "chip": "esp32s3",
     "pins": {
       "touch": { "gpio": 1, "function": "gpio_in" },
       "encoder_clk": { "gpio": 4, "function": "gpio_in" },
       "i2c_sda_oled": { "gpio": 8, "function": "i2c_sda" },
       "i2c_sda_rtc": { "gpio": 8, "function": "i2c_sda" }
     }
   }
   ```

3. Call `sdk_firmware::pins::generate_from_file("resources/pins.json", "esp32s3");` in `build.rs`.
4. Include and take the pins in `main.rs`:

   ```rust
   sdk_firmware::board_pins!();

   let mut peripherals = esp_hal::init(esp_hal::Config::default());
   let pins = take_board_pins!(peripherals);
   // Pass `pins.touch` (`AnyPin<'static>`), `pins.encoder_clk`, etc. to tasks.
   ```
