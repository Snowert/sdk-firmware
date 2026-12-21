---
description: Always use sdk-scaffold, sdk-assets, sdk-sandbox, sdk-fuzz, and sdk-upgrade MCP servers for their respective workflows.
---

# Additional `sdk-*` MCP Usage Rules

- **`sdk-scaffold`**: use `sdk_scaffold_project` / `sdk_check_project_layout` when creating or auditing a consuming firmware project layout.
- **`sdk-assets`**: use `sdk_pack_assets` / `sdk_inspect_asset_pack` for `AIMG` binary asset packs (`media-assets`).
- **`sdk-sandbox`**: use `sdk_sandbox_color`, `sdk_sandbox_text_scroll`, `sdk_sandbox_http_parse` for off-device host simulation.
- **`sdk-fuzz`**: use `sdk_run_host_tests`, `sdk_fuzz_http_corpus`, `sdk_fuzz_codec_template` for host-side tests and `StorageCodec` fuzz harnesses.
- **`sdk-upgrade`**: use `sdk_upgrade_plan` when upgrading `sdk-firmware` or `esp-hal` revisions in a consumer project.
