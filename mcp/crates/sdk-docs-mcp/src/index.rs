//! Lightweight in-memory inverted search index over SDK docs and error enums.
//!
//! Rebuilt only when [`SdkSnapshot::revision`] advances; queries run in
//! sub-millisecond time with zero external dependencies or disk state.

use sdk_mcp_core::{
	SdkSnapshot,
	response::{collapse_ws, truncate_inline},
};
use std::{
	collections::{BTreeMap, HashMap},
	sync::{Arc, RwLock},
};

/// Origin kind of an indexed entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
	/// A heading section from `README.md` or a `HOW_TO.md`.
	DocSection,
	/// A public `*Error` enum extracted from `src/**/*.rs`.
	ErrorEnum,
}

/// One searchable unit inside the index.
#[derive(Debug, Clone)]
pub struct IndexEntry {
	/// Kind of indexed record.
	pub kind: EntryKind,
	/// Module/doc key (`audio`, `psram/allocator`, `readme`, ...).
	pub doc_key: String,
	/// Top-level module name (`audio`, `psram`, ...).
	pub top_module: String,
	/// Section heading or enum name.
	pub title: String,
	/// Relative file path inside `sdk-firmware`.
	pub rel_path: String,
	/// Normalized searchable text used for snippet extraction.
	pub body: String,
	/// Lowercased token count for length normalization.
	pub len: usize,
}

/// Ranked search result with a compact, query-centered snippet.
#[derive(Debug, Clone)]
pub struct SearchHit {
	/// Matched entry kind.
	pub kind: EntryKind,
	/// Module/doc key.
	pub doc_key: String,
	/// Section heading or enum name.
	pub title: String,
	/// Relative file path.
	pub rel_path: String,
	/// Short excerpt centered on the best matching term.
	pub snippet: String,
}

/// Built inverted index pinned to a specific [`SdkSnapshot::revision`].
struct BuiltIndex {
	revision: u64,
	entries: Vec<IndexEntry>,
	postings: HashMap<String, Vec<(usize, u32)>>,
	avg_len: f32,
}

/// Cached inverted index that transparently tracks snapshot revisions.
pub struct SearchIndex {
	inner: RwLock<Option<Arc<BuiltIndex>>>,
}

impl Default for SearchIndex {
	fn default() -> Self {
		Self::new()
	}
}

impl SearchIndex {
	/// Creates an empty lazy index.
	pub fn new() -> Self {
		Self {
			inner: RwLock::new(None),
		}
	}

	/// Searches docs and error enums matching `query`, returning compact hits.
	pub fn search(
		&self,
		snap: &SdkSnapshot,
		query: &str,
		module_filter: Option<&str>,
		limit: usize,
	) -> Vec<SearchHit> {
		let index = self.ensure_built(snap);
		let query_terms = tokenize(query);
		if query_terms.is_empty() || index.entries.is_empty() {
			return Vec::new();
		}

		let n_docs = index.entries.len() as f32;
		let mut scores: HashMap<usize, f32> = HashMap::new();
		let filter_norm = module_filter.map(|m| m.trim().to_ascii_lowercase());

		for term in &query_terms {
			// Support exact hits and light prefix hits (e.g. "alloc" ->
			// "allocator").
			for (indexed_term, list) in index.matching_postings(term) {
				let exact_boost = if indexed_term == term.as_str() {
					1.0_f32
				} else {
					0.65_f32
				};
				let df = list.len() as f32;
				let idf = ((n_docs - df + 0.5) / (df + 0.5) + 1.0).ln();

				for &(entry_id, tf) in list {
					let entry = &index.entries[entry_id];
					if let Some(ref f) = filter_norm
						&& !entry.doc_key.to_ascii_lowercase().starts_with(f)
						&& entry.top_module.to_ascii_lowercase() != *f
					{
						continue;
					}
					let tf_f = tf as f32;
					let k1 = 1.2_f32;
					let b = 0.75_f32;
					let norm = 1.0 - b + b * (entry.len as f32 / index.avg_len.max(1.0));
					let score = idf * ((tf_f * (k1 + 1.0)) / (tf_f + k1 * norm)) * exact_boost;
					*scores.entry(entry_id).or_insert(0.0) += score;
				}
			}
		}

		// Boost title matches slightly so exact section/error lookups rank
		// first.
		let mut ranked: Vec<(usize, f32)> = scores
			.into_iter()
			.map(|(id, mut score)| {
				let title_lower = index.entries[id].title.to_ascii_lowercase();
				let key_lower = index.entries[id].doc_key.to_ascii_lowercase();
				for term in &query_terms {
					if title_lower.contains(term) {
						score += 1.5;
					}
					if key_lower.contains(term) {
						score += 0.6;
					}
				}
				(id, score)
			})
			.collect();

		ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
		ranked
			.into_iter()
			.take(limit)
			.map(|(id, _)| {
				let entry = &index.entries[id];
				SearchHit {
					kind: entry.kind,
					doc_key: entry.doc_key.as_str().to_owned(),
					title: entry.title.as_str().to_owned(),
					rel_path: entry.rel_path.as_str().to_owned(),
					snippet: extract_snippet(&entry.body, &query_terms, 180),
				}
			})
			.collect()
	}

	fn ensure_built(&self, snap: &SdkSnapshot) -> Arc<BuiltIndex> {
		if let Ok(guard) = self.inner.read()
			&& let Some(built) = guard.as_ref()
			&& built.revision == snap.revision
		{
			return Arc::clone(built);
		}
		let mut guard = self
			.inner
			.write()
			.unwrap_or_else(|poison| poison.into_inner());
		if let Some(built) = guard.as_ref()
			&& built.revision == snap.revision
		{
			return Arc::clone(built);
		}
		let built = Arc::new(build_index(snap));
		*guard = Some(Arc::clone(&built));
		built
	}
}

impl BuiltIndex {
	fn matching_postings<'a>(&'a self, term: &str) -> Vec<(&'a str, &'a Vec<(usize, u32)>)> {
		if term.len() < 3 {
			return self
				.postings
				.get_key_value(term)
				.map(|(k, v)| vec![(k.as_str(), v)])
				.unwrap_or_default();
		}
		self.postings
			.iter()
			.filter(|(k, _)| k.as_str() == term || k.starts_with(term))
			.map(|(k, v)| (k.as_str(), v))
			.collect()
	}
}

fn build_index(snap: &SdkSnapshot) -> BuiltIndex {
	let mut entries = Vec::new();
	for doc in &snap.docs {
		for sec in &doc.sections {
			let body = collapse_ws(&sec.body);
			let tokens = tokenize(&format!("{} {} {}", doc.key, sec.heading, body));
			entries.push(IndexEntry {
				kind: EntryKind::DocSection,
				doc_key: doc.key.as_str().to_owned(),
				top_module: doc.top_module.as_str().to_owned(),
				title: sec.heading.as_str().to_owned(),
				rel_path: doc.rel_path.as_str().to_owned(),
				body,
				len: tokens.len(),
			});
		}
	}

	for err in &snap.error_enums {
		let variants = err
			.variants
			.iter()
			.map(|v| {
				if v.doc.is_empty() {
					v.name.as_str().to_owned()
				} else {
					format!("{}: {}", v.name, v.doc)
				}
			})
			.collect::<Vec<_>>()
			.join(" | ");
		let body = if err.doc.is_empty() {
			variants
		} else {
			format!("{} {}", err.doc, variants)
		};
		let tokens = tokenize(&format!("{} {} {}", err.top_module, err.name, body));
		entries.push(IndexEntry {
			kind: EntryKind::ErrorEnum,
			doc_key: err.top_module.as_str().to_owned(),
			top_module: err.top_module.as_str().to_owned(),
			title: err.name.as_str().to_owned(),
			rel_path: err.rel_path.as_str().to_owned(),
			body,
			len: tokens.len(),
		});
	}

	let mut postings: HashMap<String, Vec<(usize, u32)>> = HashMap::new();
	let mut total_len = 0usize;

	for (id, entry) in entries.iter().enumerate() {
		total_len += entry.len;
		let mut tf_map: BTreeMap<String, u32> = BTreeMap::new();
		for token in tokenize(&format!("{} {} {}", entry.doc_key, entry.title, entry.body)) {
			*tf_map.entry(token).or_insert(0) += 1;
		}
		for (term, tf) in tf_map {
			postings.entry(term).or_default().push((id, tf));
		}
	}

	let avg_len = if entries.is_empty() {
		1.0
	} else {
		total_len as f32 / entries.len() as f32
	};

	BuiltIndex {
		revision: snap.revision,
		entries,
		postings,
		avg_len,
	}
}

fn tokenize(text: &str) -> Vec<String> {
	let mut out = Vec::new();
	for part in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
		if part.len() < 2 {
			continue;
		}
		let lower = part.to_ascii_lowercase();
		if is_stop_word(&lower) {
			continue;
		}
		if lower.contains('_') {
			for sub in lower.split('_') {
				if sub.len() >= 2 && !is_stop_word(sub) {
					out.push(sub.to_string());
				}
			}
		}
		out.push(lower);
	}
	out
}

fn is_stop_word(w: &str) -> bool {
	matches!(
		w,
		"the"
			| "and"
			| "for"
			| "with"
			| "that"
			| "this"
			| "from"
			| "into"
			| "its"
			| "are"
			| "can"
			| "not"
			| "use"
			| "when"
			| "any"
			| "all"
			| "via"
			| "you"
			| "your"
			| "has"
			| "have"
			| "will"
			| "was"
			| "les"
			| "des"
			| "une"
			| "est"
			| "pour"
			| "dans"
			| "sur"
			| "pas"
			| "que"
			| "qui"
	)
}

fn extract_snippet(body: &str, terms: &[String], max_chars: usize) -> String {
	if body.is_empty() {
		return String::new();
	}
	let total_chars = body.chars().count();
	if total_chars <= max_chars {
		return body.to_string();
	}
	let lower = body.to_ascii_lowercase();
	// Prefer a whole-word hit (so "sram" does not anchor inside "psram").
	let hit_byte = terms
		.iter()
		.filter_map(|t| find_word_boundary(&lower, t))
		.min()
		.or_else(|| terms.iter().filter_map(|t| lower.find(t.as_str())).min())
		.unwrap_or(0);

	// Center a small window around the first matched term on UTF-8 boundaries.
	let hit_char = body[..hit_byte].chars().count();
	let half = max_chars / 3;
	let start_char = hit_char.saturating_sub(half);
	let end_char = (start_char + max_chars).min(total_chars);
	let start_byte = body.char_indices().nth(start_char).map_or(0, |(i, _)| i);
	let end_byte = body
		.char_indices()
		.nth(end_char)
		.map_or(body.len(), |(i, _)| i);
	let slice = body[start_byte..end_byte].trim();
	let mut out = String::new();
	if start_char > 0 {
		out.push('…');
	}
	out.push_str(&truncate_inline(slice, max_chars));
	out
}

fn find_word_boundary(haystack: &str, needle: &str) -> Option<usize> {
	let mut offset = 0;
	while let Some(pos) = haystack[offset..].find(needle) {
		let start = offset + pos;
		let end = start + needle.len();
		let prev_ok = haystack[..start]
			.chars()
			.next_back()
			.is_none_or(|c| !c.is_alphanumeric());
		let next_ok = haystack[end..]
			.chars()
			.next()
			.is_none_or(|c| !c.is_alphanumeric());
		if prev_ok && next_ok {
			return Some(start);
		}
		offset = start + needle.len();
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;
	use sdk_mcp_core::{docs::parse_doc, manifest::parse_manifest};
	use std::path::PathBuf;

	#[test]
	fn ranks_relevant_section_first() {
		let manifest = parse_manifest(
			"[package]\nname = \"sdk-firmware\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
		)
		.unwrap();
		let doc = parse_doc(
			"psram/allocator".into(),
			"psram".into(),
			"src/psram/allocator/HOW_TO.md".into(),
			"# PSRAM\n\n## Overview\nMetadata never touches PSRAM; keep BlockMeta in SRAM.\n\n## Other\nNothing relevant here.\n",
		);
		let snap = SdkSnapshot {
			root: PathBuf::from("."),
			manifest,
			readme: String::new(),
			lib_modules: vec!["psram".into()],
			docs: vec![doc],
			error_enums: Vec::new(),
			revision: 1,
		};
		let idx = SearchIndex::new();
		let hits = idx.search(&snap, "BlockMeta SRAM", None, 3);
		assert_eq!(hits.len(), 1);
		assert_eq!(hits[0].title, "Overview");
		assert!(hits[0].snippet.contains("BlockMeta"));
	}
}
