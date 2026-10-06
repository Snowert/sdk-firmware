pub mod common;
#[cfg(any(feature = "audio-i2s-mp3", feature = "audio-i2s-tone"))]
pub mod i2s;
#[cfg(feature = "audio-mp3")]
pub mod mp3;
#[cfg(feature = "audio-tone")]
pub mod tone;
#[cfg(any(feature = "audio-mp3", feature = "audio-tone"))]
pub mod volume;
