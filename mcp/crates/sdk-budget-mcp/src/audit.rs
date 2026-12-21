//! Static memory audit for a firmware project's `src/` directory.

use sdk_mcp_core::{collect_files, rel_unix_path};
use std::{
	fs,
	path::{Path, PathBuf},
};

/// Single memory-related finding in project source files.
#[derive(Debug, PartialEq, Eq)]
pub struct MemoryFinding {
	/// Relative file path.
	pub file: String,
	/// 1-based line number.
	pub line: usize,
	/// Finding kind (`heap`, `psram`, `static`, `stack`).
	pub kind: &'static str,
	/// Short snippet or summary.
	pub detail: String,
}

/// Scans `<project_root>/src` for heap/PSRAM allocators and large static
/// buffers.
pub fn audit_project_memory(project_root: &Path) -> Result<Vec<MemoryFinding>, String> {
	let src_dir = project_root.join("src");
	if !src_dir.is_dir() {
		return Err(format!(
			"no src/ directory under {}",
			project_root.display()
		));
	}

	let mut files: Vec<PathBuf> = Vec::new();
	collect_files(
		&src_dir,
		&|p| p.extension().is_some_and(|e| e == "rs"),
		&mut files,
	)
	.map_err(|e| e.to_string())?;
	let mut findings = Vec::new();

	for path in files {
		let text = fs::read_to_string(&path)
			.map_err(|e| format!("failed to read {}: {e}", path.display()))?;
		let rel = rel_unix_path(project_root, &path);

		for (idx, line) in text.lines().enumerate() {
			let trimmed = line.trim();
			if trimmed.starts_with("//") {
				continue;
			}
			let line_no = idx + 1;

			if trimmed.contains("heap_allocator!") {
				findings.push(MemoryFinding {
					file: rel.as_str().to_owned(),
					line: line_no,
					kind: "heap",
					detail: trimmed.to_owned(),
				});
			} else if trimmed.contains("psram_allocator!") || trimmed.contains("PsramArena::new") {
				findings.push(MemoryFinding {
					file: rel.as_str().to_owned(),
					line: line_no,
					kind: "psram",
					detail: trimmed.to_owned(),
				});
			} else if (trimmed.starts_with("static ") || trimmed.starts_with("pub static "))
				&& trimmed.contains("[")
				&& trimmed.contains(';')
			{
				findings.push(MemoryFinding {
					file: rel.as_str().to_owned(),
					line: line_no,
					kind: "static",
					detail: trimmed.to_owned(),
				});
			}
		}
	}

	Ok(findings)
}
