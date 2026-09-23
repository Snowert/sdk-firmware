# Net (HTTP, DHCP) — HOW TO

## When to use it

Any firmware that needs to serve HTTP requests (a control page, a `/metrics` endpoint, a REST-ish
API, ...) over `embassy-net`, with fixed-size buffers and no heap allocation in the request path.

## Why

- Parsing HTTP requests correctly (partial reads, `Content-Length`, malformed input, slow/stalled
  clients) is easy to get wrong; [`crate::net::http::read_request`] handles all of that against a
  caller-supplied fixed-size buffer, so a connection can never grow memory usage unbounded.
- [`crate::net::http::send_response`] handles the bounded, chunked write loop (`Content-Length`
  computed for you) so responses aren't cut short on a small TX buffer.
- This module has no Espressif/vendor dependency at all — only `embassy-net`/`embassy-time`/
  `heapless` — so it works with any `embassy-net` driver, not just `wifi-ap`/esp-radio.
- Routing is deliberately **not** implemented here: every firmware's routes differ, so this stays
  a small, reusable primitive instead of a framework. Parse `method`/`path`/body from the bytes
  [`read_request`] returns yourself, then dispatch.

## How

1. Enable the feature:

   ```toml
   sdk-firmware = { path = "...", features = ["net-http"] }
   ```

2. Per accepted connection:

   ```rust
   use sdk_firmware::net::http::{read_request, send_response, HEADER_OK_TEXT, HEADER_NOT_FOUND, RequestError};
   use embassy_time::Duration;

   let mut buffer = [0u8; 1024];
   match read_request(&mut socket, &mut buffer, Duration::from_secs(5)).await {
       Ok(length) => {
           let request = core::str::from_utf8(&buffer[..length]).unwrap_or_default();
           if request.starts_with("GET / ") {
               send_response(&mut socket, HEADER_OK_TEXT, b"hello").await?;
           } else {
               send_response(&mut socket, HEADER_NOT_FOUND, b"not found").await?;
           }
       }
       Err(RequestError::Timeout) => { /* respond 408 or just drop the connection */ }
       Err(_) => { /* respond 400 or just drop the connection */ }
   }
   ```

## Notes

- The `HEADER_*` constants cover the common status lines; define more in the same firmware with
  the same pattern (a status line plus headers, ending right before `Content-Length: `) if you
  need others — [`send_response`] appends the length and body for any of them.
- Size `buffer` for the largest request you intend to accept; oversized requests get
  `RequestError::TooLarge` instead of growing memory.
- Pair with the `metrics` module's [`crate::metrics::write_counter`]/[`crate::metrics::Counter`]
  to track requests/errors, and [`HEADER_OK_METRICS`] to serve them.

## DHCP (access-point networks)

Any `wifi-ap` firmware whose clients should get an IPv4 lease automatically instead of needing a
static address configured by hand.

```toml
sdk-firmware = { path = "...", features = ["net-dhcp"] }
```

```rust
use sdk_firmware::net::dhcp::{run_server, DhcpConfig};

let config = DhcpConfig {
    server: stack_address,       // the AP's own address, e.g. from `ApConfig::address`
    subnet: [255, 255, 255, 0],
    pool_start: 10,              // leases start at server_octets[0..3] + `.10`
    pool_size: 50,               // up to server_octets[0..3] + `.59`
    dns: stack_address,          // advertise the AP itself as DNS, or another resolver
    lease_seconds: 3600,
};

spawner.spawn(dhcp_task(stack, config))?; // task body should `await run_server(stack, config)`
```

`run_server` never returns; run it as its own task. The responder is a single fixed-size
request/response buffer pair (576 bytes each, the minimum DHCP/BOOTP size): it answers `DISCOVER`
and `REQUEST` only, deriving each client's leased host octet deterministically from its MAC
address modulo `pool_size`, so the same client keeps the same address across renewals without a
lease table to store. It is meant for small, closed access-point networks, not as a general
DHCP server.
