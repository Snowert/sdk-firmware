#!/usr/bin/env bash
set -euo pipefail

# Builds and installs the standalone cargo-sdk-flash CLI (host stable toolchain,
# zero MCP dependencies) from tools/crates/sdk-flash.

TOOLS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
echo "Installing cargo-sdk-flash from $TOOLS_DIR/crates/sdk-flash..."
(cd "$TOOLS_DIR" && cargo +stable install --path crates/sdk-flash --bin cargo-sdk-flash --force)
echo "Done! Verify with: cargo-sdk-flash --version"
