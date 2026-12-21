# `sdk-flash-mcp`

Token-efficient MCP server for ESP32 flashing, board diagnostics, ELF section sizing, and backtrace decoding (`espflash`, `xtensa-esp-elf-size`, `xtensa-esp-elf-addr2line`).

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_list_ports` | List available serial ports via `espflash -S list-ports`. |
| `sdk_board_info` | Query chip model, crystal, flash size, MAC, and features via `espflash -S board-info`. |
| `sdk_elf_size` | Report compiled ELF section sizes (`.text`, `.data`, `.bss`, `.iram0`, `.dram0`, `.flash`). |
| `sdk_decode_backtrace` | Decode hex panic/backtrace addresses into function names and `file:line` via `addr2line`. |
| `sdk_flash_app` | Build (optional) and flash an ESP32 ELF non-interactively via `espflash`, with `dry_run` preview. |

## Build & Run

```powershell
cargo build --release -p sdk-flash-mcp
./target/release/sdk-flash-mcp.exe --sdk-root ..
```
