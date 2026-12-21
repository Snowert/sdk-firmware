# `sdk-lint-mcp`

Stdio MCP server providing **dynamic AST/text lint rules** (configured via TOML without recompiling Rust) and **compact, deduplicated `cargo clippy` diagnostics** for `sdk-firmware` and consuming firmware projects.

## Internal Architecture

```text
src/
  main.rs     # Tokio current_thread runtime, CLI (--sdk-root, --rules), stderr logs, stdio transport
  rules.rs    # RuleStore: loads rules.toml with (len, mtime) hot-reload cache
  engine.rs   # syn AST & text evaluator (method_call, path_use, macro_call, unsafe_block, text_match)
  clippy.rs   # Runs cargo clippy --message-format=json, strips build noise, deduplicates diagnostics
  server.rs   # SdkLintServer: #[tool_router], #[tool_handler], ResponseBudget + offset pagination
rules.toml    # Default dynamic ruleset (hot-reloaded on edit)
```

## Dynamic Rules (`rules.toml`)

Rules are loaded with the following precedence:
1. `rules_path` tool parameter (or `--rules <path>` CLI flag)
2. `<project_root>/.sdk-lint.toml` (project-specific overrides)
3. `mcp/crates/sdk-lint-mcp/rules.toml` (SDK-wide defaults)
4. Embedded `DEFAULT_RULES_TOML` fallback

Editing any active `rules.toml` takes effect on the **next tool call** with no rebuild or server restart.

### Supported Rule Kinds

| `kind` | What it matches | Key fields |
| :--- | :--- | :--- |
| `method_call` | `receiver.method(...)` via `syn` | `method`, `allow_receivers` (case-insensitive receiver substrings, e.g. `["arc"]`) |
| `path_use` | `use ...` and `a::b::c` path expressions via `syn` | `paths`, `allow_patterns` |
| `macro_call` | `macro!(...)` invocations via `syn` | `macros`, `arg_contains` (optional token substrings) |
| `unsafe_block` | `unsafe { ... }` blocks and `unsafe fn` items via `syn` | `require_comment` (default `"// SAFETY:"`) |
| `text_match` | Non-comment lines containing any substring | `patterns`, `allow_patterns` |
| `mod_no_logic` | `fn` or `impl` items inside `mod.rs` / `lib.rs` | *(none)* |
| `generic_type_arg` | Generic type arguments (e.g. `TypedPool<AtomicU32>`) | `types`, `forbid_arg_contains` |
| `use_in_fn` | `use ...;` items inside function/method bodies | *(none)* |

### Common Rule Fields

- `id`: unique rule identifier (also used for inline suppression: `// lint:allow(<id>)` on the same or preceding line).
- `severity`: `"info"` | `"warning"` | `"error"`.
- `message`: short actionable message.
- `target_scope`: `"all"` (default), `"sdk"`, or `"consumer"`.
- `skip_tests`: `true` (default) skips `#[cfg(test)]`, `#[test]`, `tests.rs`, and `tests/`.
- `include_paths` / `exclude_paths`: relative path substring filters.

### Example: Forbid `.clone()` except on `Arc`

```toml
[[rules]]
id = "no-clone"
severity = "warning"
kind = "method_call"
method = "clone"
allow_receivers = ["arc"]
message = "avoid .clone(); prefer borrowing (.to_owned)"
```

Both `Arc::clone(&x)` (a path call, not a `.clone()` method call) and `my_arc.clone()` (matched by `allow_receivers`) are allowed, while `other.clone()` is flagged.

## Exposed Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_lint` | Runs dynamic `rules.toml` checks and `cargo clippy` together by default (`with_clippy = true`). Supports `path`, `rules`, `min_severity`, `with_clippy`, `features`, `chip`, `offset`, `max_chars`. |
| `sdk_clippy` | Runs only `cargo clippy --message-format=json` with automatic `sdk-firmware` (`+esp`, `-Z build-std=core,alloc`) or consumer flags; deduplicates and strips build noise. Supports `offset`, `max_chars`. |
| `sdk_list_rules` | Lists currently active rules from the resolved `rules.toml`. |

## CLI Mode (`--check`)

The same binary can be run directly in a terminal, VS Code task, or CI to enforce the exact same `rules.toml` + `clippy` checks without starting an MCP server:

```powershell
# Dynamic rules.toml checks only (~5 ms)
sdk-lint-mcp.exe --check --sdk-root <path/to/sdk-firmware> [--project <path/to/project>]

# Dynamic rules + deduplicated cargo clippy
sdk-lint-mcp.exe --check --clippy --sdk-root <path/to/sdk-firmware> [--project <path/to/project>]
```

To use the Cargo aliases (`cargo lint` configured in `.cargo/config.toml`), install the `cargo-sdk-lint` subcommand binary once:

```powershell
cargo install --path crates/sdk-lint-mcp --bin cargo-sdk-lint
```

Exits with code `0` when no `error`-level findings (or Clippy diagnostics with `--clippy`) are reported, and `1` otherwise.
