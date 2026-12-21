# Wi-Fi (AP and provisioning) — HOW TO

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
      hostname: Some("my-firmware"),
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

## AP + station provisioning

Enable `wifi-ap-sta` for simultaneous AP and DHCP station stacks. Add
`wifi-provisioning-manager` when the firmware also needs serialized scan/connect/reset operations
and the existing validated credential store. The manager owns the radio controller; keep it in one
task and send requests to that task over an application-owned bounded channel.

```toml
sdk-firmware = { path = "...", features = ["wifi-provisioning-manager", "wifi-ap-dns", "chip-esp32s3"] }
```

```rust,ignore
use embassy_net::StackResources;
use embassy_time::Duration;
use sdk_firmware::wifi::access_point::{
  AccessPointStationManager, ApConfig, ApStationConfig, start_ap_station_with_hostname,
};

let setup = ApStationConfig {
  ap: ApConfig {
    ssid: "product-setup",
    password: unique_device_password,
    hostname: Some("device"),
    address: Ipv4Address::new(192, 168, 4, 1),
    prefix_len: 24,
    seed: 0x1234_5678_9abc_def0,
  },
  station: None,
};
let interfaces = start_ap_station_with_hostname(
  peripherals.WIFI,
  ap_resources,
  station_resources,
  setup,
  Some("product-setup"),
)?;
let mut manager = AccessPointStationManager::new(
  interfaces,
  &setup,
  credential_store,
  Duration::from_secs(20),
)?;
let network_parts = manager.take_network_parts().expect("network parts are available once");
spawn_network_runners(network_parts.ap_runner, network_parts.station_runner);
// Run this after the station runner starts so DHCP can complete.
let status = manager.connect_saved().await?;
```

`connect` validates and persists `WifiCredentials` before attempting station DHCP. `reset` erases
the credential store and restores setup-only AP mode. `scan` returns at most
`MAX_SCAN_RESULTS` bounded records. `refresh_status` lets the owner update status after a link
event or periodic poll. Keep the AP and station runners alive; `take_network_parts` is one-shot and
returns both stacks/runners for the application's DHCP, DNS, HTTP, and network tasks.

To announce a product hostname to the upstream DHCP server, use
`start_ap_station_with_hostname(..., Some("device-name"))`. The `wifi-ap-sta` feature enables
`embassy-net/dhcpv4-hostname`, and the name is sent as DHCPv4 option 12. Whether clients can then
resolve that label (or a router-specific fully qualified name) depends on the home router's DNS
service; this helper does not configure the router's DNS records.

If the firmware uses one exclusive flash owner for multiple partitions, construct the manager with
`credential_store: None` and serialize credential operations through that owner. Validate and save
credentials first, then call `connect_after_persist`; after clearing credentials externally, call
`restore_setup_only_mode`. These methods keep radio state transitions in the manager without
retaining a second mutable flash-partition borrow.

The manager does not choose setup SSIDs/passwords, run DHCP/DNS/HTTP tasks, or log secrets. Do not
ship a shared default setup password. The firmware remains responsible for its credential-entry
UX, authorization policy, and retry cadence.

Use a unicast DNS name such as `device` for this responder. The `.local` suffix is
reserved for multicast DNS (mDNS); this DNS task answers unicast requests sent to the AP's DNS
address advertised by DHCP.

`ApConfig::hostname` configures the AP's local DNS responder. The optional
`station_hostname` passed to `start_ap_station_with_hostname` is sent separately as DHCP option
12. A home router may publish that station name in its own DNS service, but the SDK cannot require
that behavior or choose the router's local domain for it.
