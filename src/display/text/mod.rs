//! Generic, driver-independent text rendering helpers (currently: scrolling).
//! Grouped under `display` because it is about what gets shown, not `media`
//! (which is about decoding), and kept separate from any specific driver (e.g.
//! `ssd1306_mono`) because it has no hardware dependency of its own — only the
//! display it feeds text into does.

#[cfg(feature = "display-text-scroll")]
/// Driver-independent scrolling/paging over fixed-width character-grid text.
pub mod scroll;
