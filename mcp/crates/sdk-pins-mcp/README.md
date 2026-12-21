# `sdk-pins-mcp`

Token-efficient MCP server for declarative ESP32 GPIO mapping (`pins.json`) and KiCad PCB pin extraction.

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_parse_pcb_pins` | Parse a KiCad `.kicad_pcb` file to extract ESP32 pad -> GPIO -> net connections. |
| `sdk_get_pin_mapping` | Read a project's declarative `pins.json` mapping. |
| `sdk_set_pin_mapping` | Update or create `pins.json` from structured `updates` or conversational `mappings` / `mapping_text` (e.g. `touch=1, oled_sda=8:i2c_sda`). |
| `sdk_validate_pin_mapping` | Validate `pins.json` (or a direct conversational mapping list) against chip limits, reserved/strapping pins, conflicts, and `.kicad_pcb` nets. |
