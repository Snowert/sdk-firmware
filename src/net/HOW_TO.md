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
- [`crate::net::http::parse_request`] validates the request line and headers, returns borrowed
  method/path/query/body fields, and rejects ambiguous content lengths and transfer encodings.
- This module has no Espressif/vendor dependency at all — only `embassy-net`/`embassy-time`/
  `heapless` — so it works with any `embassy-net` driver, not just `wifi-ap`/esp-radio.
- Product routes and their behavior remain firmware-owned. The optional sequential server provides
  a bounded connection lifecycle, while each firmware implements only its request handler.

## How

1. Enable the feature:

   ```toml
   sdk-firmware = { path = "...", features = ["net-http"] }
   ```

2. Per accepted connection:

   ```rust
  use sdk_firmware::net::http::{parse_request, read_request, send_response, HEADER_OK_TEXT, HEADER_NOT_FOUND, RequestError};
   use embassy_time::Duration;

   let mut buffer = [0u8; 1024];
   match read_request(&mut socket, &mut buffer, Duration::from_secs(5)).await {
       Ok(length) => {
             if parse_request(&buffer[..length])
               .is_ok_and(|request| request.method == "GET" && request.path == "/")
             {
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
- `form_value` requires `Content-Type: application/x-www-form-urlencoded`, decodes keys and values,
  and rejects duplicate/malformed fields. Use `form_value_parsed` when a `ParsedRequest` is already
  available in a `net-http-server::Handler`, avoiding a second request parse. Both helpers accept
  percent-encoded UTF-8 and apply fixed-capacity bounds; apply application-specific validation after
  decoding.
- Pair with the `metrics` module's [`crate::metrics::write_counter`]/[`crate::metrics::Counter`]
  to track requests/errors, and [`HEADER_OK_METRICS`] to serve them.

## Sequential HTTP server

Enable `net-http-server` for a fixed-memory server that accepts one connection at a time. A stalled
client is bounded by the configured idle timeout. The caller selects request, response, socket RX,
and socket TX buffer sizes in the server task's future; this API intentionally does not spawn tasks
or allocate a connection pool.

```toml
sdk-firmware = { path = "...", features = ["net-http-server"] }
```

```rust,ignore
use core::future::Future;
use sdk_firmware::net::http::{
  server::{serve, not_found, Handler, ParsedRequest, Response, ServerConfig},
  HEADER_OK_TEXT,
};

struct Routes;

impl Handler for Routes {
  async fn handle<'a>(
    &'a mut self,
    request: ParsedRequest<'a>,
    _response_body: &'a mut [u8],
  ) -> Response<'a> {
    if request.method == "GET" && request.path == "/" {
      Response { header: HEADER_OK_TEXT, body: b"ready" }
    } else {
      not_found()
    }
  }
}

serve::<_, 1024, 256, 1024, 1024>(stack, ServerConfig::default(), Routes).await;
```

Handlers can await coordinator acknowledgements, including durable configuration commits. Keep
route policy, serialization, and static UI assets in the firmware. Each response closes before the
next connection; use separate bounded services if the product needs concurrent clients.

## Streaming responses & read-only web assets (AWBP)

Enable `net-http-assets` alongside `storage-partitions` to serve a gzipped web UI from a
`readonly` flash data partition (default label `web`, packed as `AWBP` v1) without embedding
assets in `.rodata` via `include_bytes!` or holding the UI in SRAM.

```toml
sdk-firmware = { path = "...", features = ["net-http-assets", "storage-partitions"] }
```

```rust,ignore
use sdk_firmware::{
  net::http::{
    HEADER_NOT_FOUND, HEADER_SERVICE_UNAVAILABLE, ParsedRequest,
    server::{ResponseSender, ServerConfig, StreamingHandler, serve_streaming},
    web_assets::{WebAssetError, find_web_asset},
  },
  storage::{FlashWebAssetReader, WEB_ASSETS_PARTITION},
};

impl StreamingHandler for Routes {
  async fn handle<'a, 'sock>(
    &'a mut self,
    request: ParsedRequest<'a>,
    response_body: &'a mut [u8],
    sender: ResponseSender<'a, 'sock>,
  ) where
    'sock: 'a,
  {
    let Ok(mut reader) = FlashWebAssetReader::open(flash, table, WEB_ASSETS_PARTITION) else {
      let _ = sender.send(HEADER_SERVICE_UNAVAILABLE, b"Web assets unavailable").await;
      return;
    };
    match find_web_asset(&mut reader, request.path) {
      Ok(entry) => {
        let _ = sender.send_web_asset_entry(&mut reader, entry, response_body).await;
      }
      Err(WebAssetError::NotFound) => {
        let _ = sender.send(HEADER_NOT_FOUND, b"Not found").await;
      }
      Err(_) => {
        let _ = sender.send(HEADER_SERVICE_UNAVAILABLE, b"Web assets unavailable").await;
      }
    }
  }
}
```

Declare `[package.metadata.sdk]` and `[package.metadata.sdk.web]` in the firmware `Cargo.toml` to
build, gzip, validate the `readonly` flag, and package the firmware + web pack into one `.fwpack`
(`AFWB` v1) archive with `cargo sdk-flash pack` / `cargo sdk-flash deploy`.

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

## NTP client

Enable `net-ntp` for a bounded NTPv4 exchange over a caller-owned UDP socket. The firmware chooses
the server IP, schedules retries, and writes the returned UTC value to its RTC. The request uses an
approximate current UTC timestamp to select the correct 32-bit NTP era; the response's source,
version, mode, stratum, originate timestamp, and transmit timestamp are validated.

```toml
sdk-firmware = { path = "...", features = ["net-ntp"] }
```

```rust,ignore
use embassy_net::{Ipv4Address, udp::{PacketMetadata, UdpSocket}};
use embassy_time::Duration;
use sdk_firmware::net::ntp::{UtcTimestamp, query};

let mut rx_metadata = [PacketMetadata::EMPTY; 1];
let mut tx_metadata = [PacketMetadata::EMPTY; 1];
let mut rx_buffer = [0; 128];
let mut tx_buffer = [0; 128];
let mut socket = UdpSocket::new(stack, &mut rx_metadata, &mut rx_buffer, &mut tx_metadata, &mut tx_buffer);
socket.bind(0)?;
let utc = query(
  &mut socket,
  (Ipv4Address::new(129, 6, 15, 28), 123),
  UtcTimestamp { unix_seconds: approximate_unix_seconds, milliseconds: 0 },
  Duration::from_secs(3),
).await?;
rtc.set_utc(utc).await?;
```

NTP is unauthenticated. Restrict server selection to a trusted network and keep clock-validity,
retry, and time-correction policy in the firmware.
