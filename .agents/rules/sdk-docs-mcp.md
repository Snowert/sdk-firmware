---
description: Always prioritize the sdk-docs MCP server for sdk-firmware documentation, errors, constraints, and drift checks.
---

# `sdk-docs` MCP Usage Rule

For any question about `sdk-firmware` (modules, features, `*Error` enums, hardware/memory constraints, or doc/code drift):

1. **Always query the `sdk-docs` MCP server first**, before reading `README.md`, `HOW_TO.md`, or scanning source files:
   - `sdk_list_modules`: compact overview of modules, features, doc keys, and error counts.
   - `sdk_search_docs`: keyword search across docs and `*Error` enums.
   - `sdk_get_doc`: fetch a doc outline (`detail: "sections"`), then read only the needed `section`.
   - `sdk_explain_error`: inspect `*Error` enums and variants.
   - `sdk_list_constraints`: extract hardware, SRAM/PSRAM, and safety invariants.
   - `sdk_check_docs_drift`: verify consistency across `Cargo.toml`, `README.md`, `src/lib.rs`, and `HOW_TO.md`.
2. Do not open raw SDK `.md` files unless `sdk-docs` cannot answer or you are editing them. Only read `.rs` files for exact implementation details not covered by the MCP tools.
3. When searching the workspace, always exclude `target/` and `.git/` (e.g. avoid `.rlib`/`.rmeta` noise).
