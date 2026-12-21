# `sdk-budget-mcp`

Token-efficient MCP server for estimating SRAM/DMA/PSRAM memory footprints, planning `PsramArena` layouts, and auditing static/heap allocations in `sdk-firmware` projects.

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_memory_footprint` | Estimate internal SRAM, DMA, and PSRAM metadata overhead for a target ESP32 chip and feature set. |
| `sdk_psram_arena_plan` | Compute PSRAM payload bytes, SRAM `BlockMeta` overhead (~24 B/block), and Rust `ClassSpec` setup from a spec string. |
| `sdk_audit_memory` | Scan a firmware project's `src/` for `heap_allocator!`, `psram_allocator!`, `PsramArena::new`, and static array allocations. |

## Build & Run

```powershell
cargo build --release -p sdk-budget-mcp
./target/release/sdk-budget-mcp.exe --sdk-root ..
```
