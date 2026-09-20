//! Bounded DHCP responder for a static IPv4 access-point network.

use embassy_net::{
	Ipv4Address, Stack,
	udp::{PacketMetadata, UdpSocket},
};

/// Static configuration for the SDK DHCP responder.
#[derive(Clone, Copy)]
pub struct DhcpConfig {
	/// Address of the access point and DHCP server.
	pub server: Ipv4Address,
	/// Subnet mask advertised to clients.
	pub subnet: [u8; 4],
	/// First host octet available for leases.
	pub pool_start: u8,
	/// Number of sequential host addresses available for leases.
	pub pool_size: u8,
	/// DNS server advertised to clients.
	pub dns: Ipv4Address,
	/// Lease duration in seconds.
	pub lease_seconds: u32,
}

/// Runs a fixed-buffer DHCP responder on UDP port 67 forever.
pub async fn run_server(stack: Stack<'static>, config: DhcpConfig) -> ! {
	let mut rx_metadata = [PacketMetadata::EMPTY; 2];
	let mut tx_metadata = [PacketMetadata::EMPTY; 2];
	let mut rx_buffer = [0u8; 576];
	let mut tx_buffer = [0u8; 576];
	let mut socket = UdpSocket::new(
		stack,
		&mut rx_metadata,
		&mut rx_buffer,
		&mut tx_metadata,
		&mut tx_buffer,
	);
	socket.bind(67).unwrap();

	let mut request = [0u8; 576];
	let mut response = [0u8; 576];
	loop {
		let Ok((length, _)) = socket.recv_from(&mut request).await else {
			continue;
		};
		if let Some(response_length) = build_response(&request[..length], &mut response, config) {
			let _ = socket
				.send_to(
					&response[..response_length],
					(Ipv4Address::new(255, 255, 255, 255), 68),
				)
				.await;
		}
	}
}

fn build_response(request: &[u8], response: &mut [u8], config: DhcpConfig) -> Option<usize> {
	if request.len() < 240 || request[0] != 1 || request[236..240] != [99, 130, 83, 99] {
		return None;
	}
	let message_type = message_type(&request[240..])?;
	if message_type != 1 && message_type != 3 {
		return None;
	}
	if config.pool_size == 0 {
		return None;
	}

	let mac_sum = request[28..34]
		.iter()
		.fold(0u8, |value, octet| value.wrapping_add(*octet));
	let host = config.pool_start.saturating_add(mac_sum % config.pool_size);
	let server_octets = config.server.octets();
	let lease = [server_octets[0], server_octets[1], server_octets[2], host];

	response[..240].fill(0);
	response[0] = 2;
	response[1..8].copy_from_slice(&request[1..8]);
	response[10..12].copy_from_slice(&request[10..12]);
	response[16..20].copy_from_slice(&lease);
	response[20..24].copy_from_slice(&server_octets);
	response[28..34].copy_from_slice(&request[28..34]);
	response[236..240].copy_from_slice(&[99, 130, 83, 99]);

	let mut index = 240;
	add_option(
		response,
		&mut index,
		53,
		&[if message_type == 1 { 2 } else { 5 }],
	);
	add_option(response, &mut index, 54, &server_octets);
	add_option(response, &mut index, 1, &config.subnet);
	add_option(response, &mut index, 3, &server_octets);
	add_option(response, &mut index, 6, &config.dns.octets());
	add_option(
		response,
		&mut index,
		51,
		&config.lease_seconds.to_be_bytes(),
	);
	response[index] = 255;
	Some(index + 1)
}

fn message_type(options: &[u8]) -> Option<u8> {
	let mut index = 0;
	while index < options.len() {
		let kind = options[index];
		index += 1;
		if kind == 0 {
			continue;
		}
		if kind == 255 {
			break;
		}
		if index >= options.len() {
			return None;
		}
		let length = options[index] as usize;
		index += 1;
		if index + length > options.len() {
			return None;
		}
		if kind == 53 && length == 1 {
			return Some(options[index]);
		}
		index += length;
	}
	None
}

fn add_option(response: &mut [u8], index: &mut usize, kind: u8, value: &[u8]) {
	response[*index] = kind;
	response[*index + 1] = value.len() as u8;
	let start = *index + 2;
	response[start..start + value.len()].copy_from_slice(value);
	*index = start + value.len();
}
