//! PSRAM-related functionality, isolated from other memory concerns since it is
//! board/revision specific rather than a general-purpose feature.

#[cfg(feature = "psram-probe")]
pub mod probe;

#[cfg(feature = "psram-allocator")]
pub mod allocator;
