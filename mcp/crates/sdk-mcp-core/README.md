# `sdk-mcp-core`

Shared foundation for all MCP servers in the `mcp/` workspace. It prevents code duplication across servers (SDK root discovery, caching, parsers, token-budgeted formatting, and error handling).

## Contents

| Module | Purpose |
| :--- | :--- |
| `config.rs` | `sdk-firmware` root resolution (`resolve_sdk_root`) and thread-safe `SdkStore` cache invalidated by `(len, mtime)`. |
| `manifest.rs` | `Cargo.toml` parser (`SdkManifest`: `chip-*`, functional features, hardware scope, `esp-hal` rev) and `README.md` `## Features` table extractor. |
| `docs.rs` | Loads `README.md` and `src/**/HOW_TO.md`, splits H1/H2/H3 sections (`DocFile`, `DocSection`), and extracts invariants (`extract_constraints`). |
| `rust_scan.rs` | Lightweight Rust scanner without heavy AST parsing: extracts `pub mod` items from `src/lib.rs` and `pub enum *Error` definitions with variant docstrings (`ErrorEnumInfo`). |
| `response.rs` | Character budget enforcement (`ResponseBudget`, `DEFAULT_MAX_CHARS = 1600`, `HARD_MAX_CHARS = 12000`), UTF-8 safe truncation (`truncate_inline`), and whitespace compaction (`collapse_ws`). |
| `error.rs` | Unified `CoreError` type and `ok_text` / `tool_err` helpers (`CallToolResult::error` so AI callers can adjust invalid arguments). |

## How Caching Works (`SdkStore`)

```text
MCP tool call
   │
   ▼
SdkStore::snapshot()
   ├── Read lock  ─► checks (len, mtime) of every tracked file
   │                 └── unchanged ─► returns Arc<SdkSnapshot> (< 1 ms)
   └── Write lock ─► reloads Cargo.toml, README.md, lib.rs, HOW_TO.md, src/**/*.rs
                     └── increments SdkSnapshot.revision
```

- No OS file watcher or server restart is required: edits in `sdk-firmware` are picked up on the very next tool call.
- `SdkSnapshot.revision` lets downstream servers (such as `sdk-docs-mcp`'s search index) know when to rebuild derived structures.

## Adding a New MCP Server

1. Create a crate under `crates/sdk-<name>-mcp/` depending on `sdk-mcp-core.workspace = true` and `rmcp.workspace = true`.
2. Use `resolve_sdk_root` + `SdkStore::new(root)` in `main.rs` with `tokio::main(flavor = "current_thread")` and `stdio()` (logs on `stderr`).
3. In each tool handler:
   - call `store.snapshot()`,
   - format dense text bounded by `ResponseBudget::new(clamp_max_chars(params.max_chars))`,
   - return `tool_err(...)` on invalid input and `ok_text(...)` on success.
4. Wire the new server everywhere:
   - `.vscode/mcp.json` and `.vscode/tasks.json` (using `${workspaceFolder}`), plus consumer `.vscode/mcp.json`,
   - `~/.gemini/config/mcp_config.json` (Antigravity/Gemini),
   - agent rules in `.agents/rules/<name>.md` (SDK + consumer projects) and `~/.gemini/GEMINI.md` (global),
   - crate `README.md` and workspace `mcp/README.md` (in English).
