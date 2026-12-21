---
name: sdk-consumer-audit
description: >-
  Full pre-flash and pre-release audit for an sdk-firmware consumer project.
  Use when validating layout, Cargo.toml, partitions.csv, memory allocations,
  lint/clippy rules, and esp-hal / SDK version alignment.
---

# `sdk-firmware` Consumer Project Audit

Run these MCP checks in sequence and stop on any `error`:

1. **Project layout**: `sdk_check_project_layout` (`sdk-scaffold`).
2. **Manifest & features**: `sdk_validate_consumer` (`sdk-features`).
3. **Flash partitions**: `sdk_validate_partitions` (`sdk-storage`).
4. **Memory allocations**: `sdk_audit_memory` (`sdk-budget`).
5. **Lint & Clippy**: `sdk_lint` with `with_clippy: true` (`sdk-lint`).
6. **SDK / `esp-hal` alignment**: `sdk_upgrade_plan` (`sdk-upgrade`).
7. **Binary size (if built)**: `sdk_elf_size` (`sdk-flash`).
