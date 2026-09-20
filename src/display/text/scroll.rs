//! Fixed-width character-grid text scrolling: banner marquees and truncated-text overflow
//! scrolling, with pauses between items or between passes over the same item.
//!
//! Hardware-agnostic: this only reasons about character counts and abstract "ticks" driven by the
//! caller (e.g. an `embassy_time::Ticker`), so it works with any character-grid display —
//! [`crate::display::ssd1306_mono`] or otherwise. Content is treated as ASCII bytes, matching the
//! rest of the `display` module's text helpers.

/// Drives one or more pieces of text across a fixed-width character window.
///
/// Each item is held still (for readability) for a configurable number of ticks, then, if it does
/// not fit the window, scrolled one character at a time until fully revealed; the scroller then
/// moves to the next item (looping back to the first after the last), which starts its own pause.
/// This covers both a rotating sequence of phrases (pause between each) and a single overflowing
/// line (pause at the start of each pass, then scroll, then loop).
///
/// Advance it once per tick with [`Scroller::advance`], and read what should currently be shown
/// with [`Scroller::current`].
pub struct Scroller<'a> {
    items: &'a [&'a str],
    width: usize,
    pause_ticks: u32,
    item_index: usize,
    offset: usize,
    ticks_remaining: u32,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Paused,
    Scrolling,
}

impl<'a> Scroller<'a> {
    /// Creates a scroller over `items`, each held for `pause_ticks` ticks before scrolling (if it
    /// does not fit `width` characters).
    ///
    /// For a single overflowing line, pass a one-element slice. For a rotating banner, pass the
    /// sequence of phrases in display order.
    ///
    /// # Panics
    /// Panics if `items` is empty, `width` is zero, or any item is not ASCII (this module slices
    /// by byte offset, like the rest of the `display` module's text helpers).
    pub fn new(items: &'a [&'a str], width: usize, pause_ticks: u32) -> Self {
        assert!(!items.is_empty(), "Scroller needs at least one item");
        assert!(width > 0, "Scroller width must be non-zero");
        debug_assert!(
            items.iter().all(|item| item.is_ascii()),
            "Scroller items must be ASCII"
        );
        Self {
            items,
            width,
            pause_ticks,
            item_index: 0,
            offset: 0,
            ticks_remaining: pause_ticks,
            state: State::Paused,
        }
    }

    /// The text currently visible, clipped/scrolled to fit `width` characters.
    pub fn current(&self) -> &'a str {
        let item = self.items[self.item_index];
        if item.len() <= self.width {
            item
        } else {
            &item[self.offset..self.offset + self.width]
        }
    }

    /// Advances the scroller by one tick. Call this at a fixed cadence, then read
    /// [`Scroller::current`] to update the display.
    pub fn advance(&mut self) {
        let item = self.items[self.item_index];
        match self.state {
            State::Paused => {
                if self.ticks_remaining > 0 {
                    self.ticks_remaining -= 1;
                } else if item.len() <= self.width {
                    self.next_item();
                } else {
                    self.state = State::Scrolling;
                }
            }
            State::Scrolling => {
                let max_offset = item.len() - self.width;
                if self.offset >= max_offset {
                    self.next_item();
                } else {
                    self.offset += 1;
                }
            }
        }
    }

    fn next_item(&mut self) {
        self.item_index = (self.item_index + 1) % self.items.len();
        self.offset = 0;
        self.ticks_remaining = self.pause_ticks;
        self.state = State::Paused;
    }
}

#[cfg(test)]
#[path = "scroll_tests.rs"]
mod tests;
