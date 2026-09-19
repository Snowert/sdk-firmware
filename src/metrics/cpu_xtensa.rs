//! CPU usage gauge derived from scheduler idle time, using the Xtensa cycle counter.
//!
//! Xtensa-only (esp32/esp32s2/esp32s3): it reads `esp_hal::xtensa_lx`'s cycle counter, which does
//! not exist on RISC-V chips. There is no RISC-V equivalent in this crate yet; add a sibling
//! `cpu_riscv` module the same way if one is needed.

use super::write_percent;
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering};

// CPU usage is derived from idle cycles accumulated by `idle_hook` between two scrapes of
// `write_cpu_metrics`. It measures only the core running the scheduler this hook is installed on.
static IDLE_CYCLES_TOTAL: AtomicU32 = AtomicU32::new(0);
static LAST_CPU_SAMPLE_CYCLES: AtomicU32 = AtomicU32::new(0);
static LAST_CPU_SAMPLE_IDLE: AtomicU32 = AtomicU32::new(0);
static CPU_USAGE_PERCENT_X100: AtomicU32 = AtomicU32::new(0);

/// Scheduler idle hook that accumulates idle cycles between interrupts on the core it runs on.
///
/// Install it with `esp_rtos::start_with_idle_hook(timer, sdk_firmware::metrics::cpu_xtensa::idle_hook)`.
/// If this feature is disabled, pass a no-op `extern "C" fn() -> !` loop instead.
pub extern "C" fn idle_hook() -> ! {
    loop {
        let start = esp_hal::xtensa_lx::timer::get_cycle_count();
        esp_hal::interrupt::wait_for_interrupt();
        let elapsed = esp_hal::xtensa_lx::timer::get_cycle_count().wrapping_sub(start);
        IDLE_CYCLES_TOTAL.fetch_add(elapsed, Ordering::Relaxed);
    }
}

fn update_cpu_usage() {
    // Cycle-count wraparound is expected on Xtensa and handled by wrapping subtraction.
    let now_cycles = esp_hal::xtensa_lx::timer::get_cycle_count();
    let now_idle = IDLE_CYCLES_TOTAL.load(Ordering::Relaxed);
    let previous_cycles = LAST_CPU_SAMPLE_CYCLES.swap(now_cycles, Ordering::Relaxed);
    let previous_idle = LAST_CPU_SAMPLE_IDLE.swap(now_idle, Ordering::Relaxed);

    let elapsed_cycles = now_cycles.wrapping_sub(previous_cycles);
    let elapsed_idle = now_idle.wrapping_sub(previous_idle);
    if elapsed_cycles == 0 {
        return;
    }
    let busy = elapsed_cycles.saturating_sub(elapsed_idle);
    let usage_x100 = ((busy as u64 * 10_000) / elapsed_cycles as u64) as u32;
    CPU_USAGE_PERCENT_X100.store(usage_x100, Ordering::Relaxed);
}

/// Refreshes and writes the CPU usage gauge for the core [`idle_hook`] runs on.
pub fn write_cpu_metrics(output: &mut impl Write) {
    update_cpu_usage();
    write_percent(
        output,
        "firmware_cpu_usage_percent",
        "CPU usage percentage since the previous scrape",
        CPU_USAGE_PERCENT_X100.load(Ordering::Relaxed),
    );
}
