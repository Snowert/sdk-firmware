//! Shared continuous ESP-HAL I2S PCM streaming for MP3 and generated tones.

#[cfg(feature = "audio-i2s-mp3")]
use super::mp3::{Mp3Decoder, Mp3Error, StreamInfo};
use super::{
	common::{DecodeStats, PlaybackMode},
	volume::Volume,
};
use esp_hal::{
	Async,
	i2s::master::{Channels as I2sChannels, DataFormat, I2sTx, TdmConfig},
	time::Rate,
};

/// Maximum output buffer size for one stereo signed 16-bit PCM frame.
pub const PCM_FRAME_BYTES: usize = 4_608;
/// Eight maximum-size PCM frames provide the DMA ring's prefill.
pub const DMA_STREAM_BYTES: usize = PCM_FRAME_BYTES * 8;
const DMA_CHUNK_BYTES: usize = 4092;

/// A PCM source has produced a frame or reached end of stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmFrame {
	/// Number of bytes written to the output slice.
	Data(usize),
	/// No more PCM frames are available.
	End,
}

/// Allocation-free producer of 16-bit little-endian interleaved PCM frames.
pub trait PcmSource {
	/// Error type returned by the source.
	type Error;

	/// Required byte alignment of a frame (2 for mono i16, 4 for stereo i16).
	fn frame_alignment(&self) -> usize;

	/// Fills `output` with one PCM frame using the current software gain.
	fn fill_frame(&mut self, output: &mut [u8], gain: f32) -> Result<PcmFrame, Self::Error>;

	/// Cumulative MP3 diagnostics, or zeroed counters for non-MP3 sources.
	fn decode_stats(&self) -> DecodeStats {
		DecodeStats::default()
	}
}

/// Builds the standard 16-bit Philips I2S configuration matching an MP3 stream.
#[cfg(feature = "audio-i2s-mp3")]
pub fn tdm_config(info: StreamInfo) -> TdmConfig {
	let channels = match info.channels {
		super::mp3::Channels::Mono => I2sChannels::MONO,
		super::mp3::Channels::Stereo => I2sChannels::STEREO,
	};
	pcm_tdm_config(Rate::from_hz(info.sample_rate_hz), channels)
}

/// Builds a 16-bit Philips I2S configuration for stereo tone synthesis.
#[cfg(feature = "audio-i2s-tone")]
pub fn tone_tdm_config(sample_rate_hz: u32) -> TdmConfig {
	pcm_tdm_config(Rate::from_hz(sample_rate_hz), I2sChannels::STEREO)
}

fn pcm_tdm_config(sample_rate: Rate, channels: I2sChannels) -> TdmConfig {
	TdmConfig::new_tdm_philips()
		.with_sample_rate(sample_rate)
		.with_data_format(DataFormat::Data16Channel16)
		.with_channels(channels)
}

/// Failure from the shared PCM-to-I2S streaming path.
#[derive(Debug, PartialEq, Eq)]
pub enum PcmStreamError<E> {
	/// The source could not provide its next PCM frame.
	Source {
		/// The source's error.
		error: E,
		/// Diagnostics accumulated by the source before the error.
		decode_stats: DecodeStats,
	},
	/// I2S DMA rejected the initial transfer or reported a descriptor error.
	Dma {
		/// Diagnostics accumulated before the DMA error.
		decode_stats: DecodeStats,
	},
	/// DMA stopped before the source ended or writable capacity was
	/// insufficient.
	DmaUnderrun {
		/// Diagnostics accumulated before the underrun.
		decode_stats: DecodeStats,
	},
	/// The source ended before enough descriptors could be prefetched.
	SourceTooShort {
		/// Diagnostics observed while pre-filling.
		decode_stats: DecodeStats,
	},
}

/// Summary of completed PCM playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmPlaybackReport {
	/// Successfully queued PCM frames.
	pub frames_queued: u32,
	/// Cumulative MP3 decoder outcomes, or zeroed counters for other sources.
	pub decode_stats: DecodeStats,
}

/// Streams any compatible PCM source through one continuous asynchronous I2S
/// DMA transfer, discarding the TX handle after playback completes.
///
/// Configure I2S to match the source's sample rate, channel count, and PCM
/// format before calling this function. `pcm_frame` must hold at least one
/// source frame. The caller owns peripheral setup, the volume policy,
/// callbacks, and buffers. Dropping this future stops the active HAL transfer;
/// because `tx` is consumed, it is not returned for resumption.
pub async fn play_pcm_source<'d, S, P, R>(
	tx: I2sTx<'d, Async>,
	source: S,
	mode: PlaybackMode,
	volume: &mut Volume,
	pcm_frame: &mut [u8],
	poll_volume: P,
	report_stats: R,
) -> Result<PcmPlaybackReport, PcmStreamError<S::Error>>
where
	S: PcmSource,
	P: FnMut(&mut Volume),
	R: FnMut(DecodeStats),
{
	play_pcm_source_reusable(
		tx,
		source,
		mode,
		volume,
		pcm_frame,
		poll_volume,
		report_stats,
	)
	.await
	.map(|(report, _tx)| report)
}

/// Streams a PCM source and returns the TX handle after a clean end of stream.
///
/// Use this for cooperative stop/restart: have the source return
/// `PcmFrame::End` after a stop request, await this function, then pass the
/// returned TX handle to the next playback. Do not cancel/drop this future to
/// stop playback; a dropped future cannot return peripheral ownership. The
/// queued DMA audio must drain before the handle is returned. Errors still
/// consume the handle and may require the caller to reinitialize I2S.
pub async fn play_pcm_source_reusable<'d, S, P, R>(
	tx: I2sTx<'d, Async>,
	mut source: S,
	mode: PlaybackMode,
	volume: &mut Volume,
	pcm_frame: &mut [u8],
	mut poll_volume: P,
	mut report_stats: R,
) -> Result<(PcmPlaybackReport, I2sTx<'d, Async>), PcmStreamError<S::Error>>
where
	S: PcmSource,
	P: FnMut(&mut Volume),
	R: FnMut(DecodeStats),
{
	let mut stream = esp_hal::dma_tx_stream_buffer!(DMA_STREAM_BYTES, DMA_CHUNK_BYTES);
	let mut prefilled_bytes = 0usize;
	let mut frames_queued = 0u32;
	while prefilled_bytes + PCM_FRAME_BYTES <= DMA_STREAM_BYTES {
		poll_volume(volume);
		let len = source_frame(&mut source, pcm_frame, volume.gain())?;
		let Some(len) = len else { break };
		if stream.push(&pcm_frame[..len]) != len {
			return Err(PcmStreamError::DmaUnderrun {
				decode_stats: source.decode_stats(),
			});
		}
		prefilled_bytes += len;
		frames_queued = frames_queued.saturating_add(1);
	}

	if prefilled_bytes < DMA_CHUNK_BYTES * 2 {
		return Err(PcmStreamError::SourceTooShort {
			decode_stats: source.decode_stats(),
		});
	}

	let mut transfer = match tx.write(stream) {
		Ok(transfer) => transfer,
		Err((_error, _tx, _stream)) => {
			return Err(PcmStreamError::Dma {
				decode_stats: source.decode_stats(),
			});
		}
	};

	loop {
		poll_volume(volume);
		if transfer.available_bytes() < PCM_FRAME_BYTES * 2 {
			if transfer.wait_for_available_async().await.is_err() {
				if mode == PlaybackMode::Once && transfer.is_done() {
					let (result, tx, _stream) = transfer.wait();
					if result.is_err() {
						return Err(PcmStreamError::Dma {
							decode_stats: source.decode_stats(),
						});
					}
					return match source_frame(&mut source, pcm_frame, volume.gain())? {
						None => Ok((
							PcmPlaybackReport {
								frames_queued,
								decode_stats: source.decode_stats(),
							},
							tx,
						)),
						Some(_) => Err(PcmStreamError::DmaUnderrun {
							decode_stats: source.decode_stats(),
						}),
					};
				}
				let _ = transfer.stop();
				return Err(PcmStreamError::DmaUnderrun {
					decode_stats: source.decode_stats(),
				});
			}
			continue;
		}

		let Some(len) = source_frame(&mut source, pcm_frame, volume.gain())? else {
			let (result, tx, _stream) = transfer.wait_async().await;
			if result.is_err() {
				return Err(PcmStreamError::Dma {
					decode_stats: source.decode_stats(),
				});
			}
			return Ok((
				PcmPlaybackReport {
					frames_queued,
					decode_stats: source.decode_stats(),
				},
				tx,
			));
		};
		if transfer.push(&pcm_frame[..len]) != len {
			let _ = transfer.stop();
			return Err(PcmStreamError::DmaUnderrun {
				decode_stats: source.decode_stats(),
			});
		}
		frames_queued = frames_queued.saturating_add(1);
		if frames_queued.is_multiple_of(100) {
			report_stats(source.decode_stats());
		}
	}
}

fn source_frame<S: PcmSource>(
	source: &mut S,
	output: &mut [u8],
	gain: f32,
) -> Result<Option<usize>, PcmStreamError<S::Error>> {
	match source
		.fill_frame(output, gain)
		.map_err(|error| PcmStreamError::Source {
			error,
			decode_stats: source.decode_stats(),
		})? {
		PcmFrame::End => Ok(None),
		PcmFrame::Data(len)
			if len > 0
				&& len <= output.len()
				&& source.frame_alignment() > 0
				&& len % source.frame_alignment() == 0 =>
		{
			Ok(Some(len))
		}
		PcmFrame::Data(_) => Err(PcmStreamError::DmaUnderrun {
			decode_stats: source.decode_stats(),
		}),
	}
}

#[cfg(feature = "audio-i2s-mp3")]
struct Mp3Source<'d, 'a, 's> {
	decoder: &'d mut Mp3Decoder<'a>,
	scratch: &'s mut [f32],
}

#[cfg(feature = "audio-i2s-mp3")]
impl PcmSource for Mp3Source<'_, '_, '_> {
	type Error = Mp3Error;
	fn frame_alignment(&self) -> usize {
		2 * self.decoder.info().channels.count()
	}

	fn fill_frame(&mut self, output: &mut [u8], gain: f32) -> Result<PcmFrame, Self::Error> {
		match self.decoder.decode_next_frame(self.scratch, output, gain) {
			Ok(frame) => Ok(PcmFrame::Data(frame.bytes_written)),
			Err(Mp3Error::EndOfStream) => Ok(PcmFrame::End),
			Err(error) => Err(error),
		}
	}

	fn decode_stats(&self) -> DecodeStats {
		self.decoder.stats()
	}
}

/// MP3-specific failure with decoder outcome counters.
#[cfg(feature = "audio-i2s-mp3")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum I2sPlaybackError {
	/// MP3 decoding or format validation failed.
	Mp3 {
		/// The decoder failure.
		error: Mp3Error,
		/// Decoder outcomes accumulated before the failure.
		decode_stats: DecodeStats,
	},
	/// I2S DMA rejected the transfer or reported an error.
	Dma {
		/// Decoder outcomes accumulated before the failure.
		decode_stats: DecodeStats,
	},
	/// DMA ran out of writable stream capacity.
	DmaUnderrun {
		/// Decoder outcomes accumulated before the underrun.
		decode_stats: DecodeStats,
	},
	/// The source ended before the DMA ring could be prefilled safely.
	SourceTooShort {
		/// Decoder outcomes observed while trying to prefill.
		decode_stats: DecodeStats,
	},
}

/// Playback report for a completed MP3 playback operation.
#[cfg(feature = "audio-i2s-mp3")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaybackReport {
	/// Successfully queued MP3 frames.
	pub frames_queued: u32,
	/// Cumulative recoverable decoder outcomes.
	pub decode_stats: DecodeStats,
}

/// Borrowed MP3 decoder and caller-owned decode scratch buffer for
/// [`play_mp3`].
#[cfg(feature = "audio-i2s-mp3")]
pub struct Mp3Stream<'a, 's> {
	/// Active MP3 decoder over caller-owned source bytes.
	pub decoder: &'s mut Mp3Decoder<'a>,
	/// Caller-owned `MAX_PCM_SAMPLES` float scratch buffer.
	pub scratch: &'s mut [f32],
}

/// Streams MP3 data over I2S using the shared continuous-PCM DMA engine.
#[cfg(feature = "audio-i2s-mp3")]
pub async fn play_mp3<'d, 'a, 's, P, R>(
	tx: I2sTx<'d, Async>,
	mp3: Mp3Stream<'a, 's>,
	mode: PlaybackMode,
	volume: &mut Volume,
	pcm_frame: &mut [u8],
	poll_volume: P,
	report_stats: R,
) -> Result<PlaybackReport, I2sPlaybackError>
where
	P: FnMut(&mut Volume),
	R: FnMut(DecodeStats),
{
	let source = Mp3Source {
		decoder: mp3.decoder,
		scratch: mp3.scratch,
	};
	match play_pcm_source(
		tx,
		source,
		mode,
		volume,
		pcm_frame,
		poll_volume,
		report_stats,
	)
	.await
	{
		Ok(report) => Ok(PlaybackReport {
			frames_queued: report.frames_queued,
			decode_stats: report.decode_stats,
		}),
		Err(PcmStreamError::Source {
			error,
			decode_stats,
		}) => Err(I2sPlaybackError::Mp3 {
			error,
			decode_stats,
		}),
		Err(PcmStreamError::Dma { decode_stats }) => Err(I2sPlaybackError::Dma { decode_stats }),
		Err(PcmStreamError::DmaUnderrun { decode_stats }) => {
			Err(I2sPlaybackError::DmaUnderrun { decode_stats })
		}
		Err(PcmStreamError::SourceTooShort { decode_stats }) => {
			Err(I2sPlaybackError::SourceTooShort { decode_stats })
		}
	}
}

#[cfg(feature = "audio-i2s-tone")]
struct ToneSource<'s, 'e> {
	sequence: &'s mut super::tone::ToneSequence<'e>,
}

#[cfg(feature = "audio-i2s-tone")]
impl PcmSource for ToneSource<'_, '_> {
	type Error = core::convert::Infallible;
	fn frame_alignment(&self) -> usize {
		4
	}

	fn fill_frame(&mut self, output: &mut [u8], gain: f32) -> Result<PcmFrame, Self::Error> {
		let written = self.sequence.fill_pcm(output, gain);
		Ok(if written == 0 {
			PcmFrame::End
		} else {
			PcmFrame::Data(written)
		})
	}
}

/// Plays a finite sequence of notes and silences over the shared continuous I2S
/// DMA engine.
#[cfg(feature = "audio-i2s-tone")]
pub async fn play_tones<'d, 's, 'e, P>(
	tx: I2sTx<'d, Async>,
	sequence: &'s mut super::tone::ToneSequence<'e>,
	volume: &mut Volume,
	pcm_frame: &mut [u8],
	poll_volume: P,
) -> Result<PcmPlaybackReport, PcmStreamError<core::convert::Infallible>>
where
	P: FnMut(&mut Volume),
{
	play_pcm_source(
		tx,
		ToneSource { sequence },
		PlaybackMode::Once,
		volume,
		pcm_frame,
		poll_volume,
		|_| {},
	)
	.await
}

#[cfg(test)]
mod tests {
	use super::DMA_STREAM_BYTES;

	#[test]
	fn dma_stream_has_room_for_multiple_descriptor_chunks() {
		assert_eq!(DMA_STREAM_BYTES, PCM_FRAME_BYTES * 8);
		assert!(DMA_STREAM_BYTES / 4092 >= 4);
	}
}
