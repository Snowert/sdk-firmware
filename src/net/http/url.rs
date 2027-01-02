//! Bounded, allocation-free URL parsing and redirect resolution for HTTP/HTTPS.

use core::fmt::Write as _;
use heapless::String;

/// Supported URL transport schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlScheme {
	/// Plaintext HTTP (`http://`, default port 80).
	Http,
	/// TLS-encrypted HTTPS (`https://`, default port 443).
	Https,
}

impl UrlScheme {
	/// Default TCP port for this scheme.
	pub const fn default_port(self) -> u16 {
		match self {
			Self::Http => 80,
			Self::Https => 443,
		}
	}

	/// Canonical lowercase scheme prefix including `://`.
	pub const fn prefix(self) -> &'static str {
		match self {
			Self::Http => "http://",
			Self::Https => "https://",
		}
	}
}

/// Failures produced while parsing or resolving a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlError {
	/// The scheme is missing or not `http`/`https`.
	UnsupportedScheme,
	/// No authority/host portion was present after `://`.
	MissingHost,
	/// The host portion is empty (e.g. `https:///path`).
	EmptyHost,
	/// The explicit port is not a valid non-zero `u16`.
	InvalidPort,
	/// A control character or whitespace was found (prevents header/CRLF
	/// injection).
	InvalidCharacter,
	/// The resolved URL exceeded the caller's fixed-capacity buffer.
	TooLong,
}

/// Borrowed components of a validated `http://` or `https://` URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedUrl<'a> {
	/// Transport scheme.
	pub scheme: UrlScheme,
	/// Hostname or IPv4 literal without port.
	pub host: &'a str,
	/// Effective TCP port (explicit or scheme default).
	pub port: u16,
	/// Request target beginning with `/`, including any `?query` portion.
	pub path_and_query: &'a str,
}

fn contains_forbidden_byte(s: &str) -> bool {
	s.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'\\')
}

/// Parses a bounded `http://` or `https://` URL into borrowed components.
///
/// Rejects fragments, control characters, whitespace, backslashes, empty hosts,
/// invalid ports, and unsupported schemes.
pub fn parse_url(input: &str) -> Result<ParsedUrl<'_>, UrlError> {
	if contains_forbidden_byte(input) {
		return Err(UrlError::InvalidCharacter);
	}

	let (scheme, rest) = if let Some(after) = input.strip_prefix("https://") {
		(UrlScheme::Https, after)
	} else if let Some(after) = input.strip_prefix("http://") {
		(UrlScheme::Http, after)
	} else {
		return Err(UrlError::UnsupportedScheme);
	};

	if rest.is_empty() {
		return Err(UrlError::MissingHost);
	}

	// Strip any URL fragment (`#...`), which must never be sent over HTTP.
	let without_fragment = rest.split('#').next().unwrap_or(rest);

	let (authority, path_and_query) = match without_fragment.find(['/', '?']) {
		Some(idx) => {
			let (auth, tail) = without_fragment.split_at(idx);
			if tail.starts_with('?') {
				return Err(UrlError::InvalidCharacter);
			}
			(auth, tail)
		}
		None => (without_fragment, "/"),
	};

	if authority.is_empty() {
		return Err(UrlError::EmptyHost);
	}
	if authority.contains('@') {
		return Err(UrlError::InvalidCharacter);
	}

	let (host, port) = match authority.rsplit_once(':') {
		Some((h, port_str)) => {
			if h.is_empty() {
				return Err(UrlError::EmptyHost);
			}
			let parsed_port = port_str.parse::<u16>().map_err(|_| UrlError::InvalidPort)?;
			if parsed_port == 0 {
				return Err(UrlError::InvalidPort);
			}
			(h, parsed_port)
		}
		None => (authority, scheme.default_port()),
	};

	if host.is_empty() || host.contains(':') {
		return Err(UrlError::EmptyHost);
	}

	Ok(ParsedUrl {
		scheme,
		host,
		port,
		path_and_query,
	})
}

/// Resolves an HTTP `Location` header value against `base` into a
/// fixed-capacity buffer.
///
/// Supports absolute `http://`/`https://` targets and root-relative `/path` targets.
/// Does not enforce downgrade policy; callers must check `UrlScheme`
/// transitions.
pub fn resolve_redirect_url<const N: usize>(
	base: &ParsedUrl<'_>,
	location: &str,
) -> Result<String<N>, UrlError> {
	let trimmed = location.trim();
	if trimmed.is_empty() {
		return Err(UrlError::MissingHost);
	}
	if contains_forbidden_byte(trimmed) {
		return Err(UrlError::InvalidCharacter);
	}

	let mut out = String::<N>::new();
	if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
		let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);
		// Validate the absolute target before returning it.
		let _ = parse_url(without_fragment)?;
		out.push_str(without_fragment)
			.map_err(|_| UrlError::TooLong)?;
		return Ok(out);
	}

	if !trimmed.starts_with('/') {
		return Err(UrlError::UnsupportedScheme);
	}

	let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);
	out.push_str(base.scheme.prefix())
		.map_err(|_| UrlError::TooLong)?;
	out.push_str(base.host).map_err(|_| UrlError::TooLong)?;
	if base.port != base.scheme.default_port() {
		write!(out, ":{}", base.port).map_err(|_| UrlError::TooLong)?;
	}
	out.push_str(without_fragment)
		.map_err(|_| UrlError::TooLong)?;
	Ok(out)
}
