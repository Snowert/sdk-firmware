//! Serialized AP/station provisioning operations.

use super::{ApStationConfig, ApStationInterfaces};
use crate::storage::{CredentialError, CredentialStore, WifiCredentials};
use embassy_net::{Ipv4Address, Runner, Stack};
use embassy_time::{Duration, TimeoutError, with_timeout};
pub use esp_radio::wifi::PowerSaveMode;
use esp_radio::wifi::{
	AuthenticationMethodConfig, Config as WifiConfig, ConnectionError, DisconnectReason,
	WifiController, WifiError, ap::AccessPointConfig, scan::ScanConfig, sta::StationConfig,
};
use heapless::{String, Vec};

/// Maximum number of networks retained by a scan.
pub const MAX_SCAN_RESULTS: usize = 16;

/// Current connection/provisioning state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiState {
	/// No upstream credentials are active; the setup AP remains available.
	SetupAp,
	/// The manager is attempting to join the configured upstream network.
	Connecting,
	/// The station interface has obtained an IPv4 configuration.
	Connected,
	/// A connection attempt failed and the setup AP has been restored.
	SetupApAfterFailure,
}

/// A bounded result from an upstream Wi-Fi scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
	/// Network name, truncated only if the radio reports an invalid length.
	pub ssid: String<32>,
	/// Received signal strength in dBm.
	pub rssi: i8,
	/// Wi-Fi channel number.
	pub channel: u8,
	/// Whether the network advertises an authentication method.
	pub secured: bool,
}

/// Snapshot of the provisioner's non-secret runtime state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiManagerStatus {
	/// Current connection state.
	pub state: WifiState,
	/// Connected station SSID, if any. Passwords are never included.
	pub ssid: Option<String<32>>,
	/// Station IPv4 address after DHCP succeeds.
	pub station_address: Option<Ipv4Address>,
	/// Most recent bounded scan result.
	pub scan_results: Vec<WifiNetwork, MAX_SCAN_RESULTS>,
}

/// Network stacks and runners that the application must keep running.
pub struct ApStationNetworkParts {
	/// Local AP stack for DHCP, DNS, and HTTP services.
	pub ap_stack: Stack<'static>,
	/// Runner for the AP stack.
	pub ap_runner: Runner<'static, esp_radio::wifi::Interface>,
	/// Station stack for status and outbound connections.
	pub station_stack: Stack<'static>,
	/// Runner for the station stack.
	pub station_runner: Runner<'static, esp_radio::wifi::Interface>,
}

impl WifiManagerStatus {
	fn new() -> Self {
		Self {
			state: WifiState::SetupAp,
			ssid: None,
			station_address: None,
			scan_results: Vec::new(),
		}
	}
}

/// Failure while scanning, connecting, or updating persistent credentials.
#[derive(Debug)]
pub enum WifiManagerError {
	/// The ESP radio rejected an interface configuration or operation.
	Radio,
	/// The ESP radio returned a driver error during configuration or connect.
	RadioDriver(WifiError),
	/// The upstream AP disconnected or rejected the station association.
	Disconnected {
		/// IEEE 802.11 / ESP-IDF disconnect reason reported by the radio.
		reason: DisconnectReason,
		/// Signal strength in dBm at disconnect time.
		rssi: i8,
	},
	/// Scanning or station connection exceeded the configured timeout.
	Timeout,
	/// The station associated, but DHCPv4 did not assign an IPv4 address within
	/// the timeout.
	DhcpTimeout,
	/// A scan operation failed.
	Scan,
	/// No persistent credential store was supplied for this operation.
	StoreUnavailable,
	/// Credential persistence or validation failed.
	Credentials(CredentialError),
}

/// Owns a shared AP/station controller and serializes provisioning operations.
///
/// Keep this value in one Embassy task and send it commands from other tasks
/// through a bounded application-owned channel. The manager itself never logs
/// credentials. The setup AP remains configured when joining or abandoning a
/// station network.
pub struct AccessPointStationManager<'p, 'd> {
	controller: WifiController<'static>,
	station_stack: Stack<'static>,
	ap_stack: Option<Stack<'static>>,
	ap_runner: Option<Runner<'static, esp_radio::wifi::Interface>>,
	station_runner: Option<Runner<'static, esp_radio::wifi::Interface>>,
	credential_store: Option<CredentialStore<'p, 'd>>,
	setup_ssid: String<32>,
	setup_password: String<64>,
	connect_timeout: Duration,
	status: WifiManagerStatus,
	active_credentials: Option<WifiCredentials>,
	station_only: bool,
}

impl<'p, 'd> AccessPointStationManager<'p, 'd> {
	/// Takes ownership of both Wi-Fi interfaces and an optional credential
	/// store.
	///
	/// `setup_ap` must match the AP used to create `interfaces`; it is retained
	/// so failed connection attempts and credential resets can restore setup
	/// access. Persistent credentials are optional, but `connect` and `reset`
	/// report a store error when they cannot fulfill their persistence
	/// contract.
	pub fn new(
		interfaces: ApStationInterfaces,
		setup_ap: &ApStationConfig<'_>,
		credential_store: Option<CredentialStore<'p, 'd>>,
		connect_timeout: Duration,
	) -> Result<Self, WifiManagerError> {
		let ApStationInterfaces {
			ap_stack,
			ap_runner,
			station_stack,
			station_runner,
			controller,
		} = interfaces;
		let mut setup_ssid = String::new();
		setup_ssid
			.push_str(setup_ap.ap.ssid)
			.map_err(|_| WifiManagerError::Radio)?;
		let mut setup_password = String::new();
		setup_password
			.push_str(setup_ap.ap.password)
			.map_err(|_| WifiManagerError::Radio)?;
		Ok(Self {
			controller,
			station_stack,
			ap_stack: Some(ap_stack),
			ap_runner: Some(ap_runner),
			station_runner: Some(station_runner),
			credential_store,
			setup_ssid,
			setup_password,
			connect_timeout,
			status: WifiManagerStatus::new(),
			active_credentials: None,
			station_only: false,
		})
	}

	/// Takes the network stacks and runners for startup as Embassy tasks.
	///
	/// Call once after constructing the manager and keep both runners alive for
	/// as long as the manager is used.
	pub fn take_network_parts(&mut self) -> Option<ApStationNetworkParts> {
		Some(ApStationNetworkParts {
			ap_stack: self.ap_stack.take()?,
			ap_runner: self.ap_runner.take()?,
			station_stack: self.station_stack,
			station_runner: self.station_runner.take()?,
		})
	}

	/// Borrows the current status without exposing stored credentials.
	pub fn status(&self) -> &WifiManagerStatus {
		&self.status
	}

	/// Loads saved credentials and connects, or leaves the device in setup
	/// mode.
	pub async fn connect_saved(&mut self) -> Result<Option<&WifiManagerStatus>, WifiManagerError> {
		let credentials = match self.credential_store.as_mut() {
			Some(store) => store.load().map_err(WifiManagerError::Credentials)?,
			None => return Ok(None),
		};
		let Some(credentials) = credentials else {
			self.status = WifiManagerStatus::new();
			return Ok(None);
		};
		self.connect(credentials).await.map(Some)
	}

	/// Persists validated credentials, then joins the upstream network.
	///
	/// The setup AP remains active on both success and failure. A failed
	/// connection restores the setup-only radio mode before returning.
	pub async fn connect(
		&mut self,
		credentials: WifiCredentials,
	) -> Result<&WifiManagerStatus, WifiManagerError> {
		let credentials =
			WifiCredentials::new(credentials.ssid.as_str(), credentials.password.as_str())
				.map_err(WifiManagerError::Credentials)?;
		let store = self
			.credential_store
			.as_mut()
			.ok_or(WifiManagerError::StoreUnavailable)?;
		store
			.save(&credentials)
			.map_err(WifiManagerError::Credentials)?;
		self.connect_validated(credentials).await
	}

	/// Connects using credentials durably stored by the caller.
	///
	/// This method supports firmware architectures where one task owns the
	/// flash device and serializes access to both application state and Wi-Fi
	/// credentials. The caller must commit `credentials` before calling this
	/// method; the manager validates them again but does not save them itself.
	pub async fn connect_after_persist(
		&mut self,
		credentials: WifiCredentials,
	) -> Result<&WifiManagerStatus, WifiManagerError> {
		let credentials =
			WifiCredentials::new(credentials.ssid.as_str(), credentials.password.as_str())
				.map_err(WifiManagerError::Credentials)?;
		self.connect_validated(credentials).await
	}

	async fn connect_validated(
		&mut self,
		credentials: WifiCredentials,
	) -> Result<&WifiManagerStatus, WifiManagerError> {
		let config = self.station_radio_config(&credentials)?;
		self.status.state = WifiState::Connecting;
		let mut status_ssid = String::new();
		let _ = status_ssid.push_str(credentials.ssid.as_str());
		self.status.ssid = Some(status_ssid);
		self.status.station_address = None;
		if let Err(err) = self.controller.set_config(&config) {
			let _ = self.restore_setup_ap().await;
			return Err(WifiManagerError::RadioDriver(err));
		}
		match with_timeout(self.connect_timeout, self.controller.connect_async()).await {
			Ok(Ok(_)) => {}
			Ok(Err(ConnectionError::Failed(info))) => {
				let _ = self.restore_setup_ap().await;
				return Err(WifiManagerError::Disconnected {
					reason: info.reason,
					rssi: info.rssi,
				});
			}
			Ok(Err(ConnectionError::WifiError(err))) => {
				let _ = self.restore_setup_ap().await;
				return Err(WifiManagerError::RadioDriver(err));
			}
			Ok(Err(_)) => {
				let _ = self.restore_setup_ap().await;
				return Err(WifiManagerError::Radio);
			}
			Err(TimeoutError) => {
				let _ = self.restore_setup_ap().await;
				return Err(WifiManagerError::Timeout);
			}
		}
		match with_timeout(self.connect_timeout, self.station_stack.wait_config_up()).await {
			Ok(()) => {}
			Err(TimeoutError) => {
				let _ = self.restore_setup_ap().await;
				return Err(WifiManagerError::DhcpTimeout);
			}
		}
		let Some(config) = self.station_stack.config_v4() else {
			let _ = self.restore_setup_ap().await;
			return Err(WifiManagerError::Radio);
		};
		self.active_credentials = Some(credentials);
		self.station_only = false;
		self.status.state = WifiState::Connected;
		self.status.station_address = Some(config.address.address());
		Ok(self.status())
	}

	/// Sets the Wi-Fi modem power-saving mode dynamically.
	pub fn set_power_saving(&mut self, mode: PowerSaveMode) -> Result<(), WifiManagerError> {
		self.controller
			.set_power_saving(mode)
			.map_err(WifiManagerError::RadioDriver)
	}

	/// Returns `true` when the radio is currently operating in station-only
	/// mode (setup SoftAP shut down).
	pub fn is_station_only(&self) -> bool {
		self.station_only
	}

	/// Returns `true` when the manager holds active upstream station
	/// credentials from a previous successful connection.
	pub fn has_active_credentials(&self) -> bool {
		self.active_credentials.is_some()
	}

	/// Connects in station-only mode (`WIFI_MODE_STA`, SoftAP disabled) using
	/// credentials already durably persisted by the caller.
	///
	/// Why station-only matters on ESP32-S3:
	/// - `esp-radio`'s modem-sleep (`PowerSaveMode::Minimum`/`Maximum`) only
	///   activates when the radio is in `WIFI_MODE_STA` (not `APSTA`), and
	///   turning off the SoftAP removes beacon airtime sharing with TCP data.
	/// - Pass `restore_ap_on_failure = false` during intermediate boot retry
	///   attempts so `esp-radio` does not tear down and restart the radio
	///   between `APSTA <-> STA` on each retry; pass `true` on the final
	///   attempt so the setup portal (`Aube-Setup`) always comes back on
	///   failure.
	pub async fn connect_station_only_after_persist(
		&mut self,
		credentials: WifiCredentials,
		restore_ap_on_failure: bool,
	) -> Result<&WifiManagerStatus, WifiManagerError> {
		let credentials =
			WifiCredentials::new(credentials.ssid.as_str(), credentials.password.as_str())
				.map_err(WifiManagerError::Credentials)?;
		let config = self.station_only_radio_config(&credentials)?;
		self.status.state = WifiState::Connecting;
		let mut status_ssid = String::new();
		let _ = status_ssid.push_str(credentials.ssid.as_str());
		self.status.ssid = Some(status_ssid);
		self.status.station_address = None;
		if let Err(err) = self.controller.set_config(&config) {
			if restore_ap_on_failure {
				let _ = self.restore_setup_ap().await;
			} else {
				self.station_only = true;
			}
			return Err(WifiManagerError::RadioDriver(err));
		}
		match with_timeout(self.connect_timeout, self.controller.connect_async()).await {
			Ok(Ok(_)) => {}
			Ok(Err(ConnectionError::Failed(info))) => {
				if restore_ap_on_failure {
					let _ = self.restore_setup_ap().await;
				} else {
					self.station_only = true;
				}
				return Err(WifiManagerError::Disconnected {
					reason: info.reason,
					rssi: info.rssi,
				});
			}
			Ok(Err(ConnectionError::WifiError(err))) => {
				if restore_ap_on_failure {
					let _ = self.restore_setup_ap().await;
				} else {
					self.station_only = true;
				}
				return Err(WifiManagerError::RadioDriver(err));
			}
			Ok(Err(_)) => {
				if restore_ap_on_failure {
					let _ = self.restore_setup_ap().await;
				} else {
					self.station_only = true;
				}
				return Err(WifiManagerError::Radio);
			}
			Err(TimeoutError) => {
				if restore_ap_on_failure {
					let _ = self.restore_setup_ap().await;
				} else {
					self.station_only = true;
				}
				return Err(WifiManagerError::Timeout);
			}
		}
		match with_timeout(self.connect_timeout, self.station_stack.wait_config_up()).await {
			Ok(()) => {}
			Err(TimeoutError) => {
				if restore_ap_on_failure {
					let _ = self.restore_setup_ap().await;
				} else {
					self.station_only = true;
				}
				return Err(WifiManagerError::DhcpTimeout);
			}
		}
		let Some(config) = self.station_stack.config_v4() else {
			if restore_ap_on_failure {
				let _ = self.restore_setup_ap().await;
			} else {
				self.station_only = true;
			}
			return Err(WifiManagerError::Radio);
		};
		self.active_credentials = Some(credentials);
		self.station_only = true;
		self.status.state = WifiState::Connected;
		self.status.station_address = Some(config.address.address());
		Ok(self.status())
	}

	/// Transitions an active `APSTA` session to station-only mode using the
	/// stored [`Self::has_active_credentials`], restoring the setup AP if
	/// re-association fails.
	///
	/// Call this *after* an HTTP provisioning response (e.g.
	/// `POST /api/wifi/connect`) has flushed to the AP client, otherwise the
	/// SoftAP disappears before the client receives its `200 OK`.
	pub async fn switch_to_station_only(&mut self) -> Result<&WifiManagerStatus, WifiManagerError> {
		if self.station_only && self.status.state == WifiState::Connected {
			return Ok(self.status());
		}
		let Some(saved) = self.active_credentials.as_ref() else {
			return Err(WifiManagerError::Radio);
		};
		let credentials = WifiCredentials::new(saved.ssid.as_str(), saved.password.as_str())
			.map_err(WifiManagerError::Credentials)?;
		self.connect_station_only_after_persist(credentials, true)
			.await
	}

	/// Reconnects using active credentials in station-only mode (falling back
	/// to the setup AP on failure), or restores the setup AP directly if no
	/// credentials are active.
	pub async fn reconnect_or_restore_setup_ap(
		&mut self,
	) -> Result<&WifiManagerStatus, WifiManagerError> {
		if let Some(saved) = self.active_credentials.as_ref() {
			let credentials = WifiCredentials::new(saved.ssid.as_str(), saved.password.as_str())
				.map_err(WifiManagerError::Credentials)?;
			self.connect_station_only_after_persist(credentials, true)
				.await
		} else {
			self.restore_setup_ap().await?;
			Ok(self.status())
		}
	}

	/// Scans for at most [`MAX_SCAN_RESULTS`] networks.
	pub async fn scan(&mut self) -> Result<&[WifiNetwork], WifiManagerError> {
		let scan = with_timeout(
			self.connect_timeout,
			self.controller
				.scan_async(&ScanConfig::default().with_max(MAX_SCAN_RESULTS)),
		)
		.await;
		let networks = match scan {
			Ok(Ok(networks)) => networks,
			Ok(Err(_)) => return Err(WifiManagerError::Scan),
			Err(TimeoutError) => return Err(WifiManagerError::Timeout),
		};
		self.status.scan_results.clear();
		for network in networks {
			let mut ssid = String::new();
			if ssid.push_str(network.ssid.as_str()).is_err() {
				continue;
			}
			let _ = self.status.scan_results.push(WifiNetwork {
				ssid,
				rssi: network.signal_strength,
				channel: network.channel,
				secured: network.auth_method.is_some(),
			});
		}
		Ok(&self.status.scan_results)
	}

	/// Erases saved credentials and restores the setup-only AP mode.
	pub async fn reset(&mut self) -> Result<&WifiManagerStatus, WifiManagerError> {
		self.credential_store
			.as_mut()
			.ok_or(WifiManagerError::StoreUnavailable)?
			.clear()
			.map_err(WifiManagerError::Credentials)?;
		self.active_credentials = None;
		self.station_only = false;
		self.restore_setup_ap().await?;
		self.status = WifiManagerStatus::new();
		Ok(self.status())
	}

	/// Restores setup-only radio mode after the caller erases credentials.
	///
	/// This does not modify persistent credentials. Use it only after an
	/// external credential repository has successfully cleared them.
	pub async fn restore_setup_only_mode(
		&mut self,
	) -> Result<&WifiManagerStatus, WifiManagerError> {
		self.active_credentials = None;
		self.station_only = false;
		self.restore_setup_ap().await?;
		self.status = WifiManagerStatus::new();
		Ok(self.status())
	}

	/// Refreshes station address/state after a network event or periodic poll.
	pub fn refresh_status(&mut self) -> &WifiManagerStatus {
		if let Some(config) = self.station_stack.config_v4()
			&& self.status.ssid.is_some()
		{
			self.status.state = WifiState::Connected;
			self.status.station_address = Some(config.address.address());
		} else if self.status.state == WifiState::Connected {
			self.status.state = WifiState::SetupApAfterFailure;
			self.status.station_address = None;
		}
		self.status()
	}

	fn station_radio_config(
		&self,
		credentials: &WifiCredentials,
	) -> Result<WifiConfig, WifiManagerError> {
		let setup_ssid = self
			.setup_ssid
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let setup_password = self
			.setup_password
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let station_ssid = credentials
			.ssid
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let station_password = credentials
			.password
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let ap = AccessPointConfig::default()
			.with_ssid(setup_ssid)
			.with_authentication(AuthenticationMethodConfig::Wpa2Personal(setup_password));
		let station = StationConfig::default()
			.with_ssid(station_ssid)
			.with_authentication(AuthenticationMethodConfig::Wpa2Personal(station_password));
		Ok(WifiConfig::AccessPointStation(station, ap))
	}

	fn station_only_radio_config(
		&self,
		credentials: &WifiCredentials,
	) -> Result<WifiConfig, WifiManagerError> {
		let station_ssid = credentials
			.ssid
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let station_password = credentials
			.password
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let station = StationConfig::default()
			.with_ssid(station_ssid)
			.with_authentication(AuthenticationMethodConfig::Wpa2Personal(station_password));
		Ok(WifiConfig::Station(station))
	}

	async fn restore_setup_ap(&mut self) -> Result<(), WifiManagerError> {
		let _ = with_timeout(Duration::from_secs(3), self.controller.disconnect_async()).await;
		let setup_ssid = self
			.setup_ssid
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let setup_password = self
			.setup_password
			.as_str()
			.try_into()
			.map_err(|_| WifiManagerError::Radio)?;
		let ap = AccessPointConfig::default()
			.with_ssid(setup_ssid)
			.with_authentication(AuthenticationMethodConfig::Wpa2Personal(setup_password));
		// Keep `WIFI_MODE_APSTA` active so `esp-radio` does not stop and
		// restart the radio between retries (which drops the AP and stalls
		// reconnects).
		self.controller
			.set_config(&WifiConfig::AccessPointStation(
				StationConfig::default(),
				ap,
			))
			.map_err(WifiManagerError::RadioDriver)?;
		self.station_only = false;
		self.status.state = WifiState::SetupApAfterFailure;
		self.status.station_address = None;
		Ok(())
	}
}
