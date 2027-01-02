# `sdk-flash-mcp`

Token-efficient MCP server for ESP32 flashing, board diagnostics, ELF section sizing, and backtrace decoding (`espflash`, `xtensa-esp-elf-size`, `xtensa-esp-elf-addr2line`).

> **Note:** The shared bundling/flashing library (`sdk-flash`), `AWBP` v1 packer (`sdk-awbp`), and standalone `cargo-sdk-flash` CLI now live in [`../../../tools/`](../../../tools/README.md) (zero MCP dependencies) and are consumed by both this MCP server and developer workstations.

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_list_ports` | List available serial ports via `espflash -S list-ports`. |
| `sdk_board_info` | Query chip model, crystal, flash size, MAC, and features via `espflash -S board-info`. |
| `sdk_elf_size` | Report compiled ELF section sizes (`.text`, `.data`, `.bss`, `.iram0`, `.dram0`, `.flash`). |
| `sdk_decode_backtrace` | Decode hex panic/backtrace addresses into function names and `file:line` via `addr2line`. |
| `sdk_flash_app` | Build (optional) and flash an ESP32 ELF non-interactively via `espflash`, with `dry_run`, automatic monitor release, and optional bounded boot capture. |
| `sdk_pack_firmware` | Build web UI + firmware ELF and pack them into an `AFWB` v1 `.fwpack` (and optional flat `0x0` `.bin`). |
| `sdk_inspect_bundle` | Parse and CRC32-validate an `AFWB` v1 `.fwpack` archive. |
| `sdk_flash_bundle` | Flash all segments of an `AFWB` v1 `.fwpack` archive while preserving writable data partitions. Auto-releases active monitors; supports bounded `capture_boot_ms`, `stop_on`, `idle_ms`, and `start_monitor`. |
| `sdk_read_serial` | One-shot bounded serial capture (max 30 s, early stop on `stop_on`/`idle_ms`/panic, optional DTR/RTS reset, ANSI stripping, and automatic `addr2line` panic decoding). |
| `sdk_monitor_start` | Start a background ring-buffer serial monitor session with inactivity TTL auto-close (default 120 s, max 300 s). |
| `sdk_monitor_read` | Incrementally read lines since `since_cursor` (optional `wait_ms` up to 10 s, `stop_on`, case-insensitive `filter`, eviction count, and automatic `addr2line` panic decoding). |
| `sdk_monitor_stop` | Stop an active background serial monitor session and release its COM port. |

## Build & Run

```powershell
cargo build --release -p sdk-flash-mcp
./target/release/sdk-flash-mcp.exe --sdk-root ..
```

For workstation CLI usage (`pack`, `inspect`, `flash-bundle`, `deploy`, `run`, `self-update`), see [`../../../tools/README.md`](../../../tools/README.md).
