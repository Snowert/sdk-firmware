//! Concurrent access-point and station interface setup.

use super::{
	ApConfig, ApError, DEFAULT_MAX_TX_POWER_QUARTER_DBM, DEFAULT_WIFI_RX_QUEUE_SIZE,
	DEFAULT_WIFI_TX_QUEUE_SIZE,
};
use embassy_net::{Config, Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4};
use esp_radio::wifi::{
	AuthenticationMethodConfig, Config as WifiConfig, ControllerConfig, Interface, WifiController,
	ap::AccessPointConfig, sta::StationConfig,
};

/// Credentials used by the station interface when joining an upstream network.
#[derive(Clone, Copy)]
pub struct StationCredentials<'a> {
	/// Upstream Wi-Fi network name.
	pub ssid: &'a str,
	/// WPA2-Personal passphrase.
	pub password: &'a str,
}

/// AP and optional upstream station configuration.
#[derive(Clone, Copy)]
pub struct ApStationConfig<'a> {
	/// Local setup/control access point.
	pub ap: ApConfig<'a>,
	/// Upstream network to join at startup, if credentials are available.
	pub station: Option<StationCredentials<'a>>,
}

/// Both network interfaces and the shared radio controller.
pub struct ApStationInterfaces {
	/// Local access-point stack, typically used for setup and recovery.
	pub ap_stack: Stack<'static>,
	/// Access-point network runner.
	pub ap_runner: Runner<'static, Interface>,
	/// Upstream station stack, configured for DHCPv4.
	pub station_stack: Stack<'static>,
	/// Station network runner.
	pub station_runner: Runner<'static, Interface>,
	/// Controller shared by both Wi-Fi interfaces.
	pub controller: WifiController<'static>,
}

/// Starts simultaneous AP and station interfaces and their independent IP
/// stacks.
///
/// The AP is available regardless of station credentials or connection state.
/// This function configures the radio and stack resources only; callers own
/// runner tasks, DHCP, DNS, credential persistence, connection/retry policy,
/// and status reporting. Both resource blocks must be static and sized for the
/// firmware's socket requirements.
pub fn start_ap_station(
	wifi: esp_hal::peripherals::WIFI<'static>,
	ap_resources: &'static mut StackResources<8>,
	station_resources: &'static mut StackResources<8>,
	config: ApStationConfig<'_>,
) -> Result<ApStationInterfaces, ApError> {
	start_ap_station_with_hostname(wifi, ap_resources, station_resources, config, None)
}

/// Starts AP/station interfaces and advertises an optional hostname to the
/// upstream DHCP server as option 12.
///
/// The existing [`start_ap_station`] API leaves the DHCP hostname unset. Use
/// this variant when a product hostname is configurable and the local router
/// should be given that name for its DNS/lease table.
///
/// # Arguments
/// * `wifi` - Wi-Fi radio peripheral owned by the application.
/// * `ap_resources` - Static AP stack resources.
/// * `station_resources` - Static upstream station stack resources.
/// * `config` - SSID, AP addressing, and optional station credentials.
/// * `station_hostname` - Optional single hostname label sent as DHCP option
///   12.
///
/// # Errors
/// Returns [`ApError::InvalidHostname`] if the station name does not fit the
/// DHCP hostname field, or another [`ApError`] if the radio configuration
/// fails.
pub fn start_ap_station_with_hostname(
	wifi: esp_hal::peripherals::WIFI<'static>,
	ap_resources: &'static mut StackResources<8>,
	station_resources: &'static mut StackResources<8>,
	config: ApStationConfig<'_>,
	station_hostname: Option<&str>,
) -> Result<ApStationInterfaces, ApError> {
	let ap_ssid = config
		.ap
		.ssid
		.try_into()
		.map_err(|_| ApError::InvalidCredentials)?;
	let ap_password = config
		.ap
		.password
		.try_into()
		.map_err(|_| ApError::InvalidCredentials)?;
	let ap_config = AccessPointConfig::default()
		.with_ssid(ap_ssid)
		.with_authentication(AuthenticationMethodConfig::Wpa2Personal(ap_password));

	let station_config = match config.station {
		Some(credentials) => {
			let ssid = credentials
				.ssid
				.try_into()
				.map_err(|_| ApError::InvalidCredentials)?;
			let password = credentials
				.password
				.try_into()
				.map_err(|_| ApError::InvalidCredentials)?;
			StationConfig::default()
				.with_ssid(ssid)
				.with_authentication(AuthenticationMethodConfig::Wpa2Personal(password))
		}
		None => StationConfig::default(),
	};
	let radio_config = WifiConfig::AccessPointStation(station_config, ap_config);
	let mut controller = WifiController::new(
		wifi,
		ControllerConfig::default()
			.with_tx_queue_size(DEFAULT_WIFI_TX_QUEUE_SIZE)
			.with_rx_queue_size(DEFAULT_WIFI_RX_QUEUE_SIZE)
			.with_initial_config(radio_config),
	)
	.map_err(|_| ApError::ControllerInit)?;
	let _ = controller.set_max_tx_power(DEFAULT_MAX_TX_POWER_QUARTER_DBM);

	let ap_net_config = Config::ipv4_static(StaticConfigV4 {
		address: Ipv4Cidr::new(config.ap.address, config.ap.prefix_len),
		gateway: None,
		dns_servers: heapless::Vec::new(),
	});
	let (ap_stack, ap_runner) = embassy_net::new(
		Interface::access_point(),
		ap_net_config,
		ap_resources,
		config.ap.seed,
	);
	let station_seed = config.ap.seed ^ 0x0053_5441_5449_4f4e;
	let mut dhcp_config = embassy_net::DhcpConfig::default();
	dhcp_config.hostname = station_hostname
		.map(|hostname| hostname.try_into().map_err(|_| ApError::InvalidHostname))
		.transpose()?;
	let (station_stack, station_runner) = embassy_net::new(
		Interface::station(),
		Config::dhcpv4(dhcp_config),
		station_resources,
		station_seed,
	);

	Ok(ApStationInterfaces {
		ap_stack,
		ap_runner,
		station_stack,
		station_runner,
		controller,
	})
}
