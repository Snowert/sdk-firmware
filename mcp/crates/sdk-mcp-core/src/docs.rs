//! Markdown documentation loader and section splitter.
//!
//! Splits each `HOW_TO.md` and `README.md` into addressable sections so tools
//! can return only the requested slice instead of dumping entire files into
//! the AI context window.

use crate::{
	config::{FileStamp, collect_files, read_tracked, rel_unix_path},
	error::CoreError,
	response::collapse_ws,
};
use std::path::Path;

/// One parsed documentation file (`README.md` or `src/**/HOW_TO.md`).
#[derive(Debug, Clone)]
pub struct DocFile {
	/// Logical key: `"readme"` or module path like `"audio"`, `"display/text"`,
	/// `"psram/allocator"`.
	pub key: String,
	/// Top-level module name (e.g. `"psram"` for `"psram/allocator"`).
	pub top_module: String,
	/// Path relative to `sdk-firmware` root with forward slashes.
	pub rel_path: String,
	/// Document H1 title.
	pub title: String,
	/// Raw markdown content (CRLF normalized to LF).
	pub raw: String,
	/// Ordered sections split on `## ` / `### ` headings.
	pub sections: Vec<DocSection>,
}

/// A single addressable heading section inside a [`DocFile`].
#[derive(Debug, Clone)]
pub struct DocSection {
	/// Heading level (1, 2, or 3).
	pub level: u8,
	/// Heading text without leading `#` markers.
	pub heading: String,
	/// Section body lines (excluding the heading line).
	pub body: String,
}

impl DocFile {
	/// Finds the best matching section by exact or substring heading match.
	pub fn find_section(&self, query: &str) -> Option<&DocSection> {
		let q = query.trim().to_ascii_lowercase();
		if q.is_empty() {
			return None;
		}
		self.sections
			.iter()
			.find(|s| s.heading.to_ascii_lowercase() == q)
			.or_else(|| {
				self.sections
					.iter()
					.find(|s| s.heading.to_ascii_lowercase().contains(&q))
			})
	}

	/// Extracts concise constraint/rule lines from this document.
	///
	/// Filters markdown prose down to actionable warnings, invariants, and
	/// hardware/memory rules so an AI gets high signal per token.
	pub fn extract_constraints(&self) -> Vec<String> {
		const KEYWORDS: &[&str] = &[
			"must",
			"never",
			"do not",
			"don't",
			"only",
			"required",
			"cannot",
			"will not",
			"doesn't",
			"does not",
			"unsafe",
			"unauthenticated",
			"experimental",
			"no unbounded",
			"not supported",
			"not returned",
			"cannot return",
			"remains",
			"warning",
			"sram",
			"psram",
			"xtensa",
			"risc-v",
			".local",
			"no chip",
			"no hardware",
			"without hardware",
			"minimum",
			"at least",
			"fixed-capacity",
			"fixed-size",
			"single-core",
			"stack",
		];

		let mut out = Vec::new();
		let mut in_code = false;
		let mut para = String::new();

		let flush_para = |para: &mut String, out: &mut Vec<String>| {
			let cleaned = collapse_ws(para.trim_start_matches(['-', '*', ' ']));
			para.clear();
			if cleaned.len() < 18 {
				return;
			}
			for sentence in split_sentences(&cleaned) {
				let lower = sentence.to_ascii_lowercase();
				if KEYWORDS.iter().any(|kw| lower.contains(kw))
					&& !out.iter().any(|existing| existing == sentence)
				{
					out.push(sentence.to_string());
				}
			}
		};

		for line in self.raw.lines() {
			let trimmed = line.trim();
			if trimmed.starts_with("```") {
				flush_para(&mut para, &mut out);
				in_code = !in_code;
				continue;
			}
			if in_code {
				continue;
			}
			if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('|') {
				flush_para(&mut para, &mut out);
				continue;
			}
			if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
				flush_para(&mut para, &mut out);
				para.push_str(trimmed);
				continue;
			}
			if !para.is_empty() {
				para.push(' ');
			}
			para.push_str(trimmed);
		}
		flush_para(&mut para, &mut out);
		out
	}
}

/// Collects `README.md` and every `src/**/HOW_TO.md` under `root`.
pub(crate) fn collect_docs(
	root: &Path,
	readme_raw: &str,
	stamps: &mut Vec<FileStamp>,
) -> Result<Vec<DocFile>, CoreError> {
	let mut docs = Vec::new();
	if !readme_raw.is_empty() {
		docs.push(parse_doc(
			"readme".to_string(),
			"readme".to_string(),
			"README.md".to_string(),
			readme_raw,
		));
	}

	let mut paths = Vec::new();
	collect_files(
		&root.join("src"),
		&|p| {
			p.file_name()
				.and_then(|n| n.to_str())
				.is_some_and(|n| n.eq_ignore_ascii_case("HOW_TO.md"))
		},
		&mut paths,
	)?;

	for path in paths {
		let raw = read_tracked(&path, stamps)?;
		let rel = rel_unix_path(root, &path);
		let key = rel
			.strip_prefix("src/")
			.unwrap_or(&rel)
			.strip_suffix("/HOW_TO.md")
			.unwrap_or(&rel)
			.to_string();
		let top_module = key.split('/').next().unwrap_or(&key).to_string();
		docs.push(parse_doc(key, top_module, rel, &raw));
	}

	docs.sort_by(|a, b| a.key.cmp(&b.key));
	Ok(docs)
}

/// Parses raw markdown text into a [`DocFile`] with H1/H2/H3 sections.
pub fn parse_doc(key: String, top_module: String, rel_path: String, raw_input: &str) -> DocFile {
	let raw = raw_input.replace("\r\n", "\n");
	let mut title = key.as_str().to_owned();
	let mut sections = Vec::new();
	let mut current_level: u8 = 0;
	let mut current_heading = String::new();
	let mut current_body = String::new();
	let mut in_code = false;

	for line in raw.lines() {
		let trimmed = line.trim_end();
		if trimmed.trim_start().starts_with("```") {
			in_code = !in_code;
			if current_level > 0 {
				current_body.push_str(trimmed);
				current_body.push('\n');
			}
			continue;
		}
		if !in_code && let Some((level, heading)) = parse_heading(trimmed) {
			if level == 1 {
				if title == key {
					title = heading.to_string();
				}
				// Save any preamble or previous section before changing.
				if current_level > 0 && !current_body.trim().is_empty() {
					sections.push(DocSection {
						level: current_level,
						heading: std::mem::take(&mut current_heading),
						body: current_body.trim().to_string(),
					});
					current_body.clear();
				}
				current_level = 1;
				current_heading = heading.to_string();
				continue;
			}
			if level <= 3 {
				if current_level > 0 && (current_level > 1 || !current_body.trim().is_empty()) {
					sections.push(DocSection {
						level: current_level,
						heading: std::mem::take(&mut current_heading),
						body: current_body.trim().to_string(),
					});
					current_body.clear();
				}
				current_level = level;
				current_heading = heading.to_string();
				continue;
			}
		}
		if current_level > 0 {
			current_body.push_str(trimmed);
			current_body.push('\n');
		}
	}
	if current_level > 0 && !current_body.trim().is_empty() {
		sections.push(DocSection {
			level: current_level,
			heading: current_heading,
			body: current_body.trim().to_string(),
		});
	}

	DocFile {
		key,
		top_module,
		rel_path,
		title,
		raw,
		sections,
	}
}

fn parse_heading(line: &str) -> Option<(u8, &str)> {
	let rest = line.strip_prefix('#')?;
	if let Some(h1) = rest.strip_prefix(' ') {
		return Some((1, h1.trim()));
	}
	let rest = rest.strip_prefix('#')?;
	if let Some(h2) = rest.strip_prefix(' ') {
		return Some((2, h2.trim()));
	}
	let rest = rest.strip_prefix('#')?;
	if let Some(h3) = rest.strip_prefix(' ') {
		return Some((3, h3.trim()));
	}
	None
}

fn split_sentences(text: &str) -> Vec<&str> {
	let mut out = Vec::new();
	let mut start = 0;
	let bytes = text.as_bytes();
	let mut i = 0;
	while i < bytes.len() {
		if (bytes[i] == b'.' || bytes[i] == b';')
			&& i + 1 < bytes.len()
			&& bytes[i + 1] == b' '
			&& !(i > 0 && bytes[i - 1].is_ascii_digit())
		{
			let slice = text[start..=i].trim();
			if !slice.is_empty() {
				out.push(slice);
			}
			start = i + 2;
		}
		i += 1;
	}
	let tail = text[start..].trim();
	if !tail.is_empty() {
		out.push(tail);
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn splits_sections_and_ignores_code_headings() {
		let md = "# Demo\n\n## When\nUse it.\n```bash\n# not a heading\n```\n## Notes\nNever allocate in hot paths. Keep metadata in SRAM.\n";
		let doc = parse_doc(
			"demo".into(),
			"demo".into(),
			"src/demo/HOW_TO.md".into(),
			md,
		);
		assert_eq!(doc.title, "Demo");
		assert_eq!(doc.sections.len(), 2);
		assert!(doc.find_section("notes").is_some());
		let c = doc.extract_constraints();
		assert_eq!(c.len(), 2);
	}
}
