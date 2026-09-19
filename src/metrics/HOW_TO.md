# Metrics — HOW TO

## When to use it

Any firmware that wants to expose Prometheus-style metrics (e.g. over the `net-http` module's
`/metrics` route) for heap usage, CPU load, or its own counters (HTTP requests served, commands
processed, errors seen, queue depth, ...).

## Why

- [`crate::metrics::Counter`]/[`crate::metrics::Gauge`] are tiny, allocation-free, `no_std`
  primitives built on `portable-atomic`, so they work even on single-core RISC-V chips without the
  `A` (atomic) extension — declare them as `static`s anywhere in the firmware, no feature required.
- Heap ([`metrics::heap`]) and CPU ([`metrics::cpu_xtensa`]) metrics are separate, opt-in
  submodules because they pull in a specific dependency (`esp-alloc`) or only work on a specific
  hardware family (Xtensa cycle counter) — a firmware that doesn't need them doesn't pay for them.
- The text formatting ([`crate::metrics::write_counter`]/[`write_gauge`]/[`write_percent`])
  matches the Prometheus text exposition format, so the output can be scraped directly.

## How

1. Declare your own counters/gauges next to the code that updates them (no feature needed):

   ```rust
   use sdk_firmware::metrics::Counter;

   static HTTP_REQUESTS_TOTAL: Counter = Counter::new();

   // in the request handler:
   HTTP_REQUESTS_TOTAL.inc();
   ```

2. Enable `metrics-heap` (any chip) and/or `metrics-cpu-xtensa` (Xtensa chips only: esp32/s2/s3)
   for the built-in hardware gauges:

   ```toml
   sdk-firmware = { path = "...", features = ["metrics-heap", "metrics-cpu-xtensa"] }
   ```

   For `metrics-cpu-xtensa`, install the idle hook when starting the scheduler:

   ```rust
   esp_rtos::start_with_idle_hook(timer, sdk_firmware::metrics::cpu_xtensa::idle_hook);
   ```

3. Format a response body (e.g. for an HTTP `/metrics` route):

   ```rust
   use sdk_firmware::metrics::{heap::write_heap_metrics, cpu_xtensa::write_cpu_metrics, write_counter};

   let mut body = heapless::String::<2048>::new();
   write_heap_metrics(&mut body);
   write_cpu_metrics(&mut body);
   write_counter(&mut body, "firmware_http_requests_total", "HTTP requests received", HTTP_REQUESTS_TOTAL.get());
   ```

## Notes

- `Gauge` tracks its own high-water mark ([`crate::metrics::Gauge::max`]) for free — useful for
  queue depths and burst diagnosis without a separate counter.
- There is no RISC-V CPU-usage backend yet; add a sibling `metrics::cpu_riscv` module the same way
  if one is needed, rather than branching `cpu_xtensa` by chip.
