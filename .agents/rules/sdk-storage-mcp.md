---
description: Always use the sdk-storage MCP server for partitions.csv validation/inspection and KvStore/RecordTable capacity planning.
---

# `sdk-storage` MCP Usage Rule

When inspecting or validating ESP32 `partitions.csv` tables or sizing `sdk-firmware::storage` partitions:

1. **Use `sdk-storage` MCP tools first**:
   - `sdk_inspect_partitions`: summarize partition offsets, sizes, types, and free flash gaps.
   - `sdk_validate_partitions`: verify 64 KiB `app` / 4 KiB `data` alignment, overlaps, flash bounds, and `wifi_cred`.
   - `sdk_generate_partitions`: generate a complete or partial `partitions.csv` with automatic alignment.
   - `sdk_storage_capacity`: calculate 256-byte slot capacity, append headroom, compaction frequency, and NOR flash endurance.
