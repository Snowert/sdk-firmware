# Shared I2C — HOW TO

## When to use it

Any firmware with two or more blocking I2C peripherals sharing the same bus (for example an SSD1306
OLED and a DS3231 RTC on GPIO8/9).

## Why

- Hardware-agnostic (`embedded_hal::i2c::I2c` + `embassy_sync`): no `esp-hal` dependency, host
  unit-testable.
- Keeps interrupts enabled while I2C transfers execute: only taking/restoring the bus handle from
  its `Option` slot runs inside a short critical section.
- An RAII drop guard restores the bus even if a transaction returns an error.
- `acquire().await` lets a task group multiple transfers atomically (such as writing several OLED
  rows) without another task interleaving on the bus.

## How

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

## Notes

- Feature flag: `i2c-shared`.
- Do not call `with_bus_blocking` re-entrantly on the same bus; the nested call returns
  `SharedI2cError::Busy`.
- Always drop the `SharedI2cGuard` before sleeping with `Timer::after_*` so other tasks can access
  the bus.
