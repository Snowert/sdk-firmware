#!/usr/bin/env bash
set -euo pipefail

# Builds all sdk-firmware MCP servers in release mode, installs cargo-sdk-lint,
# and installs the Antigravity plugin and/or VS Code GitHub Copilot global setup.

SKIP_BUILD=0
TARGET="all"
for arg in "$@"; do
  case "$arg" in
    --skip-build) SKIP_BUILD=1 ;;
    --target=*) TARGET="${arg#--target=}" ;;
  esac
done

MCP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SDK_ROOT="$(cd "$MCP_DIR/.." && pwd)"
SRC_PLUGIN="$SDK_ROOT/.agents/plugins/sdk-firmware"

if [[ ! -d "$SRC_PLUGIN" ]]; then
  echo "Plugin source directory not found: $SRC_PLUGIN" >&2
  exit 1
fi

if [[ "$SKIP_BUILD" -eq 0 ]]; then
  echo "Building all MCP servers (release)..."
  (cd "$MCP_DIR" && cargo build --release --workspace)
  echo "Installing cargo-sdk-lint..."
  (cd "$MCP_DIR" && cargo install --path crates/sdk-lint-mcp --bin cargo-sdk-lint --force)
  echo "Installing cargo-sdk-flash..."
  (cd "$MCP_DIR" && cargo install --path crates/sdk-flash-mcp --bin cargo-sdk-flash --force)
fi

if [[ "$TARGET" == "all" || "$TARGET" == "antigravity" ]]; then
  DST_PLUGIN="$HOME/.gemini/config/plugins/sdk-firmware"
  echo "Installing Antigravity plugin to $DST_PLUGIN..."
  mkdir -p "$DST_PLUGIN"
  cp -R "$SRC_PLUGIN"/* "$DST_PLUGIN"/
  sed "s|<path/to/sdk-firmware>|$SDK_ROOT|g; s|\.exe||g" "$SRC_PLUGIN/mcp_config.json" > "$DST_PLUGIN/mcp_config.json"
fi

if [[ "$TARGET" == "all" || "$TARGET" == "vscode" ]]; then
  if [[ "$(uname -s)" == "Darwin" ]]; then
    CODE_USER_DIR="$HOME/Library/Application Support/Code/User"
  else
    CODE_USER_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/Code/User"
  fi
  CODE_PROMPTS_DIR="$CODE_USER_DIR/prompts"
  COPILOT_SKILLS_DIR="$HOME/.copilot/skills"

  mkdir -p "$CODE_USER_DIR" "$CODE_PROMPTS_DIR" "$COPILOT_SKILLS_DIR"
  cp "$SDK_ROOT/.github/copilot-instructions.md" "$CODE_PROMPTS_DIR/sdk-firmware.instructions.md"
  cp "$SDK_ROOT/.github/prompts/"*.prompt.md "$CODE_PROMPTS_DIR/"
  cp -R "$SRC_PLUGIN/skills/"* "$COPILOT_SKILLS_DIR/"

  if command -v python3 >/dev/null 2>&1; then
    python3 - "$SRC_PLUGIN/mcp_config.json" "$CODE_USER_DIR/mcp.json" "$SDK_ROOT" <<'PY'
import json, pathlib, sys
src_cfg = json.loads(pathlib.Path(sys.argv[1]).read_text().replace("<path/to/sdk-firmware>", sys.argv[3]).replace(".exe", ""))
dst_path = pathlib.Path(sys.argv[2])
dst = json.loads(dst_path.read_text()) if dst_path.exists() else {}
servers = dst.setdefault("servers", {})
for name, cfg in src_cfg.get("mcpServers", {}).items():
    servers[name] = {"type": "stdio", "command": cfg["command"], "args": cfg["args"]}
dst_path.write_text(json.dumps(dst, indent=2) + "\n")
PY
  fi
  echo "Installed VS Code / GitHub Copilot user config ($CODE_USER_DIR, $COPILOT_SKILLS_DIR)."
fi

echo "Done! Restart Antigravity / reload VS Code to activate all 11 MCP servers, rules, prompts, and skills."
