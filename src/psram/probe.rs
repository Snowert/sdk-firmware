//! Experimental PSRAM controller probe.
//!
//! **Board/revision specific and risky.** Only available on chips with PSRAM support (e.g.
//! esp32, esp32s2, esp32s3 — select the matching `chip-*` feature). On at least one ESP32-S3
//! N16R8 board, the very first CPU load/store into mapped PSRAM has been observed to hang
//! indefinitely (the instruction never retires), which a watchdog cannot always recover from.
//! Only use this to *investigate* whether a given board/firmware combination can safely use
//! PSRAM before enabling `esp_alloc::psram_allocator!` in that firmware; do not call it from a
//! normal boot path.
//!
//! The probe keeps a one-word note in RTC fast (persistent) memory across the reset it may
//! trigger, so the firmware can report the outcome after rebooting:
//!
//! - `0`: no experiment in progress;
//! - `1`: the raw write/read smoke test passed;
//! - `3`: the sort experiment started but did not finish (interrupted, likely by the watchdog);
//! - `4`: the sort experiment completed and validated correctly;
//! - `5`: the mapped region was empty or the sorted result was wrong.
//!
//! Call [`run`] once, early, before starting Embassy/RTOS and before any other PSRAM access.

use esp_hal::peripherals::{PSRAM, RTC_TIMER};
use esp_hal::psram::{FlashFreq, Psram, PsramConfig, PsramMode, PsramSize, SpiRamFreq};
use esp_hal::rtc_cntl::{Rtc, RwdtStage, SocResetReason};
use esp_hal::system::reset_reason;
use esp_hal::time::Duration;

const ARRAY_LEN: usize = 4096;

/// Time budget for the risky memory access before the watchdog resets the board. A best-effort
/// safety net, not a guarantee: recovery can fail if the hang happens on the very first access.
const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(30);

#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut RAW_PROBE_STATE: u32 = 0;

/// Outcome reported by [`run`], either about a previous boot's experiment or about a hard
/// precondition failure that prevented starting a new one.
#[derive(Debug)]
pub enum ProbeOutcome {
    /// A prior attempt was interrupted, likely by the watchdog, during the PSRAM sort.
    InterruptedDuringSort,
    /// A prior attempt completed and the sort was validated as correct.
    SortConfirmed,
    /// A prior attempt found the mapped region invalid, or the sort produced a wrong result.
    Failed,
    /// The previous boot was interrupted by the RTC watchdog during PSRAM access; not retrying.
    PreviousBootWatchdogReset,
    /// No PSRAM region is mapped.
    NoRegionMapped,
    /// The mapped region is smaller than the sort arena.
    RegionTooSmall,
}

/// Runs the probe and reports the previous attempt's outcome, if any, or triggers a fresh attempt
/// (which ends in a software reset so the caller observes the outcome after reboot).
///
/// First boot: a small raw write/read smoke test, then a reset. Second boot: a fixed-size arena
/// is allocated in PSRAM, filled, sorted, and validated.
pub fn run(psram: PSRAM<'static>, rtc_timer: RTC_TIMER<'static>) -> Option<ProbeOutcome> {
    let previous_probe = unsafe { core::ptr::read_volatile(&raw const RAW_PROBE_STATE) };
    if previous_probe == 3 {
        unsafe { core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, 0) };
        return Some(ProbeOutcome::InterruptedDuringSort);
    }
    if previous_probe == 4 {
        unsafe { core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, 0) };
        return Some(ProbeOutcome::SortConfirmed);
    }
    if previous_probe == 5 {
        unsafe { core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, 0) };
        return Some(ProbeOutcome::Failed);
    }
    if reset_reason() == Some(SocResetReason::SysRtcWdt) {
        // The watchdog restarted the board; do not automatically retry the same step.
        return Some(ProbeOutcome::PreviousBootWatchdogReset);
    }

    let mut rtc = Rtc::new(rtc_timer);
    rtc.rwdt.set_timeout(RwdtStage::Stage0, WATCHDOG_TIMEOUT);
    rtc.rwdt.enable();

    let config = PsramConfig {
        mode: PsramMode::Auto,
        size: PsramSize::Size(8 * 1024 * 1024),
        flash_frequency: FlashFreq::FlashFreq20m,
        ram_frequency: SpiRamFreq::Freq40m,
        core_clock: None,
    };

    let psram = Psram::new(psram, config);
    let (start, size) = psram.raw_parts();

    if size == 0 {
        rtc.rwdt.disable();
        return Some(ProbeOutcome::NoRegionMapped);
    }

    if previous_probe == 0 {
        // First boot: a minimal write/read smoke test, isolated from the full arena/sort test.
        unsafe {
            let ptr = start as *mut u32;
            core::ptr::write_volatile(ptr, 0xA5A5_A5A5);
            let read_back = core::ptr::read_volatile(ptr);
            if read_back != 0xA5A5_A5A5 {
                core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, 5);
                rtc.rwdt.disable();
                esp_hal::system::software_reset();
            }
        }
        unsafe { core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, 1) };
        rtc.rwdt.disable();
        esp_hal::system::software_reset();
    }

    // Second boot (`previous_probe == 1`): allocate a fixed array and sort it in place.
    unsafe { core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, 3) };

    if size < ARRAY_LEN * core::mem::size_of::<u32>() {
        unsafe { core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, 5) };
        rtc.rwdt.disable();
        return Some(ProbeOutcome::RegionTooSmall);
    }

    let arena = unsafe { core::slice::from_raw_parts_mut(start as *mut u32, ARRAY_LEN) };
    for (index, slot) in arena.iter_mut().enumerate() {
        *slot = (ARRAY_LEN - index) as u32;
    }

    // Deliberately simple bubble sort: the point is exercising repeated PSRAM reads/writes, not
    // algorithmic efficiency.
    for i in 0..arena.len() {
        for j in 0..arena.len() - 1 - i {
            if arena[j] > arena[j + 1] {
                arena.swap(j, j + 1);
            }
        }
    }

    let sorted = arena.windows(2).all(|pair| pair[0] <= pair[1]);
    unsafe { core::ptr::write_volatile(&raw mut RAW_PROBE_STATE, if sorted { 4 } else { 5 }) };
    rtc.rwdt.disable();
    esp_hal::system::software_reset();
}
