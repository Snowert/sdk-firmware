//! Entry point for `sdk-flash-mcp` (MCP `stdio` server).
//!
//! The standalone `cargo-sdk-flash` CLI and shared bundle/toolchain logic live
//! in the sibling `tools/` workspace (`sdk-flash` crate).

mod server;

use crate::server::{SdkFlashServer, resolve_root};
use rmcp::ServiceExt;
use sdk_mcp_core::SdkStore;
use std::{path::PathBuf, process::ExitCode};
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
	tracing_subscriber::fmt()
		.with_env_filter(EnvFilter::from_default_env())
		.with_writer(std::io::stderr)
		.without_time()
		.init();

	let args: Vec<String> = std::env::args().skip(1).collect();
	let cli_root = parse_sdk_root_arg(&args);
	let sdk_root = match resolve_root(cli_root.as_deref()) {
		Ok(r) => r,
		Err(e) => {
			eprintln!("error: {}", e.into_compact_message());
			return ExitCode::from(2);
		}
	};
	let store = SdkStore::new(sdk_root);
	let service = match SdkFlashServer::new(store)
		.serve(rmcp::transport::stdio())
		.await
	{
		Ok(s) => s,
		Err(e) => {
			eprintln!("error: {e}");
			return ExitCode::from(2);
		}
	};
	if let Err(e) = service.waiting().await {
		eprintln!("error: {e}");
		return ExitCode::from(2);
	}
	ExitCode::SUCCESS
}

fn parse_sdk_root_arg(args: &[String]) -> Option<PathBuf> {
	let mut iter = args.iter();
	while let Some(arg) = iter.next() {
		if arg == "--sdk-root" {
			return iter.next().map(PathBuf::from);
		}
		if let Some(val) = arg.strip_prefix("--sdk-root=") {
			return Some(PathBuf::from(val));
		}
	}
	None
}
