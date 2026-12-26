# RTC (DS3231) — HOW TO

## When to use it

Any firmware that needs persistent UTC wall-clock time across reboots or offline periods using a
Maxim/Analog Devices DS3231 I2C real-time clock.

## Why

- Hardware-agnostic (`embedded_hal::i2c::I2c`): works with any dedicated or shared I2C bus and is
  fully unit-tested on the host.
- Pure integer calendar math (`UtcDateTime`) covering `2000-01-01T00:00:00Z` through
  `2099-12-31T23:59:59Z` with strict BCD and date validation.
- Checks the DS3231 oscillator stop flag (`OSF`) before trusting a read, and clears both `OSF` and
  `EOSC` when writing a valid time.

## How

```rust
use sdk_firmware::i2c::SharedI2c;
use sdk_firmware::rtc::ds3231::{Ds3231, RtcError};

let boot_utc = bus.with_bus_blocking(|i2c| Ds3231::new(i2c).read_utc_seconds());
match boot_utc {
    Ok(Ok(utc_seconds)) => { /* Anchor the application clock */ }
    Ok(Err(RtcError::OscillatorStopped)) => { /* Wait for NTP or user sync */ }
    Ok(Err(_)) | Err(_) => { /* RTC absent or busy */ }
}

// After NTP synchronization:
let _ = bus.with_bus(|i2c| Ds3231::new(i2c).set_utc_seconds(utc_seconds)).await;
```

## Notes

- Feature flag: `rtc-ds3231` (combine with `i2c-shared` when sharing the bus with an OLED).
- Avoid rewriting the DS3231 on every periodic poll when the time already agrees within 1–2 s,
  because writing the seconds register resets the chip's internal 1 Hz divider chain.
- See [`../i2c/HOW_TO.md`](../i2c/HOW_TO.md) for bus arbitration with other I2C devices.
