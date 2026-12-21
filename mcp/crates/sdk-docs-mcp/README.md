# `sdk-docs-mcp`

Stdio MCP server for `sdk-firmware` documentation, error enums, hardware/memory constraints, and doc/code drift checks.

## Internal Architecture

```text
src/
  main.rs     # Tokio current_thread runtime, CLI (--sdk-root), stderr logging, stdio transport
  server.rs   # SdkDocsServer: #[tool_router], #[tool_handler(router = self.tool_router)], ServerHandler (tools + resources)
  index.rs    # SearchIndex: in-memory BM25 inverted index synced to SdkSnapshot::revision
  drift.rs    # check_drift(): audits Cargo.toml vs README.md vs src/lib.rs vs relative markdown links
```

### Request Lifecycle

1. At startup, `main.rs` resolves the SDK root (`--sdk-root`, `SDK_FIRMWARE_ROOT`, current directory, or parent walk from the binary) and creates `SdkStore` lazily without reading files yet.
2. On the first request, `SdkStore::snapshot()` loads and parses the SDK; `SearchIndex::ensure_built()` builds the inverted index once for that `revision`.
3. Subsequent requests with unchanged `(len, mtime)` fingerprints are served from memory in under 1 ms.
4. All tool outputs pass through `ResponseBudget` (`DEFAULT_MAX_CHARS = 1600`, `HARD_MAX_CHARS = 12000`) to minimize token usage.
5. `stdout` carries only MCP JSON-RPC frames; `tracing` logs go exclusively to `stderr`.

## Exposed Tools

### 1. `sdk_list_modules`
- **Purpose**: get the full SDK map in one call (crate version, `chip-*` targets, `esp-hal` rev, modules with features, doc keys, and `*Error` enum counts).
- **Parameters**: `module` (optional substring filter).
- **Typical use**: starting point before deeper lookups.

### 2. `sdk_search_docs`
- **Purpose**: keyword search across all `HOW_TO.md` files, `README.md`, and `*Error` enums, returning short match-centered snippets.
- **How it works**: tokenization with `snake_case` splitting, simplified BM25 scoring + title/key boosts, exact and prefix matching (`>= 3` chars).
- **Parameters**: `query` (required), `module` (optional), `limit` (default `5`, max `15`), `max_chars` (default `1600`).

### 3. `sdk_get_doc`
- **Purpose**: read module documentation progressively without loading whole files.
- **How it works**:
  - `detail = "sections"` (default): returns only the heading outline with character counts per section.
  - `section = "<heading>"`: returns only the matching section (exact or substring match).
  - `detail = "full"`: returns raw markdown bounded by `max_chars`.
- **Parameters**: `module` (required, e.g. `"audio"`, `"psram/allocator"`, `"readme"`), `section`, `detail`, `max_chars`.

### 4. `sdk_explain_error`
- **Purpose**: look up an `*Error` enum or variant name (e.g. `PoolError`, `SourceTooShort`, `AssetError`) along with its doc comments.
- **Parameters**: `name` (required, enum or variant name), `module` (optional), `max_chars`.

### 5. `sdk_list_constraints`
- **Purpose**: extract a condensed list of hardware, memory (SRAM/PSRAM), Xtensa/RISC-V, safety, and DMA invariants from the docs.
- **Parameters**: `module` (optional, recommended to save tokens), `max_chars`.

### 6. `sdk_check_docs_drift`
- **Purpose**: detect code/documentation mismatches:
  - `FEAT_UNDOC`: feature in `Cargo.toml` missing from `README.md` `## Features` table.
  - `FEAT_GHOST`: feature in `README.md` missing from `Cargo.toml`.
  - `CHIP_UNDOC`: `chip-*` feature not mentioned in `README.md`.
  - `MOD_NO_HOWTO`: `pub mod` in `src/lib.rs` without a `HOW_TO.md`.
  - `LINK_BROKEN`: broken relative markdown link.
- **Parameters**: `scope` (`"all"` default, `"features"`, `"modules"`, `"links"`), `max_chars`.
- **Clean output**: `OK: no drift`.

## MCP Resources

`sdk-docs-mcp` also exposes every raw markdown file as an MCP resource (`ttl_ms = 30000`, `cache_scope = public`):
- `sdk://docs/readme`
- `sdk://docs/<key>` (e.g. `sdk://docs/audio`, `sdk://docs/display/text`, `sdk://docs/psram/allocator`)
