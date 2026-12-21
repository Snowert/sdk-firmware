//! SDK root resolution and mtime-validated in-memory caching.
//!
//! `SdkStore` keeps a single parsed `SdkSnapshot` in memory and only reloads
//! when a tracked file's `(len, modified)` fingerprint changes, giving sub-ms
//! tool responses while staying immediately fresh during active development.

use crate::{
	docs::{DocFile, collect_docs},
	error::CoreError,
	manifest::{SdkManifest, parse_manifest},
	rust_scan::{ErrorEnumInfo, scan_error_enums, scan_lib_modules},
};
use std::{
	fs,
	path::{Path, PathBuf},
	sync::{Arc, RwLock},
	time::SystemTime,
};

/// Environment variable overriding automatic `sdk-firmware` root detection.
pub const SDK_ROOT_ENV: &str = "SDK_FIRMWARE_ROOT";

/// File metadata fingerprint used to detect edits without hashing full content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileStamp {
	path: PathBuf,
	len: u64,
	modified: Option<SystemTime>,
}

/// Fully parsed, read-only snapshot of the `sdk-firmware` repository.
#[derive(Debug, Clone)]
pub struct SdkSnapshot {
	/// Canonicalized path to the `sdk-firmware` crate root.
	pub root: PathBuf,
	/// Parsed `Cargo.toml` metadata (chips, features, dependencies, pins).
	pub manifest: SdkManifest,
	/// Top-level `README.md` raw content.
	pub readme: String,
	/// Module names declared in `src/lib.rs` (including feature-gated ones).
	pub lib_modules: Vec<String>,
	/// All documentation files (`README.md` + every `src/**/HOW_TO.md`).
	pub docs: Vec<DocFile>,
	/// Every error enum discovered under `src/**/*.rs` with its doc comments.
	pub error_enums: Vec<ErrorEnumInfo>,
	/// Monotonic reload counter (useful for downstream caches like search
	/// indexes).
	pub revision: u64,
}

/// Thread-safe lazy cache over [`SdkSnapshot`].
pub struct SdkStore {
	root: PathBuf,
	state: RwLock<Option<(Vec<FileStamp>, Arc<SdkSnapshot>)>>,
}

impl SdkStore {
	/// Creates a store targeting `root` without performing I/O yet.
	pub fn new(root: PathBuf) -> Self {
		Self {
			root,
			state: RwLock::new(None),
		}
	}

	/// Returns the configured `sdk-firmware` root directory.
	pub fn root(&self) -> &Path {
		&self.root
	}

	/// Returns a fresh snapshot, reloading only if any tracked file changed.
	pub fn snapshot(&self) -> Result<Arc<SdkSnapshot>, CoreError> {
		// Fast path: check cached stamps under a read lock.
		if let Ok(guard) = self.state.read()
			&& let Some((stamps, snap)) = guard.as_ref()
			&& stamps_match(stamps)
		{
			return Ok(Arc::clone(snap));
		}

		let mut guard = self
			.state
			.write()
			.unwrap_or_else(|poison| poison.into_inner());
		// Re-check after acquiring write lock to avoid redundant reloads.
		if let Some((stamps, snap)) = guard.as_ref()
			&& stamps_match(stamps)
		{
			return Ok(Arc::clone(snap));
		}
		let next_rev = guard.as_ref().map_or(1, |(_, s)| s.revision + 1);
		let (stamps, snap) = load_snapshot(&self.root, next_rev)?;
		let snap = Arc::new(snap);
		*guard = Some((stamps, Arc::clone(&snap)));
		Ok(snap)
	}
}

/// Resolves the `sdk-firmware` root directory using:
/// 1. explicit `cli_override` (e.g. `--sdk-root <path>`)
/// 2. `SDK_FIRMWARE_ROOT` environment variable
/// 3. walking up from the current working directory
/// 4. walking up from the running executable path
pub fn resolve_sdk_root(cli_override: Option<&Path>) -> Result<PathBuf, CoreError> {
	if let Some(p) = cli_override {
		return validate_root(p).ok_or(CoreError::SdkRootNotFound);
	}
	if let Ok(env) = std::env::var(SDK_ROOT_ENV)
		&& !env.trim().is_empty()
	{
		return validate_root(Path::new(&env)).ok_or(CoreError::SdkRootNotFound);
	}
	if let Ok(cwd) = std::env::current_dir()
		&& let Some(found) = walk_up_for_sdk(&cwd)
	{
		return Ok(found);
	}
	if let Ok(exe) = std::env::current_exe()
		&& let Some(parent) = exe.parent()
		&& let Some(found) = walk_up_for_sdk(parent)
	{
		return Ok(found);
	}
	Err(CoreError::SdkRootNotFound)
}

/// Resolves `sdk-firmware` from a consuming project's `Cargo.toml`
/// (`[dependencies.sdk-firmware].path` or
/// `[workspace.dependencies.sdk-firmware].path`).
pub fn resolve_sdk_root_from_project(project_root: &Path) -> Option<PathBuf> {
	if let Some(found) = walk_up_for_sdk(project_root) {
		return Some(found);
	}
	let cargo_text = fs::read_to_string(project_root.join("Cargo.toml")).ok()?;
	let doc: toml::Value = toml::from_str(&cargo_text).ok()?;
	let dep_path = doc
		.get("dependencies")
		.and_then(|d| d.get("sdk-firmware"))
		.and_then(|s| s.get("path"))
		.and_then(toml::Value::as_str)
		.or_else(|| {
			doc.get("workspace")
				.and_then(|w| w.get("dependencies"))
				.and_then(|d| d.get("sdk-firmware"))
				.and_then(|s| s.get("path"))
				.and_then(toml::Value::as_str)
		})?;
	validate_root(&project_root.join(dep_path))
}

fn walk_up_for_sdk(start: &Path) -> Option<PathBuf> {
	for dir in start.ancestors() {
		if let Some(root) = validate_root(dir) {
			return Some(root);
		}
	}
	None
}

fn validate_root(dir: &Path) -> Option<PathBuf> {
	let cargo_toml = dir.join("Cargo.toml");
	let lib_rs = dir.join("src").join("lib.rs");
	if !cargo_toml.is_file() || !lib_rs.is_file() {
		return None;
	}
	let text = fs::read_to_string(&cargo_toml).ok()?;
	if text.contains("name = \"sdk-firmware\"") {
		Some(fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()))
	} else {
		None
	}
}

fn load_snapshot(root: &Path, revision: u64) -> Result<(Vec<FileStamp>, SdkSnapshot), CoreError> {
	let mut stamps = Vec::with_capacity(64);

	let cargo_path = root.join("Cargo.toml");
	let readme_path = root.join("README.md");
	let lib_path = root.join("src").join("lib.rs");

	let cargo_text = read_tracked(&cargo_path, &mut stamps)?;
	let readme = read_tracked(&readme_path, &mut stamps).unwrap_or_default();
	let lib_text = read_tracked(&lib_path, &mut stamps)?;

	let manifest = parse_manifest(&cargo_text)?;
	let lib_modules = scan_lib_modules(&lib_text);
	let docs = collect_docs(root, &readme, &mut stamps)?;
	let error_enums = scan_error_enums(&root.join("src"), root, &mut stamps)?;

	stamps.sort_by(|a, b| a.path.cmp(&b.path));

	Ok((
		stamps,
		SdkSnapshot {
			root: root.to_path_buf(),
			manifest,
			readme,
			lib_modules,
			docs,
			error_enums,
			revision,
		},
	))
}

pub(crate) fn read_tracked(path: &Path, stamps: &mut Vec<FileStamp>) -> Result<String, CoreError> {
	let meta = fs::metadata(path).map_err(|e| CoreError::io(path.display().to_string(), e))?;
	let text =
		fs::read_to_string(path).map_err(|e| CoreError::io(path.display().to_string(), e))?;
	stamps.push(FileStamp {
		path: path.to_path_buf(),
		len: meta.len(),
		modified: meta.modified().ok(),
	});
	Ok(text)
}

fn stamps_match(stamps: &[FileStamp]) -> bool {
	stamps.iter().all(|s| {
		fs::metadata(&s.path)
			.map(|m| m.len() == s.len && m.modified().ok() == s.modified)
			.unwrap_or(false)
	})
}

/// Normalizes a filesystem path relative to `root` using forward slashes.
pub fn rel_unix_path(root: &Path, path: &Path) -> String {
	path.strip_prefix(root)
		.unwrap_or(path)
		.to_string_lossy()
		.replace('\\', "/")
}

/// Recursively collects sorted files under `dir`, skipping `target` and `.git`.
pub fn collect_files(
	dir: &Path,
	predicate: &impl Fn(&Path) -> bool,
	out: &mut Vec<PathBuf>,
) -> Result<(), CoreError> {
	if !dir.is_dir() {
		return Ok(());
	}
	let entries = fs::read_dir(dir).map_err(|e| CoreError::io(dir.display().to_string(), e))?;
	for entry in entries {
		let entry = entry.map_err(|e| CoreError::io(dir.display().to_string(), e))?;
		let path = entry.path();
		let name = entry.file_name();
		if name == "target" || name == ".git" {
			continue;
		}
		if path.is_dir() {
			collect_files(&path, predicate, out)?;
		} else if predicate(&path) {
			out.push(path);
		}
	}
	out.sort();
	Ok(())
}

/// Reads an arbitrary UTF-8 file relative to `root` without adding it to cache.
pub fn read_sdk_file(root: &Path, rel: &str) -> Result<String, CoreError> {
	let path = root.join(rel);
	fs::read_to_string(&path).map_err(|e| CoreError::io(rel, e))
}
