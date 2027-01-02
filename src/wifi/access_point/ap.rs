//! Wi-Fi access point bring-up (esp-radio) and a static `embassy-net` IPv4
//! stack.
//!
//! Works on any chip `esp-radio` supports (selected via the crate's `chip-*`
//! features). This only brings the interface up; DHCP serving and application
//! protocols are the firmware's responsibility (see [`crate::net::http`] for a
//! bounded HTTP helper).

#[cfg(feature = "wifi-ap-dns")]
use super::dns::DnsConfig;
use embassy_net::{Ipv4Address, Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4};
use esp_radio::wifi::{
	AuthenticationMethodConfig, Config as WifiConfig, ControllerConfig, Interface, WifiController,
	ap::AccessPointConfig,
};

/// Default Wi-Fi TX queue depth (frames) to avoid dropping TCP bursts when two
/// concurrent HTTPS sockets (up to 8 KiB TX buffer each = ~12 segments) share
/// `esp-radio`'s transmit waker alongside AP/DHCP/mDNS traffic.
pub(crate) const DEFAULT_WIFI_TX_QUEUE_SIZE: usize = 24;
/// Default Wi-Fi RX queue depth (frames).
pub(crate) const DEFAULT_WIFI_RX_QUEUE_SIZE: usize = 12;
/// Default max TX power in 0.25 dBm units (`60` = 15.0 dBm), safely below
/// `esp-radio`'s ~65 (~16 dBm) brownout threshold and EU 20 dBm limit.
pub(crate) const DEFAULT_MAX_TX_POWER_QUARTER_DBM: i8 = 60;

/// Access point parameters. `ssid`/`password` must fit in esp-radio's bounded
/// strings (32 and 64 bytes respectively).
#[derive(Clone, Copy)]
pub struct ApConfig<'a> {
	/// Network name broadcast by the access point.
	pub ssid: &'a str,
	/// WPA2-Personal passphrase.
	pub password: &'a str,
	/// Optional local DNS name for the AP. When the `wifi-ap-dns` feature is
	/// enabled, pass [`Self::dns_config`] to [`run_dns`] to let clients
	/// resolve this name to [`Self::address`].
	pub hostname: Option<&'a str>,
	/// Static IPv4 address the AP itself answers on (clients get their address
	/// via the firmware's own DHCP responder).
	pub address: Ipv4Address,
	/// Subnet prefix length (e.g. `24` for a `/24` network) matching
	/// [`Self::address`].
	pub prefix_len: u8,
	/// Random seed for the `embassy-net` stack; any fixed non-zero value works.
	pub seed: u64,
}

#[cfg(feature = "wifi-ap-dns")]
impl<'a> ApConfig<'a> {
	/// Returns the DNS responder configuration for this AP when
	/// [`Self::hostname`] is set.
	pub const fn dns_config(&self) -> Option<DnsConfig<'a>> {
		match self.hostname {
			Some(hostname) => Some(DnsConfig {
				hostname,
				address: self.address,
			}),
			None => None,
		}
	}
}

/// Errors returned by [`start_ap`].
#[derive(Debug)]
pub enum ApError {
	/// `ssid` or `password` did not fit the driver's bounded string capacity.
	InvalidCredentials,
	/// Station DHCP hostname did not fit its bounded string capacity.
	InvalidHostname,
	/// The Wi-Fi controller could not be created with the given configuration.
	ControllerInit,
}

/// Configures esp-radio as a WPA2-Personal access point and builds the
/// `embassy-net` stack for it. `resources` must be a `'static` allocation (e.g.
/// a `static mut` guarded by the caller, or a `StaticCell`) sized for the
/// maximum number of concurrent sockets the firmware needs.
pub fn start_ap(
	wifi: esp_hal::peripherals::WIFI<'static>,
	resources: &'static mut StackResources<8>,
	config: ApConfig<'_>,
) -> Result<
	(
		Stack<'static>,
		Runner<'static, Interface>,
		WifiController<'static>,
	),
	ApError,
> {
	let ssid = config
		.ssid
		.try_into()
		.map_err(|_| ApError::InvalidCredentials)?;
	let password = config
		.password
		.try_into()
		.map_err(|_| ApError::InvalidCredentials)?;

	let wifi_config = WifiConfig::AccessPoint(
		AccessPointConfig::default()
			.with_ssid(ssid)
			.with_authentication(AuthenticationMethodConfig::Wpa2Personal(password)),
	);
	let mut controller = WifiController::new(
		wifi,
		ControllerConfig::default()
			.with_tx_queue_size(DEFAULT_WIFI_TX_QUEUE_SIZE)
			.with_rx_queue_size(DEFAULT_WIFI_RX_QUEUE_SIZE)
			.with_initial_config(wifi_config),
	)
	.map_err(|_| ApError::ControllerInit)?;
	let _ = controller.set_max_tx_power(DEFAULT_MAX_TX_POWER_QUARTER_DBM);

	let net_config = embassy_net::Config::ipv4_static(StaticConfigV4 {
		address: Ipv4Cidr::new(config.address, config.prefix_len),
		gateway: None,
		dns_servers: heapless::Vec::new(),
	});
	let (stack, runner) = embassy_net::new(
		Interface::access_point(),
		net_config,
		resources,
		config.seed,
	);

	Ok((stack, runner, controller))
}
