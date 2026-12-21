---
name: sdk-add-module
description: >-
  Reuse Gate workflow before adding or modifying functionality in an
  sdk-firmware consumer project. Use before implementing audio, display, LED,
  networking, storage, PSRAM, or Wi-Fi features to ensure SDK reuse and safety.
---

# Add an `sdk-firmware` Module (Reuse Gate)

Follow this sequence before writing custom firmware code:

1. **Inspect SDK docs & constraints**: call `sdk_get_doc` (`detail: "sections"`) and `sdk_list_constraints` (`sdk-docs`) for the target module.
2. **Check minimal features**: call `sdk_resolve_features` or `sdk_explain_feature` (`sdk-features`) and update `Cargo.toml` (`default-features = false`).
3. **Check SRAM / DMA impact**: call `sdk_memory_footprint` (`sdk-budget`) with the updated feature list.
4. **Plan storage / assets (if applicable)**:
   - For `KvStore` / `RecordTable`: call `sdk_storage_capacity` (`sdk-storage`).
   - For `media-assets`: call `sdk_pack_assets` (`sdk-assets`).
5. **Verify after edits**: run `sdk_lint` (`sdk-lint`) and, for host-testable logic, `sdk_run_host_tests` (`sdk-fuzz`).
