//! Serialized AP/station provisioning operations.

use embassy_net::{Ipv4Address, Runner, Stack};
use embassy_time::{Duration, TimeoutError, with_timeout};
use esp_radio::wifi::{
	AuthenticationMethodConfig, Config as WifiConfig, WifiController, ap::AccessPointConfig,
	scan::ScanConfig, sta::StationConfig,
};
use heapless::{String, Vec};

use crate::storage::{CredentialError, CredentialStore, WifiCredentials};

use super::{ApStationConfig, ApStationInterfaces};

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
	/// Scanning or station connection exceeded the configured timeout.
	Timeout,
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

	/// Returns a copy of current state without exposing stored credentials.
	pub fn status(&self) -> WifiManagerStatus {
		self.status.clone()
	}

	/// Loads saved credentials and connects, or leaves the device in setup
	/// mode.
	pub async fn connect_saved(&mut self) -> Result<Option<WifiManagerStatus>, WifiManagerError> {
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
	) -> Result<WifiManagerStatus, WifiManagerError> {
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
	/// This method supports firmware architectures where one task owns the flash
	/// device and serializes access to both application state and Wi-Fi
	/// credentials. The caller must commit `credentials` before calling this
	/// method; the manager validates them again but does not save them itself.
	pub async fn connect_after_persist(
		&mut self,
		credentials: WifiCredentials,
	) -> Result<WifiManagerStatus, WifiManagerError> {
		let credentials =
			WifiCredentials::new(credentials.ssid.as_str(), credentials.password.as_str())
				.map_err(WifiManagerError::Credentials)?;
		self.connect_validated(credentials).await
	}

	async fn connect_validated(
		&mut self,
		credentials: WifiCredentials,
	) -> Result<WifiManagerStatus, WifiManagerError> {
		self.status.state = WifiState::Connecting;
		self.status.ssid = Some(credentials.ssid.clone());
		self.status.station_address = None;
		let config = self.station_radio_config(&credentials)?;
		if self.controller.set_config(&config).is_err() {
			self.restore_setup_ap().await?;
			return Err(WifiManagerError::Radio);
		}
		match with_timeout(self.connect_timeout, self.controller.connect_async()).await {
			Ok(Ok(_)) => {}
			Ok(Err(_)) => {
				self.restore_setup_ap().await?;
				return Err(WifiManagerError::Radio);
			}
			Err(TimeoutError) => {
				self.restore_setup_ap().await?;
				return Err(WifiManagerError::Timeout);
			}
		}
		match with_timeout(self.connect_timeout, self.station_stack.wait_config_up()).await {
			Ok(()) => {}
			Err(TimeoutError) => {
				self.restore_setup_ap().await?;
				return Err(WifiManagerError::Timeout);
			}
		}
		let Some(config) = self.station_stack.config_v4() else {
			self.restore_setup_ap().await?;
			return Err(WifiManagerError::Radio);
		};
		self.status.state = WifiState::Connected;
		self.status.station_address = Some(config.address.address());
		Ok(self.status())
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
	pub async fn reset(&mut self) -> Result<WifiManagerStatus, WifiManagerError> {
		self.credential_store
			.as_mut()
			.ok_or(WifiManagerError::StoreUnavailable)?
			.clear()
			.map_err(WifiManagerError::Credentials)?;
		self.restore_setup_ap().await?;
		self.status = WifiManagerStatus::new();
		Ok(self.status())
	}

	/// Restores setup-only radio mode after the caller erases credentials.
	///
	/// This does not modify persistent credentials. Use it only after an
	/// external credential repository has successfully cleared them.
	pub async fn restore_setup_only_mode(&mut self) -> Result<WifiManagerStatus, WifiManagerError> {
		self.restore_setup_ap().await?;
		self.status = WifiManagerStatus::new();
		Ok(self.status())
	}

	/// Refreshes station address/state after a network event or periodic poll.
	pub fn refresh_status(&mut self) -> WifiManagerStatus {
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

	async fn restore_setup_ap(&mut self) -> Result<(), WifiManagerError> {
		let _ = self.controller.disconnect_async().await;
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
		self.controller
			.set_config(&WifiConfig::AccessPoint(ap))
			.map_err(|_| WifiManagerError::Radio)?;
		self.status.state = WifiState::SetupApAfterFailure;
		self.status.station_address = None;
		Ok(())
	}
}
