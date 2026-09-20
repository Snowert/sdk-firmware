# Media (GIF playback) — HOW TO

## When to use it

Any firmware that wants to decode and loop a GIF animation onto a display, LED matrix, or any
other pixel sink — without tying that logic to one specific display driver or chip.

## Why

- [`crate::media::gif::animate`] only depends on `embedded-graphics`'s `DrawTarget` trait and
  `embedded-hal`'s `DelayNs` trait: it has zero knowledge of I2C, SPI, or any Espressif chip. Pair
  it with any display driver's `DrawTarget` implementation (e.g.
  [`crate::display::ssd1306_mono::GraphicsAdapter`] for a monochrome OLED) to run on real
  hardware, or with a software/test target to check playback logic off-device.
- Keeping this decode/animate loop separate from the display driver means adding a new display
  later (color panel, LED matrix, ...) does not require touching this module at all.

## How

1. Enable the feature:

   ```toml
   sdk-firmware = { path = "...", features = ["media-gif"] }
   ```

2. Provide the GIF bytes from the firmware's own source and animate into a `DrawTarget`:

   ```rust
   use sdk_firmware::media::gif::animate;

   // `target` is anything implementing `embedded_graphics::draw_target::DrawTarget<Color = Rgb888>`.
   // `delay` is anything implementing `embedded_hal::delay::DelayNs`.
   animate(gif_bytes, &mut target, &mut delay)?;
   ```

3. `animate` loops forever on success (it is meant to own the task/core it runs on); it only
   returns `Err(GifError::InvalidData)` if the input could not be decoded at all. Run it on a
   dedicated core/task with enough stack for the decoder's LZW dictionary (tens of KiB — check
   `tinygif`'s docs for the exact figure for your GIF's color/table depth).

## Notes

- This module never touches hardware, so it never logs; convert `GifError` to whatever your
  firmware's logging/error-reporting looks like at the call site.

## Asset packs

Use `media-assets` when images and GIF source bytes must stay outside the application binary:

```toml
sdk-firmware = { path = "...", features = ["media-assets", "storage-partitions", "chip-esp32s3"] }
```

Copy the SDK development partition CSV into the firmware project and retain/customize its `assets`
data partition. Package source assets outside the target build into one binary pack, then flash
that pack to the `assets` partition with the firmware's board tooling. No `include_bytes!` should
refer to image or GIF source data.

The pack format is little-endian and starts with this eight-byte header:

```text
offset  size  content
0       4     ASCII "AIMG"
4       2     version 1
6       2     entry count
```

It is followed by 16-byte entries: `id: u32`, `offset: u32`, `length: u32`, `format: u8`,
`flags: u8`, and two reserved bytes. `offset` is relative to the pack start; flag bit 0 requests
resident handling from the application. Formats are `1 = GIF`, `2 = Bmp1Bit`, `3 = RawMono`.

```rust
use esp_bootloader_esp_idf::partitions::{FlashStorage, PARTITION_TABLE_MAX_LEN};
use sdk_firmware::{
   asset_manifest,
   media::assets::{AssetIndex, FlashAssetStorage, ImageFormat},
   storage::open_data_partition,
};

asset_manifest! {
   pub mod assets {
      SPLASH = 0,
   }
}

let mut flash = FlashStorage::new().multicore_auto_park();
let mut table = [0; PARTITION_TABLE_MAX_LEN];
let partition = open_data_partition(&mut flash, &mut table, "assets")?;
let mut storage = FlashAssetStorage::new(partition);
let index = AssetIndex::<16>::load(&mut storage)?;

// Allocate this large buffer from board-safe PSRAM when available.
let mut source_buffer = [0; 1024];
let entry = index.read_asset(&mut storage, assets::SPLASH, &mut source_buffer)?;
assert_eq!(entry.format, ImageFormat::RawMono);
```

`render_raw_mono` draws an MSB-first packed `RawMono` asset onto any
`DrawTarget<Color = BinaryColor>`, preserves its ratio with `fit_to_canvas`, centers it, and fills
the surrounding canvas with the requested background. GIF decoding remains the caller's choice:
enable `media-gif` alongside `media-assets`, read the GIF into a caller-owned buffer, then pass
the slice to `gif::animate`.

The framework deliberately does not claim to manage resident PSRAM buffers yet. The application
chooses whether a `Residency::Resident` asset stays in its own board-safe PSRAM allocation or is
released after rendering. This preserves the specification's storage contract without hiding the
current board-specific PSRAM return-to-flash limitation.
