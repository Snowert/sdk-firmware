---
description: Always use the sdk-budget MCP server for SRAM/PSRAM/DMA footprint estimation, PsramArena planning, and static memory audits.
---

# `sdk-budget` MCP Usage Rule

When estimating SRAM/PSRAM/DMA usage, planning `PsramArena` classes, or auditing static/heap allocations:

1. **Use `sdk-budget` MCP tools first**:
   - `sdk_memory_footprint`: estimate internal SRAM, DMA, and PSRAM metadata overhead for a target chip and feature set.
   - `sdk_psram_arena_plan`: compute PSRAM payload bytes, SRAM `BlockMeta` overhead, and Rust `ClassSpec` setup.
   - `sdk_audit_memory`: scan a firmware project's `src/` for `heap_allocator!`, `psram_allocator!`, `PsramArena::new`, and static array allocations.
