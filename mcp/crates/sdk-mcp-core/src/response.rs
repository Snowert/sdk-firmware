//! Token-efficiency helpers: bounded output budgets, UTF-8 safe truncation,
//! and compact text formatting.

use std::fmt::Write as _;

/// Default maximum character budget returned by documentation tools (~400
/// tokens).
pub const DEFAULT_MAX_CHARS: usize = 1_600;

/// Hard upper bound enforced on caller-supplied `max_chars` (~3,000 tokens).
pub const HARD_MAX_CHARS: usize = 12_000;

/// Minimum sensible character budget so responses always stay useful.
pub const MIN_MAX_CHARS: usize = 120;

/// Clamps an optional caller budget into `[MIN_MAX_CHARS, HARD_MAX_CHARS]`.
pub fn clamp_max_chars(requested: Option<usize>) -> usize {
	requested
		.unwrap_or(DEFAULT_MAX_CHARS)
		.clamp(MIN_MAX_CHARS, HARD_MAX_CHARS)
}

/// Appends text into a fixed character budget and emits a single compact
/// truncation marker when the budget is exhausted.
pub struct ResponseBudget {
	buf: String,
	max_chars: usize,
	used_chars: usize,
	omitted_chars: usize,
	truncated: bool,
}

impl ResponseBudget {
	/// Creates a new response buffer capped at `max_chars` Unicode scalar
	/// values.
	pub fn new(max_chars: usize) -> Self {
		let max_chars = max_chars.clamp(MIN_MAX_CHARS, HARD_MAX_CHARS);
		Self {
			buf: String::with_capacity(max_chars.min(4_096)),
			max_chars,
			used_chars: 0,
			omitted_chars: 0,
			truncated: false,
		}
	}

	/// Remaining character allowance before truncation triggers.
	pub fn remaining(&self) -> usize {
		self.max_chars.saturating_sub(self.used_chars)
	}

	/// Returns `true` if any content was truncated or skipped.
	pub fn is_truncated(&self) -> bool {
		self.truncated
	}

	/// Pushes `text` up to the remaining budget; records omitted character
	/// count. Returns `false` once the budget is full.
	pub fn push_str(&mut self, text: &str) -> bool {
		let len = text.chars().count();
		if len == 0 {
			return !self.truncated;
		}
		if self.truncated {
			self.omitted_chars += len;
			return false;
		}
		if len <= self.remaining() {
			self.buf.push_str(text);
			self.used_chars += len;
			return true;
		}

		// Reserve room for the trailing marker only if we can fit a clean
		// prefix.
		let take = self.remaining();
		if take > 0 {
			let end_byte = char_boundary_at(text, take);
			let prefix = &text[..end_byte];
			let cut = prefix
				.rfind('\n')
				.filter(|pos| *pos * 4 >= end_byte * 3)
				.unwrap_or(end_byte);
			self.buf.push_str(&text[..cut]);
			let actually_taken = text[..cut].chars().count();
			self.used_chars += actually_taken;
			self.omitted_chars += len - actually_taken;
		} else {
			self.omitted_chars += len;
		}
		self.truncated = true;
		false
	}

	/// Pushes a line followed by `\n` if it fits; otherwise marks truncation.
	pub fn push_line(&mut self, line: &str) -> bool {
		if self.truncated {
			self.omitted_chars += line.chars().count() + 1;
			return false;
		}
		let needed = line.chars().count() + 1;
		if needed <= self.remaining() {
			self.buf.push_str(line);
			self.buf.push('\n');
			self.used_chars += needed;
			true
		} else {
			self.omitted_chars += needed;
			self.truncated = true;
			false
		}
	}

	/// Finalizes the output, appending a concise hint if content was omitted.
	pub fn finish(mut self, hint: Option<&str>) -> String {
		// Trim trailing blank lines to save tokens.
		while self.buf.ends_with('\n') {
			self.buf.pop();
		}
		if self.truncated {
			let _ = match hint {
				Some(h) if !h.is_empty() => {
					write!(self.buf, "\n…(+{} chars; {})", self.omitted_chars, h)
				}
				_ => write!(self.buf, "\n…(+{} chars)", self.omitted_chars),
			};
		}
		self.buf
	}
}

/// Truncates a single string safely on a UTF-8 char boundary with `…`.
pub fn truncate_inline(text: &str, max_chars: usize) -> String {
	let total = text.chars().count();
	if total <= max_chars {
		return text.to_string();
	}
	if max_chars <= 1 {
		return "…".to_string();
	}
	let end = char_boundary_at(text, max_chars - 1);
	let mut out = String::with_capacity(end + 3);
	out.push_str(text[..end].trim_end());
	out.push('…');
	out
}

/// Collapses runs of ASCII whitespace into single spaces for dense summaries.
pub fn collapse_ws(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut prev_ws = true;
	for ch in text.chars() {
		if ch.is_whitespace() {
			if !prev_ws {
				out.push(' ');
				prev_ws = true;
			}
		} else {
			out.push(ch);
			prev_ws = false;
		}
	}
	if out.ends_with(' ') {
		out.pop();
	}
	out
}

fn char_boundary_at(s: &str, max_chars: usize) -> usize {
	s.char_indices()
		.nth(max_chars)
		.map_or(s.len(), |(idx, _)| idx)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn budget_truncates_utf8_cleanly() {
		let mut b = ResponseBudget::new(120);
		assert!(b.push_line("alpha"));
		assert!(!b.push_str(&"é".repeat(200)));
		let out = b.finish(Some("narrow query"));
		assert!(out.starts_with("alpha\n"));
		assert!(out.contains("…(+"));
		assert!(out.contains("narrow query"));
	}

	#[test]
	fn inline_truncation_keeps_boundary() {
		assert_eq!(truncate_inline("hello world", 5), "hell…");
		assert_eq!(truncate_inline("hi", 10), "hi");
	}

	#[test]
	fn collapse_whitespace_trims_and_compacts() {
		assert_eq!(collapse_ws("  foo \r\n\t bar   baz  "), "foo bar baz");
	}
}
