---
description: Always use the sdk-lint MCP server for sdk-firmware and consumer firmware lint/clippy checks.
---

# `sdk-lint` MCP Usage Rule

When linting or running Clippy on `sdk-firmware`, `mcp/`, or a consuming firmware project:

1. **NEVER run raw `cargo clippy` in the shell** (including inside `mcp/` or in chained `fmt + test + clippy` commands). **ALWAYS** use the `sdk-lint` MCP tools instead of running `cargo clippy` or grepping for style/safety violations:
   - `sdk_lint`: runs dynamic `rules.toml` AST/text checks **and** `cargo clippy` together by default (`with_clippy = true`). Supports `project_path`, `path`, `rules`, `min_severity`, `with_clippy`, `offset`, `max_chars`.
   - `sdk_clippy`: compact, deduplicated `cargo clippy --message-format=json` wrapper (`--all-targets -- -D warnings` on host crates, `+esp` on `sdk-firmware`). Supports `offset`, `max_chars`.
   - `sdk_list_rules`: inspect currently active dynamic rules.
2. Add or adjust project-specific rules in `.sdk-lint.toml` (or `mcp/crates/sdk-lint-mcp/rules.toml` for SDK-wide rules) rather than hardcoding checks.
