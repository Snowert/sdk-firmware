//! Shared foundation for all `sdk-firmware` MCP servers.
//!
//! Every MCP server crate in this workspace depends on `sdk-mcp-core` instead
//! of reimplementing SDK root discovery, file caching, `Cargo.toml`/README
//! parsing, markdown slicing, Rust source scanning, or token-budgeted output
//! formatting.

pub use sdk_awbp::awbp;
pub mod config;
pub mod docs;
pub mod error;
pub mod manifest;
pub mod response;
pub mod rust_scan;

pub use config::{
	SdkSnapshot, SdkStore, collect_files, rel_unix_path, resolve_sdk_root,
	resolve_sdk_root_from_project,
};
pub use error::{CoreError, ok_text, tool_err};
pub use response::{DEFAULT_MAX_CHARS, HARD_MAX_CHARS, ResponseBudget};
