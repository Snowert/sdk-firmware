# `sdk-storage-mcp`

Token-efficient MCP server for inspecting and validating ESP32 `partitions.csv` layouts and calculating `sdk-firmware::storage` (`KvStore` / `RecordTable`) capacity and flash endurance.

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_inspect_partitions` | Summarize `partitions.csv` entries, sizes, hex ranges, and unallocated flash gaps. |
| `sdk_validate_partitions` | Validate alignment (64 KiB `app`, 4 KiB `data`), overlaps, flash bounds, and `wifi_cred` rules. |
| `sdk_generate_partitions` | Generate a complete or partial `partitions.csv` with automatic alignment and optional `remaining` sizing. |
| `sdk_storage_capacity` | Calculate 256-byte slot capacity, append headroom, compaction frequency, and NOR flash endurance. |

## Build & Run

```powershell
cargo build --release -p sdk-storage-mcp
./target/release/sdk-storage-mcp.exe --sdk-root ..
```
