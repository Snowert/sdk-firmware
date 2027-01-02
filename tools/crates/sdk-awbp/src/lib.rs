//! Host-side shared library for `sdk-firmware` tooling (zero MCP dependencies).
//!
//! Provides:
//! - [`awbp`]: `AWBP` v1 web asset pack builder (Brotli / gzip / uncompressed),
//!   CRC32 helper, and validator.
//! - [`sdk_root`]: `sdk-firmware` root discovery supporting explicit overrides,
//!   `SDK_FIRMWARE_ROOT`, local path dependencies, and Cargo git checkouts.

pub mod awbp;
pub mod sdk_root;
