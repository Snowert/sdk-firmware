---
description: Always use the sdk-features MCP server for resolving, explaining, validating, and compile-checking sdk-firmware features.
---

# `sdk-features` MCP Usage Rule

When selecting, explaining, validating, or compile-checking `sdk-firmware` Cargo features:

1. **Use `sdk-features` MCP tools first**:
   - `sdk_resolve_features`: map high-level goals (e.g. `wifi`, `oled`, `psram`, `http`) and a target chip to a minimal, non-redundant `Cargo.toml` feature list.
   - `sdk_explain_feature`: inspect direct dependencies, transitive closure, hardware scope, and compatible chips.
   - `sdk_validate_consumer`: audit a consuming project's `Cargo.toml` (`default-features = false`, single `chip-*`, redundant/incompatible features, and `esp-*` `rev` alignment).
   - `sdk_check_matrix`: run targeted `cargo +esp check` (or host `cargo +stable test --no-run`) for a chip and feature combination.
