# `sdk-firmware` Host Tools Workspace

Standalone Cargo workspace (host `stable` toolchain, zero MCP dependencies)
providing the shared `AWBP` v1 web-asset packer, `sdk-firmware` root
discovery, and the `cargo-sdk-flash` CLI used by both developer workstations
and `sdk-firmware/mcp/`.

## Crates

```text
tools/
  Cargo.toml              # Virtual workspace (stable, unsafe forbidden)
  rust-toolchain.toml     # Pins `stable` (isolated from the `esp` toolchain)
  install-cli.ps1         # Windows one-command installer
  install-cli.sh          # Linux/macOS one-command installer
  crates/
    sdk-awbp/             # AWBP v1 builder/inspector (Brotli/gzip/none) + sdk_root discovery
    sdk-flash/            # AFWB v1 bundle builder/flasher + cargo-sdk-flash CLI
```

`sdk-firmware/mcp/` consumes both crates via path dependencies
(`../tools/crates/{sdk-awbp,sdk-flash}`), so there is a single source of truth
with zero duplicated code.

## One-time Workstation Installation

From a local checkout of `sdk-firmware`:

```powershell
# Windows
.\tools\install-cli.ps1
```

```bash
# Linux / macOS
./tools/install-cli.sh
```

Or directly with Cargo (local path or git URL):

```powershell
cargo +stable install --path <path/to/sdk-firmware>/tools/crates/sdk-flash --bin cargo-sdk-flash --force
```

Verify the installation (prints version + 8-char source fingerprint):

```powershell
cargo-sdk-flash --version
```

Also install `espflash` (used under the hood to build the ESP-IDF image and
flash segments):

```powershell
cargo +stable install espflash --locked
```

## Subcommands

| Command | Description |
| :--- | :--- |
| `cargo-sdk-flash pack [options]` | Build web UI (optional), pack `AWBP` v1 + app image into `.fwpack` (and optional `--factory-bin`). |
| `cargo-sdk-flash inspect <bundle.fwpack>` | Parse and CRC32-validate an `AFWB` v1 archive. |
| `cargo-sdk-flash flash-bundle <bundle.fwpack> [--port P] [--baud B] [--erase-parts L] [--monitor]` | Flash all segments while preserving writable data partitions. |
| `cargo-sdk-flash deploy [options]` | `pack` followed by `flash-bundle`. |
| `cargo-sdk-flash run [options] <ELF_PATH> [extra options]` | Cargo `runner` mode (`pack` existing ELF + `flash-bundle` + optional monitor). |
| `cargo-sdk-flash logs [--port P] [--baud 115200] [--duration-ms 5000] [--idle-ms N] [--stop-on PAT] [--reset] [--project DIR]` | Bounded non-blocking serial log capture with ANSI stripping and panic `addr2line` decoding. |
| `cargo-sdk-flash self-update [--project DIR] [--sdk-root DIR]` | Rebuild and reinstall `cargo-sdk-flash` from `<sdk-root>/tools/crates/sdk-flash`. |

Pass `--skip-web-build` when only Rust code changed and you want to skip
rebuilding the web frontend.

## Automatic Freshness Check & Self-Update

At compile time, `tools/crates/sdk-flash/build.rs` embeds an LF-normalized
FNV-1a 64-bit fingerprint covering `tools/crates/{sdk-awbp,sdk-flash}`.

On `pack`, `deploy`, and `run`, `cargo-sdk-flash` compares its embedded
fingerprint against the resolved `sdk-firmware/tools/` workspace on disk:

- **Default**: prints a single-line warning on `stderr` if outdated:
  `warning: cargo-sdk-flash is outdated (...); run 'cargo-sdk-flash self-update' or set SDK_FLASH_AUTO_UPDATE=1`
- **Automatic update** (opt-in): set `SDK_FLASH_AUTO_UPDATE=1` in your shell
  (or pass `--auto-update`) to rebuild, reinstall (renaming the running `.exe`
  on Windows), and transparently re-exec the command.

## Consumer `.cargo/config.toml` Runner Setup

```toml
[build]
target = "xtensa-esp32s3-none-elf"

[target.xtensa-esp32s3-none-elf]
runner = "cargo-sdk-flash run --monitor --baud 921600 --partition-table resources/partitions/partitions.csv --target-app-partition factory --factory-bin target/bundle/firmware.bin"
rustflags = ["--cfg", "esp32s3", "-C", "link-arg=-Tlinkall.x"]
```

Then a single command updates both the web UI and Rust firmware and opens the
serial monitor:

```powershell
rustup run esp cargo run --release --no-default-features -- --port COM6
```
