//! Read-only `AWBP` (Aube/SDK Web Bundle Pack) v1 metadata parser and route
//! lookup.
//!
//! Hardware-agnostic: reads bytes through [`WebAssetReader`] using only a small
//! stack buffer so web UIs stay out of `.rodata` and permanent SRAM.

use super::{
	HEADER_OK_CSS, HEADER_OK_HTML, HEADER_OK_JS, HEADER_OK_JSON, HEADER_OK_OCTET_STREAM,
	HEADER_OK_SVG, HEADER_OK_TEXT,
};
#[cfg(feature = "net-http-assets-brotli")]
use super::{
	HEADER_OK_CSS_BR, HEADER_OK_HTML_BR, HEADER_OK_JS_BR, HEADER_OK_JSON_BR,
	HEADER_OK_OCTET_STREAM_BR, HEADER_OK_SVG_BR, HEADER_OK_TEXT_BR,
};
#[cfg(feature = "net-http-assets-gzip")]
use super::{
	HEADER_OK_CSS_GZIP, HEADER_OK_HTML_GZIP, HEADER_OK_JS_GZIP, HEADER_OK_JSON_GZIP,
	HEADER_OK_OCTET_STREAM_GZIP, HEADER_OK_SVG_GZIP, HEADER_OK_TEXT_GZIP,
};
use core::fmt::Write as _;

/// 4-byte magic identifying an `AWBP` web asset pack.
pub const MAGIC: [u8; 4] = *b"AWBP";
/// Supported `AWBP` format version.
pub const VERSION: u16 = 1;
/// Header size in bytes (`magic[4] + version: u16 + entry_count: u16`).
pub const HEADER_SIZE: usize = 8;
/// Entry table record size in bytes.
pub const ENTRY_SIZE: usize = 20;
/// Maximum supported route string length in bytes.
pub const MAX_ROUTE_LEN: usize = 128;

/// MIME type recorded for a packaged web resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl TryFrom<u8> for WebContentType {
	type Error = WebAssetError;

	fn try_from(value: u8) -> Result<Self, Self::Error> {
		match value {
			1 => Ok(Self::Html),
			2 => Ok(Self::Css),
			3 => Ok(Self::Js),
			4 => Ok(Self::Json),
			5 => Ok(Self::Svg),
			6 => Ok(Self::Text),
			7 => Ok(Self::OctetStream),
			_ => Err(WebAssetError::Corrupted),
		}
	}
}

/// Content encoding recorded for a packaged web resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WebEncoding {
	/// Uncompressed bytes.
	Identity = 0,
	/// RFC 1952 gzip-compressed bytes.
	#[cfg(feature = "net-http-assets-gzip")]
	Gzip = 1,
	/// RFC 7932 Brotli-compressed bytes.
	#[cfg(feature = "net-http-assets-brotli")]
	Brotli = 2,
}

impl TryFrom<u8> for WebEncoding {
	type Error = WebAssetError;

	fn try_from(value: u8) -> Result<Self, Self::Error> {
		match value {
			0 => Ok(Self::Identity),
			#[cfg(feature = "net-http-assets-gzip")]
			1 => Ok(Self::Gzip),
			#[cfg(feature = "net-http-assets-brotli")]
			2 => Ok(Self::Brotli),
			_ => Err(WebAssetError::Corrupted),
		}
	}
}

/// Validated metadata for one route inside an `AWBP` pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebAssetEntry {
	/// Byte offset of the payload relative to pack start.
	pub data_offset: u32,
	/// Payload length in bytes.
	pub data_len: u32,
	/// MIME content type.
	pub content_type: WebContentType,
	/// Transfer/content encoding.
	pub encoding: WebEncoding,
	/// IEEE CRC32 of the stored payload bytes.
	pub crc32: u32,
}

impl WebAssetEntry {
	/// Returns the static HTTP status/header prefix matching this entry's
	/// content type and encoding (ending right before `Content-Length: `).
	pub const fn http_header(&self) -> &'static [u8] {
		match (self.content_type, self.encoding) {
			(WebContentType::Html, WebEncoding::Identity) => HEADER_OK_HTML,
			#[cfg(feature = "net-http-assets-gzip")]
			(WebContentType::Html, WebEncoding::Gzip) => HEADER_OK_HTML_GZIP,
			#[cfg(feature = "net-http-assets-brotli")]
			(WebContentType::Html, WebEncoding::Brotli) => HEADER_OK_HTML_BR,
			(WebContentType::Css, WebEncoding::Identity) => HEADER_OK_CSS,
			#[cfg(feature = "net-http-assets-gzip")]
			(WebContentType::Css, WebEncoding::Gzip) => HEADER_OK_CSS_GZIP,
			#[cfg(feature = "net-http-assets-brotli")]
			(WebContentType::Css, WebEncoding::Brotli) => HEADER_OK_CSS_BR,
			(WebContentType::Js, WebEncoding::Identity) => HEADER_OK_JS,
			#[cfg(feature = "net-http-assets-gzip")]
			(WebContentType::Js, WebEncoding::Gzip) => HEADER_OK_JS_GZIP,
			#[cfg(feature = "net-http-assets-brotli")]
			(WebContentType::Js, WebEncoding::Brotli) => HEADER_OK_JS_BR,
			(WebContentType::Json, WebEncoding::Identity) => HEADER_OK_JSON,
			#[cfg(feature = "net-http-assets-gzip")]
			(WebContentType::Json, WebEncoding::Gzip) => HEADER_OK_JSON_GZIP,
			#[cfg(feature = "net-http-assets-brotli")]
			(WebContentType::Json, WebEncoding::Brotli) => HEADER_OK_JSON_BR,
			(WebContentType::Svg, WebEncoding::Identity) => HEADER_OK_SVG,
			#[cfg(feature = "net-http-assets-gzip")]
			(WebContentType::Svg, WebEncoding::Gzip) => HEADER_OK_SVG_GZIP,
			#[cfg(feature = "net-http-assets-brotli")]
			(WebContentType::Svg, WebEncoding::Brotli) => HEADER_OK_SVG_BR,
			(WebContentType::Text, WebEncoding::Identity) => HEADER_OK_TEXT,
			#[cfg(feature = "net-http-assets-gzip")]
			(WebContentType::Text, WebEncoding::Gzip) => HEADER_OK_TEXT_GZIP,
			#[cfg(feature = "net-http-assets-brotli")]
			(WebContentType::Text, WebEncoding::Brotli) => HEADER_OK_TEXT_BR,
			(WebContentType::OctetStream, WebEncoding::Identity) => HEADER_OK_OCTET_STREAM,
			#[cfg(feature = "net-http-assets-gzip")]
			(WebContentType::OctetStream, WebEncoding::Gzip) => HEADER_OK_OCTET_STREAM_GZIP,
			#[cfg(feature = "net-http-assets-brotli")]
			(WebContentType::OctetStream, WebEncoding::Brotli) => HEADER_OK_OCTET_STREAM_BR,
		}
	}
}

/// Failure while parsing, locating, or reading a packaged web asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebAssetError {
	/// Pack header, table, or entry bounds are invalid.
	Corrupted,
	/// No route matching the request path exists in the pack.
	NotFound,
	/// The request path is empty or longer than [`MAX_ROUTE_LEN`].
	PathTooLong,
	/// The backing read-only storage failed to serve the requested range.
	Storage,
}

/// Read-only byte source backing an `AWBP` web asset pack.
pub trait WebAssetReader {
	/// Total readable bytes in the backing source.
	fn capacity(&self) -> usize;

	/// Reads bytes at `offset` relative to the start of the `AWBP` pack.
	fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), WebAssetError>;
}

/// In-memory [`WebAssetReader`] backed by a contiguous byte slice (for example
/// an `AWBP` pack cached in PSRAM at boot).
pub struct SliceWebAssetReader<'a>(&'a [u8]);

impl<'a> SliceWebAssetReader<'a> {
	/// Creates a reader over `bytes`.
	pub const fn new(bytes: &'a [u8]) -> Self {
		Self(bytes)
	}
}

impl WebAssetReader for SliceWebAssetReader<'_> {
	fn capacity(&self) -> usize {
		self.0.len()
	}

	fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), WebAssetError> {
		let start = offset as usize;
		let end = start
			.checked_add(destination.len())
			.ok_or(WebAssetError::Storage)?;
		if end > self.0.len() {
			return Err(WebAssetError::Storage);
		}
		destination.copy_from_slice(&self.0[start..end]);
		Ok(())
	}
}

/// Validates the `AWBP` v1 header and entry table and returns the exact byte
/// length occupied by the pack (maximum end offset across the table, route
/// strings, and asset payloads).
///
/// `AWBP` v1 layout (all integers little-endian):
/// - `[0..4]` magic `"AWBP"`, `[4..6]` version (`1`), `[6..8]` `entry_count`.
/// - `[8 .. 8 + entry_count * 20]` entry table (`path_offset`, `path_len`,
///   `content_type`, `encoding`, `data_offset`, `data_len`, `crc32`).
/// - Remainder: packed route strings and (optionally Brotli/Gzip) payloads.
///
/// Boot-time PSRAM caching uses this length to copy only active bytes instead
/// of reading trailing erased flash across the whole partition.
pub fn awbp_pack_len(reader: &mut impl WebAssetReader) -> Result<usize, WebAssetError> {
	let capacity = reader.capacity();
	if capacity < HEADER_SIZE {
		return Err(WebAssetError::Corrupted);
	}
	let mut header = [0_u8; HEADER_SIZE];
	reader.read_into(0, &mut header)?;
	if header[..4] != MAGIC || u16::from_le_bytes([header[4], header[5]]) != VERSION {
		return Err(WebAssetError::Corrupted);
	}
	let entry_count = usize::from(u16::from_le_bytes([header[6], header[7]]));
	let table_end = entry_count
		.checked_mul(ENTRY_SIZE)
		.and_then(|bytes| HEADER_SIZE.checked_add(bytes))
		.ok_or(WebAssetError::Corrupted)?;
	if table_end > capacity {
		return Err(WebAssetError::Corrupted);
	}
	let mut max_end = table_end;
	let mut raw_entry = [0_u8; ENTRY_SIZE];
	for index in 0..entry_count {
		let entry_offset = (HEADER_SIZE + index * ENTRY_SIZE) as u32;
		reader.read_into(entry_offset, &mut raw_entry)?;
		let (path_offset, path_len, entry) = parse_entry(&raw_entry, table_end, capacity)?;
		let path_end = (path_offset as usize)
			.checked_add(path_len)
			.ok_or(WebAssetError::Corrupted)?;
		let data_end = (entry.data_offset as usize)
			.checked_add(entry.data_len as usize)
			.ok_or(WebAssetError::Corrupted)?;
		if path_end > max_end {
			max_end = path_end;
		}
		if data_end > max_end {
			max_end = data_end;
		}
	}
	Ok(max_end)
}

/// Validates and copies an entire `AWBP` v1 pack from `reader` into `dst` in
/// bounded 4 KiB chunks, returning the exact byte count copied.
///
/// Returns [`WebAssetError::Storage`] when `dst` is smaller than the pack.
pub fn copy_web_asset_pack(
	reader: &mut impl WebAssetReader,
	dst: &mut [u8],
) -> Result<usize, WebAssetError> {
	const CHUNK_BYTES: usize = 4096;
	let pack_len = awbp_pack_len(reader)?;
	if pack_len > dst.len() {
		return Err(WebAssetError::Storage);
	}
	let mut offset = 0;
	while offset < pack_len {
		let to_read = (pack_len - offset).min(CHUNK_BYTES);
		reader.read_into(offset as u32, &mut dst[offset..offset + to_read])?;
		offset += to_read;
	}
	Ok(pack_len)
}

/// Returns `true` if `request_headers` contains an `If-None-Match` header
/// matching the strong CRC32 ETag `"{crc32:08x}"` (supporting comma-separated
/// lists, optional `W/` weak prefix, and `*`).
pub fn etag_matches(request_headers: &str, crc32: u32) -> bool {
	let mut expected = heapless::String::<12>::new();
	if write!(&mut expected, "\"{crc32:08x}\"").is_err() {
		return false;
	}
	for line in request_headers.lines() {
		let Some((name, raw_value)) = line.split_once(':') else {
			continue;
		};
		if !name.trim().eq_ignore_ascii_case("If-None-Match") {
			continue;
		}
		for candidate in raw_value.split(',') {
			let tag = candidate.trim();
			if tag == "*" {
				return true;
			}
			let normalized = tag.strip_prefix("W/").unwrap_or(tag).trim();
			if normalized == expected.as_str() {
				return true;
			}
		}
	}
	false
}

/// Returns `true` when `path` targets a content-hashed static asset that can
/// safely be served with `Cache-Control: public, max-age=31536000, immutable`.
///
/// Recognizes Angular/esbuild names such as `main-ABCD1234.js` or
/// `styles-9F8E7D6C.css` (`'-'` + >= 8 alphanumeric characters) and dot-hashed
/// names (`'.'` + >= 8 hexadecimal characters) on non-HTML asset extensions.
pub fn is_immutable_asset_path(path: &str) -> bool {
	let filename = path.rsplit('/').next().unwrap_or(path);
	let Some((stem, ext)) = filename.rsplit_once('.') else {
		return false;
	};
	let static_ext = ["js", "mjs", "css", "svg", "woff2", "png", "webp", "ico"]
		.iter()
		.any(|candidate| ext.eq_ignore_ascii_case(candidate));
	if !static_ext {
		return false;
	}
	if let Some((_, hash)) = stem.rsplit_once('-')
		&& hash.len() >= 8
		&& hash.bytes().all(|b| b.is_ascii_alphanumeric())
	{
		return true;
	}
	if let Some((_, hash)) = stem.rsplit_once('.')
		&& hash.len() >= 8
		&& hash.bytes().all(|b| b.is_ascii_hexdigit())
	{
		return true;
	}
	false
}

/// Writes `base_header` into `out` with an `ETag: "{crc32:08x}"\r\n` header and
/// appropriate `Cache-Control` directive (`immutable` for content-hashed
/// assets, `no-cache` otherwise) inserted right before `Content-Length: `.
pub fn format_asset_header<const N: usize>(
	out: &mut heapless::String<N>,
	base_header: &[u8],
	crc32: u32,
	immutable: bool,
) -> bool {
	const CONTENT_LENGTH_SUFFIX: &str = "Content-Length: ";
	out.clear();
	let Ok(text) = core::str::from_utf8(base_header) else {
		return false;
	};
	let Some(prefix) = text.strip_suffix(CONTENT_LENGTH_SUFFIX) else {
		return false;
	};
	let has_cache_control = prefix.contains("Cache-Control:");
	if immutable && !has_cache_control {
		write!(
			out,
			"{prefix}Cache-Control: public, max-age=31536000, immutable\r\nETag: \"{crc32:08x}\"\r\n{CONTENT_LENGTH_SUFFIX}"
		)
		.is_ok()
	} else if has_cache_control {
		write!(
			out,
			"{prefix}ETag: \"{crc32:08x}\"\r\n{CONTENT_LENGTH_SUFFIX}"
		)
		.is_ok()
	} else {
		write!(
			out,
			"{prefix}Cache-Control: no-cache\r\nETag: \"{crc32:08x}\"\r\n{CONTENT_LENGTH_SUFFIX}"
		)
		.is_ok()
	}
}

/// Writes `base_header` into `out` with an `ETag: "{crc32:08x}"\r\n` header
/// inserted immediately before the trailing `Content-Length: ` suffix.
pub fn format_etag_header<const N: usize>(
	out: &mut heapless::String<N>,
	base_header: &[u8],
	crc32: u32,
) -> bool {
	format_asset_header(out, base_header, crc32, false)
}

/// Writes a `304 Not Modified` header prefix carrying `ETag: "{crc32:08x}"`
/// and ending right before `Content-Length: `.
pub fn format_not_modified_header<const N: usize>(
	out: &mut heapless::String<N>,
	crc32: u32,
) -> bool {
	out.clear();
	write!(
		out,
		"HTTP/1.1 304 Not Modified\r\nETag: \"{crc32:08x}\"\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: "
	)
	.is_ok()
}

/// Scans an `AWBP` v1 pack for `request_path` using only a small stack buffer.
///
/// Falls back from `"/index.html"` to `"/"` when no literal `"/index.html"`
/// entry is present in the pack.
pub fn find_web_asset(
	reader: &mut impl WebAssetReader,
	request_path: &str,
) -> Result<WebAssetEntry, WebAssetError> {
	if request_path.is_empty() || request_path.len() > MAX_ROUTE_LEN {
		return Err(WebAssetError::PathTooLong);
	}

	let capacity = reader.capacity();
	if capacity < HEADER_SIZE {
		return Err(WebAssetError::Corrupted);
	}

	let mut header = [0_u8; HEADER_SIZE];
	reader.read_into(0, &mut header)?;
	if header[..4] != MAGIC || u16::from_le_bytes([header[4], header[5]]) != VERSION {
		return Err(WebAssetError::Corrupted);
	}

	let entry_count = usize::from(u16::from_le_bytes([header[6], header[7]]));
	let table_end = entry_count
		.checked_mul(ENTRY_SIZE)
		.and_then(|bytes| HEADER_SIZE.checked_add(bytes))
		.ok_or(WebAssetError::Corrupted)?;
	if table_end > capacity {
		return Err(WebAssetError::Corrupted);
	}

	let wanted = request_path.as_bytes();
	let allow_index_fallback = request_path == "/index.html";
	let mut fallback: Option<WebAssetEntry> = None;
	let mut raw_entry = [0_u8; ENTRY_SIZE];
	let mut path_buffer = [0_u8; MAX_ROUTE_LEN];

	for index in 0..entry_count {
		let entry_offset = (HEADER_SIZE + index * ENTRY_SIZE) as u32;
		reader.read_into(entry_offset, &mut raw_entry)?;
		let (path_offset, path_len, entry) = parse_entry(&raw_entry, table_end, capacity)?;

		let path_slice = &mut path_buffer[..path_len];
		reader.read_into(path_offset, path_slice)?;
		if path_slice == wanted {
			return Ok(entry);
		}
		if allow_index_fallback && path_slice == b"/" {
			fallback = Some(entry);
		}
	}

	fallback.ok_or(WebAssetError::NotFound)
}

fn parse_entry(
	bytes: &[u8; ENTRY_SIZE],
	table_end: usize,
	capacity: usize,
) -> Result<(u32, usize, WebAssetEntry), WebAssetError> {
	let path_offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
	let path_len = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
	let content_type = WebContentType::try_from(bytes[6])?;
	let encoding = WebEncoding::try_from(bytes[7])?;
	let data_offset = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
	let data_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
	let crc32 = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);

	if path_len == 0 || path_len > MAX_ROUTE_LEN {
		return Err(WebAssetError::Corrupted);
	}
	let path_end = (path_offset as usize)
		.checked_add(path_len)
		.ok_or(WebAssetError::Corrupted)?;
	let data_end = (data_offset as usize)
		.checked_add(data_len as usize)
		.ok_or(WebAssetError::Corrupted)?;
	if (path_offset as usize) < table_end
		|| path_end > capacity
		|| (data_offset as usize) < table_end
		|| data_end > capacity
	{
		return Err(WebAssetError::Corrupted);
	}

	Ok((
		path_offset,
		path_len,
		WebAssetEntry {
			data_offset,
			data_len,
			content_type,
			encoding,
			crc32,
		},
	))
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::vec::Vec;

	struct SliceReader<'a>(&'a [u8]);

	impl WebAssetReader for SliceReader<'_> {
		fn capacity(&self) -> usize {
			self.0.len()
		}

		fn read_into(&mut self, offset: u32, destination: &mut [u8]) -> Result<(), WebAssetError> {
			let start = offset as usize;
			let end = start
				.checked_add(destination.len())
				.ok_or(WebAssetError::Storage)?;
			if end > self.0.len() {
				return Err(WebAssetError::Storage);
			}
			destination.copy_from_slice(&self.0[start..end]);
			Ok(())
		}
	}

	fn build_pack(entries: &[(&str, WebContentType, WebEncoding, &[u8])]) -> Vec<u8> {
		let table_end = HEADER_SIZE + entries.len() * ENTRY_SIZE;
		let paths_len: usize = entries.iter().map(|(p, _, _, _)| p.len()).sum();
		let mut out = Vec::new();
		out.extend_from_slice(&MAGIC);
		out.extend_from_slice(&VERSION.to_le_bytes());
		out.extend_from_slice(&(entries.len() as u16).to_le_bytes());

		let mut path_cursor = table_end as u32;
		let mut data_cursor = (table_end + paths_len) as u32;
		for (path, ct, enc, data) in entries {
			out.extend_from_slice(&path_cursor.to_le_bytes());
			out.extend_from_slice(&(path.len() as u16).to_le_bytes());
			out.push(*ct as u8);
			out.push(*enc as u8);
			out.extend_from_slice(&data_cursor.to_le_bytes());
			out.extend_from_slice(&(data.len() as u32).to_le_bytes());
			out.extend_from_slice(&0x1234_5678_u32.to_le_bytes());
			path_cursor += path.len() as u32;
			data_cursor += data.len() as u32;
		}
		for (path, _, _, _) in entries {
			out.extend_from_slice(path.as_bytes());
		}
		for (_, _, _, data) in entries {
			out.extend_from_slice(data);
		}
		out
	}

	#[test]
	fn locates_exact_route_and_index_fallback() {
		#[cfg(feature = "net-http-assets-brotli")]
		let (encoded_variant, encoded_header) = (WebEncoding::Brotli, HEADER_OK_HTML_BR);
		#[cfg(all(
			feature = "net-http-assets-gzip",
			not(feature = "net-http-assets-brotli")
		))]
		let (encoded_variant, encoded_header) = (WebEncoding::Gzip, HEADER_OK_HTML_GZIP);

		let pack = build_pack(&[
			("/", WebContentType::Html, encoded_variant, b"\x1f\x8bhtml"),
			(
				"/app.js",
				WebContentType::Js,
				WebEncoding::Identity,
				b"js()",
			),
		]);
		let mut reader = SliceReader(&pack);

		let root = find_web_asset(&mut reader, "/");
		assert!(root.is_ok());
		if let Ok(entry) = root {
			assert_eq!(entry.http_header(), encoded_header);
			assert_eq!(entry.data_len, 6);
		}

		let index = find_web_asset(&mut reader, "/index.html");
		assert_eq!(index, root);

		let js = find_web_asset(&mut reader, "/app.js");
		assert!(js.is_ok());
		if let Ok(entry) = js {
			assert_eq!(entry.http_header(), HEADER_OK_JS);
			assert_eq!(entry.data_len, 4);
		}

		assert_eq!(
			find_web_asset(&mut reader, "/missing"),
			Err(WebAssetError::NotFound)
		);
	}

	#[test]
	fn rejects_bad_paths_and_corrupted_packs() {
		let pack = build_pack(&[("/", WebContentType::Html, WebEncoding::Identity, b"hi")]);
		let mut reader = SliceReader(&pack);

		assert_eq!(
			find_web_asset(&mut reader, ""),
			Err(WebAssetError::PathTooLong)
		);
		let long_path = "a".repeat(MAX_ROUTE_LEN + 1);
		assert_eq!(
			find_web_asset(&mut reader, &long_path),
			Err(WebAssetError::PathTooLong)
		);

		let mut bad_magic = pack;
		bad_magic[0] = b'X';
		let mut bad_reader = SliceReader(&bad_magic);
		assert_eq!(
			find_web_asset(&mut bad_reader, "/"),
			Err(WebAssetError::Corrupted)
		);

		let bad_version = b"AWBP\x02\x00\x00\x00";
		let mut ver_reader = SliceReader(bad_version);
		assert_eq!(
			find_web_asset(&mut ver_reader, "/"),
			Err(WebAssetError::Corrupted)
		);

		let truncated = b"AWBP";
		let mut trunc_reader = SliceReader(truncated);
		assert_eq!(
			find_web_asset(&mut trunc_reader, "/"),
			Err(WebAssetError::Corrupted)
		);
	}

	#[test]
	fn rejects_out_of_bounds_entry_offsets() {
		let mut pack = build_pack(&[("/", WebContentType::Html, WebEncoding::Identity, b"hi")]);
		let bad_len = 999_u32.to_le_bytes();
		pack[HEADER_SIZE + 12..HEADER_SIZE + 16].copy_from_slice(&bad_len);
		let mut reader = SliceReader(&pack);
		assert_eq!(
			find_web_asset(&mut reader, "/"),
			Err(WebAssetError::Corrupted)
		);
	}

	#[test]
	fn etag_matching_and_header_formatting() {
		let crc = 0x0a1b_2c3d_u32;
		assert!(etag_matches("If-None-Match: \"0a1b2c3d\"\r\n", crc));
		assert!(etag_matches("if-none-match: W/\"0a1b2c3d\"\r\n", crc));
		assert!(etag_matches(
			"If-None-Match: \"11111111\", \"0a1b2c3d\"\r\n",
			crc
		));
		assert!(etag_matches("If-None-Match: *\r\n", crc));
		assert!(!etag_matches("If-None-Match: \"deadbeef\"\r\n", crc));
		assert!(!etag_matches("Host: aube\r\n", crc));

		#[cfg(feature = "net-http-assets-brotli")]
		let base_html = HEADER_OK_HTML_BR;
		#[cfg(all(
			feature = "net-http-assets-gzip",
			not(feature = "net-http-assets-brotli")
		))]
		let base_html = HEADER_OK_HTML_GZIP;

		let mut ok_header = heapless::String::<384>::new();
		assert!(format_etag_header(&mut ok_header, base_html, crc));
		assert!(ok_header.contains("ETag: \"0a1b2c3d\"\r\n"));
		assert!(ok_header.ends_with("Content-Length: "));

		let mut immutable_header = heapless::String::<384>::new();
		assert!(format_asset_header(
			&mut immutable_header,
			HEADER_OK_JS,
			crc,
			true
		));
		assert!(
			immutable_header.contains("Cache-Control: public, max-age=31536000, immutable\r\n")
		);
		assert!(immutable_header.contains("ETag: \"0a1b2c3d\"\r\n"));
		assert!(immutable_header.ends_with("Content-Length: "));

		assert!(is_immutable_asset_path("/main-ABCD1234.js"));
		assert!(is_immutable_asset_path("/styles-9F8E7D6C.css"));
		assert!(is_immutable_asset_path("/assets/app.deadbeef.js"));
		assert!(!is_immutable_asset_path("/docs/swagger-ui.css"));
		assert!(!is_immutable_asset_path("/"));
		assert!(!is_immutable_asset_path("/index.html"));

		let mut not_mod = heapless::String::<256>::new();
		assert!(format_not_modified_header(&mut not_mod, crc));
		assert_eq!(
			not_mod.as_str(),
			"HTTP/1.1 304 Not Modified\r\nETag: \"0a1b2c3d\"\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: "
		);
	}

	#[test]
	fn slice_reader_pack_len_and_copy_pack() {
		let pack = build_pack(&[
			(
				"/",
				WebContentType::Html,
				WebEncoding::Identity,
				b"<html>ok</html>",
			),
			(
				"/app.js",
				WebContentType::Js,
				WebEncoding::Identity,
				b"console.log(1);",
			),
		]);
		let mut padded = pack.clone();
		padded.extend_from_slice(&[0xFF; 64]);

		let mut src = SliceWebAssetReader::new(&padded);
		assert_eq!(awbp_pack_len(&mut src), Ok(pack.len()));

		let mut dst = Vec::from(core::iter::repeat_n(0_u8, pack.len()).collect::<Vec<_>>());
		let copied = copy_web_asset_pack(&mut src, &mut dst);
		assert_eq!(copied, Ok(pack.len()));
		assert_eq!(dst, pack);

		let mut cached = SliceWebAssetReader::new(&dst[..pack.len()]);
		let entry = find_web_asset(&mut cached, "/app.js").expect("entry exists");
		let mut body = [0_u8; 15];
		assert_eq!(cached.read_into(entry.data_offset, &mut body), Ok(()));
		assert_eq!(&body, b"console.log(1);");

		let mut too_small =
			Vec::from(core::iter::repeat_n(0_u8, pack.len() - 1).collect::<Vec<_>>());
		assert_eq!(
			copy_web_asset_pack(&mut src, &mut too_small),
			Err(WebAssetError::Storage)
		);
	}
}
