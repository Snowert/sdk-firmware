//! `AWBP` (Web Bundle Pack) v1 builder, RFC 1952 gzip encoder, CRC32 helper,
//! and pack inspector for `sdk-firmware::net::http::web_assets`.

use std::{
	collections::BTreeSet,
	fs,
	io::Write as _,
	path::{Path, PathBuf},
};

/// 4-byte magic header for `sdk-firmware` web asset packs.
pub const MAGIC: &[u8; 4] = b"AWBP";
/// Supported `AWBP` format version.
pub const FORMAT_VERSION: u16 = 1;
/// Header size in bytes (`magic[4] + version: u16 + entry_count: u16`).
pub const HEADER_BYTES: usize = 8;
/// Entry table record size in bytes.
pub const ENTRY_BYTES: usize = 20;
/// Maximum supported route string length in bytes.
pub const MAX_ROUTE_LEN: usize = 128;

/// MIME type code matching
/// `sdk_firmware::net::http::web_assets::WebContentType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WebContentType {
	/// `text/html; charset=utf-8`.
	Html = 1,
	/// `text/css; charset=utf-8`.
	Css = 2,
	/// `text/javascript; charset=utf-8`.
	Js = 3,
	/// `application/json; charset=utf-8`.
	Json = 4,
	/// `image/svg+xml`.
	Svg = 5,
	/// `text/plain; charset=utf-8`.
	Text = 6,
	/// `application/octet-stream`.
	OctetStream = 7,
}

impl WebContentType {
	/// Infers the content type from a filename extension.
	pub fn from_extension(ext: &str) -> Self {
		match ext.to_ascii_lowercase().as_str() {
			"html" | "htm" => Self::Html,
			"css" => Self::Css,
			"js" | "mjs" => Self::Js,
			"json" => Self::Json,
			"svg" => Self::Svg,
			"txt" => Self::Text,
			_ => Self::OctetStream,
		}
	}

	/// Returns whether this content type benefits from gzip compression.
	pub const fn is_compressible(self) -> bool {
		matches!(
			self,
			Self::Html | Self::Css | Self::Js | Self::Json | Self::Svg | Self::Text
		)
	}

	/// Human-readable label.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Html => "html",
			Self::Css => "css",
			Self::Js => "js",
			Self::Json => "json",
			Self::Svg => "svg",
			Self::Text => "text",
			Self::OctetStream => "bin",
		}
	}
}

/// Content encoding code matching
/// `sdk_firmware::net::http::web_assets::WebEncoding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WebEncoding {
	/// Uncompressed bytes.
	Identity = 0,
	/// RFC 1952 gzip-compressed bytes.
	#[allow(dead_code)]
	Gzip = 1,
	/// RFC 7932 Brotli-compressed bytes.
	Brotli = 2,
}

impl WebEncoding {
	/// Human-readable label.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Identity => "identity",
			Self::Gzip => "gzip",
			Self::Brotli => "br",
		}
	}
}

/// Compression algorithm selected when packing `AWBP` v1 web assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WebCompression {
	/// Store assets uncompressed (`WebEncoding::Identity`).
	None,
	/// Compress eligible assets with RFC 1952 gzip (`WebEncoding::Gzip`).
	Gzip,
	/// Compress eligible assets with RFC 7932 Brotli (`WebEncoding::Brotli`).
	#[default]
	Brotli,
}

impl WebCompression {
	/// Parses a compression name (`"brotli"`, `"br"`, `"gzip"`, `"gz"`,
	/// `"none"`, `"identity"`).
	pub fn parse(name: &str) -> Result<Self, String> {
		match name.trim().to_ascii_lowercase().as_str() {
			"brotli" | "br" => Ok(Self::Brotli),
			"gzip" | "gz" => Ok(Self::Gzip),
			"none" | "identity" => Ok(Self::None),
			other => Err(format!(
				"unknown AWBP compression '{other}' (expected 'brotli', 'gzip', or 'none')"
			)),
		}
	}

	/// Human-readable label.
	pub const fn label(self) -> &'static str {
		match self {
			Self::None => "none",
			Self::Gzip => "gzip",
			Self::Brotli => "brotli",
		}
	}
}

/// Parsed entry metadata from an `AWBP` v1 web asset pack.
#[derive(Debug, PartialEq, Eq)]
pub struct WebPackEntry {
	/// HTTP route (e.g. `"/"`, `"/app.js"`).
	pub route: String,
	/// MIME type.
	pub content_type: WebContentType,
	/// Stored encoding.
	pub encoding: WebEncoding,
	/// Byte offset of payload relative to pack start.
	pub data_offset: u32,
	/// Stored payload length in bytes.
	pub data_len: u32,
	/// IEEE CRC32 of the stored payload bytes.
	pub crc32: u32,
}

/// Computes the standard IEEE 802.3 CRC32 checksum.
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
	let mut crc = 0xFFFF_FFFF_u32;
	for &byte in bytes {
		crc ^= u32::from(byte);
		for _ in 0..8 {
			let mask = (crc & 1).wrapping_neg();
			crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
		}
	}
	!crc
}

/// Compresses `input` into a valid RFC 1952 gzip stream using raw DEFLATE from
/// `miniz_oxide`.
pub fn gzip_compress(input: &[u8]) -> Vec<u8> {
	// Raw DEFLATE stream (not zlib-wrapped) for RFC 1952 gzip payload.
	let compressed = miniz_oxide::deflate::compress_to_vec(input, 9);
	let mut out = Vec::with_capacity(10 + compressed.len() + 8);
	// RFC 1952 header: ID1, ID2, CM=deflate(8), FLG=0, MTIME=0, XFL=2 (best),
	// OS=255.
	out.extend_from_slice(&[0x1F, 0x8B, 0x08, 0x00, 0, 0, 0, 0, 0x02, 0xFF]);
	out.extend_from_slice(&compressed);
	out.extend_from_slice(&crc32_ieee(input).to_le_bytes());
	out.extend_from_slice(&(input.len() as u32).to_le_bytes());
	out
}

/// Compresses `input` into a valid RFC 7932 Brotli stream at maximum quality
/// (quality 11, window 22 / 4 MiB).
pub fn brotli_compress(input: &[u8]) -> Vec<u8> {
	let mut out = Vec::new();
	{
		let mut writer = brotli::CompressorWriter::new(&mut out, 4096, 11, 22);
		let _ = writer.write_all(input);
		let _ = writer.flush();
	}
	out
}

/// One input directory mounted at a URL prefix inside an `AWBP` v1 pack.
#[derive(Debug, Clone, Copy)]
pub struct WebSource<'a> {
	/// Route prefix where files from `dir` are mounted (`"/"` or `"/docs"`).
	pub mount_prefix: &'a str,
	/// Local directory containing files to pack.
	pub dir: &'a Path,
}

fn normalize_mount_prefix(prefix: &str) -> Result<String, String> {
	let trimmed = prefix.trim().trim_end_matches('/');
	if trimmed.is_empty() {
		return Ok("/".to_owned());
	}
	if !trimmed.starts_with('/') {
		return Err(format!("mount_prefix '{prefix}' must start with '/'"));
	}
	Ok(trimmed.to_owned())
}

/// Packs one or more directories mounted at distinct URL prefixes into a
/// single `AWBP` v1 binary buffer using the selected [`WebCompression`].
///
/// For the root prefix (`"/"`), `index.html` maps to `"/"`. For non-root
/// prefixes (e.g. `"/docs"`), every file is mounted under `<prefix>/<rel>`.
/// Duplicate routes across sources are rejected.
pub fn pack_web_sources_with_compression(
	sources: &[WebSource<'_>],
	compression: WebCompression,
) -> Result<(Vec<u8>, Vec<WebPackEntry>), String> {
	if sources.is_empty() {
		return Err("no web asset source directories provided".to_owned());
	}

	let mut seen_routes = BTreeSet::new();
	let mut prepared: Vec<(String, WebContentType, WebEncoding, Vec<u8>, u32)> = Vec::new();

	for source in sources {
		if !source.dir.is_dir() {
			return Err(format!(
				"input_dir '{}' is not a directory",
				source.dir.display()
			));
		}
		let prefix = normalize_mount_prefix(source.mount_prefix)?;

		let mut files = Vec::new();
		collect_files_recursive(source.dir, &mut files)?;
		files.sort();

		for path in files {
			let rel = path
				.strip_prefix(source.dir)
				.map_err(|e| format!("failed to strip prefix on {}: {e}", path.display()))?;
			let rel_unix = rel
				.components()
				.map(|c| c.as_os_str().to_string_lossy().into_owned())
				.collect::<Vec<_>>()
				.join("/");
			let route = if prefix == "/" {
				if rel_unix == "index.html" {
					"/".to_owned()
				} else {
					format!("/{rel_unix}")
				}
			} else {
				format!("{prefix}/{rel_unix}")
			};
			if route.len() > MAX_ROUTE_LEN {
				return Err(format!(
					"route '{route}' exceeds MAX_ROUTE_LEN ({MAX_ROUTE_LEN} bytes)"
				));
			}
			if !seen_routes.insert(route.to_owned()) {
				return Err(format!("duplicate AWBP route '{route}' across sources"));
			}

			let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
			let content_type = WebContentType::from_extension(ext);
			let raw =
				fs::read(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;

			let (encoding, payload) = if content_type.is_compressible() {
				match compression {
					WebCompression::Brotli => {
						let br = brotli_compress(&raw);
						if br.len() < raw.len() {
							(WebEncoding::Brotli, br)
						} else {
							(WebEncoding::Identity, raw)
						}
					}
					WebCompression::Gzip => {
						let gz = gzip_compress(&raw);
						if gz.len() < raw.len() {
							(WebEncoding::Gzip, gz)
						} else {
							(WebEncoding::Identity, raw)
						}
					}
					WebCompression::None => (WebEncoding::Identity, raw),
				}
			} else {
				(WebEncoding::Identity, raw)
			};
			let crc32 = crc32_ieee(&payload);
			prepared.push((route, content_type, encoding, payload, crc32));
		}
	}

	if prepared.is_empty() {
		return Err("no web asset files found in provided source directories".to_owned());
	}

	let entry_count = u16::try_from(prepared.len())
		.map_err(|_| "too many web assets for u16 entry count".to_owned())?;
	let table_end = HEADER_BYTES + prepared.len() * ENTRY_BYTES;
	let paths_len: usize = prepared.iter().map(|(r, _, _, _, _)| r.len()).sum();
	let data_len_total: usize = prepared.iter().map(|(_, _, _, d, _)| d.len()).sum();

	let mut out = Vec::with_capacity(table_end + paths_len + data_len_total);
	out.extend_from_slice(MAGIC);
	out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
	out.extend_from_slice(&entry_count.to_le_bytes());

	let mut path_cursor =
		u32::try_from(table_end).map_err(|_| "web asset table exceeds u32 offset".to_owned())?;
	let mut data_cursor = u32::try_from(table_end + paths_len)
		.map_err(|_| "web asset path section exceeds u32 offset".to_owned())?;
	let mut entries = Vec::with_capacity(prepared.len());

	for (route, content_type, encoding, payload, crc32) in &prepared {
		let path_len = u16::try_from(route.len())
			.map_err(|_| format!("route '{route}' length exceeds u16"))?;
		let data_len = u32::try_from(payload.len())
			.map_err(|_| format!("asset '{route}' exceeds u32 length"))?;

		out.extend_from_slice(&path_cursor.to_le_bytes());
		out.extend_from_slice(&path_len.to_le_bytes());
		out.push(*content_type as u8);
		out.push(*encoding as u8);
		out.extend_from_slice(&data_cursor.to_le_bytes());
		out.extend_from_slice(&data_len.to_le_bytes());
		out.extend_from_slice(&crc32.to_le_bytes());

		entries.push(WebPackEntry {
			route: route.as_str().to_owned(),
			content_type: *content_type,
			encoding: *encoding,
			data_offset: data_cursor,
			data_len,
			crc32: *crc32,
		});

		path_cursor = path_cursor
			.checked_add(u32::from(path_len))
			.ok_or_else(|| "web asset path table exceeds 4 GiB".to_owned())?;
		data_cursor = data_cursor
			.checked_add(data_len)
			.ok_or_else(|| "web asset pack exceeds 4 GiB".to_owned())?;
	}

	for (route, _, _, _, _) in &prepared {
		out.extend_from_slice(route.as_bytes());
	}
	for (_, _, _, payload, _) in &prepared {
		out.extend_from_slice(payload);
	}

	Ok((out, entries))
}

/// Packs one or more directories mounted at distinct URL prefixes into a
/// single `AWBP` v1 binary buffer, optionally gzip-compressing eligible assets.
pub fn pack_web_sources(
	sources: &[WebSource<'_>],
	gzip: bool,
) -> Result<(Vec<u8>, Vec<WebPackEntry>), String> {
	let compression = if gzip {
		WebCompression::Gzip
	} else {
		WebCompression::None
	};
	pack_web_sources_with_compression(sources, compression)
}

/// Recursively packs files from `input_dir` into an `AWBP` v1 binary buffer.
///
/// Dotfiles are skipped. `index.html` at the directory root maps to `"/"`.
/// When `gzip` is true, compressible assets are stored gzip-encoded if doing
/// so reduces their byte length.
pub fn pack_web_directory(
	input_dir: &Path,
	gzip: bool,
) -> Result<(Vec<u8>, Vec<WebPackEntry>), String> {
	pack_web_sources(
		&[WebSource {
			mount_prefix: "/",
			dir: input_dir,
		}],
		gzip,
	)
}

/// Parses and CRC-validates an existing `AWBP` v1 web asset pack.
pub fn inspect_web_pack(bytes: &[u8]) -> Result<Vec<WebPackEntry>, String> {
	if bytes.len() < HEADER_BYTES || &bytes[0..4] != MAGIC {
		return Err("invalid AWBP header (expected 'AWBP' magic)".to_owned());
	}
	let version = u16::from_le_bytes([bytes[4], bytes[5]]);
	if version != FORMAT_VERSION {
		return Err(format!("unsupported AWBP version {version}"));
	}
	let count = usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
	let table_end = count
		.checked_mul(ENTRY_BYTES)
		.and_then(|n| HEADER_BYTES.checked_add(n))
		.ok_or_else(|| "AWBP entry table overflow".to_owned())?;
	if bytes.len() < table_end {
		return Err("truncated AWBP entry table".to_owned());
	}

	let mut entries = Vec::with_capacity(count);
	for idx in 0..count {
		let base = HEADER_BYTES + idx * ENTRY_BYTES;
		let path_offset = u32::from_le_bytes([
			bytes[base],
			bytes[base + 1],
			bytes[base + 2],
			bytes[base + 3],
		]) as usize;
		let path_len = usize::from(u16::from_le_bytes([bytes[base + 4], bytes[base + 5]]));
		let content_type = match bytes[base + 6] {
			1 => WebContentType::Html,
			2 => WebContentType::Css,
			3 => WebContentType::Js,
			4 => WebContentType::Json,
			5 => WebContentType::Svg,
			6 => WebContentType::Text,
			7 => WebContentType::OctetStream,
			other => return Err(format!("entry {idx}: unknown WebContentType {other}")),
		};
		let encoding = match bytes[base + 7] {
			0 => WebEncoding::Identity,
			1 => WebEncoding::Gzip,
			2 => WebEncoding::Brotli,
			other => return Err(format!("entry {idx}: unknown WebEncoding {other}")),
		};
		let data_offset = u32::from_le_bytes([
			bytes[base + 8],
			bytes[base + 9],
			bytes[base + 10],
			bytes[base + 11],
		]);
		let data_len = u32::from_le_bytes([
			bytes[base + 12],
			bytes[base + 13],
			bytes[base + 14],
			bytes[base + 15],
		]);
		let crc32 = u32::from_le_bytes([
			bytes[base + 16],
			bytes[base + 17],
			bytes[base + 18],
			bytes[base + 19],
		]);

		let path_end = path_offset
			.checked_add(path_len)
			.ok_or_else(|| format!("entry {idx}: path offset overflow"))?;
		if path_len == 0
			|| path_len > MAX_ROUTE_LEN
			|| path_offset < table_end
			|| path_end > bytes.len()
		{
			return Err(format!("entry {idx}: path out of bounds"));
		}
		let route = std::str::from_utf8(&bytes[path_offset..path_end])
			.map_err(|_| format!("entry {idx}: route is not valid UTF-8"))?
			.to_owned();

		let data_start = data_offset as usize;
		let data_end = data_start
			.checked_add(data_len as usize)
			.ok_or_else(|| format!("entry {idx}: data offset overflow"))?;
		if data_start < table_end || data_end > bytes.len() {
			return Err(format!(
				"entry {idx} ('{route}'): payload out of bounds ({data_end} > {})",
				bytes.len()
			));
		}
		let actual_crc = crc32_ieee(&bytes[data_start..data_end]);
		if actual_crc != crc32 {
			return Err(format!(
				"entry {idx} ('{route}'): CRC32 mismatch (expected 0x{crc32:08X}, got 0x{actual_crc:08X})"
			));
		}

		entries.push(WebPackEntry {
			route,
			content_type,
			encoding,
			data_offset,
			data_len,
			crc32,
		});
	}

	Ok(entries)
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
	for entry_res in
		fs::read_dir(dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?
	{
		let entry = entry_res.map_err(|e| format!("failed to read dir entry: {e}"))?;
		let name = entry.file_name();
		if name.to_string_lossy().starts_with('.') {
			continue;
		}
		let path = entry.path();
		if path.is_dir() {
			collect_files_recursive(&path, out)?;
		} else if path.is_file() {
			out.push(path);
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn gzip_produces_valid_rfc1952_stream() {
		let input = b"<!doctype html><html><body>hello aube hello aube hello aube</body></html>";
		let gz = gzip_compress(input);
		assert!(gz.len() >= 18);
		assert_eq!(&gz[..3], &[0x1F, 0x8B, 0x08]);

		let deflate_body = &gz[10..gz.len() - 8];
		let inflated = miniz_oxide::inflate::decompress_to_vec(deflate_body).expect("inflate");
		assert_eq!(inflated.as_slice(), input.as_slice());

		let trailer_crc = u32::from_le_bytes([
			gz[gz.len() - 8],
			gz[gz.len() - 7],
			gz[gz.len() - 6],
			gz[gz.len() - 5],
		]);
		let trailer_size = u32::from_le_bytes([
			gz[gz.len() - 4],
			gz[gz.len() - 3],
			gz[gz.len() - 2],
			gz[gz.len() - 1],
		]);
		assert_eq!(trailer_crc, crc32_ieee(input));
		assert_eq!(trailer_size, input.len() as u32);
	}

	#[test]
	fn roundtrips_awbp_pack_and_detects_corruption() {
		let dir = std::env::temp_dir().join(format!("sdk_awbp_test_{}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(dir.join("js")).expect("mkdir");
		let html = "<!doctype html><html>".repeat(20);
		fs::write(dir.join("index.html"), html.as_bytes()).expect("write html");
		fs::write(dir.join(".hidden"), b"skip me").expect("write dotfile");
		fs::write(dir.join("js/app.js"), b"console.log('hi');").expect("write js");

		let (pack, packed) = pack_web_directory(&dir, true).expect("pack");
		assert_eq!(packed.len(), 2);
		assert_eq!(packed[0].route, "/");
		assert_eq!(packed[0].encoding, WebEncoding::Gzip);
		assert_eq!(packed[1].route, "/js/app.js");

		let inspected = inspect_web_pack(&pack).expect("inspect");
		assert_eq!(inspected, packed);

		let mut corrupted = pack;
		let last = corrupted.len() - 1;
		corrupted[last] ^= 0xFF;
		assert!(inspect_web_pack(&corrupted).is_err());

		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn merges_multiple_sources_and_rejects_duplicate_routes() {
		let base = std::env::temp_dir().join(format!("sdk_awbp_merge_{}", std::process::id()));
		let web_dir = base.join("web");
		let docs_dir = base.join("swagger");
		let _ = fs::remove_dir_all(&base);
		fs::create_dir_all(&web_dir).expect("mkdir web");
		fs::create_dir_all(&docs_dir).expect("mkdir docs");
		fs::write(web_dir.join("index.html"), b"<html>app</html>").expect("write app");
		fs::write(docs_dir.join("index.html"), b"<html>swagger</html>").expect("write docs");
		fs::write(docs_dir.join("swagger-ui.css"), b".swagger-ui{}").expect("write css");

		let (pack, entries) = pack_web_sources(
			&[
				WebSource {
					mount_prefix: "/",
					dir: &web_dir,
				},
				WebSource {
					mount_prefix: "/docs/",
					dir: &docs_dir,
				},
			],
			true,
		)
		.expect("pack merged");
		assert_eq!(entries.len(), 3);
		assert_eq!(entries[0].route, "/");
		assert_eq!(entries[1].route, "/docs/index.html");
		assert_eq!(entries[2].route, "/docs/swagger-ui.css");
		assert_eq!(inspect_web_pack(&pack).expect("inspect"), entries);

		let dup = pack_web_sources(
			&[
				WebSource {
					mount_prefix: "/docs",
					dir: &docs_dir,
				},
				WebSource {
					mount_prefix: "/docs/",
					dir: &docs_dir,
				},
			],
			false,
		);
		assert!(dup.is_err());

		let _ = fs::remove_dir_all(&base);
	}

	#[test]
	fn packs_sdk_swagger_dist_directory() {
		let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
		let swagger_dist = manifest_dir.join("../../../resources/swagger/dist");
		let (pack, entries) = pack_web_sources(
			&[WebSource {
				mount_prefix: "/docs",
				dir: &swagger_dist,
			}],
			true,
		)
		.expect("pack swagger dist");
		assert!(entries.iter().any(|e| e.route == "/docs/index.html"));
		assert!(entries.iter().any(|e| e.route == "/docs/swagger-ui.css"));
		assert!(
			entries
				.iter()
				.any(|e| e.route == "/docs/swagger-ui-bundle.js")
		);
		assert_eq!(inspect_web_pack(&pack).expect("inspect"), entries);
	}

	#[test]
	fn brotli_roundtrips_and_packs_default_compression() {
		let input =
			b"<!doctype html><html><body>hello brotli hello brotli hello brotli</body></html>";
		let br = brotli_compress(input);
		assert!(!br.is_empty());
		assert!(br.len() < input.len());

		let mut decoded = Vec::new();
		brotli::BrotliDecompress(&mut br.as_slice(), &mut decoded).expect("brotli decompress");
		assert_eq!(decoded.as_slice(), input.as_slice());

		assert_eq!(
			WebCompression::parse("brotli").unwrap(),
			WebCompression::Brotli
		);
		assert_eq!(WebCompression::parse("br").unwrap(), WebCompression::Brotli);
		assert_eq!(WebCompression::parse("gzip").unwrap(), WebCompression::Gzip);
		assert_eq!(WebCompression::parse("gz").unwrap(), WebCompression::Gzip);
		assert_eq!(WebCompression::parse("none").unwrap(), WebCompression::None);
		assert_eq!(
			WebCompression::parse("identity").unwrap(),
			WebCompression::None
		);
		assert!(WebCompression::parse("zstd").is_err());

		let dir = std::env::temp_dir().join(format!("sdk_awbp_br_{}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).expect("mkdir");
		let html = "<!doctype html><html>".repeat(20);
		fs::write(dir.join("index.html"), html.as_bytes()).expect("write html");

		let (pack, entries) = pack_web_sources_with_compression(
			&[WebSource {
				mount_prefix: "/",
				dir: &dir,
			}],
			WebCompression::default(),
		)
		.expect("pack brotli");
		assert_eq!(entries.len(), 1);
		assert_eq!(entries[0].encoding, WebEncoding::Brotli);
		assert_eq!(inspect_web_pack(&pack).expect("inspect"), entries);

		let _ = fs::remove_dir_all(&dir);
	}
}
