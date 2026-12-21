# Audio (MP3 / I2S) — HOW TO

## When to use it

Use `audio-mp3` to decode caller-owned MP3 bytes, or `audio-tone` to synthesize simple sine notes
and silences. Add `audio-i2s-mp3` or `audio-i2s-tone` to play either source over the same continuous
ESP-HAL I2S DMA stream.

## Why

- MP3 parsing, PCM scaling, and volume state do not depend on a board, GPIO mapping, amplifier, or
  display. They can be tested without ESP-HAL.
- Tone synthesis is hardware-independent, fixed-memory, stereo PCM with short fades at note edges.
- MP3 frames and tone sequences use the same PCM-to-I2S DMA streaming engine, so switching source
  types does not introduce a second driver architecture.
- The I2S adapter consumes an already configured TX channel and the application-owned asset. It
  does not choose pins, enable an amplifier, or bundle a demo track.
- A prefilled DMA ring keeps I2S running across decoder frame boundaries instead of restarting
  transmission for every MP3 frame.

## Features

```toml
sdk-firmware = { path = "../sdk-firmware", default-features = false, features = [
    "chip-esp32s3",
    "audio-i2s-mp3",
    "audio-i2s-tone",
] }
```

Feature pairs are `audio-mp3` / `audio-i2s-mp3` for MP3 and `audio-tone` / `audio-i2s-tone` for
generated notes. The source feature is hardware-independent; its I2S feature adds the shared stream
backend. Choose exactly one `chip-*` feature when enabling I2S. Audio remains outside `default` and
`development`; `all` includes both playback paths.

## Decode without hardware

```rust
use sdk_firmware::audio::mp3::{Mp3Decoder, PlaybackMode, MAX_PCM_BYTES, MAX_PCM_SAMPLES};

let mut probe_scratch = [0.0; MAX_PCM_SAMPLES];
let mut decoder = Mp3Decoder::new(mp3_bytes, PlaybackMode::Once, &mut probe_scratch)?;
let mut scratch = [0.0; MAX_PCM_SAMPLES];
let mut pcm = [0; MAX_PCM_BYTES];
let frame = decoder.decode_next_frame(&mut scratch, &mut pcm, 0.5)?;
assert!(frame.consumed_bytes > 0);
```

The decoder borrows the source bytes. It allocates nothing; the caller owns the MP3 source, decoder
scratch, and output buffer. `PlaybackMode::Loop` restarts the decoder and records loop restarts and
reservoir-unavailable frames in `decoder.stats()`.

## Stream over I2S

Probe the asset first, use its metadata to build an I2S configuration, then configure I2S and pin
routing with ESP-HAL in the firmware. The board also owns amplifier enable sequencing and input
polling:

```rust,ignore
use esp_hal::i2s::master::I2s;
use sdk_firmware::audio::{
    i2s::{Mp3Stream, play_mp3, tdm_config},
    mp3::{Mp3Decoder, PlaybackMode, MAX_PCM_BYTES, MAX_PCM_SAMPLES},
    volume::Volume,
};

let mut scratch = [0.0; MAX_PCM_SAMPLES];
let mut decoder = Mp3Decoder::new(mp3_bytes, PlaybackMode::Once, &mut scratch)?;
let format = decoder.info();
let i2s = I2s::new(peripherals.I2S0, peripherals.DMA_CH0, tdm_config(format))?.into_async();
let tx = i2s
    .i2s_tx
    .with_bclk(peripherals.GPIO17)
    .with_ws(peripherals.GPIO16)
    .with_dout(peripherals.GPIO15)
    .build();

let mut volume = Volume::new(40);
let mut pcm_frame = [0; MAX_PCM_BYTES];
let report = play_mp3(
    tx,
    Mp3Stream {
        decoder: &mut decoder,
        scratch: &mut scratch,
    },
    PlaybackMode::Once,
    &mut volume,
    &mut pcm_frame,
    |volume| poll_board_controls(volume),
    |stats| report_decode_stats(stats),
).await?;
```

## Play a melody

Create a borrowed event slice; notes and rests are generated as stereo 16-bit PCM into the same
fixed frame buffer. The short fades suppress clicks at note boundaries. Configure I2S at the
sequence's sample rate with [`i2s::tone_tdm_config`].

```rust,ignore
use esp_hal::i2s::master::I2s;
use sdk_firmware::audio::{
    i2s::{play_tones, tone_tdm_config},
    tone::{ToneEvent, ToneSequence},
    volume::Volume,
};

let melody = [
    ToneEvent::note(880, 120, 0.35),
    ToneEvent::silence(35),
    ToneEvent::note(988, 120, 0.35),
    ToneEvent::silence(35),
    ToneEvent::note(1175, 240, 0.35),
];
let mut sequence = ToneSequence::new(&melody, 44_100)?;
let i2s = I2s::new(peripherals.I2S0, peripherals.DMA_CH0, tone_tdm_config(44_100))?.into_async();
let tx = i2s.i2s_tx.with_bclk(bclk).with_ws(ws).with_dout(dout).build();
let mut volume = Volume::new(60);
let mut pcm_frame = [0; 4_608];
play_tones(tx, &mut sequence, &mut volume, &mut pcm_frame, |_| {}).await?;
```

The combined sequence must be long enough to prefill two DMA chunks (about 47 ms for stereo
44.1 kHz PCM); a shorter sequence returns `PcmStreamError::SourceTooShort` rather than starting an
underfilled stream. To mix cues into MP3 playback, insert the event synthesis as another
`PcmSource` and send it through [`i2s::play_pcm_source`]. Sources declare their PCM frame alignment
(2 bytes for mono i16 or 4 bytes for stereo i16), which the shared writer validates.

`play_mp3` consumes the configured TX channel and maintains one continuous DMA transfer across MP3
frames. With `PlaybackMode::Once`, it drains queued audio and returns a report at end of stream;
with `PlaybackMode::Loop`, it repeats the asset. Dropping its future stops the active DMA transfer;
the consumed TX handle is not returned. Use a dedicated Embassy task/core appropriate for the board,
and retain enough stack for the decoder and caller-owned scratch buffers. The caller chooses initial
volume; the SDK does not force mute. Both callbacks execute while the DMA transfer is active, so
keep volume polling and statistics reporting short and non-blocking.

### Cooperative stop and TX reuse

For playback that must stop and start repeatedly, use `play_pcm_source_reusable`. Have the owned
source observe an application stop request and return `PcmFrame::End`, then await completion and
pass the returned TX handle to the next source. This drains already queued DMA audio before
returning. Do not cancel/drop the future as a stop mechanism: a canceled future cannot return the
consumed peripheral handle. Errors also consume the handle and may require I2S reinitialization.

The source must provide enough PCM to prefill two DMA chunks before it can end; a stop request made
before that minimum is satisfied returns `SourceTooShort`. A successful cooperative stop may take
the remaining buffered-audio duration to complete, so measure that latency on the target.

`probe_format` discovers the stream metadata; `tdm_config` maps it to the standard 16-bit Philips
configuration. The firmware still chooses the peripheral, DMA channel, and pins. `Mp3Decoder::new`
probes again and checks that subsequent frames keep the same sample rate and channel count.

## Decode and DMA diagnostics

`Mp3Decoder::stats()` separates `NoFrame`, `ReservoirUnavailable`, corrupt, unsupported-layer,
empty-frame, and other results. Reservoir-unavailable frames can occur at startup or after looping
because the bit reservoir is decoder state. A format change from the first frame returns an error.
`PlaybackReport` contains the final counters for finite playback; in loop mode the statistics
callback receives cumulative counters every 100 queued frames. I2S/DMA failures have separate
`I2sPlaybackError` variants and include counters accumulated before failure. The SDK does not log
them automatically.

## Implementation Notes

- `nanomp3` requires a full `MAX_PCM_SAMPLES` scratch buffer. Allocate it in the caller's suitable
  memory region and keep it alive for the entire decoder/player operation.
- `MAX_PCM_SAMPLES` is 2,304 `f32` values (9 KiB); `MAX_PCM_BYTES` is 4,608 bytes. The decoder
  state itself is about 22 KiB. Put long-lived scratch/PCM buffers in caller-owned static or task
  storage where appropriate, and provision the playback task for the decoder state plus its future
  state; exact stack needs depend on executor placement and compiler optimization.
- The shared DMA ring is `DMA_STREAM_BYTES` (36 KiB) and is allocated by the I2S HAL macro in its
  required DMA-capable memory. Tone event slices and `ToneSequence` state remain caller-owned.
- PCM is little-endian, signed 16-bit, interleaved by channel. Gain is applied before limiting to
  the representable PCM range.
- `DMA_STREAM_BYTES` is fixed at eight maximum-size PCM frames. The adapter pre-fills it before TX
  and waits for writable DMA capacity before refilling.
- I2S playback requires enough source audio to prefill at least two DMA chunks before TX starts;
  shorter inputs return `I2sPlaybackError::SourceTooShort` instead of risking an immediate stream
  underrun.
- The SDK never configures a MAX98357A (or other DAC/amp) `SD_MODE`/shutdown pin, power rail, or
  board-specific rotary encoder.
