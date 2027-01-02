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

Enable `net-http-assets` (Brotli by default via `net-http-assets-brotli`) alongside
`storage-partitions` to serve a compressed web UI from a `readonly` flash data partition (default
label `web`, packed as `AWBP` v1) without embedding assets in `.rodata` via `include_bytes!` or
holding the UI in SRAM. Enable `net-http-assets-gzip` instead (with `default-features = false`)
when targeting gzip-compressed packs, or enable both features to accept either encoding.

Content-hashed static assets (e.g. Angular `main-XXXXXXXX.js`, `styles-XXXXXXXX.css`) served via
`ResponseSender::send_web_asset_entry_cached` automatically receive
`Cache-Control: public, max-age=31536000, immutable` and strong CRC32 `ETag` / `304 Not Modified`
revalidation.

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

Declare `[package.metadata.sdk]` and `[package.metadata.sdk.web]` (with
`compression = "brotli" | "gzip" | "none"`, defaulting to `"brotli"`) in the firmware `Cargo.toml`
to build, compress, validate the `readonly` flag, and package the firmware + web pack into one
`.fwpack` (`AFWB` v1) archive with `cargo sdk-flash pack` / `cargo sdk-flash deploy`.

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

## OpenAPI & dynamic Swagger UI (`AWBP`)

Enable `net-http-openapi` for compile-time static OpenAPI 3.0.3 documentation with zero runtime
allocation or serialization. Add `net-http-swagger` (which enables `net-http-assets`) to stream
the official upstream `swagger-ui-dist` bundle from `resources/swagger/dist` stored in a read-only
`AWBP` flash partition — **zero Swagger bytes in firmware `.rodata`**.

```toml
sdk-firmware = { path = "...", features = ["net-http-server", "net-http-openapi", "net-http-swagger", "storage-partitions"] }
```

### Packaging Swagger UI into flash (`AWBP`)

Option A — merge into the existing `web` partition under `/docs`:

```toml
[package.metadata.sdk.web]
partition = "web"
dist_dir = "resources/web"
swagger = true
swagger_prefix = "/docs" # optional default
```

Option B — pack into a dedicated `readonly` `swagger` partition:

```toml
[package.metadata.sdk.swagger]
partition = "swagger"
prefix = "/docs" # optional default
gzip = true      # optional default
```

You can also pack manually with `sdk_pack_web_assets` (`include_swagger: true`).

### Option 1: Standalone `openapi!` + `wrap`

Use `#[derive(OpenApiSchema)]` on structs or unit-only enums and compose them into a static
`OpenApiDoc`:

```rust,ignore
use sdk_firmware::{OpenApiSchema, openapi};

/// Current LED channel state.
#[derive(OpenApiSchema)]
struct LedState {
  /// Channel index.
  #[openapi(max = 7, example = 0)]
  channel: u8,
  /// Brightness percentage.
  #[openapi(min = 0, max = 100)]
  brightness: u8,
  label: Option<heapless::String<32>>,
}

openapi! {
  static API_DOC = {
    title: "Device API",
    version: "1.0.0",
    // defaults: spec_path: "/openapi.json", docs_path: "/docs"
    tags: [("led", "LED control")],
    paths: {
      "/led/{channel}" => {
        GET {
          tags: ["led"],
          summary: "Get LED state",
          params: { path "channel": integer(min: 0, max: 7) required "Channel index" },
          responses: {
            200 => ("LED state", "application/json", schema: LedState),
            404 => ("Not found"),
          },
        },
      },
    },
  };
}

// Built-in `/openapi.json` (and `<docs_path>/openapi.json`) route on `serve`:
serve_with_openapi::<_, 1024, 512, 1024, 1024>(stack, ServerConfig::default(), &API_DOC, my_handler).await;
// Or wrap manually with `API_DOC.wrap(my_handler)` / `API_DOC.wrap_streaming(my_handler)`.
```

### Built-in Swagger UI routes (zero boilerplate)

When `net-http-swagger` is enabled, implement `SwaggerAssets` and call
`serve_streaming_with_swagger` (or `API_DOC.wrap_streaming_with_swagger(handler)`) to get built-in
`/openapi.json`, `<docs_path>/openapi.json`, `<docs_path>` → `<docs_path>/` redirect, and
`<docs_path>/*` `AWBP` flash streaming automatically (the flash partition is opened only on Swagger
requests):

```rust,ignore
use sdk_firmware::{
  net::http::{
    openapi::SwaggerAssets,
    server::{ServerConfig, serve_streaming_with_swagger},
  },
  storage::{FlashWebAssetReader, WEB_ASSETS_PARTITION},
};

impl SwaggerAssets for MyApp {
  type Reader<'r> = FlashWebAssetReader<'r, 'static> where Self: 'r;

  fn open_swagger_reader(&mut self) -> Option<Self::Reader<'_>> {
    FlashWebAssetReader::open(&mut self.flash, &mut self.table, WEB_ASSETS_PARTITION).ok()
  }
}

serve_streaming_with_swagger::<_, 1024, 512, 1024, 1024>(
  stack,
  ServerConfig::default(),
  &API_DOC,
  my_app,
).await;
```

You can also wire Swagger directly inside `openapi_router!` (`streaming router` only) and
optionally add `include_builtin_routes: true` so `GET /openapi.json` and `GET /docs` appear in the
generated OpenAPI JSON itself:

```rust,ignore
openapi_router! {
  pub streaming router DeviceRouter for MyApp {
    title: "Device API",
    version: "1.0.0",
    include_builtin_routes: true,
    swagger: MyApp::open_swagger_reader,
    routes: {
      GET "/ping" => MyApp::ping { summary: "Ping" },
    },
  }
}
```

### Manual streaming Swagger UI from flash

If you prefer explicit control inside a `StreamingHandler`, call `try_send_with_assets` with a
`FlashWebAssetReader` opened on `WEB_ASSETS_PARTITION` (merged mode) or `SWAGGER_ASSETS_PARTITION`
(dedicated partition):

```rust,ignore
use sdk_firmware::{
  net::http::{
    HEADER_NOT_FOUND, HEADER_SERVICE_UNAVAILABLE, ParsedRequest,
    openapi::SwaggerServeResult,
    server::{ResponseSender, StreamingHandler},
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
    match API_DOC.try_send_with_assets(&mut reader, &request, response_body, sender).await {
      Ok(SwaggerServeResult::Served) => return,
      Ok(SwaggerServeResult::AssetNotFound) => {
        let _ = sender.send(HEADER_NOT_FOUND, b"Not found").await;
        return;
      }
      Ok(SwaggerServeResult::NotMatched) => { /* dispatch application routes */ }
      Err(_) => {
        let _ = sender.send(HEADER_SERVICE_UNAVAILABLE, b"Swagger unavailable").await;
        return;
      }
    }
  }
}
```

### Option 2: Unified `openapi_router!` (zero route/doc drift)

Declare routes and OpenAPI metadata together. Supports both buffered (`router`) and streaming
(`streaming router`) handlers and automatically extracts `{param}` path segments:

```rust,ignore
use sdk_firmware::openapi_router;

openapi_router! {
  pub router DeviceRouter for DeviceApp {
    title: "Device API",
    version: "1.0.0",
    routes: {
      GET "/health" => DeviceApp::health {
        summary: "Health check",
        responses: { 200 => ("OK", "text/plain") },
      },
      GET "/led/{channel}" => DeviceApp::get_led {
        summary: "Get LED state",
        params: { path "channel": integer required "Channel index" },
        responses: { 200 => ("LED state", "application/json", schema: LedState) },
      },
    },
    fallback: DeviceApp::fallback,
  }
}
```

### Static runtime guarantees & OpenAPI 3.0.3 coverage

- Supports full OpenAPI 3.0.3 directly in `openapi!` and `openapi_router!`:
  - `info` (`contact`, `license`, `terms_of_service`, `info_extensions`), `external_docs`,
    `servers` (with variables), `tags` (with `external_docs`), `TRACE` method, `default`/`1XX..5XX`
    responses, path-item shared `params`/`summary`/`description`/`servers`.
  - `security_schemes` / `components.security_schemes` (`http`, `api_key`, `oauth2`,
    `open_id_connect`) and global or per-operation `security` (including `security: []` override).
  - `cookie`/`path`/`query`/`header` parameters (`style`, `explode`, `deprecated`,
    `allow_empty_value`, `allow_reserved`, `example`, `examples`, `ref`).
  - Multi-content-type `request_body` and `responses` with `encoding`, `headers`, `links`,
    `callbacks`, and reusable `components` (`schemas`, `parameters`, `responses`, `request_bodies`,
    `headers`, `examples`, `links`, `callbacks`), plus `x-*` vendor `extensions`.
  - Schemas: `nullable`, `default`, `pattern`, `read_only`, `write_only`, `deprecated`,
    `exclusive_min`/`exclusive_max`, `multiple_of`, `min_items`/`max_items`/`unique_items`,
    `map(...)`/`additional_properties`, `one_of`/`any_of`/`all_of`/`not`, `discriminator`, and
    `#[derive(OpenApiSchema)]` for structs, unit enums, externally tagged data enums, and
    internally tagged enums (`#[openapi(tag = "...")]`).
  - Compile-time drift checks reject duplicate `(METHOD, path)`, duplicate `operation_id`,
    mismatched `path "<name>"` parameters vs `{param}` placeholders, undeclared security schemes,
    dangling `#/components/...` `$ref`s, invalid status codes, and extensions missing the `x-`
    prefix.
- The generated OpenAPI 3.0.3 JSON lives in `.rodata` as `&'static [u8]` (constructed at compile
  time via byte literals or `const` byte concatenation when composing `OpenApiSchema` constants).
- Official `swagger-ui-dist` (`resources/swagger/dist`, pinned v5.18.2, Apache-2.0) is NEVER
  compiled into `.rodata` — it is gzipped into an `AWBP` read-only flash partition and streamed in
  chunks through the caller's scratch buffer.
- `OpenApiDoc::match_request` serves the JSON spec at both `spec_path` (default `/openapi.json`)
  and `<docs_path>/openapi.json`, and `try_send_with_assets` issues a `302 Found` redirect from
  `<docs_path>` to `<docs_path>/` so relative asset URLs resolve cleanly.
- Without `net-http-server`, use `API_DOC.try_send(&mut socket, &request).await?` or
  `API_DOC.match_request(&request)` directly in any `net-http` loop.
- No heap allocation, no `alloc`, no `format!`, and no `esp-*` dependencies are used.

## Streaming HTTP/HTTPS client (`net-http-client` / `net-http-client-tls`)

Enable `net-http-client` for a bounded, allocation-free HTTP/1.1 streaming client with DNS
resolution, `Content-Length` and `Transfer-Encoding: chunked` decoding, and bounded redirect
following (`301`/`302`/`303`/`307`/`308`). Add `net-http-client-tls` for TLS 1.3 via
`embedded-tls` using caller-supplied record buffers.

```toml
sdk-firmware = { path = "...", features = ["net-http-client-tls"] }
```

- Plaintext `http://` URLs are rejected unless `HttpClientConfig::allow_insecure_http` is set to
  `true`.
- Redirects that attempt to downgrade from `https://` to `http://` are always rejected with
  `HttpClientError::RedirectDowngradeNotAllowed`.
- Recommended TLS buffers: `RECOMMENDED_TLS_READ_BUF_LEN` (16640 bytes) for `read_record` and
  `RECOMMENDED_TLS_WRITE_BUF_LEN` (4096 bytes) for `write_record`.
- Use `PinnedCaProvider` with a DER-encoded X.509 CA certificate for server verification. In
  `no_std` builds without `alloc`, `embedded-tls`'s `rustpki` verifier validates ECDSA P-256
  certificates.
- Header values passed via `extra_headers` (such as `Authorization`) are never logged.
- Pair with `ota-http` (see [`src/ota/HOW_TO.md`](../ota/HOW_TO.md)) for end-to-end signed HTTPS
  firmware updates.

## mDNS responder (`net-mdns`)

Enable `net-mdns` for an allocation-free RFC 6762 IPv4 mDNS responder (`224.0.0.251:5353`) that
advertises `<hostname>` on any `embassy-net` stack and supports live hostname changes
without rebooting:

```rust
use sdk_firmware::net::mdns::{DEFAULT_TTL_SECONDS, MdnsHostname, run_mdns};
use static_cell::StaticCell;

static HOSTNAME: StaticCell<MdnsHostname> = StaticCell::new();
let hostname = HOSTNAME.init(MdnsHostname::new("aube")?);

// Inside an Embassy task:
run_mdns(station_stack, hostname, DEFAULT_TTL_SECONDS).await;

// Later, when the user renames the device:
let _ = hostname.set("chambre"); // Triggers an unsolicited mDNS announcement automatically
```

- `MdnsHostname::set` strips optional trailing `.`, lowercases ASCII letters, and
  validates single-label names (1–32 ASCII letters, digits, or interior hyphens).
- Share `MdnsHostname::write_to` with `sdk_firmware::wifi::access_point::run_dns_dynamic` so the
  same live hostname immediately drives both AP unicast DNS and station mDNS.
- `net-mdns` enables `embassy-net/multicast` automatically and has no `esp-*` dependency.

## TLS certificate lifecycle (`net-tls-cert`)

Enable `net-tls-cert` for pure-Rust, zero-allocation ECDSA P-256 X.509 v3 certificate management:
self-signed generation, hot hostname re-signing, custom PEM/DER upload with cryptographic key-cert
matching, gated rotation (refused while a custom certificate is active), reset back to self-signed,
and CRC32-protected binary encoding (`ATLS` v1).

```rust
use sdk_firmware::net::tls_cert::{TlsCertError, TlsCertRecord};

let mut cert = TlsCertRecord::generate_self_signed(
    key_entropy,
    serial_entropy,
    "aube",
    &[[192, 168, 4, 1]],
    boot_utc,
)?;

// Hot hostname change (no-op when custom cert is active):
let _updated = cert.resign_for_hostname(serial_entropy, "chambre", &[[192, 168, 4, 1]], utc_now)?;

// RTC/NTP/browser clock sync (anchors provisional window or renews < 30 days):
let _renewed = cert.sync_clock(serial_entropy, "chambre", &[[192, 168, 4, 1]], utc_now)?;

// Upload custom PEM/DER (verified against ECDSA P-256 key):
let mut custom = TlsCertRecord::install_custom(cert_pem, key_pem)?;
assert_eq!(
    custom.rotate(new_key, serial_entropy, "chambre", &[], Some(utc_now)),
    Err(TlsCertError::CustomCertificateActive)
);
```

- **Two-phase validity policy (≤ 398 days)**: before UTC sync, self-signed certificates use a
  395-day provisional window; once RTC/NTP/browser time arrives, `sync_clock` re-signs to
  `[now - 24h, now + 365d]` (366 days total).
- Custom certificates are never auto-re-signed or rotated; call `reset_to_self_signed` to remove
  the custom certificate and re-enable rotation.
- Feature flag: `net-tls-cert` (pure host, no `esp-*` or `alloc` dependency).

## HTTPS server (`net-https-server`)

Enable `net-https-server` for a fixed-memory, sequential HTTPS/1.1 server (TLS 1.3 / 1.2) built on
`mbedtls-rs` and `net-tls-cert`. Pair with `mbedtls-rs-sys-esp` in the consuming firmware binary to
enable hardware SHA/AES/RSA acceleration on Espressif chips.

```rust,ignore
use sdk_firmware::net::http::{
    https::{
        HttpsScratch, HttpsServerConfig, SessionGate, Tls, TlsCertProvider,
        serve_http_to_https_redirect, serve_https_streaming,
    },
    server::ServerConfig,
};

// Initialize once after RTOS startup (and after activating `mbedtls_rs_sys_esp::EspAccel` hooks):
let tls = Tls::new(rng)?;
let tls_ref = tls.reference();

// Serve HTTPS on :443 with shared `HttpsScratch` buffers via `SessionGate`
// and hot-reloaded credentials from `TlsCertProvider`:
serve_https_streaming::<_, _, _, 4096, 2048, 1024, 1024>(
    stack,
    tls_ref,
    HttpsServerConfig::default(),
    &session_gate,
    cert_provider,
    handler,
)
.await;

// Optionally redirect plaintext HTTP :80 -> HTTPS :443:
serve_http_to_https_redirect::<_, 512, 512, 512>(stack, ServerConfig::default(), 443, |out| {
    let _ = out.push_str("aube");
})
.await;
```

- While idle on `accept`, zero MbedTLS heap is allocated.
- Implement `SessionGate<REQUEST_BYTES, RESPONSE_BYTES>` (for example over a `Mutex<_, HttpsScratch<_, _>>`)
  to share one scratch buffer set and serialize active TLS sessions across AP and station listeners
  so only one MbedTLS session occupies heap at a time.
- Feature flag: `net-https-server` (pulls `net-http-server`, `net-tls-cert`, `mbedtls-rs`; no
  `esp-*` or logging-backend dependency inside the SDK).
