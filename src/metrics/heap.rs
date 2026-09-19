//! Heap gauges backed by `esp-alloc`. Works for any chip `esp-alloc` supports; select it via the
//! crate's `chip-*` features.

use super::{write_gauge, write_percent};
use core::fmt::Write;
use esp_alloc::MemoryCapability;

fn region_totals(
    heap: &esp_alloc::HeapStats,
    capability: MemoryCapability,
) -> (usize, usize, usize) {
    heap.region_stats
        .iter()
        .flatten()
        .filter(|region| region.capabilities.contains(capability))
        .fold((0, 0, 0), |(size, used, free), region| {
            (size + region.size, used + region.used, free + region.free)
        })
}

/// Writes total/internal/external (e.g. PSRAM) heap size, usage, and free-space gauges, plus a
/// usage percentage, for the global `esp_alloc::HEAP`.
pub fn write_heap_metrics(output: &mut impl Write) {
    let heap = esp_alloc::HEAP.stats();
    let (internal_size, internal_used, internal_free) =
        region_totals(&heap, MemoryCapability::Internal);
    let (external_size, external_used, external_free) =
        region_totals(&heap, MemoryCapability::External);
    let heap_usage_x100 = if heap.size == 0 {
        0
    } else {
        ((heap.current_usage as u64 * 10_000) / heap.size as u64) as u32
    };

    write_gauge(
        output,
        "firmware_heap_size_bytes",
        "Total heap size in bytes",
        heap.size,
    );
    write_gauge(
        output,
        "firmware_heap_used_bytes",
        "Current heap usage in bytes",
        heap.current_usage,
    );
    write_gauge(
        output,
        "firmware_heap_free_bytes",
        "Current free heap in bytes",
        heap.size.saturating_sub(heap.current_usage),
    );
    write_gauge(
        output,
        "firmware_internal_heap_size_bytes",
        "Internal heap size in bytes",
        internal_size,
    );
    write_gauge(
        output,
        "firmware_internal_heap_used_bytes",
        "Internal heap usage in bytes",
        internal_used,
    );
    write_gauge(
        output,
        "firmware_internal_heap_free_bytes",
        "Internal heap free bytes",
        internal_free,
    );
    write_gauge(
        output,
        "firmware_external_heap_size_bytes",
        "External (e.g. PSRAM) heap size in bytes",
        external_size,
    );
    write_gauge(
        output,
        "firmware_external_heap_used_bytes",
        "External (e.g. PSRAM) heap usage in bytes",
        external_used,
    );
    write_gauge(
        output,
        "firmware_external_heap_free_bytes",
        "External (e.g. PSRAM) heap free bytes",
        external_free,
    );
    write_percent(
        output,
        "firmware_heap_usage_percent",
        "Heap usage percentage",
        heap_usage_x100,
    );
}
