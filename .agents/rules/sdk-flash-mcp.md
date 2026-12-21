---
description: Always use the sdk-flash MCP server for ESP32 flashing, board info, ELF sizing, and backtrace decoding.
---

# `sdk-flash` MCP Usage Rule

When flashing, inspecting connected ESP32 hardware, measuring compiled ELF section sizes, or decoding panic backtraces:

1. **Use `sdk-flash` MCP tools first**:
   - `sdk_list_ports` / `sdk_board_info`: inspect serial ports and connected chip/flash/MAC details.
   - `sdk_elf_size`: report compiled ELF section sizes (`.text`, `.data`, `.bss`, `.iram0`, `.dram0`, `.flash`).
   - `sdk_decode_backtrace`: decode hex panic/backtrace addresses into function names and `file:line`.
   - `sdk_flash_app`: build (optional) and flash non-interactively via `espflash` using `.cargo/config.toml` settings.
