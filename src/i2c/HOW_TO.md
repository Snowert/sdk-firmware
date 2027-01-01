# I2C (`i2c-shared` & `i2c-scan`) — HOW TO

## When to use it

- **`i2c-shared`**: any firmware with two or more blocking I2C peripherals sharing the same bus
  (for example an SSD1306 OLED and a DS3231 RTC on GPIO8/9).
- **`i2c-scan`**: bring-up diagnostics, boot-time hardware checks, or factory tests that need to
  list responding 7-bit I2C addresses and compare them against an expected device list.

## Why

- Hardware-agnostic (`embedded_hal::i2c::I2c`, plus `embassy_sync` for `i2c-shared`): no `esp-hal`
  dependency, host unit-testable.
- **`SharedI2c`**: keeps interrupts enabled while I2C transfers execute; an RAII drop guard restores
  the bus even on error, and `acquire().await` groups multi-transfer sequences atomically.
- **`i2c-scan`**: zero heap allocation (`AddressSet` is a 16-byte `u128` bitmask), automatically
  sorted and deduplicated, with O(1) lookup and `diff` (`matched`, `missing`, `unexpected`).

## How

### Shared bus arbitration (`i2c-shared`)

```rust
use sdk_firmware::display::ssd1306_mono::{HAlign, init_text_on_i2c, write_row};
use sdk_firmware::i2c::SharedI2c;
use sdk_firmware::rtc::ds3231::Ds3231;
use static_cell::StaticCell;

static I2C_BUS: StaticCell<SharedI2c<I2c<'static, Blocking>>> = StaticCell::new();
let bus = I2C_BUS.init(SharedI2c::new(i2c));

// Pre-RTOS boot read:
let boot_utc = bus.with_bus_blocking(|i2c| Ds3231::new(i2c).read_utc_seconds());

// Driver owning a lightweight handle:
let mut display = init_text_on_i2c(bus.device())?;

// Async multi-transfer refresh:
let _guard = bus.acquire().await;
write_row(&mut display, 0, HAlign::Center, "12:34");
```

### Bus scan and expected-address comparison (`i2c-scan`)

```rust
use sdk_firmware::i2c::{ProbeMode, compare_scan, scan_bus, scan_bus_range};

// Default non-reserved range (0x08..=0x77) using ProbeMode::EmptyWrite:
let detected = scan_bus(&mut i2c);
// With SharedI2c: let detected = bus.with_bus_blocking(scan_bus)?;

// Compare against caller-supplied expected 7-bit addresses:
const EXPECTED: &[u8] = &[0x3C, 0x68]; // e.g. SSD1306 OLED + DS3231 RTC
let diff = compare_scan(detected, EXPECTED);

if !diff.all_expected_present() {
    // Missing expected device(s): inspect `diff.missing`
    warning!("I2C mismatch: {}", diff);
} else if !diff.is_exact_match() {
    // All expected devices responded, plus extra device(s) (e.g. 0x57 EEPROM)
    info!("I2C scan: {}", diff);
}

// Custom range or fallback probe mode (when a HAL rejects zero-length writes):
let eeprom_range = scan_bus_range(&mut i2c, 0x50, 0x57, ProbeMode::ReadByte);
```

## Notes

- Feature flags: `i2c-shared`, `i2c-scan` (independent; combine freely).
- `ProbeMode::EmptyWrite` is the default (`i2c.write(addr, &[])`, confirmed on `esp-hal`); it does
  not modify device registers. Use `ProbeMode::ReadByte` only if a HAL rejects zero-length writes or
  for read-only slaves (avoid it on devices whose reads clear latched status flags).
- `AddressSet::from_slice`, `AddressSet::diff_slice`, `compare_scan`, and `AddressSet::insert`
  safely ignore values greater than `0x7F` (`MAX_7BIT_ADDRESS`).
- `AddressSet` and `I2cScanDiff` implement `core::fmt::Display` (`0x3C, 0x57, 0x68` or `none`).
- Do not call `with_bus_blocking` re-entrantly on the same bus; the nested call returns
  `SharedI2cError::Busy`.
- Always drop the `SharedI2cGuard` before sleeping with `Timer::after_*` so other tasks can access
  the bus.
