# Wi-Fi (access point) — HOW TO

## When to use it

Any firmware that should host its own local WPA2-Personal Wi-Fi network (no upstream router or
Internet needed) and serve an IP stack over it — e.g. to expose the `net-http` module's HTTP
server for local configuration/control.

## Why

- [`crate::wifi::access_point::start_ap`] wraps the esp-radio + `embassy-net` bring-up sequence (controller
  creation, static IPv4 config, stack construction) that every AP-mode firmware needs, so it isn't
  copy-pasted and re-debugged per project.
- It only brings the link up: DHCP serving, HTTP, and any other protocol are deliberately left to
  the firmware (see the `net-http` module for a ready-made HTTP helper), so this module stays a
  thin, reusable building block instead of an opinionated framework.
- Works on any chip `esp-radio` supports — pick the matching `chip-*` feature, nothing here is
  esp32s3-specific.

## How

1. Enable the feature:

   ```toml
   sdk-firmware = { path = "...", features = ["wifi-ap", "chip-esp32s3"] }
   ```

2. Bring the AP up once, early in boot:

   ```rust
  use sdk_firmware::wifi::access_point::{start_ap, ApConfig};
   use embassy_net::{Ipv4Address, StackResources};
   use static_cell::StaticCell;

   static RESOURCES: StaticCell<StackResources<8>> = StaticCell::new();
   let resources = RESOURCES.init(StackResources::new());

   let config = ApConfig {
       ssid: "MyFirmware",
       password: "at-least-8-chars",
       hostname: Some("my-firmware.local"),
       address: Ipv4Address::new(192, 168, 4, 1),
       prefix_len: 24,
       seed: 0x1234_5678_9abc_def0,
   };
   let dns = config.dns_config();
   let (stack, runner, controller) = start_ap(
       peripherals.WIFI,
       resources,
       config,
   )?;
   ```

3. Spawn the `embassy-net` runner task and the controller's own event loop as your runtime
   requires, then build your DHCP responder and HTTP server (or anything else) on top of `stack`.

4. To let clients resolve the hostname, enable `wifi-ap-dns`, configure the DHCP responder to
   advertise `stack`'s address as the DNS server, then spawn the responder:

   ```rust
   use sdk_firmware::wifi::access_point::run_dns;

   spawner.spawn(dns_task(stack, dns.expect("hostname is configured")))?;
   ```

   `dns_task` should await `run_dns(stack, dns)`. The hostname is optional; clients can always
   reach the AP directly through `ApConfig::address`.

## Notes

- `resources` must be `'static` (a `StaticCell`, or a guarded `static mut`) and sized for the
  maximum number of concurrent sockets the firmware needs — it is not grown at runtime, matching
  the "no unbounded allocation" rule for network buffers.
- `ApConfig::ssid`/`password` are validated against esp-radio's bounded string capacity
  (32/64 bytes); [`ApError::InvalidCredentials`] tells you if they don't fit.
