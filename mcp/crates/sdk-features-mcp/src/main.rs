//! Entry point for `sdk-features-mcp`.

mod checker;
mod resolver;
mod server;
mod validator;

use crate::server::{SdkFeaturesServer, resolve_root};
use rmcp::ServiceExt;
use sdk_mcp_core::SdkStore;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
	tracing_subscriber::fmt()
		.with_env_filter(EnvFilter::from_default_env())
		.with_writer(std::io::stderr)
		.without_time()
		.init();

	let cli_root = parse_sdk_root_arg();
	let sdk_root = resolve_root(cli_root.as_deref())?;
	let store = SdkStore::new(sdk_root);
	let service = SdkFeaturesServer::new(store)
		.serve(rmcp::transport::stdio())
		.await?;
	service.waiting().await?;
	Ok(())
}

fn parse_sdk_root_arg() -> Option<PathBuf> {
	let mut args = std::env::args().skip(1);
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
