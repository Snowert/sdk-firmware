# `sdk-fuzz-mcp`

Token-efficient MCP server for host-side test execution, HTTP fuzz corpus checks, and `StorageCodec` fuzz harnesses.

## Tools

| Tool | Purpose |
| :--- | :--- |
| `sdk_run_host_tests` | Run `cargo +stable test` on a host-testable crate and return compact pass/fail counts. |
| `sdk_fuzz_http_corpus` | Run the malformed HTTP/1.1 corpus against `net::http` parser invariants. |
| `sdk_fuzz_codec_template` | Generate a host round-trip & bit-flip fuzz test for a `StorageCodec` type. |
