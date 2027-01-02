//! Computes a deterministic FNV-1a 64-bit source fingerprint over
//! `tools/crates/{sdk-flash,sdk-awbp}` so `cargo-sdk-flash` can detect when
//! the installed binary is older than the SDK sources on disk.

use std::{
	fs,
	path::{Path, PathBuf},
};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

fn main() {
	let Some(manifest_dir) = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) else {
		println!("cargo:rustc-env=SDK_FLASH_BUILD_FINGERPRINT=0000000000000000");
		return;
	};
	let Some(tools_crates_dir) = manifest_dir.parent() else {
		println!("cargo:rustc-env=SDK_FLASH_BUILD_FINGERPRINT=0000000000000000");
		return;
	};

	let mut files = Vec::new();
	for crate_name in ["sdk-awbp", "sdk-flash"] {
		let crate_dir = tools_crates_dir.join(crate_name);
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
		println!("cargo:rerun-if-changed={}", path.display());
		hash = fnv1a_update(hash, rel.as_bytes());
		hash = fnv1a_update(hash, &[0]);
		if let Ok(bytes) = fs::read(path) {
			hash = fnv1a_update_lf_normalized(hash, &bytes);
		}
		hash = fnv1a_update(hash, &[0xff]);
	}

	println!("cargo:rustc-env=SDK_FLASH_BUILD_FINGERPRINT={hash:016x}");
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
