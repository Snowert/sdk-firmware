pub mod server;

pub use server::{DnsConfig, run_dns};

#[cfg(test)]
mod tests;
