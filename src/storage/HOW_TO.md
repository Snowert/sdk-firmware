# Partition storage - HOW TO

## Features

Enable the project-owned partition APIs and Wi-Fi credential record:

```toml
sdk-firmware = { path = "...", features = ["storage-partitions", "wifi-provisioning", "chip-esp32s3"] }
```

`wifi-provisioning` includes `storage-partitions` and `heapless`, so applications that only need
credentials can enable just `wifi-provisioning` plus their `chip-*` feature.

## Development partition table

`DEVELOPMENT_PARTITION_TABLE_CSV` is backed by
`resources/partitions/development.csv`. It defines a 4 MiB development layout with a writable
4 KiB data partition labelled `wifi_cred` at `0x300000`. Four MiB is a development default, not
a requirement of the SDK: the `factory` application partition occupies almost 3 MiB and the
remaining space is available for project-owned data. Boards with a different flash capacity should
use a project-specific table with offsets/sizes appropriate for that board.

The layout reserves `nvs` and `phy` before the `factory` application partition; `wifi_cred`
begins immediately after it. The SDK locates it by label from the table actually flashed on the
device, never from the CSV offset.

Build scripts that need the template without a repository-relative path can call
`development_partition_table_csv()`.

## Firmware project setup

Copy the SDK template into the firmware repository; do not point a long-lived firmware runner at
the SDK checkout. The firmware owns this copy because the layout is board and product specific.

```text
mkdir -p resources/partitions
cp ../sdk-firmware/resources/partitions/development.csv resources/partitions/partitions.csv
```

Then customize `resources/partitions/partitions.csv` before the first flash:

- choose offsets and sizes for the board's actual flash capacity;
- keep `factory` as the application label, or update `--target-app-partition` below;
- retain a writable data partition labelled `wifi_cred` with at least one erase sector when using
	`wifi-provisioning`;
- do not move an existing deployed data partition without a migration plan, because its contents
	remain at its old physical flash address.

Set the firmware runner in `.cargo/config.toml` so the normal firmware flash always carries the
project-owned table:

```toml
[target.xtensa-esp32s3-none-elf]
runner = "espflash flash --monitor --baud 921600 --partition-table resources/partitions/partitions.csv --target-app-partition factory"
```

Flashing is then one command:

```text
cargo run --release --features development
```

`espflash` writes the bootloader, partition table, and application during that single invocation.
It does not erase `wifi_cred` during a normal application update, so credentials survive unless
the flash command explicitly requests an erase of that data partition.

For CI or inspection only, generate the table binary without a board connected:

```text
espflash partition-table resources/partitions/partitions.csv --to-binary -o partitions.bin
```

A library cannot replace the active partition table itself; the board-specific flash command
remains application configuration. Production tables may use a different offset/size, but must
retain a writable data partition labelled `wifi_cred` with at least 128 bytes (one erase sector is
recommended).

At boot, the store reads the active partition table, finds `wifi_cred`, then verifies the record's
magic, version, lengths, UTF-8, and checksum. An erased partition is treated as no credentials;
a malformed record returns `CredentialError::Corrupt` so the firmware can erase it and start setup
mode. `save` skips an erase/write when the validated value is unchanged. `clear` erases the whole
partition because flash erases at sector granularity.

## Credentials

```rust
use esp_bootloader_esp_idf::partitions::{FlashStorage, PARTITION_TABLE_MAX_LEN};
use sdk_firmware::storage::open_wifi_credential_store;

let mut flash = FlashStorage::new().multicore_auto_park();
let mut table = [0; PARTITION_TABLE_MAX_LEN];
let mut store = open_wifi_credential_store(&mut flash, &mut table)?;

let credentials = store.load()?;
```

Use `store.save_from_str(ssid, password)` in a provisioning handler, or build
`WifiCredentials::new(ssid, password)` before `store.save(&credentials)` when credentials are
already validated. Records are versioned, checksum-validated, and fixed-size. `save` avoids a
flash rewrite when the stored values are unchanged; `clear` erases the data partition for a
provisioning reset.
