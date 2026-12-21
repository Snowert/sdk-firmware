---
description: Always use the sdk-lint MCP server for sdk-firmware and consumer firmware lint/clippy checks.
---

# `sdk-lint` MCP Usage Rule

When linting or running Clippy on `sdk-firmware` or a consuming firmware project:

1. **Use `sdk-lint` MCP tools first** instead of running raw `cargo clippy` or grepping for style/safety violations:
   - `sdk_lint`: instant (~5 ms, no compile) dynamic `rules.toml` AST/text checks (`no-clone`, `no-core-atomic`, `no-esp-in-host-modules`, `no-include-bytes-media`, `no-secret-logs`, `unsafe-needs-safety`). Supports `path`, `rules`, `min_severity`, `offset`, `max_chars`.
   - `sdk_clippy`: compact, deduplicated `cargo clippy --message-format=json` wrapper (automatically applies `+esp`, `-Z build-std=core,alloc`, and `--target` for `sdk-firmware`). Supports `offset`, `max_chars`.
   - `sdk_list_rules`: inspect currently active dynamic rules.
2. Add or adjust project-specific rules in `.sdk-lint.toml` (or `mcp/crates/sdk-lint-mcp/rules.toml` for SDK-wide rules) rather than hardcoding checks.
