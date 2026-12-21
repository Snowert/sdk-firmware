# `sdk-firmware` MCP & Workflow Rules

## `sdk-docs` MCP Usage Rule

For any question about `sdk-firmware` (modules, features, `*Error` enums, hardware/memory constraints, or doc/code drift):

1. **Always query the `sdk-docs` MCP server first**, before reading `README.md`, `HOW_TO.md`, or scanning source files:
   - `sdk_list_modules`, `sdk_search_docs`, `sdk_get_doc`, `sdk_explain_error`, `sdk_list_constraints`, `sdk_check_docs_drift`.
2. Do not open raw SDK `.md` files unless `sdk-docs` cannot answer or you are editing them. Only read `.rs` files for exact implementation details not covered by the MCP tools.
3. When searching a local project workspace, always exclude `target/` and `.git/` (e.g. avoid `.rlib`/`.rmeta` noise).

## `sdk-lint` MCP Usage Rule

When linting or running Clippy on `sdk-firmware`, `mcp/`, or any consuming firmware project:

1. **NEVER run raw `cargo clippy` in the shell** (not even as part of a combined `fmt + test + clippy` command or inside `mcp/`). **ALWAYS** use `sdk_lint` / `sdk_clippy` (`sdk-lint`).
2. Use `sdk_list_rules` to inspect active dynamic rules in `rules.toml`.

## `sdk-features`, `sdk-budget`, `sdk-storage`, `sdk-flash` Rules

- **Features & matrix**: use `sdk_resolve_features`, `sdk_explain_feature`, `sdk_validate_consumer`, `sdk_check_matrix` (`sdk-features`).
- **Memory budget**: use `sdk_memory_footprint`, `sdk_psram_arena_plan`, `sdk_audit_memory` (`sdk-budget`).
- **Partitions & storage**: use `sdk_inspect_partitions`, `sdk_validate_partitions`, `sdk_generate_partitions`, `sdk_storage_capacity` (`sdk-storage`).
- **Flashing & diagnostics**: use `sdk_list_ports`, `sdk_board_info`, `sdk_elf_size`, `sdk_decode_backtrace`, `sdk_flash_app`, `sdk_pack_firmware`, `sdk_inspect_bundle`, `sdk_flash_bundle` (`sdk-flash`).

## `sdk-scaffold`, `sdk-assets`, `sdk-sandbox`, `sdk-fuzz`, `sdk-upgrade` Rules

- **Project scaffolding/layout**: use `sdk_scaffold_project` / `sdk_check_project_layout` (`sdk-scaffold`).
- **AIMG / AWBP binary asset packs**: use `sdk_pack_assets`, `sdk_inspect_asset_pack`, `sdk_pack_web_assets`, `sdk_inspect_web_pack` (`sdk-assets`).
- **Off-device simulation**: use `sdk_sandbox_color`, `sdk_sandbox_text_scroll`, `sdk_sandbox_http_parse` (`sdk-sandbox`).
- **Host tests & fuzzing**: use `sdk_run_host_tests`, `sdk_fuzz_http_corpus`, `sdk_fuzz_codec_template` (`sdk-fuzz`).
- **SDK / `esp-hal` upgrades**: use `sdk_upgrade_plan` (`sdk-upgrade`).
- **Declarative GPIO & PCB mapping**: use `sdk_parse_pcb_pins`, `sdk_get_pin_mapping`, `sdk_set_pin_mapping`, `sdk_validate_pin_mapping` (`sdk-pins`).
