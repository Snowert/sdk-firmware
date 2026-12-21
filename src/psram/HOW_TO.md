# PSRAM probe — HOW TO

See [`allocator/HOW_TO.md`](allocator/HOW_TO.md) for the pool API. A passing result here is only
an isolated IRAM access check; validate the allocator and its real execution context separately.

## When to use it

Only when bringing up PSRAM support on a **new board or board revision** and you need to verify
that a minimal mapped PSRAM read/write and repeated sort can complete in an isolated IRAM routine.
This is a diagnostic tool, not a runtime dependency. `SortConfirmed` does not qualify ordinary
flash-backed code, Embassy tasks, an allocator, or a peripheral workload for PSRAM access.

## Why

- PSRAM bring-up on some Espressif boards has been observed to hang the CPU indefinitely on the
  very first real memory access, in a way a watchdog cannot always recover from (see the module's
  top-level doc for specifics). This module isolates that risk into a small, self-contained,
  multi-boot experiment instead of discovering it inside a full firmware image.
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
    Some(ProbeOutcome::SortConfirmed) => info!("PSRAM probe: isolated IRAM access passed"),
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
- Even with `SortConfirmed`, test the exact SDK pool/allocator and runtime context that the firmware
  will use. This probe intentionally avoids those paths and cannot certify them.
