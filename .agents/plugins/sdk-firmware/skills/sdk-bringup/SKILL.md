---
name: sdk-bringup
description: >-
  Guided workflow for bringing up a new ESP32 board or scaffolding a new
  sdk-firmware consumer project. Use when creating a new firmware project or
  qualifying a new board (features, partitions.csv, SRAM/PSRAM budget, flash).
---

# `sdk-firmware` New Board / Project Bring-Up

Run these MCP tools in order; never invent Cargo features, partition offsets, or memory sizes.

1. **Scaffold project layout**: call `sdk_scaffold_project` (`sdk-scaffold`) with `project_name`, `chip`, and initial `features` (`write_files: false` to preview, then `true` with `target_dir`).
2. **Resolve minimal features**: call `sdk_resolve_features` (`sdk-features`) for the target chip and goals.
3. **Generate & validate partitions**: call `sdk_generate_partitions` (`sdk-storage`) for the board's `flash_mb` (include `wifi_cred` if using Wi-Fi provisioning), then verify with `sdk_validate_partitions`.
4. **Budget SRAM & PSRAM**: call `sdk_memory_footprint` (`sdk-budget`), and if using `PsramArena`, run `sdk_psram_arena_plan`.
5. **PSRAM hardware gate**: if PSRAM is enabled on a new board, check `psram` constraints via `sdk_list_constraints` (`sdk-docs`) and qualify the board with `psram-probe` before enabling `PsramArena`.
6. **Lint, size, and dry-run flash**: run `sdk_lint` (`sdk-lint`), `sdk_elf_size`, and `sdk_flash_app` (`dry_run: true`) before flashing hardware.
