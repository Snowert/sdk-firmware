# Partition storage - HOW TO

## Features

Enable the project-owned partition APIs and Wi-Fi credential record (optionnal):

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

Enable `system-reset-button` alongside `storage-partitions` to add the `ResetAction` trait, implementing a ready-made `ResetAction` for a factory-reset button gesture; see
[`src/system/HOW_TO.md`](../system/HOW_TO.md).

## Typed KV and record tables

Enable `storage-records` for two lightweight alternatives to SQLite:

```toml
sdk-firmware = { path = "...", features = ["storage-records", "chip-esp32s3"] }
```

Give each collection its own writable data partition in the firmware's copied `partitions.csv`.
Use `open_data_partition` with that label, then pass the partition to one collection. `KvStore`
and `RecordTable` append fixed 256-byte entries and read the newest valid entry, so no unbounded
allocation, SQL parser, filesystem, or full-partition rewrite is required for a normal write. An
interrupted write is ignored because its commit marker is written last.

Use `KvStore` for a small set of typed settings identified by string keys:

```rust
use sdk_firmware::storage::{KvStore, open_data_partition};

let settings_partition = open_data_partition(&mut flash, &mut table, "settings")?;
let mut settings = KvStore::new(settings_partition)?;
settings.set("brightness", &42_u8)?;
let brightness: Option<u8> = settings.get("brightness")?;
settings.delete("brightness")?;
```

Use `RecordTable` for a collection keyed by a numeric identifier:

```rust
use sdk_firmware::storage::{RecordTable, open_data_partition};

let users_partition = open_data_partition(&mut flash, &mut table, "users")?;
let mut users = RecordTable::new(users_partition)?;
users.insert(1, &42_u32)?;
users.update(1, &43_u32)?;
let user: Option<u32> = users.get(1)?;
users.delete(1)?;
```

`u8`/`u16`/`u32`/`u64`, signed integer variants, `bool`, and `heapless::String<N>` implement
`StorageCodec`. Application records implement the same trait with a stable bounded byte layout;
`RecordCodec` is automatically provided for every `StorageCodec`. A KV value can encode up to 212
bytes and a table record up to 240 bytes.

Each partition has a fixed number of entries: `KvStore::capacity()` and `RecordTable::capacity()`
report it. Updates and deletes consume another slot, so handle `KvError::Full` or
`RecordError::Full` by compacting application state into a replacement partition or by calling
`clear` only when dropping all stored data is acceptable.

Enable `system-reset-button` alongside `storage-records` to wrap a store in
`KvStoreResetAction`/`RecordTableResetAction`/`SnapshotStoreResetAction`, ready-made `ResetAction`s
for a factory-reset button gesture; see [`src/system/HOW_TO.md`](../system/HOW_TO.md).

## Rollback snapshots

Use `SnapshotStore` when the application needs one current state and one previous state rather
than a history of individual KV/table mutations. It is the lightweight, persistent equivalent of a
fake transaction: a new state is fully committed to the inactive bank before it becomes current.
If power fails during the write, the previous bank stays current. `rollback` promotes the previous
bank as a new commit, so it can be called again to toggle between the last two states.

Reserve a dedicated partition with at least two flash erase sectors. The development template
includes `state` at `0x301000`, sized to `0x2000` (two 4 KiB sectors). Do not share this partition
with a KV or record table.

```rust
use sdk_firmware::storage::{SnapshotStore, open_data_partition};

let state_partition = open_data_partition(&mut flash, &mut table, "state")?;
let mut state = SnapshotStore::<1024>::new(state_partition)?;

state.save(&42_u32)?;
state.save(&43_u32)?;
let restored: u32 = state.rollback()?; // 42 is current again
let current: Option<u32> = state.load()?;
```

`MAX_BYTES` is an explicit upper bound on the encoded state and must fit in one bank after its
16-byte metadata header. The store skips a write when its encoded bytes match the current state.
`clear` erases both banks and removes both the current and rollback state.

## Read-only data partitions

Mark immutable data partitions (such as packaged web UIs or media asset packs) with `readonly` in
`partitions.csv`:

```csv
web,    data, spiffs, 0x615000, 0x80000,  readonly
assets, data, spiffs, 0x695000, 0x96B000, readonly
```

`open_data_partition` continues to reject `readonly` partitions. Use
`open_readonly_data_partition` to obtain a `ReadOnlyDataPartition` that exposes only `capacity()`,
`is_read_only()`, and `read()` — no write or erase methods exist at the Rust type level. Pair it
with `FlashWebAssetReader` (feature `net-http-assets`, default label `WEB_ASSETS_PARTITION = "web"`)
or `ReadOnlyFlashAssetStorage` (feature `media-assets`).
