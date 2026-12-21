//! Fast, zero-dependency Rust source scanner for `sdk-firmware`.
//!
//! Avoids pulling heavy AST parsers when scanning module declarations and
//! public error enums: parses the whole SDK in ~1 ms with minimal memory.

use crate::{
	config::{FileStamp, collect_files, read_tracked, rel_unix_path},
	error::CoreError,
	response::collapse_ws,
};
use std::path::Path;

/// Parsed summary of a `pub enum *Error` declaration.
#[derive(Debug, Clone)]
pub struct ErrorEnumInfo {
	/// Enum identifier (e.g. `AssetError`, `PoolError`).
	pub name: String,
	/// Source path relative to `sdk-firmware` root.
	pub rel_path: String,
	/// Top-level SDK module name (e.g. `media`, `psram`).
	pub top_module: String,
	/// First sentence / compact doc comment attached to the enum.
	pub doc: String,
	/// Public variants in declaration order.
	pub variants: Vec<ErrorVariant>,
}

/// One variant of an [`ErrorEnumInfo`].
#[derive(Debug, Clone)]
pub struct ErrorVariant {
	/// Variant name (e.g. `SourceTooShort`).
	pub name: String,
	/// Compact doc comment describing when this variant occurs.
	pub doc: String,
}

/// Extracts `pub mod <name>;` declarations from `src/lib.rs`.
pub fn scan_lib_modules(lib_rs: &str) -> Vec<String> {
	let mut modules = Vec::new();
	for line in lib_rs.lines() {
		let trimmed = line.trim();
		if let Some(rest) = trimmed.strip_prefix("pub mod ")
			&& let Some(name) = rest.strip_suffix(';')
		{
			let name = name.trim();
			if !name.is_empty() && !modules.iter().any(|m| m == name) {
				modules.push(name.to_string());
			}
		}
	}
	modules.sort();
	modules
}

/// Scans all `src/**/*.rs` files for `pub enum *Error` definitions and docs.
pub(crate) fn scan_error_enums(
	src_dir: &Path,
	root: &Path,
	stamps: &mut Vec<FileStamp>,
) -> Result<Vec<ErrorEnumInfo>, CoreError> {
	let mut files = Vec::new();
	collect_files(
		src_dir,
		&|p| {
			p.extension().and_then(|e| e.to_str()) == Some("rs")
				&& p.file_name().and_then(|n| n.to_str()) != Some("tests.rs")
		},
		&mut files,
	)?;

	let mut enums = Vec::new();
	for path in files {
		let text = read_tracked(&path, stamps)?;
		let rel = rel_unix_path(root, &path);
		let top_module = rel
			.strip_prefix("src/")
			.unwrap_or(&rel)
			.split('/')
			.next()
			.unwrap_or("")
			.trim_end_matches(".rs")
			.to_string();
		enums.extend(extract_error_enums(&text, &rel, &top_module));
	}

	enums.sort_by(|a, b| {
		a.name
			.cmp(&b.name)
			.then_with(|| a.rel_path.cmp(&b.rel_path))
	});
	Ok(enums)
}

/// Parses `pub enum *Error` items and their doc comments from a Rust source
/// string.
pub fn extract_error_enums(source: &str, rel_path: &str, top_module: &str) -> Vec<ErrorEnumInfo> {
	let lines: Vec<&str> = source.lines().collect();
	let mut out = Vec::new();
	let mut i = 0;

	while i < lines.len() {
		let trimmed = lines[i].trim();
		if let Some(rest) = trimmed.strip_prefix("pub enum ")
			&& let Some(name) = parse_ident(rest)
			&& name.ends_with("Error")
		{
			let doc = collect_preceding_docs(&lines, i);
			let (variants, next_i) = parse_enum_variants(&lines, i);
			out.push(ErrorEnumInfo {
				name: name.to_string(),
				rel_path: rel_path.to_string(),
				top_module: top_module.to_string(),
				doc,
				variants,
			});
			i = next_i;
			continue;
		}
		i += 1;
	}
	out
}

fn parse_ident(s: &str) -> Option<&str> {
	let end = s
		.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
		.unwrap_or(s.len());
	(end > 0).then_some(&s[..end])
}

fn collect_preceding_docs(lines: &[&str], idx: usize) -> String {
	let mut doc_lines = Vec::new();
	let mut cursor = idx;
	while cursor > 0 {
		cursor -= 1;
		let t = lines[cursor].trim();
		if let Some(comment) = t.strip_prefix("///") {
			doc_lines.push(comment.trim());
		} else if t.starts_with("#[") || t.is_empty() && !doc_lines.is_empty() {
			continue;
		} else {
			break;
		}
	}
	doc_lines.reverse();
	collapse_ws(&doc_lines.join(" "))
}

fn parse_enum_variants(lines: &[&str], start_idx: usize) -> (Vec<ErrorVariant>, usize) {
	let mut variants = Vec::new();
	let mut i = start_idx;
	let mut depth: i32 = 0;
	let mut entered = false;
	let mut pending_docs: Vec<&str> = Vec::new();

	while i < lines.len() {
		let line = lines[i].trim();

		if !entered {
			if let Some(pos) = line.find('{') {
				entered = true;
				depth = 1;
				let after = &line[pos + 1..];
				depth += brace_delta(after);
				if depth <= 0 {
					return (variants, i + 1);
				}
			}
			i += 1;
			continue;
		}

		// Collect variant docs and declarations only at enum top level (depth
		// == 1).
		if depth == 1 {
			if let Some(doc) = line.strip_prefix("///") {
				pending_docs.push(doc.trim());
				i += 1;
				continue;
			}
			if line.starts_with("#[") || line.starts_with("//") || line.is_empty() {
				i += 1;
				continue;
			}
			if line.starts_with('}') {
				return (variants, i + 1);
			}
			if let Some(name) = parse_ident(line) {
				let doc = collapse_ws(&pending_docs.join(" "));
				variants.push(ErrorVariant {
					name: name.to_string(),
					doc,
				});
				pending_docs.clear();
			}
		}

		depth += brace_delta(line);
		if depth <= 0 {
			return (variants, i + 1);
		}
		i += 1;
	}
	(variants, i)
}

fn brace_delta(line: &str) -> i32 {
	let mut delta = 0;
	for ch in line.chars() {
		if ch == '{' {
			delta += 1;
		} else if ch == '}' {
			delta -= 1;
		}
	}
	delta
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn scans_modules_and_error_variants() {
		let lib = "pub mod logging;\n#[cfg(feature = \"net-http\")]\npub mod net;\n";
		assert_eq!(scan_lib_modules(lib), vec!["logging", "net"]);

		let src = r#"
/// Failure while loading an asset.
#[derive(Debug)]
pub enum AssetError {
	/// Missing ID.
	NotFound(AssetId),
	/// Nested payload.
	Storage {
		/// Inner cause.
		code: u8,
	},
}
"#;
		let enums = extract_error_enums(src, "src/media/assets/format.rs", "media");
		assert_eq!(enums.len(), 1);
		assert_eq!(enums[0].name, "AssetError");
		assert_eq!(enums[0].variants.len(), 2);
		assert_eq!(enums[0].variants[0].name, "NotFound");
		assert_eq!(enums[0].variants[0].doc, "Missing ID.");
		assert_eq!(enums[0].variants[1].name, "Storage");
	}
}
