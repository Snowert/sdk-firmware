# Logging — HOW TO

## When to use it

Any firmware that wants leveled, colorized serial output with a runtime-adjustable verbosity
(e.g. toggled from an HTTP route) instead of hardcoded `esp_println::println!` calls.

## Why

- One log line format across the whole firmware, with severity-based ANSI coloring.
- The minimum level is a runtime `AtomicU8`, not a compile-time constant: a firmware can expose a
  `/log?level=debug` route (see [`crate::logging::set_level_from_name`]) without rebuilding.
- `debug!`/`trace!` fully disappear (arguments included) unless `debug-logs`/`trace-logs` are
  enabled, so the verbose paths cost nothing in a release firmware that doesn't opt in.
- The level model (`logging::LogLevel`) has no I/O and no feature gate, so it is always available;
  only the backend that prints it (`logging-esp-uart`) is opt-in. This keeps the door open for a
  different backend (defmt, RTT, ...) later without touching the model.

## How

1. Enable the backend feature (there is currently one: `logging-esp-uart`), plus `debug-logs`/
   `trace-logs` if you want those levels compiled in:

   ```toml
   sdk-firmware = { path = "...", features = ["logging-esp-uart", "debug-logs"] }
   ```

2. Log from anywhere in the firmware with the crate-root macros:

   ```rust
   use sdk_firmware::{success, info, warning, error, debug};

   success!("Wi-Fi AP up: {ssid}");
   info!("heap: {} bytes free", free_bytes);
   debug!("frame took {us} us"); // compiled out unless `debug-logs` is enabled
   ```

3. Change the runtime level, e.g. from an HTTP handler:

   ```rust
   use sdk_firmware::logging::set_level_from_name;

   if let Some(level) = set_level_from_name(requested_level) {
       info!("log level changed to {}", level.name());
   }
   ```

## Millisecond timestamps

Register a monotonic millisecond clock early in `main` (and optionally anchor it
once RTC/NTP/browser time is known):

```rust
use sdk_firmware::logging::{set_uptime_provider, set_utc_offset_minutes, set_wall_clock};

set_uptime_provider(uptime_ms);
// Before wall-clock sync: `[+00:04.250] [INFO] ...`
set_wall_clock(unix_utc_seconds, 60); // UTC+1
// After wall-clock sync:  `[2027-01-02 14:22:29.456] [INFO] ...`
set_utc_offset_minutes(120); // DST change without re-anchoring UTC
```

Formatting lives in `logging::clock` (`TIMESTAMP_BUF_LEN = 24`, pure integer
`no_std` Gregorian conversion) and advances with millisecond resolution between
RTC/NTP updates.

## Picking a level

- `trace!`/`debug!`: step-by-step or development-time detail, expected to be off in production.
- `info!`: normal operation milestones.
- `success!`: notable positive outcome (peripheral initialized, connection accepted).
- `warning!`: recoverable but unexpected.
- `error!`: a caller should act on this.
- `cyber!`: same severity as `error!`, kept distinct only for a differently styled/branded line.
