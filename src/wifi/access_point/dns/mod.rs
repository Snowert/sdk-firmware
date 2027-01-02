pub mod server;

pub use server::{DnsConfig, run_dns, run_dns_dynamic};

#[cfg(test)]
mod tests;
