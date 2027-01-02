//! Source-fingerprint freshness check and optional self-update for
//! `cargo-sdk-flash`.
//!
//! `build.rs` embeds an FNV-1a 64-bit hash of the LF-normalized contents of
//! `tools/crates/{sdk-flash,sdk-awbp}`. At runtime, `cargo-sdk-flash` can
//! compare that hash against the active `sdk-firmware` workspace sources and
//! either print a concise update hint or rebuild/re-install itself when
//! `SDK_FLASH_AUTO_UPDATE=1` or `--auto-update` is enabled.

use sdk_awbp::sdk_root::{resolve_sdk_root, resolve_sdk_root_from_project};
use std::{
	fs,
	path::{Path, PathBuf},
	process::{Command, ExitCode},
};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// Environment variable that enables automatic rebuild + re-exec when the
/// installed `cargo-sdk-flash` binary is older than `tools/` sources.
pub const AUTO_UPDATE_ENV: &str = "SDK_FLASH_AUTO_UPDATE";

/// Internal guard env var preventing infinite self-update re-exec loops.
pub const REEXEC_GUARD_ENV: &str = "SDK_FLASH_REEXECED";

/// Build-time FNV-1a 64-bit fingerprint embedded by `build.rs`.
pub const BUILD_FINGERPRINT: &str = env!("SDK_FLASH_BUILD_FINGERPRINT");

/// Result of comparing the running binary's fingerprint against `tools/` on
/// disk.
#[derive(Debug, PartialEq, Eq)]
pub enum FreshnessStatus {
	/// Running binary matches the `tools/` sources in the resolved SDK root.
	UpToDate,
	/// Running binary differs from `tools/` sources in `sdk_root`.
	Outdated {
		/// Resolved `sdk-firmware` root containing newer `tools/` sources.
		sdk_root: PathBuf,
		/// Fingerprint compiled into this binary.
		installed: &'static str,
		/// Fingerprint computed from
		/// `sdk_root/tools/crates/{sdk-awbp,sdk-flash}`.
		expected: String,
	},
	/// No `sdk-firmware` root with a `tools/` workspace was found.
	Unknown,
}

/// Returns the short 8-character build fingerprint shown by `--version`.
pub fn short_fingerprint() -> &'static str {
	&BUILD_FINGERPRINT[..BUILD_FINGERPRINT.len().min(8)]
}

/// Best-effort cleanup of `<current_exe>.old` left behind after a Windows
/// self-update.
pub fn cleanup_stale_backup() {
	if let Ok(exe) = std::env::current_exe() {
		let backup = backup_path(&exe);
		if backup.is_file() {
			let _ = fs::remove_file(&backup);
		}
	}
}

/// Computes the exact same LF-normalized FNV-1a 64-bit fingerprint as
/// `build.rs` over `<sdk_root>/tools/crates/{sdk-awbp,sdk-flash}`.
pub fn compute_tools_fingerprint(sdk_root: &Path) -> Option<String> {
	let tools_crates_dir = sdk_root.join("tools").join("crates");
	if !tools_crates_dir.is_dir() {
		return None;
	}

	let mut files = Vec::new();
	for crate_name in ["sdk-awbp", "sdk-flash"] {
		let crate_dir = tools_crates_dir.join(crate_name);
		if !crate_dir.is_dir() {
			return None;
		}
		let cargo_toml = crate_dir.join("Cargo.toml");
		if cargo_toml.is_file() {
			files.push((format!("{crate_name}/Cargo.toml"), cargo_toml));
		}
		let build_rs = crate_dir.join("build.rs");
		if build_rs.is_file() {
			files.push((format!("{crate_name}/build.rs"), build_rs));
		}
		let src_dir = crate_dir.join("src");
		collect_rs_files(&src_dir, &src_dir, crate_name, &mut files);
	}

	files.sort_by(|a, b| a.0.cmp(&b.0));

	let mut hash = FNV_OFFSET;
	for (rel, path) in &files {
		hash = fnv1a_update(hash, rel.as_bytes());
		hash = fnv1a_update(hash, &[0]);
		let bytes = fs::read(path).ok()?;
		hash = fnv1a_update_lf_normalized(hash, &bytes);
		hash = fnv1a_update(hash, &[0xff]);
	}

	Some(format!("{hash:016x}"))
}

/// Checks whether the running binary matches `<sdk_root>/tools/`.
pub fn check_freshness(project_root: &Path) -> FreshnessStatus {
	let Some(sdk_root) =
		resolve_sdk_root_from_project(project_root).or_else(|| resolve_sdk_root(None))
	else {
		return FreshnessStatus::Unknown;
	};
	let Some(expected) = compute_tools_fingerprint(&sdk_root) else {
		return FreshnessStatus::Unknown;
	};
	if expected == BUILD_FINGERPRINT {
		FreshnessStatus::UpToDate
	} else {
		FreshnessStatus::Outdated {
			sdk_root,
			installed: BUILD_FINGERPRINT,
			expected,
		}
	}
}

/// Rebuilds and installs `cargo-sdk-flash` from
/// `<sdk_root>/tools/crates/sdk-flash`.
///
/// On Windows, the running executable cannot be overwritten directly, so it is
/// renamed to `<exe>.old` before invoking `cargo +stable install` (and
/// restored if installation fails).
pub fn perform_self_update(sdk_root: &Path) -> Result<String, String> {
	let crate_dir = sdk_root.join("tools").join("crates").join("sdk-flash");
	if !crate_dir.join("Cargo.toml").is_file() {
		return Err(format!(
			"sdk-flash crate not found at {}",
			crate_dir.display()
		));
	}

	let exe_path = std::env::current_exe().ok();
	let renamed_backup = if cfg!(windows) {
		if let Some(ref exe) = exe_path {
			let bak = backup_path(exe);
			let _ = fs::remove_file(&bak);
			if fs::rename(exe, &bak).is_ok() {
				Some((exe.to_path_buf(), bak))
			} else {
				None
			}
		} else {
			None
		}
	} else {
		None
	};

	let status = Command::new("cargo")
		.args([
			"+stable",
			"install",
			"--path",
			&crate_dir.to_string_lossy(),
			"--bin",
			"cargo-sdk-flash",
			"--force",
		])
		.status();

	match status {
		Ok(exit) if exit.success() => Ok(format!(
			"cargo-sdk-flash updated from {}",
			crate_dir.display()
		)),
		Ok(exit) => {
			if let Some((orig, bak)) = renamed_backup {
				let _ = fs::rename(bak, orig);
			}
			Err(format!("cargo +stable install failed with status {exit}"))
		}
		Err(err) => {
			if let Some((orig, bak)) = renamed_backup {
				let _ = fs::rename(bak, orig);
			}
			Err(format!("failed to invoke cargo +stable install: {err}"))
		}
	}
}

/// Spawns the freshly installed `cargo-sdk-flash` binary with
/// `SDK_FLASH_REEXECED=1` and forwards its exit code.
pub fn reexec_updated(args: &[String]) -> Result<ExitCode, String> {
	let bin = std::env::current_exe()
		.map(|p| {
			if p.extension().is_some_and(|e| e == "old") {
				p.with_extension("")
			} else {
				p
			}
		})
		.unwrap_or_else(|_| PathBuf::from("cargo-sdk-flash"));

	let status = Command::new(&bin)
		.args(args)
		.env(REEXEC_GUARD_ENV, "1")
		.status()
		.or_else(|_| {
			Command::new("cargo-sdk-flash")
				.args(args)
				.env(REEXEC_GUARD_ENV, "1")
				.status()
		})
		.map_err(|e| format!("failed to re-exec updated cargo-sdk-flash: {e}"))?;

	let code = status
		.code()
		.and_then(|c| u8::try_from(c).ok())
		.unwrap_or(1);
	Ok(ExitCode::from(code))
}

/// Returns `true` when automatic update is enabled via CLI flag or env var.
pub fn auto_update_enabled(cli_flag: bool) -> bool {
	if cli_flag {
		return true;
	}
	matches!(
		std::env::var(AUTO_UPDATE_ENV)
			.ok()
			.as_deref()
			.map(str::trim),
		Some("1" | "true" | "TRUE" | "yes" | "YES")
	)
}

fn backup_path(exe: &Path) -> PathBuf {
	let mut name = exe.file_name().unwrap_or_default().to_os_string();
	name.push(".old");
	exe.with_file_name(name)
}

fn collect_rs_files(base: &Path, dir: &Path, crate_name: &str, out: &mut Vec<(String, PathBuf)>) {
	let Ok(entries) = fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		let path = entry.path();
		if path.is_dir() {
			collect_rs_files(base, &path, crate_name, out);
		} else if path.extension().and_then(|e| e.to_str()) == Some("rs")
			&& let Ok(rel) = path.strip_prefix(base)
		{
			let rel_unix = rel.to_string_lossy().replace('\\', "/");
			out.push((format!("{crate_name}/src/{rel_unix}"), path));
		}
	}
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
	for &b in bytes {
		hash ^= u64::from(b);
		hash = hash.wrapping_mul(FNV_PRIME);
	}
	hash
}

fn fnv1a_update_lf_normalized(mut hash: u64, bytes: &[u8]) -> u64 {
	for &b in bytes {
		if b == b'\r' {
			continue;
		}
		hash ^= u64::from(b);
		hash = hash.wrapping_mul(FNV_PRIME);
	}
	hash
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn build_fingerprint_is_16_hex_chars_and_matches_live_workspace() {
		assert_eq!(BUILD_FINGERPRINT.len(), 16);
		assert!(BUILD_FINGERPRINT.chars().all(|c| c.is_ascii_hexdigit()));

		let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
		let sdk_root = manifest_dir
			.ancestors()
			.nth(3)
			.expect("sdk-firmware root above tools/crates/sdk-flash");
		let computed = compute_tools_fingerprint(sdk_root).expect("compute live fingerprint");
		assert_eq!(computed, BUILD_FINGERPRINT);
	}
}
