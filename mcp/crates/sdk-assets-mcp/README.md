# `sdk-assets-mcp`

Token-efficient MCP server for building and inspecting `sdk-firmware::media::assets` `AIMG` binary packs.

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_pack_assets` | Pack `.gif`/`.bmp`/`.raw`/`.bin` assets into an `AIMG` v1 binary and emit `asset_manifest!` constants. |
| `sdk_inspect_asset_pack` | Validate an existing `AIMG` binary pack and list its entries. |
