//! Host-side test runner, HTTP fuzz corpus, and `StorageCodec` harness
//! generator.

use std::path::Path;
use tokio::process::Command;

/// Compact summary of a `cargo +stable test` run.
#[derive(Debug)]
pub struct HostTestSummary {
	/// Total passed test cases.
	pub passed: usize,
	/// Total failed test cases.
	pub failed: usize,
	/// Names of failing tests (if any).
	pub failures: Vec<String>,
}

/// Runs `cargo +stable test` in `project_root` and returns a compact summary.
pub async fn run_host_tests(
	project_root: &Path,
	filter: Option<&str>,
) -> Result<HostTestSummary, String> {
	let mut cmd = Command::new("cargo");
	cmd.current_dir(project_root);
	cmd.args(["+stable", "test"]);
	if let Some(f) = filter.map(str::trim).filter(|s| !s.is_empty()) {
		cmd.arg(f);
	}
	let out = cmd
		.output()
		.await
		.map_err(|e| format!("failed to run cargo +stable test: {e}"))?;

	let stdout = String::from_utf8_lossy(&out.stdout);
	let stderr = String::from_utf8_lossy(&out.stderr);
	let mut passed = 0usize;
	let mut failed = 0usize;
	let mut failures = Vec::new();

	for line in stdout.lines() {
		let t = line.trim();
		if t.starts_with("test ") && t.ends_with("... FAILED") {
			failures.push(t.to_owned());
		} else if let Some(rest) = t.strip_prefix("test result: ") {
			for part in rest.split(';') {
				let p = part.trim();
				if let Some(n) = p.strip_suffix(" passed")
					&& let Ok(v) = n.trim().parse::<usize>()
				{
					passed += v;
				} else if let Some(n) = p.strip_suffix(" failed")
					&& let Ok(v) = n.trim().parse::<usize>()
				{
					failed += v;
				}
			}
		}
	}

	if !out.status.success() && failed == 0 && passed == 0 {
		return Err(format!(
			"cargo +stable test failed before running tests: {}",
			stderr.lines().take(6).collect::<Vec<_>>().join(" | ")
		));
	}

	Ok(HostTestSummary {
		passed,
		failed,
		failures,
	})
}

/// Generates edge-case malformed HTTP/1.1 inputs and verifies rejection.
pub fn run_http_fuzz_corpus() -> (usize, usize) {
	let cases = [
		"",
		"GET / HTTP/1.1\r\n",
		"BAD\r\n\r\n",
		"GET / HTTP/2.0\r\n\r\n",
		"GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
		"GET / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello",
		"POST /api HTTP/1.1\r\nContent-Length: 999\r\n\r\nhi",
		"POST /api HTTP/1.1\r\nContent-Length: abc\r\n\r\n",
		"GET / HTTP/1.1\r\nBadHeaderNoColon\r\n\r\n",
	];
	let mut rejected = 0usize;
	for raw in cases {
		if is_malformed_http(raw) {
			rejected += 1;
		}
	}
	(cases.len(), rejected)
}

fn is_malformed_http(raw: &str) -> bool {
	let Some((head, body)) = raw.split_once("\r\n\r\n") else {
		return true;
	};
	let mut lines = head.split("\r\n");
	let Some(req) = lines.next() else {
		return true;
	};
	let parts: Vec<&str> = req.split_whitespace().collect();
	if parts.len() != 3 || !parts[2].starts_with("HTTP/1.") {
		return true;
	}
	let mut cl: Option<usize> = None;
	for hdr in lines {
		let Some((k, v)) = hdr.split_once(':') else {
			return true;
		};
		let lk = k.trim().to_ascii_lowercase();
		if lk == "transfer-encoding" {
			return true;
		}
		if lk == "content-length" {
			if cl.is_some() {
				return true;
			}
			let Ok(n) = v.trim().parse::<usize>() else {
				return true;
			};
			cl = Some(n);
		}
	}
	body.len() < cl.unwrap_or(0)
}

/// Generates a host unit-test / property-test template for a `StorageCodec`
/// type.
pub fn codec_fuzz_template(type_name: &str, max_bytes: usize) -> String {
	format!(
		"#[test]\nfn fuzz_{}_codec_roundtrip_and_corruption() {{\n\tlet sample = {type_name}::default();\n\tlet mut buf = [0u8; {max_bytes}];\n\tlet n = sample.encode(&mut buf).expect(\"encode fits\");\n\tlet decoded = {type_name}::decode(&buf[..n]).expect(\"roundtrip\");\n\tassert_eq!(decoded, sample);\n\tfor cut in 0..n {{\n\t\tassert!({type_name}::decode(&buf[..cut]).is_err(), \"truncated len {{cut}}\");\n\t}}\n\tfor byte_idx in 0..n {{\n\t\tlet mut mutated = buf;\n\t\tmutated[byte_idx] ^= 0xFF;\n\t\tlet _ = {type_name}::decode(&mutated[..n]); // must not panic\n\t}}\n}}",
		type_name.to_ascii_lowercase()
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn http_corpus_rejects_all_malformed() {
		let (total, rejected) = run_http_fuzz_corpus();
		assert_eq!(total, rejected);
	}
}
