# PSRAM probe — HOW TO

See [`allocator/HOW_TO.md`](allocator/HOW_TO.md) for actually storing data in PSRAM once this
probe has confirmed it's safe on your board.

## When to use it

Only when bringing up PSRAM support on a **new board or board revision** and you need to find out
whether real CPU load/store access to the mapped PSRAM region is safe on that specific hardware,
before relying on it in a real firmware. This is a diagnostic tool, not a runtime dependency.

## Why

- PSRAM bring-up on some Espressif boards has been observed to hang the CPU indefinitely on the
  very first real memory access, in a way a watchdog cannot always recover from (see the module's
  top-level doc for specifics). This module isolates that risk into a small, self-contained,
  two-boot experiment instead of discovering it inside a full firmware image.
- It never touches the global allocator or any other firmware state — it only maps PSRAM directly
  and does a smoke test, then a sort, so a failure doesn't corrupt anything else.
- It survives the reset it may trigger by keeping a one-word note in persistent RTC fast memory,
  so [`crate::psram::probe::run`] can report *what happened on the previous boot* even if that
  previous boot never returned.

## How

Call it once, as early as possible in `main`, before Embassy/RTOS starts and before any other
PSRAM access:

```rust
use sdk_firmware::psram::probe::{run, ProbeOutcome};

match run(peripherals.PSRAM, peripherals.RTC_TIMER) {
    None => { /* first boot of a fresh attempt: it will reset itself, this arm is rarely seen */ }
    Some(ProbeOutcome::SortConfirmed) => info!("PSRAM probe: safe on this board"),
    Some(other) => error!("PSRAM probe: {other:?}"),
}
```

Because the probe resets the board mid-experiment, you will typically see the *previous* attempt's
outcome reported after a couple of power cycles/resets rather than a single call resolving it.

## What NOT to do

- Do not call this from a normal boot path of a shipping firmware — it is a one-time bring-up
  investigation, not a health check.
- Do not skip it and assume PSRAM works because it did on a similar board: this exists precisely
  because that assumption has failed before on this hardware family (esp32/esp32s2/esp32s3 only).
- If the outcome is anything other than [`ProbeOutcome::SortConfirmed`], do not enable
  `esp_alloc::psram_allocator!` in that firmware.
