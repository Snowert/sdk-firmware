//! Unified error type and compact MCP result helpers.

use rmcp::model::{CallToolResult, ContentBlock};
use thiserror::Error;

/// Shared error type across `sdk-mcp-core` and downstream MCP servers.
#[derive(Debug, Error)]
pub enum CoreError {
	/// Could not locate the `sdk-firmware` root directory.
	#[error("sdk-firmware root not found (set SDK_FIRMWARE_ROOT or pass --sdk-root)")]
	SdkRootNotFound,
	/// Filesystem I/O failure while reading SDK sources.
	#[error("io error reading {path}: {source}")]
	Io {
		/// File or directory path involved.
		path: String,
		/// Underlying OS error.
		source: std::io::Error,
	},
	/// Invalid `Cargo.toml` syntax or structure.
	#[error("invalid Cargo.toml: {0}")]
	InvalidManifest(String),
}

impl CoreError {
	/// Wraps an I/O error with the offending path.
	pub fn io(path: impl Into<String>, source: std::io::Error) -> Self {
		Self::Io {
			path: path.into(),
			source,
		}
	}

	/// Formats a concise one-line error string suitable for MCP clients.
	pub fn into_compact_message(self) -> String {
		self.to_string()
	}
}

/// Converts a plain text payload into a successful MCP tool result.
pub fn ok_text(text: impl Into<String>) -> CallToolResult {
	CallToolResult::success(vec![ContentBlock::text(text)])
}

/// Converts a caller/domain message into a compact MCP tool-level error.
///
/// Using `CallToolResult::error` (instead of a JSON-RPC protocol error) lets
/// the AI recover cleanly and adjust its arguments.
pub fn tool_err(message: impl Into<String>) -> CallToolResult {
	CallToolResult::error(vec![ContentBlock::text(message)])
}
