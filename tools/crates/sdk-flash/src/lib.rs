//! Standalone host library powering both `cargo-sdk-flash` and
//! `sdk-flash-mcp` (zero MCP dependencies).

pub mod bundle;
pub mod self_update;
pub mod serial;
pub mod tools;

pub use sdk_awbp as awbp;
