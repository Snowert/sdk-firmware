# sdk-firmware MCP Workspace

Standalone Cargo sub-workspace (host `stable` toolchain, isolated from `sdk-firmware`'s `no_std`/Xtensa build) hosting Rust MCP servers for `sdk-firmware`.

## Architecture

```text
mcp/
  Cargo.toml                 # Virtual workspace, shared dependencies, lints, and release profile
  rust-toolchain.toml        # Pins `stable` (avoids conflicts with the `esp` toolchain)
  crates/
    sdk-mcp-core/            # Shared foundation (see crates/sdk-mcp-core/README.md)
      src/
        config.rs            # SDK root discovery + lazy cache invalidated by (len, mtime)
        docs.rs              # Markdown loader, H1/H2/H3 section splitter, constraint extractor
        error.rs             # CoreError + ok_text() / tool_err() helpers
        manifest.rs          # Cargo.toml parser (chips, features, deps, esp-hal rev) & README table
        response.rs          # UTF-8 safe character budget & compact formatting (token efficiency)
        rust_scan.rs         # Lightweight Rust scanner (lib.rs modules & *Error enums + docstrings)
    sdk-docs-mcp/            # First MCP server (see crates/sdk-docs-mcp/README.md)
      src/
        main.rs              # Tokio current_thread entry point + stdio transport (logs to stderr)
        index.rs             # In-memory BM25 inverted index (rebuilt on snapshot revision change)
        drift.rs             # Cargo.toml vs README.md vs src/lib.rs vs HOW_TO.md drift audit
        server.rs            # rmcp 3.16 ServerHandler + #[tool_router] + cacheable Resources
    sdk-lint-mcp/            # Second MCP server (see crates/sdk-lint-mcp/README.md)
      rules.toml             # Hot-reloaded dynamic lint rules
      src/
        main.rs              # Tokio current_thread entry point + stdio transport
        rules.rs             # TOML rule loader with (len, mtime) cache
        engine.rs            # syn AST & text rule evaluator
        clippy.rs            # Deduplicated cargo clippy --message-format=json wrapper
        server.rs            # rmcp 3.16 ServerHandler + pagination support
```

## Design Rules (for all MCP servers)

1. **Token efficiency first**:
   - Keep tool and parameter descriptions short and precise (injected into AI context on every turn).
   - **Progressive disclosure**: return an outline or targeted snippets by default (`detail = "sections"`), never dump an entire file unless requested.
   - Always bound output with `ResponseBudget` (`DEFAULT_MAX_CHARS = 1600`, `HARD_MAX_CHARS = 12000`) and clearly state what was omitted.
   - **Semantic filtering first** (`module`, `section`, `scope`, `limit`); reserve `offset` pagination for special cases without a natural filter (e.g., logs, flash dumps, large reports).
   - Prefer dense structured text over verbose indented JSON.
2. **Performance & memory**:
   - Tokio `current_thread` runtime and minimal `rmcp` features (`server`, `macros`, `transport-io`).
   - In-memory cache invalidated automatically via `(len, mtime)` file fingerprints: **< 1 ms** response time after first load, no restart needed during development.
3. **Zero duplication**:
   - All shared logic (SDK root resolution, `Cargo.toml` parsing, caching, Rust scanning, response budgets, error formatting) lives in `sdk-mcp-core`.
   - Each new domain becomes a thin crate under `crates/sdk-<name>-mcp/`.
4. **Stdio transport**:
   - `stdout` is **strictly reserved** for MCP JSON-RPC frames. All logs (`tracing`) go to `stderr`.

## `sdk-docs-mcp` Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_list_modules` | Compact index (1 line/module: features, doc keys, error enum count) |
| `sdk_search_docs` | Ranked search (simplified BM25) with short match-centered snippets |
| `sdk_get_doc` | Outline by default (`detail="sections"`), a single `section`, or bounded full text |
| `sdk_explain_error` | Lookup an `*Error` enum or variant with its doc comments |
| `sdk_list_constraints` | Condensed extraction of hardware, memory (SRAM/PSRAM), and safety invariants |
| `sdk_check_docs_drift` | Audit `Cargo.toml` / `README.md` / `src/lib.rs` / `HOW_TO.md` (`OK: no drift` when clean) |

**MCP Resources** (`ttl_ms = 30000`, `cache_scope = public`):
- `sdk://docs/readme`
- `sdk://docs/<key>` (e.g. `sdk://docs/audio`, `sdk://docs/psram/allocator`)

## Build, Lint & Tests

```powershell
cd mcp

# Format (inherits ../rustfmt.toml; nightly is required for import grouping and comment options)
cargo +nightly fmt
cargo +nightly fmt --check

# Unit tests and Clippy
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# On Windows, stop running MCP binaries before overwriting target/release/*.exe
Get-Process sdk-docs-mcp,sdk-lint-mcp -ErrorAction SilentlyContinue | Stop-Process -Force

# Release build (all MCP servers) + install the cargo-sdk-lint CLI subcommand
cargo build --release --workspace
cargo install --path crates/sdk-lint-mcp --bin cargo-sdk-lint --force
```

To format both `sdk-firmware` and `mcp/` in one command from the repository root:

```powershell
cargo +nightly fmt; cargo +nightly fmt --manifest-path mcp/Cargo.toml
```

## MCP Client Integration

Both servers automatically resolve the `sdk-firmware` root (via `--sdk-root`, `SDK_FIRMWARE_ROOT`, the current working directory, or walking up from the binary).

### 1. VS Code (workspace)

Already configured portably in the repository using `${workspaceFolder}`:
- [`../.vscode/mcp.json`](../.vscode/mcp.json): declares `sdk-docs` and `sdk-lint` over `stdio` pointing to `mcp/target/release/*.exe`.
- [`../.vscode/tasks.json`](../.vscode/tasks.json): provides tasks:
  - **`mcp: rebuild all (release)`**: rebuilds both release binaries (stop running MCP servers first on Windows to avoid `.exe` file locks).
  - **`mcp: check (fmt + test + clippy)`**: runs `+nightly fmt --check`, tests, and `clippy -D warnings`.
  - **`sdk-lint: check rules`** / **`sdk-lint: check rules + clippy`**: runs `sdk-lint-mcp.exe --check` directly.

> When only `sdk-firmware` files or `rules.toml` change (`README.md`, `HOW_TO.md`, `Cargo.toml`, `src/*.rs`, `rules.toml`), **no rebuild is needed**: caches reload automatically via `(len, mtime)`.

### 2. Antigravity / Gemini (per-machine global config)

In `~/.gemini/config/mcp_config.json` (machine-local, outside Git):

```json
{
  "mcpServers": {
    "sdk-docs": {
      "command": "<path/to/sdk-firmware>/mcp/target/release/sdk-docs-mcp.exe",
      "args": ["--sdk-root", "<path/to/sdk-firmware>"]
    },
    "sdk-lint": {
      "command": "<path/to/sdk-firmware>/mcp/target/release/sdk-lint-mcp.exe",
      "args": ["--sdk-root", "<path/to/sdk-firmware>"]
    }
  }
}
```

Optional — to inspect server logs on `stderr` without affecting `stdout`:

```json
"env": { "RUST_LOG": "info" }
```

### 3. AI Rules to Prioritize the MCP

Without an explicit rule, an agent may read raw `README.md` or `HOW_TO.md` files instead of calling the MCP (losing the token savings).

- **In this repository (portable across machines)**: [`../.agents/rules/sdk-docs-mcp.md`](../.agents/rules/sdk-docs-mcp.md) and [`../.agents/rules/sdk-lint-mcp.md`](../.agents/rules/sdk-lint-mcp.md)
- **In a consuming firmware project**: copy the same rules into `<project>/.agents/rules/` so they load automatically on any workstation.
- **Globally on a workstation**: place the rules in `~/.gemini/GEMINI.md` (applies to all local projects, even without `.agents/rules/`).

Recommended content (compact, no hardcoded local paths):

```markdown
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
3. When searching a local project workspace, always exclude `target/` and `.git/` (e.g. avoid `.rlib`/`.rmeta` noise).
```

> On a new workstation: run `cargo build --release --workspace` and `cargo install --path crates/sdk-lint-mcp --bin cargo-sdk-lint` in `mcp/`, register both servers in your MCP client, and open a new conversation so rules and tools are loaded.
