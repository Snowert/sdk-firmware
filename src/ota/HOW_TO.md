# OTA (Dual-Slot HTTPS + Ed25519) — HOW TO

## When to use it

Any firmware that needs to download, verify, and install a new application image over Wi-Fi from an
`https://` URL (direct `.bin` or `manifest.json`), with dual-slot rollback protection, SHA-256
read-back verification, and mandatory Ed25519 signature checks.

## Features

| Feature | Adds | Notes |
|---|---|---|
| `ota-core` | `OtaSession`, ESP-IDF image check, SHA-256 read-back, `OtaManifest` parser, `confirm_running_image` / rollback helpers | Pulls `storage-partitions`, `sha2`, `heapless`. No network dependency. |
| `ota-verify-ed25519` | `verify_ed25519_digest` (`VerifyingKey::verify_strict`, `no_std`, zero-alloc) | Required by `ota-http`. |
| `ota-http` | `update_from_binary_url`, `fetch_manifest`, `update_from_manifest_url` | Enables `ota-core`, `ota-verify-ed25519`, and `net-http-client-tls` (HTTPS + Ed25519 by default). |

```toml
sdk-firmware = { path = "../sdk-firmware", default-features = false, features = ["chip-esp32s3", "ota-http"] }
```

## Partition table requirement

Dual-slot OTA requires `otadata` (8 KiB) and two 64 KiB-aligned app slots (`ota_0`, `ota_1`).
Copy and customize [`resources/partitions/ota_4m.csv`](../../resources/partitions/ota_4m.csv)
(also exported as `OTA_4M_PARTITION_TABLE_CSV`) or generate one matching your flash size with
`sdk_generate_partitions(ota: true)`.

> **Warning — Bootloader rollback flag**: Confirming/rolling back `PendingVerify` slots requires a
> bootloader built with `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`. Some prebuilt `espflash`
> bootloaders do not enable automatic rollback by default; verify your bootloader configuration
> before relying on unattended rollback in production.

## Preparing & signing the firmware image

Host the **ESP-IDF `.bin` application image**, never the raw ELF produced by `cargo build`:

```bash
espflash save-image --chip esp32s3 target/xtensa-esp32s3-none-elf/release/app fw-1.2.0.bin
```

Compute the SHA-256 of the complete `.bin` file and sign the **raw 32-byte digest** with your
offline Ed25519 private key (`message = sha256(fw-1.2.0.bin)`). Never embed the private key in
firmware source; embed only the 32-byte public key.

> **Internal ESP-IDF hash vs file SHA-256**: `sha256sum fw-1.2.0.bin` hashes the entire file,
> including the optional 32-byte ESP-IDF appended validation hash. `OtaSession` verifies **both**:
> the full-file SHA-256 (streaming + full flash read-back) and the internal ESP-IDF appended hash.

## Confirming the running image on boot

Call `confirm_running_image` after your firmware finishes its critical self-tests (display/peripherals/Wi-Fi):

```rust,ignore
use esp_bootloader_esp_idf::partitions::{FlashStorage, PARTITION_TABLE_MAX_LEN};
use sdk_firmware::ota::confirm_running_image;

let mut pt_buf = [0u8; PARTITION_TABLE_MAX_LEN];
confirm_running_image(&mut flash, &mut pt_buf)?;
```

Calling it on every boot is safe: if the slot is already `Valid` or `Undefined`, no flash write occurs.

## Updating from a `manifest.json` over HTTPS

```rust,ignore
use esp_bootloader_esp_idf::partitions::PARTITION_TABLE_MAX_LEN;
use sdk_firmware::net::http::tls::{
    NoClock, PinnedCaProvider, RECOMMENDED_TLS_READ_BUF_LEN, RECOMMENDED_TLS_WRITE_BUF_LEN,
};
use sdk_firmware::ota::{
    OTA_SECTOR_SIZE, OtaHttpBuffers, OtaHttpConfig, OtaProgress, update_from_manifest_url,
};

const OTA_PUBLIC_KEY: [u8; 32] = [/* 32-byte Ed25519 public key */];
const CA_DER: &[u8] = include_bytes!("../certs/ca.der");

let mut tcp_rx = [0u8; 4096];
let mut tcp_tx = [0u8; 1024];
let mut tls_read = [0u8; RECOMMENDED_TLS_READ_BUF_LEN];
let mut tls_write = [0u8; RECOMMENDED_TLS_WRITE_BUF_LEN];
let mut io_buf = [0u8; 2048];
let mut sector_buf = [0u8; OTA_SECTOR_SIZE];
let mut pt_buf = [0u8; PARTITION_TABLE_MAX_LEN];
let mut manifest_buf = [0u8; 2048];

let mut buffers = OtaHttpBuffers {
    tcp_rx: &mut tcp_rx,
    tcp_tx: &mut tcp_tx,
    tls_read: &mut tls_read,
    tls_write: &mut tls_write,
    io_buf: &mut io_buf,
    sector_buf: &mut sector_buf,
    partition_table_buf: &mut pt_buf,
};

let mut provider = PinnedCaProvider::<_, NoClock>::new(rng, CA_DER);
let config = OtaHttpConfig::default();

let outcome = update_from_manifest_url(
    stack,
    &mut flash,
    "https://updates.example.com/manifest.json",
    Some("1.0.0"),
    "esp32s3",
    &OTA_PUBLIC_KEY,
    &mut provider,
    &mut buffers,
    &mut manifest_buf,
    &config,
    &[],
    |stage| {
        if let OtaProgress::Downloading { bytes_written, total_bytes } = stage {
            // Update OLED/LED/logs
        }
    },
).await?;

// Flush logs/UI, then reboot:
esp_hal::system::software_reset();
```

## Security & memory budget

- **HTTPS-only by default**: plaintext `http://` URLs return `InsecureSchemeNotAllowed` unless
  `config.http.allow_insecure_http = true`. `https://` → `http://` redirects are always blocked.
- **No `alloc` RSA verification**: in `no_std` builds without `alloc`, `embedded-tls`'s `rustpki`
  verifier validates **ECDSA P-256** server certificates pinned against `CA_DER`.
- **SRAM budget** (caller-owned buffers, zero heap allocation):
  - `ota-core` only: ~7 KiB (`sector_buf` 4 KiB + temporary `pt_buf` 3 KiB).
  - `ota-http` (HTTPS + Ed25519): ~30–36 KiB (`tls_read` 16.6 KiB + `tls_write` 4 KiB + TCP/IO/staging buffers).
- **Encrypted flash compatibility**: `OtaSession` pads the final partial sector with `0xFF` to a
  32-byte boundary (`OTA_WRITE_ALIGN`) and uses `AutoFlashRegion`.
- **Secret hygiene**: optional `extra_headers` (e.g. `Authorization: Bearer ...`) are never logged.
