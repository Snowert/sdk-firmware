//! Allocation-free sine-tone and silence sequence synthesis.

const TAU: f32 = 6.283_185_5;
const FADE_MS: u32 = 5;

/// One tone or silence event in a [`ToneSequence`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToneEvent {
	/// A sine note with frequency in hertz, duration in milliseconds, and
	/// linear gain `0.0..=1.0`.
	Note {
		/// Frequency in hertz.
		frequency_hz: u16,
		/// Duration in milliseconds.
		duration_ms: u32,
		/// Linear amplitude multiplier.
		gain: f32,
	},
	/// Silence for the requested duration.
	Silence {
		/// Duration in milliseconds.
		duration_ms: u32,
	},
}

impl ToneEvent {
	/// Creates a sine note.
	pub const fn note(frequency_hz: u16, duration_ms: u32, gain: f32) -> Self {
		Self::Note {
			frequency_hz,
			duration_ms,
			gain,
		}
	}

	/// Creates a silence event.
	pub const fn silence(duration_ms: u32) -> Self {
		Self::Silence { duration_ms }
	}
}

/// Errors when constructing a tone sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneError {
	/// I2S sample rate must be nonzero.
	InvalidSampleRate,
	/// Note frequency must be nonzero and below the Nyquist limit.
	InvalidFrequency,
	/// Note gain must be finite and nonnegative.
	InvalidGain,
}

/// A borrowed, allocation-free sequence of sine notes and silences.
///
/// Output is stereo interleaved signed 16-bit PCM. The caller configures I2S
/// for the same sample rate and stereo channel format. A short linear fade is
/// applied at each note edge to suppress discontinuity clicks; phase is
/// continuous inside each note.
pub struct ToneSequence<'a> {
	events: &'a [ToneEvent],
	sample_rate_hz: u32,
	event_index: usize,
	event_sample: u64,
	phase: f32,
}

impl<'a> ToneSequence<'a> {
	/// Creates a sequence for `sample_rate_hz`, validating every note against
	/// Nyquist.
	pub fn new(events: &'a [ToneEvent], sample_rate_hz: u32) -> Result<Self, ToneError> {
		if sample_rate_hz == 0 {
			return Err(ToneError::InvalidSampleRate);
		}
		for event in events {
			if let ToneEvent::Note {
				frequency_hz, gain, ..
			} = *event
			{
				if frequency_hz == 0 || u32::from(frequency_hz) * 2 >= sample_rate_hz {
					return Err(ToneError::InvalidFrequency);
				}
				if !gain.is_finite() || gain < 0.0 {
					return Err(ToneError::InvalidGain);
				}
			}
		}
		Ok(Self {
			events,
			sample_rate_hz,
			event_index: 0,
			event_sample: 0,
			phase: 0.0,
		})
	}

	/// Returns the sample rate selected for this sequence.
	pub const fn sample_rate_hz(&self) -> u32 {
		self.sample_rate_hz
	}

	/// Fills `output` with complete stereo PCM frames using the current volume
	/// gain.
	///
	/// Returns bytes written, or zero when the sequence has finished. A
	/// trailing partial 4-byte stereo sample frame is left untouched.
	pub fn fill_pcm(&mut self, output: &mut [u8], volume_gain: f32) -> usize {
		let usable_len = output.len() & !3;
		let output_gain = if volume_gain.is_finite() {
			volume_gain.clamp(0.0, 1.0)
		} else {
			0.0
		};
		let mut written = 0usize;

		while written < usable_len && self.event_index < self.events.len() {
			let (duration_ms, note) = match self.events[self.event_index] {
				ToneEvent::Note {
					frequency_hz,
					duration_ms,
					gain,
				} => (duration_ms, Some((frequency_hz, gain))),
				ToneEvent::Silence { duration_ms } => (duration_ms, None),
			};
			let duration_samples = u64::from(self.sample_rate_hz) * u64::from(duration_ms) / 1_000;
			if duration_samples == 0 || self.event_sample >= duration_samples {
				self.advance_event();
				continue;
			}

			let sample = if let Some((frequency_hz, tone_gain)) = note {
				let fade_samples = (u64::from(self.sample_rate_hz) * u64::from(FADE_MS) / 1_000)
					.min(duration_samples / 2);
				let fade_in = if fade_samples == 0 {
					1.0
				} else {
					(self.event_sample as f32 / fade_samples as f32).min(1.0)
				};
				let remaining = duration_samples - self.event_sample - 1;
				let fade_out = if fade_samples == 0 {
					1.0
				} else {
					(remaining as f32 / fade_samples as f32).min(1.0)
				};
				let envelope = fade_in.min(fade_out);
				let sample = libm::sinf(self.phase) * tone_gain * output_gain * envelope;
				self.phase += TAU * f32::from(frequency_hz) / self.sample_rate_hz as f32;
				if self.phase >= TAU {
					self.phase -= TAU;
				}
				sample
			} else {
				0.0
			};
			let pcm = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
			let bytes = pcm.to_le_bytes();
			output[written..written + 2].copy_from_slice(&bytes);
			output[written + 2..written + 4].copy_from_slice(&bytes);
			written += 4;
			self.event_sample += 1;
		}
		written
	}

	fn advance_event(&mut self) {
		self.event_index += 1;
		self.event_sample = 0;
		self.phase = 0.0;
	}
}

#[cfg(test)]
mod tests {
	use super::{ToneError, ToneEvent, ToneSequence};

	#[test]
	fn rejects_zero_rate_invalid_frequency_and_gain() {
		assert_eq!(
			ToneSequence::new(&[], 0).err(),
			Some(ToneError::InvalidSampleRate)
		);
		assert_eq!(
			ToneSequence::new(&[ToneEvent::note(0, 100, 0.5)], 44_100).err(),
			Some(ToneError::InvalidFrequency)
		);
		assert_eq!(
			ToneSequence::new(&[ToneEvent::note(1_000, 100, f32::NAN)], 44_100).err(),
			Some(ToneError::InvalidGain)
		);
	}

	#[test]
	fn fills_stereo_pcm_and_ends_after_notes_and_silence() {
		let events = [ToneEvent::note(880, 100, 0.5), ToneEvent::silence(10)];
		let mut sequence = ToneSequence::new(&events, 8_000).unwrap();
		let mut buffer = [0u8; 4 * 256];
		let written = sequence.fill_pcm(&mut buffer, 1.0);
		assert_eq!(written, buffer.len());
		for frame in buffer.chunks_exact(4) {
			assert_eq!(&frame[..2], &frame[2..]);
		}

		let mut remainder = [0u8; 4 * 700];
		let written = sequence.fill_pcm(&mut remainder, 1.0);
		assert!(written > 0);
		assert_eq!(sequence.fill_pcm(&mut remainder, 1.0), 0);
	}

	#[test]
	fn zero_gain_generates_silence_and_ignores_partial_stereo_frame() {
		let events = [ToneEvent::note(440, 100, 1.0)];
		let mut sequence = ToneSequence::new(&events, 8_000).unwrap();
		let mut buffer = [0xff; 13];
		assert_eq!(sequence.fill_pcm(&mut buffer, 0.0), 12);
		assert!(buffer[..12].iter().all(|byte| *byte == 0));
		assert_eq!(buffer[12], 0xff);
	}

	#[test]
	fn generated_note_has_requested_frequency_and_fades_at_both_edges() {
		let events = [ToneEvent::note(1_000, 1_000, 0.8)];
		let mut sequence = ToneSequence::new(&events, 8_000).unwrap();
		let mut pcm = [0u8; 8_000 * 4];
		assert_eq!(sequence.fill_pcm(&mut pcm, 1.0), pcm.len());

		let samples: std::vec::Vec<i16> = pcm
			.chunks_exact(4)
			.map(|frame| i16::from_le_bytes([frame[0], frame[1]]))
			.collect();
		assert_eq!(samples.first(), Some(&0));
		assert_eq!(samples.last(), Some(&0));

		let rising_crossings = samples
			.windows(2)
			.filter(|pair| pair[0] <= 0 && pair[1] > 0)
			.count();
		assert!((990..=1_010).contains(&rising_crossings));
	}
}
