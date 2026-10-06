//! Types shared by hardware-independent audio sources and I2S playback.

/// Playback behavior when a PCM source reaches end of stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackMode {
	/// Return after the source has been fully transmitted.
	Once,
	/// Continue from the beginning according to the source's restart policy.
	Loop,
}

/// Cumulative MP3 decode outcomes shared with playback reports.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DecodeStats {
	/// Inputs that contained no complete frame.
	pub no_frame: u32,
	/// Frames skipped because their bit reservoir was unavailable.
	pub reservoir_unavailable: u32,
	/// Corrupt frames skipped by the decoder.
	pub corrupt: u32,
	/// Frames whose MPEG layer is not enabled in the decoder.
	pub unsupported_layer: u32,
	/// Successfully parsed frames that produced no samples.
	pub empty_frame: u32,
	/// Other decoder outcomes.
	pub other: u32,
	/// Number of loop restarts.
	pub loop_restarts: u32,
}
