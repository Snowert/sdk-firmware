# `sdk-features-mcp`

Token-efficient MCP server for resolving, explaining, validating, and compile-checking `sdk-firmware` Cargo features.

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_resolve_features` | Map high-level goals (e.g. `wifi`, `oled`, `psram`, `http`, `ntp`, `audio`) and a target chip into a minimal, non-redundant `Cargo.toml` feature list. |
| `sdk_explain_feature` | Inspect a single feature's direct dependencies, transitive closure, hardware scope, and compatible chips. |
| `sdk_validate_consumer` | Audit a consuming project's `Cargo.toml` (`default-features = false`, single `chip-*`, unknown/incompatible/redundant features, and `esp-*` `rev` alignment). |
| `sdk_check_matrix` | Run `cargo +esp check` (or host `cargo +stable test --no-run`) for a chip and feature combination, returning deduplicated compiler diagnostics. |

## Architecture

- `src/resolver.rs`: Goal-to-feature alias mapping, transitive implication pruning, and chip-compatibility checks over `SdkManifest`.
- `src/validator.rs`: Consumer `Cargo.toml` parser and alignment checker against `sdk-firmware`'s `Cargo.toml`.
- `src/checker.rs`: Targeted `cargo +esp check` / `cargo +stable test --no-run` runner with JSON diagnostic deduplication.
- `src/server.rs`: `rmcp` stdio server wiring `ResponseBudget` bounds (`DEFAULT_MAX_CHARS = 1600`, `HARD_MAX_CHARS = 12000`).

## Build & Run

```powershell
cargo build --release -p sdk-features-mcp
./target/release/sdk-features-mcp.exe --sdk-root ..
```
