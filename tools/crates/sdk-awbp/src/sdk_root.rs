//! `sdk-firmware` root directory discovery with zero MCP dependencies.
//!
//! Used by both the standalone `cargo-sdk-flash` CLI and `sdk-mcp-core`.

use std::{
	fs,
	path::{Path, PathBuf},
};

/// Environment variable overriding automatic `sdk-firmware` root detection.
pub const SDK_ROOT_ENV: &str = "SDK_FIRMWARE_ROOT";

/// Resolves the `sdk-firmware` root directory using:
/// 1. explicit `cli_override` (e.g. `--sdk-root <path>`)
/// 2. `SDK_FIRMWARE_ROOT` environment variable
/// 3. walking up from the current working directory
/// 4. walking up from the running executable path
pub fn resolve_sdk_root(cli_override: Option<&Path>) -> Option<PathBuf> {
	if let Some(p) = cli_override {
		return validate_root(p);
	}
	if let Ok(env) = std::env::var(SDK_ROOT_ENV)
		&& !env.trim().is_empty()
	{
		return validate_root(Path::new(&env));
	}
	if let Ok(cwd) = std::env::current_dir()
		&& let Some(found) = walk_up_for_sdk(&cwd)
	{
		return Some(found);
	}
	if let Ok(exe) = std::env::current_exe()
		&& let Some(parent) = exe.parent()
		&& let Some(found) = walk_up_for_sdk(parent)
	{
		return Some(found);
	}
	None
}

/// Resolves `sdk-firmware` from a consuming project's `Cargo.toml`
/// (`[dependencies.sdk-firmware]` or `[workspace.dependencies.sdk-firmware]`,
/// supporting both `path` and Cargo `git` checkouts).
pub fn resolve_sdk_root_from_project(project_root: &Path) -> Option<PathBuf> {
	if let Some(found) = walk_up_for_sdk(project_root) {
		return Some(found);
	}
	let cargo_text = fs::read_to_string(project_root.join("Cargo.toml")).ok()?;
	let doc: toml::Value = toml::from_str(&cargo_text).ok()?;
	let dep = doc
		.get("dependencies")
		.and_then(|d| d.get("sdk-firmware"))
		.or_else(|| {
			doc.get("workspace")
				.and_then(|w| w.get("dependencies"))
				.and_then(|d| d.get("sdk-firmware"))
		})?;
	if let Some(dep_path) = dep.get("path").and_then(toml::Value::as_str) {
		return validate_root(&project_root.join(dep_path));
	}
	if dep.get("git").and_then(toml::Value::as_str).is_some() {
		let rev = dep.get("rev").and_then(toml::Value::as_str);
		let cargo_home = resolve_cargo_home()?;
		return resolve_sdk_from_cargo_git_checkouts(&cargo_home, rev);
	}
	None
}

fn resolve_cargo_home() -> Option<PathBuf> {
	if let Some(cargo_home) = std::env::var_os("CARGO_HOME")
		&& !cargo_home.is_empty()
	{
		return Some(PathBuf::from(cargo_home));
	}
	std::env::var_os("USERPROFILE")
		.or_else(|| std::env::var_os("HOME"))
		.map(|home| PathBuf::from(home).join(".cargo"))
}

fn resolve_sdk_from_cargo_git_checkouts(cargo_home: &Path, rev: Option<&str>) -> Option<PathBuf> {
	let checkouts_dir = cargo_home.join("git").join("checkouts");
	let entries = fs::read_dir(&checkouts_dir).ok()?;
	let mut fallback = None;
	for entry in entries.flatten() {
		let file_name = entry.file_name();
		let Some(name) = file_name.to_str() else {
			continue;
		};
		if !name.starts_with("sdk-firmware-") {
			continue;
		}
		let sub_entries = match fs::read_dir(entry.path()) {
			Ok(iter) => iter,
			Err(_) => continue,
		};
		for sub in sub_entries.flatten() {
			let sub_path = sub.path();
			if !sub_path.is_dir() {
				continue;
			}
			let Some(valid) = validate_root(&sub_path) else {
				continue;
			};
			if let Some(target_rev) = rev {
				let sub_name = sub.file_name();
				if let Some(short) = sub_name.to_str()
					&& target_rev.starts_with(short)
				{
					return Some(valid);
				}
			}
			if fallback.is_none() {
				fallback = Some(valid);
			}
		}
	}
	fallback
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

#[cfg(test)]
mod tests {
	use super::*;

	fn make_fake_sdk(dir: &Path) {
		fs::create_dir_all(dir.join("src")).expect("create src");
		fs::write(
			dir.join("Cargo.toml"),
			"[package]\nname = \"sdk-firmware\"\nversion = \"0.1.0\"\n",
		)
		.expect("write Cargo.toml");
		fs::write(dir.join("src/lib.rs"), "//! fake\n").expect("write lib.rs");
	}

	#[test]
	fn resolves_sdk_root_from_project_path_dependency() {
		let base = std::env::temp_dir().join(format!("sdk_awbp_root_test_{}", std::process::id()));
		let _ = fs::remove_dir_all(&base);
		let sdk_dir = base.join("sdk-firmware");
		let app_dir = base.join("my-app");
		make_fake_sdk(&sdk_dir);
		fs::create_dir_all(&app_dir).expect("create app");
		fs::write(
			app_dir.join("Cargo.toml"),
			"[package]\nname = \"my-app\"\n\n[dependencies]\nsdk-firmware = { path = \"../sdk-firmware\" }\n",
		)
		.expect("write app Cargo.toml");

		let resolved = resolve_sdk_root_from_project(&app_dir).expect("resolve from path dep");
		assert_eq!(resolved, fs::canonicalize(&sdk_dir).unwrap());
		let _ = fs::remove_dir_all(&base);
	}

	#[test]
	fn resolves_sdk_root_from_cargo_git_checkout() {
		let base =
			std::env::temp_dir().join(format!("sdk_awbp_git_resolve_{}", std::process::id()));
		let _ = fs::remove_dir_all(&base);
		let old_checkout = base.join("git/checkouts/sdk-firmware-deadbeef/1111111");
		let target_checkout = base.join("git/checkouts/sdk-firmware-deadbeef/0c52d93");
		for dir in [&old_checkout, &target_checkout] {
			fs::create_dir_all(dir.join("src")).expect("mkdir src");
			fs::write(
				dir.join("Cargo.toml"),
				"[package]\nname = \"sdk-firmware\"\n",
			)
			.expect("write Cargo.toml");
			fs::write(dir.join("src/lib.rs"), "").expect("write lib.rs");
		}

		let resolved = resolve_sdk_from_cargo_git_checkouts(
			&base,
			Some("0c52d939f92931e1d43209e73f341815a9b4c8cf"),
		)
		.expect("resolve rev checkout");
		assert_eq!(
			resolved,
			fs::canonicalize(&target_checkout).unwrap_or(target_checkout)
		);

		let fallback = resolve_sdk_from_cargo_git_checkouts(&base, Some("ffffffff"));
		assert!(fallback.is_some());

		let _ = fs::remove_dir_all(&base);
	}
}
