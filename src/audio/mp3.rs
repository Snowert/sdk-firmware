//! Allocation-free MP3 frame decoding and interleaved PCM conversion.

pub use super::common::{DecodeStats, PlaybackMode};

/// Maximum sample capacity required by `nanomp3` for one decoded frame.
pub const MAX_PCM_SAMPLES: usize = nanomp3::MAX_SAMPLES_PER_FRAME;
/// Maximum byte capacity for one interleaved signed 16-bit PCM frame.
pub const MAX_PCM_BYTES: usize = MAX_PCM_SAMPLES * 2;

/// Number of audio channels in an encoded stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channels {
	/// One mono channel.
	Mono,
	/// Two interleaved stereo channels.
	Stereo,
}

impl Channels {
	/// Returns the number of channels.
	pub const fn count(self) -> usize {
		match self {
			Self::Mono => 1,
			Self::Stereo => 2,
		}
	}
}

/// Audio format discovered from the first usable MP3 frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamInfo {
	/// Sample rate in hertz.
	pub sample_rate_hz: u32,
	/// Number of interleaved channels.
	pub channels: Channels,
}

impl DecodeStats {
	fn record(&mut self, error: nanomp3::DecodeError) {
		let counter = match error {
			nanomp3::DecodeError::NoFrame => &mut self.no_frame,
			nanomp3::DecodeError::ReservoirUnavailable(_) => &mut self.reservoir_unavailable,
			nanomp3::DecodeError::Corrupt(_) => &mut self.corrupt,
			nanomp3::DecodeError::UnsupportedLayer(_) => &mut self.unsupported_layer,
			_ => &mut self.other,
		};
		*counter = counter.saturating_add(1);
	}
}

/// Details for one decoded frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedFrame {
	/// Samples per channel in this frame.
	pub samples_per_channel: usize,
	/// Encoded bytes consumed since this call began, including skipped frames.
	pub consumed_bytes: usize,
	/// Number of interleaved PCM bytes written to the output buffer.
	pub bytes_written: usize,
	/// Absolute peak after gain and 16-bit limiting.
	pub peak: u16,
}

/// Decoder and buffer errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mp3Error {
	/// The source has no usable MPEG audio frame.
	InvalidData,
	/// The decoder returned without advancing the input cursor.
	NoProgress,
	/// Finite playback reached the end of the source.
	EndOfStream,
	/// A caller-provided scratch buffer is too short.
	ScratchBufferTooSmall {
		/// Minimum capacity required by `nanomp3`.
		required: usize,
		/// Capacity supplied by the caller.
		actual: usize,
	},
	/// A caller-provided PCM output buffer is too short for one maximum-size
	/// frame.
	PcmBufferTooSmall {
		/// Minimum output capacity required for a maximum-size frame.
		required: usize,
		/// Capacity supplied by the caller.
		actual: usize,
	},
	/// The encoded stream changed format after its first usable frame.
	FormatChanged {
		/// Format discovered when the decoder was constructed.
		expected: StreamInfo,
		/// Format found in the current frame.
		actual: StreamInfo,
	},
}

/// Stateful decoder over firmware-owned MP3 bytes.
pub struct Mp3Decoder<'a> {
	source: &'a [u8],
	cursor: usize,
	decoder: nanomp3::Decoder,
	info: StreamInfo,
	mode: PlaybackMode,
	stats: DecodeStats,
}

impl<'a> Mp3Decoder<'a> {
	/// Probes `source` and creates a decoder. `probe_scratch` must contain at
	/// least [`MAX_PCM_SAMPLES`] floats. The source remains owned by the
	/// caller.
	pub fn new(
		source: &'a [u8],
		mode: PlaybackMode,
		probe_scratch: &mut [f32],
	) -> Result<Self, Mp3Error> {
		let (info, stats) = probe_format_with_stats(source, probe_scratch)?;
		Ok(Self {
			source,
			cursor: 0,
			decoder: nanomp3::Decoder::new(),
			info,
			mode,
			stats,
		})
	}

	/// Returns the format discovered at construction.
	pub const fn info(&self) -> StreamInfo {
		self.info
	}

	/// Returns cumulative outcomes, including errors skipped while seeking a
	/// usable frame.
	pub const fn stats(&self) -> DecodeStats {
		self.stats
	}

	/// Decodes the next non-empty frame into little-endian interleaved signed
	/// 16-bit PCM.
	///
	/// Both caller buffers must be large enough for [`MAX_PCM_SAMPLES`] samples
	/// or [`MAX_PCM_BYTES`] bytes, respectively. `gain` is clamped to
	/// `0.0..=1.0` before being applied; clipping is performed after gain so
	/// decoder overshoots are not prematurely clipped at intermediate volume
	/// levels.
	pub fn decode_next_frame(
		&mut self,
		scratch: &mut [f32],
		output: &mut [u8],
		gain: f32,
	) -> Result<DecodedFrame, Mp3Error> {
		check_buffers(scratch, output)?;
		let gain = if gain.is_finite() {
			gain.clamp(0.0, 1.0)
		} else {
			0.0
		};
		let mut consumed_bytes = 0usize;
		let mut bytes_since_restart = 0usize;

		loop {
			if self.cursor >= self.source.len() {
				match self.mode {
					PlaybackMode::Once => return Err(Mp3Error::EndOfStream),
					PlaybackMode::Loop => {
						if bytes_since_restart >= self.source.len() {
							return Err(Mp3Error::InvalidData);
						}
						self.cursor = 0;
						self.decoder = nanomp3::Decoder::new();
						bytes_since_restart = 0;
						self.stats.loop_restarts = self.stats.loop_restarts.saturating_add(1);
					}
				}
			}

			let remaining = &self.source[self.cursor..];
			let (consumed, result) = self.decoder.decode(remaining, scratch);
			if consumed == 0 || consumed > remaining.len() {
				return Err(Mp3Error::NoProgress);
			}
			self.cursor += consumed;
			consumed_bytes = consumed_bytes.saturating_add(consumed);
			bytes_since_restart = bytes_since_restart.saturating_add(consumed);

			let frame = match result {
				Ok(info) => info,
				Err(error) => {
					self.stats.record(error);
					continue;
				}
			};

			let actual = StreamInfo {
				sample_rate_hz: frame.sample_rate,
				channels: channels_from_nanomp3(frame.channels),
			};
			validate_format(self.info, actual)?;
			if frame.samples_produced == 0 {
				self.stats.empty_frame = self.stats.empty_frame.saturating_add(1);
				continue;
			}

			let sample_count = sample_count(frame.samples_produced, actual.channels);
			if sample_count > scratch.len() {
				return Err(Mp3Error::ScratchBufferTooSmall {
					required: sample_count,
					actual: scratch.len(),
				});
			}
			let peak = write_pcm_samples(&scratch[..sample_count], gain, output)?;
			let byte_count = sample_count * 2;

			return Ok(DecodedFrame {
				samples_per_channel: frame.samples_produced,
				consumed_bytes,
				bytes_written: byte_count,
				peak,
			});
		}
	}
}

/// Finds the first decodable frame's sample rate and channel count.
pub fn probe_format(source: &[u8], scratch: &mut [f32]) -> Result<StreamInfo, Mp3Error> {
	probe_format_with_stats(source, scratch).map(|(info, _stats)| info)
}

/// Finds the first decodable frame and returns outcomes observed during
/// probing.
pub fn probe_format_with_stats(
	source: &[u8],
	scratch: &mut [f32],
) -> Result<(StreamInfo, DecodeStats), Mp3Error> {
	if scratch.len() < MAX_PCM_SAMPLES {
		return Err(Mp3Error::ScratchBufferTooSmall {
			required: MAX_PCM_SAMPLES,
			actual: scratch.len(),
		});
	}
	let mut decoder = nanomp3::Decoder::new();
	let mut cursor = 0usize;
	let mut stats = DecodeStats::default();
	while cursor < source.len() {
		let remaining = &source[cursor..];
		let (consumed, result) = decoder.decode(remaining, scratch);
		if consumed == 0 || consumed > remaining.len() {
			return Err(Mp3Error::NoProgress);
		}
		cursor += consumed;
		match result {
			Ok(frame) if frame.samples_produced != 0 => {
				return Ok((
					StreamInfo {
						sample_rate_hz: frame.sample_rate,
						channels: channels_from_nanomp3(frame.channels),
					},
					stats,
				));
			}
			Ok(_) => stats.empty_frame = stats.empty_frame.saturating_add(1),
			Err(error) => stats.record(error),
		}
	}
	Err(Mp3Error::InvalidData)
}

fn check_buffers(scratch: &[f32], output: &[u8]) -> Result<(), Mp3Error> {
	if scratch.len() < MAX_PCM_SAMPLES {
		return Err(Mp3Error::ScratchBufferTooSmall {
			required: MAX_PCM_SAMPLES,
			actual: scratch.len(),
		});
	}
	if output.len() < MAX_PCM_BYTES {
		return Err(Mp3Error::PcmBufferTooSmall {
			required: MAX_PCM_BYTES,
			actual: output.len(),
		});
	}
	Ok(())
}

fn channels_from_nanomp3(channels: nanomp3::Channels) -> Channels {
	match channels {
		nanomp3::Channels::Mono => Channels::Mono,
		nanomp3::Channels::Stereo => Channels::Stereo,
	}
}

fn validate_format(expected: StreamInfo, actual: StreamInfo) -> Result<(), Mp3Error> {
	if expected == actual {
		Ok(())
	} else {
		Err(Mp3Error::FormatChanged { expected, actual })
	}
}

fn sample_count(samples_per_channel: usize, channels: Channels) -> usize {
	samples_per_channel * channels.count()
}

fn write_pcm_samples(samples: &[f32], gain: f32, output: &mut [u8]) -> Result<u16, Mp3Error> {
	let required = samples.len() * 2;
	if output.len() < required {
		return Err(Mp3Error::PcmBufferTooSmall {
			required,
			actual: output.len(),
		});
	}

	let gain = if gain.is_finite() {
		gain.clamp(0.0, 1.0)
	} else {
		0.0
	};
	let mut peak = 0u16;
	for (index, sample) in samples.iter().copied().enumerate() {
		let scaled = scale_sample(sample, gain);
		peak = peak.max(scaled.unsigned_abs());
		output[index * 2..index * 2 + 2].copy_from_slice(&scaled.to_le_bytes());
	}
	Ok(peak)
}

fn scale_sample(sample: f32, gain: f32) -> i16 {
	let scaled = sample * gain;
	let limited = if scaled.is_finite() {
		scaled.clamp(-1.0, 1.0)
	} else {
		0.0
	};
	(limited * i16::MAX as f32) as i16
}

#[cfg(test)]
mod tests {
	use super::{
		Channels, DecodeStats, MAX_PCM_BYTES, MAX_PCM_SAMPLES, Mp3Decoder, Mp3Error, PlaybackMode,
		StreamInfo, check_buffers, probe_format, sample_count, scale_sample, validate_format,
		write_pcm_samples,
	};

	#[test]
	fn gain_is_applied_before_limiter() {
		assert_eq!(scale_sample(1.2, 0.5), 19_660);
		assert_eq!(scale_sample(-1.2, 0.5), -19_660);
		assert_eq!(scale_sample(1.2, 1.0), i16::MAX);
	}

	#[test]
	fn invalid_gain_produces_silence() {
		assert_eq!(scale_sample(0.8, f32::NAN), 0);
		assert_eq!(scale_sample(f32::INFINITY, 1.0), 0);
	}

	#[test]
	fn probe_rejects_empty_or_undersized_scratch() {
		let mut short_scratch = [0.0; MAX_PCM_SAMPLES - 1];
		assert!(matches!(
			probe_format(&[], &mut short_scratch),
			Err(Mp3Error::ScratchBufferTooSmall { .. })
		));

		let mut scratch = [0.0; MAX_PCM_SAMPLES];
		assert_eq!(probe_format(&[], &mut scratch), Err(Mp3Error::InvalidData));
	}

	#[test]
	fn buffer_validation_reports_capacity() {
		let scratch = [0.0; MAX_PCM_SAMPLES];
		let output = [0; MAX_PCM_BYTES - 1];
		assert_eq!(
			check_buffers(&scratch, &output),
			Err(Mp3Error::PcmBufferTooSmall {
				required: MAX_PCM_BYTES,
				actual: MAX_PCM_BYTES - 1,
			})
		);
	}

	#[test]
	fn stream_info_is_copyable_and_compares_formats() {
		let mono = StreamInfo {
			sample_rate_hz: 44_100,
			channels: super::Channels::Mono,
		};
		let stereo = StreamInfo {
			channels: super::Channels::Stereo,
			..mono
		};
		assert_ne!(mono, stereo);
		assert!(validate_format(mono, mono).is_ok());
		assert_eq!(
			validate_format(mono, stereo),
			Err(Mp3Error::FormatChanged {
				expected: mono,
				actual: stereo,
			})
		);
	}

	#[test]
	fn sample_count_is_per_channel_and_zero_frames_are_empty() {
		assert_eq!(sample_count(0, Channels::Stereo), 0);
		assert_eq!(sample_count(1152, Channels::Stereo), MAX_PCM_SAMPLES);
		assert_eq!(sample_count(1152, Channels::Mono), 1152);
	}

	#[test]
	fn pcm_samples_are_interleaved_little_endian_after_gain() {
		let samples = [0.5, -0.5, 1.2, -1.2];
		let mut output = [0; 8];
		let peak = write_pcm_samples(&samples, 0.5, &mut output).unwrap();
		let expected = [8191i16, -8191, 19660, -19660];
		for (index, sample) in expected.iter().enumerate() {
			assert_eq!(&output[index * 2..index * 2 + 2], &sample.to_le_bytes());
		}
		assert_eq!(peak, 19_660);
	}

	#[test]
	fn decode_stats_count_no_frame_outcomes() {
		let mut stats = DecodeStats::default();
		stats.record(nanomp3::DecodeError::NoFrame);
		assert_eq!(stats.no_frame, 1);
		assert_eq!(stats.corrupt, 0);
	}

	fn synthetic_layer2_silence(frame_count: usize) -> std::vec::Vec<u8> {
		const FRAME_BYTES: usize = 417;
		let mut stream = std::vec![0u8; frame_count * FRAME_BYTES];
		for frame in stream.chunks_exact_mut(FRAME_BYTES) {
			// MPEG-1 Layer II, 128 kbps, 44.1 kHz, mono, no CRC; zero allocations encode
			// silence.
			frame[..4].copy_from_slice(&[0xff, 0xfd, 0x80, 0xc0]);
		}
		stream
	}

	#[test]
	fn valid_mp3_probe_decode_and_finite_eof() {
		let encoded = synthetic_layer2_silence(4);
		let mut scratch = [0.0; MAX_PCM_SAMPLES];
		let info = probe_format(&encoded, &mut scratch).unwrap();
		assert_eq!(info.sample_rate_hz, 44_100);
		assert_eq!(info.channels, Channels::Mono);

		let mut decoder = Mp3Decoder::new(&encoded, PlaybackMode::Once, &mut scratch).unwrap();
		let mut pcm = [0u8; MAX_PCM_BYTES];
		let frame = decoder
			.decode_next_frame(&mut scratch, &mut pcm, 1.0)
			.unwrap();
		assert_eq!(frame.samples_per_channel, 1152);
		assert_eq!(frame.bytes_written, 1152 * 2);
		assert!(frame.consumed_bytes > 0);
		assert_eq!(frame.peak, 0);

		while decoder
			.decode_next_frame(&mut scratch, &mut pcm, 1.0)
			.is_ok()
		{}
		assert_eq!(
			decoder.decode_next_frame(&mut scratch, &mut pcm, 1.0),
			Err(Mp3Error::EndOfStream)
		);
	}

	#[test]
	fn loop_mode_restarts_and_rejects_a_pass_without_audio() {
		let encoded = synthetic_layer2_silence(4);
		let mut scratch = [0.0; MAX_PCM_SAMPLES];
		let mut decoder = Mp3Decoder::new(&encoded, PlaybackMode::Loop, &mut scratch).unwrap();
		let mut pcm = [0u8; MAX_PCM_BYTES];
		for _ in 0..8 {
			decoder
				.decode_next_frame(&mut scratch, &mut pcm, 0.25)
				.unwrap();
		}
		assert!(decoder.stats().loop_restarts > 0);

		let mut invalid = Mp3Decoder {
			source: &[0x55; 32],
			cursor: 0,
			decoder: nanomp3::Decoder::new(),
			info: StreamInfo {
				sample_rate_hz: 44_100,
				channels: Channels::Mono,
			},
			mode: PlaybackMode::Loop,
			stats: DecodeStats::default(),
		};
		assert_eq!(
			invalid.decode_next_frame(&mut scratch, &mut pcm, 1.0),
			Err(Mp3Error::InvalidData)
		);
	}
}
