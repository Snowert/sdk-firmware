# sdk-firmware

Modular, feature-gated Rust library of building blocks for Espressif `no_std` firmwares
(logging, metrics, WS2812, SSD1306 OLED/GIF, MP3/tone I2S audio, Wi-Fi AP/station provisioning,
HTTP, NTP, gamma brightness, PSRAM probe/allocator). Firmwares
(binary crates such as `esp32-playground`) depend on this crate, pick one chip and only the
functional features they need.

## Layout

Modules are grouped by theme, and inside a theme, hardware-touching code is split by functional
variant or hardware family rather than hardcoded to one chip:

```
src/
  audio/
    mp3.rs              nanomp3 frame decoding, PCM conversion, and decode statistics (no hardware)
    tone.rs             fixed-memory sine notes and melody sequences (no hardware)
    volume.rs           bounded software volume and mute state (no hardware)
    i2s.rs              shared ESP-HAL I2S TX stream for MP3 and tone PCM
  display/
    ssd1306_mono/         monochrome OLED driver: driver.rs (I2C), text.rs (grid text), graphics.rs (pixels)
    text/
      scroll.rs        driver-independent text scrolling (fully hardware-agnostic)
  i2c/
    scan.rs             7-bit I2C bus scanner and expected-address diff (fully hardware-agnostic)
    shared.rs           task-safe shared blocking I2C bus arbitration (fully hardware-agnostic)
  led/
    color.rs              RGB color type + named/hex/RAL parsing (fully hardware-agnostic, always available)
    ws2812.rs             RMT WS2812 driver (any chip with RMT)
  media/
    assets/           asset-pack index, flash-partition reads, fitting, raw monochrome rendering
    gif.rs            GIF playback over any embedded-graphics DrawTarget (fully hardware-agnostic)
  metrics/                Counter/Gauge/formatting (generic) + heap.rs, cpu_xtensa.rs (hardware-specific)
  net/
    dhcp.rs             configurable bounded DHCP responder for static IPv4 networks
    http/               HTTP/1.1 parser, server, streaming client, and TLS 1.3 adapter
    mdns.rs             allocation-free RFC 6762 mDNS responder for IPv4 hostnames
    ntp.rs              NTPv4 client over a caller-owned UDP socket
    tls_cert/           ECDSA P-256 X.509 self-signed/custom certificate lifecycle (no hardware)
  ota/                  dual-slot ESP-IDF OTA writer, SHA-256/Ed25519 verification, HTTPS orchestrator
  logging/                level model (generic) + esp_uart.rs backend (any Espressif chip)
  psram/
    allocator/        fixed-block allocator over already-mapped external memory (fully hardware-agnostic)
    probe.rs          experimental PSRAM probe (esp32/esp32s2/esp32s3 only)
  rtc/
    ds3231/             DS3231 I2C RTC driver and UTC calendar conversion (fully hardware-agnostic)
  storage/                ESP-IDF data partitions + Wi-Fi provisioning credential records
  system/
    reset_button.rs  interrupt-driven factory-reset button gestures, reset-action registry, reboot delay
  wifi/
    access_point/      AP and AP+station bring-up and serialized provisioning manager
```

Nothing in this crate configures a build target, linker script, or `cargo:rustc-cfg`: that is a
firmware-project concern (its own `.cargo/config.toml`/`build.rs`), not an SDK concern. The
`storage-partitions` template is likewise copied and customized into the firmware project; its
runner passes the project-owned CSV to `espflash` so a normal firmware flash installs the table.

Each module folder with non-trivial usage has its own `HOW_TO.md` (e.g.
[`src/wifi/HOW_TO.md`](src/wifi/HOW_TO.md)) explaining when and why to reach for it, with a
minimal usage example — read that before the source when picking up a module for the first time.

## Chip selection

Pick exactly one `chip-*` feature to match the target hardware: `chip-esp32`, `chip-esp32s2`,
`chip-esp32s3`, `chip-esp32c2`, `chip-esp32c3`, `chip-esp32c6`, `chip-esp32h2`. It forwards to
whichever enabled dependency needs a chip selection (`esp-hal`, `esp-println`, `esp-sync`,
`esp-alloc`, `esp-radio`); dependencies that don't need one ignore it. Add more lines in
`Cargo.toml` the same way to support another `esp-hal` target.

## Features

| Feature                   | Adds                                                                        | Hardware scope                |
| ------------------------- | --------------------------------------------------------------------------- | ----------------------------- |
| *(always on)*             | `logging::LogLevel` (level model, no I/O)                                   | none                          |
| `logging-esp-uart`        | UART logging backend (`success!`, `info!`, `warning!`, `error!`, `cyber!`)  | any Espressif chip            |
| `debug-logs`/`trace-logs` | Enables `debug!`/`trace!` (compiled out otherwise)                          | none                          |
| *(always on)*             | `metrics::{Counter, Gauge}` + Prometheus-style formatting                   | none                          |
| `metrics-heap`            | Heap gauges from `esp-alloc`                                                | any chip `esp-alloc` supports |
| `metrics-cpu-xtensa`      | CPU usage gauge via the Xtensa cycle counter                                | Xtensa only (esp32/s2/s3)     |
| *(always on)*             | `led::color::Color`: RGB type + named/hex/RAL parsing                       | none                          |
| `led-ws2812`              | WS2812 RMT driver                                                           | any chip with RMT             |
| `display-ssd1306-mono`    | SSD1306 monochrome OLED: text mode + graphics adapter                       | any chip with I2C             |
| `i2c-shared`              | Task-safe shared blocking `embedded_hal::i2c::I2c` bus arbitration          | none                          |
| `i2c-scan`                | Hardware-agnostic 7-bit I2C bus scanner and expected-address diff           | none                          |
| `rtc-ds3231`              | DS3231 I2C RTC driver and pure-integer UTC calendar/BCD conversion          | none                          |
| `display-text-scroll`     | Character-grid text scrolling: banners, text-overflow scrolling             | none                          |
| `media-gif`               | GIF decode/playback over any `embedded-graphics` `DrawTarget`               | none                          |
| `media-assets`            | Asset packs in data flash, bounded index, fitting, and `RawMono` rendering  | any supported Espressif chip  |
| `wifi-ap`                 | Wi-Fi AP bring-up + static `embassy-net` IPv4 stack                         | any chip `esp-radio` supports |
| `wifi-ap-sta`             | AP + DHCPv4 station stacks                                                  | any chip `esp-radio` supports |
| `wifi-provisioning-manager` | Serialized scan/connect/reset manager with persistent credentials          | any chip `esp-radio` supports |
| `wifi-ap-dns`             | Local DNS hostname responder for an access point                            | any chip `esp-radio` supports |
| `storage-partitions`      | Named ESP-IDF data partition access + development CSV template              | any supported Espressif chip  |
| `wifi-provisioning`       | Persistent, validated Wi-Fi credentials in `wifi_cred`                      | any supported Espressif chip  |
| `storage-records`         | Bounded typed KV, record tables, and rollback snapshots                     | any supported Espressif chip  |
| `net-http`                | Bounded, allocation-free HTTP/1.1 request/response helpers                  | none                          |
| `net-http-server`         | Fixed-memory sequential HTTP server and async request-handler contract      | any `embassy-net` driver      |
| `net-https-server`        | Fixed-memory sequential HTTPS server (TLS 1.3 / 1.2) via `mbedtls-rs`       | any `embassy-net` driver      |
| `net-http-assets`         | Read-only `AWBP` web-asset pack reader and HTTP helpers (Brotli default)    | any `embassy-net` driver      |
| `net-http-assets-brotli`  | Brotli (`Content-Encoding: br`) support for `AWBP` web-asset packs          | any `embassy-net` driver      |
| `net-http-assets-gzip`    | Gzip (`Content-Encoding: gzip`) support for `AWBP` web-asset packs          | any `embassy-net` driver      |
| `net-http-openapi`        | Compile-time static OpenAPI 3.0.3 spec, schema derive, and router macros    | none                          |
| `net-http-swagger`        | Dynamic official Swagger UI (`swagger-ui-dist`) streamed from `AWBP` flash  | any `embassy-net` driver      |
| `net-http-client`         | Bounded HTTP/1.1 streaming client (DNS, redirects, chunked)                 | any `embassy-net` driver      |
| `net-http-client-tls`     | TLS 1.3 transport adapter over `embedded-tls` (caller-owned buffers)        | any `embassy-net` driver      |
| `ota-core`                | Dual-slot OTA writer, ESP-IDF image check, SHA-256 read-back, manifests     | any supported Espressif chip  |
| `ota-verify-ed25519`      | Strict Ed25519 signature verification over OTA SHA-256 digest (`no_std`)    | none                          |
| `ota-http`                | End-to-end HTTPS OTA with mandatory Ed25519 signature verification          | any supported Espressif chip  |
| `net-dhcp`                | Configurable bounded DHCP responder for static IPv4 access points           | none                          |
| `net-mdns`                | Allocation-free RFC 6762 mDNS responder for live IPv4 hostnames    | any `embassy-net` driver      |
| `net-ntp`                 | NTPv4 request/response client with source, mode, and era validation          | any `embassy-net` driver      |
| `net-tls-cert`            | ECDSA P-256 X.509 self-signed/custom cert lifecycle and RTC/NTP validity    | none                          |
| `net-tls-cert-rsa`        | RSA-2048 X.509 keygen/signing via `mbedtls-rs` (HW RSA on ESP32-S3)         | none                          |
| `lighting-gamma`          | Hardware-independent normalized brightness-to-duty mapping                 | none                          |
| `psram-probe`             | Experimental, board-specific PSRAM controller probe                         | esp32/esp32s2/esp32s3 only    |
| `psram-allocator`         | Fixed-block allocator over an already-mapped external memory region         | none                          |
| `system-reset-button`     | Long/short/multiple-press factory-reset button, reset actions, reboot delay | any chip with a GPIO input    |
| `board-pins`              | Declarative `pins.json` GPIO mapping (`board_pins!`, `take_board_pins!`)    | any Espressif chip            |
| `pins-build`              | Host `build.rs` generator for `pins.json` -> `$OUT_DIR/board_pins.rs`       | host build script             |
| `audio-mp3`               | Allocation-free MP3 decoding, PCM conversion, volume state                  | none                          |
| `audio-tone`              | Allocation-free sine notes and silence sequences                             | none                          |
| `audio-i2s`                | Shared continuous PCM-to-I2S DMA engine (pulled by playback features)       | chip with supported I2S       |
| `audio-i2s-mp3`           | MP3 playback over the shared continuous-DMA ESP-HAL I2S stream               | chip with supported I2S       |
| `audio-i2s-tone`          | Tone/melody playback over the shared continuous-DMA ESP-HAL I2S stream       | chip with supported I2S       |
| `development`             | `debug-logs` + `trace-logs` + `logging-esp-uart` + `metrics-heap`           | any Espressif chip            |
| `all`                     | Every functional feature above (still pick one `chip-*`)                    | varies by feature             |
| `vscode`                  | Dev/IDE-only feature (`all` + `chip-esp32s3`) for rust-analyzer and linting | dev/IDE only (esp32s3)        |

## Usage

```toml
[dependencies]
sdk-firmware = { path = "../sdk-firmware", default-features = false, features = ["chip-esp32s3", "led-ws2812", "wifi-ap", "net-http", "logging-esp-uart", "metrics-heap"] }
```

For persistent Wi-Fi provisioning, enable `wifi-provisioning`, copy and customize
`resources/partitions/development.csv` into the firmware project, then configure its
`.cargo/config.toml` runner with `--partition-table <project-csv>`. See
[`src/storage/HOW_TO.md`](src/storage/HOW_TO.md) for the complete one-command flashing workflow.

```rust
use sdk_firmware::{led::color::Color, success};

success!("firmware boot");
let color: Color = "orange".into();
```

Each module owns no chip resources (peripherals, GPIOs, RMT/I2C instances): the firmware
configures hardware with `esp-hal` and passes the already-configured handles in.

## Host CLI (`cargo-sdk-flash`)

The standalone host workspace [`tools/`](tools/README.md) (host `stable` toolchain, zero MCP
dependencies) provides `sdk-awbp`, `sdk-flash`, and the `cargo-sdk-flash` CLI used by both
developer workstations and `mcp/`.

Install once per workstation (alongside `espflash`):

```powershell
# Windows
.\tools\install-cli.ps1

# Linux / macOS
./tools/install-cli.sh
```

`cargo-sdk-flash` embeds a source fingerprint of `tools/crates/{sdk-awbp,sdk-flash}` and warns
when your installed binary falls behind the SDK sources. Update manually with
`cargo-sdk-flash self-update`, or set `SDK_FLASH_AUTO_UPDATE=1` (or `--auto-update`) to rebuild
and re-exec automatically.

## Design notes

- `no_std`. `metrics::{Counter, Gauge}` use `portable-atomic` so they also work on single-core
  RISC-V chips without the `A` (atomic) extension.
- No unbounded allocation in any hot path (HTTP, Wi-Fi, LED, logging): buffers, queues, and
  connection counts are fixed-capacity. `net-http-server` serves one connection at a time; size
  its request, response, and TCP buffers for the application task's memory budget.
- Audio playback is separately feature-gated; encoded assets, I2S pins, amplifier controls, and
  volume inputs remain owned by the consuming firmware.
- `psram-probe` is experimental and board/revision specific; read the module docs before use.
- Type-checking this crate standalone needs an explicit target and `-Z build-std` (it has no
  `.cargo/config.toml` of its own), e.g.:
  `cargo check --target xtensa-esp32s3-none-elf -Z build-std=core,alloc --features "all chip-esp32s3"`.
  A consuming firmware's own `.cargo/config.toml` covers this automatically.

