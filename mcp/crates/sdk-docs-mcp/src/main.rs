//! Entry point for the `sdk-docs-mcp` stdio MCP server.

mod drift;
mod index;
mod server;

use crate::server::SdkDocsServer;
use rmcp::{ServiceExt, transport::stdio};
use sdk_mcp_core::{SdkStore, resolve_sdk_root};
use std::{path::PathBuf, sync::Arc};
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	// MCP stdio reserves stdout strictly for JSON-RPC frames; logs go to
	// stderr.
	tracing_subscriber::fmt()
		.with_env_filter(EnvFilter::from_default_env())
		.with_writer(std::io::stderr)
		.with_ansi(false)
		.init();

	let cli_root = parse_sdk_root_arg(std::env::args().skip(1));
	let root = resolve_sdk_root(cli_root.as_deref())?;
	tracing::info!(sdk_root = %root.display(), "starting sdk-docs-mcp");

	let store = Arc::new(SdkStore::new(root));
	let server = SdkDocsServer::new(store);
	let service = server.serve(stdio()).await?;
	service.waiting().await?;
	Ok(())
}

fn parse_sdk_root_arg(mut args: impl Iterator<Item = String>) -> Option<PathBuf> {
	while let Some(arg) = args.next() {
		if arg == "--sdk-root" {
			return args.next().map(PathBuf::from);
		}
		if let Some(val) = arg.strip_prefix("--sdk-root=") {
			return Some(PathBuf::from(val));
		}
	}
	None
}
