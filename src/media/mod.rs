//! Playback/rendering helpers with no hardware dependency of their own; only the display or
//! output device they are pointed at is hardware-specific.

#[cfg(feature = "media-gif")]
pub mod gif;
