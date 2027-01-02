//! Allocation-free DNS responder for an access point's local hostname.

use embassy_net::{
	Ipv4Address, Stack,
	udp::{PacketMetadata, UdpSocket},
};

/// Configuration for [`run_dns`].
#[derive(Clone, Copy)]
pub struct DnsConfig<'a> {
	/// Fully qualified or single-label hostname answered by this DNS server.
	pub hostname: &'a str,
	/// IPv4 address returned for the hostname.
	pub address: Ipv4Address,
}

/// Runs a UDP DNS server that answers IPv4 (`A`) queries for
/// [`DnsConfig::hostname`].
///
/// This task uses fixed-size buffers and only handles one request at a time.
/// Configure clients to use the AP address as their DNS server, typically
/// through the firmware's DHCP responder.
pub async fn run_dns(stack: Stack<'static>, config: DnsConfig<'_>) -> ! {
	let mut rx_meta = [PacketMetadata::EMPTY; 1];
	let mut tx_meta = [PacketMetadata::EMPTY; 1];
	let mut rx_buffer = [0; 512];
	let mut tx_buffer = [0; 512];
	let mut request = [0; 512];
	let mut response = [0; 512];
	let mut socket = UdpSocket::new(
		stack,
		&mut rx_meta,
		&mut rx_buffer,
		&mut tx_meta,
		&mut tx_buffer,
	);

	// lint:allow(no-expect) — UDP port 53 bind on fresh AP stack.
	socket.bind(53).expect("DNS socket must bind once");

	loop {
		let Ok((length, endpoint)) = socket.recv_from(&mut request).await else {
			continue;
		};
		let Some(response_length) = answer(&request[..length], config, &mut response) else {
			continue;
		};
		let _ = socket.send_to(&response[..response_length], endpoint).await;
	}
}

/// Runs a UDP DNS server whose target hostname is read dynamically on every
/// incoming query so hostname updates apply immediately without rebooting.
pub async fn run_dns_dynamic<F>(
	stack: Stack<'static>,
	address: Ipv4Address,
	mut read_hostname: F,
) -> !
where
	F: FnMut(&mut heapless::String<64>),
{
	let mut rx_meta = [PacketMetadata::EMPTY; 1];
	let mut tx_meta = [PacketMetadata::EMPTY; 1];
	let mut rx_buffer = [0; 512];
	let mut tx_buffer = [0; 512];
	let mut request = [0; 512];
	let mut response = [0; 512];
	let mut hostname = heapless::String::<64>::new();
	let mut socket = UdpSocket::new(
		stack,
		&mut rx_meta,
		&mut rx_buffer,
		&mut tx_meta,
		&mut tx_buffer,
	);

	// lint:allow(no-expect) — UDP port 53 bind on fresh AP stack.
	socket.bind(53).expect("DNS socket must bind once");

	loop {
		let Ok((length, endpoint)) = socket.recv_from(&mut request).await else {
			continue;
		};
		read_hostname(&mut hostname);
		let config = DnsConfig {
			hostname: hostname.as_str(),
			address,
		};
		let Some(response_length) = answer(&request[..length], config, &mut response) else {
			continue;
		};
		let _ = socket.send_to(&response[..response_length], endpoint).await;
	}
}

pub(super) fn answer(request: &[u8], config: DnsConfig<'_>, response: &mut [u8]) -> Option<usize> {
	if request.len() < 12 || response.len() < 16 {
		return None;
	}

	let flags = u16::from_be_bytes([request[2], request[3]]);
	let questions = u16::from_be_bytes([request[4], request[5]]);
	if flags & 0x8000 != 0 || flags & 0x7800 != 0 || questions != 1 {
		return None;
	}

	let question_end = question_end(request)?;
	if !matches_hostname(&request[12..question_end - 4], config.hostname) {
		return None;
	}
	let query_type = &request[question_end - 4..question_end - 2];
	let query_class = &request[question_end - 2..question_end];
	let has_ipv4_answer = query_type == [0, 1] && query_class == [0, 1];
	let response_length = question_end.checked_add(if has_ipv4_answer { 16 } else { 0 })?;
	if response_length > response.len() {
		return None;
	}
	response[..question_end].copy_from_slice(&request[..question_end]);
	let recursion_desired = flags & 0x0100;
	response[2..4].copy_from_slice(&(0x8400_u16 | recursion_desired).to_be_bytes());
	response[4..6].copy_from_slice(&1_u16.to_be_bytes());
	response[6..8].copy_from_slice(&u16::from(has_ipv4_answer).to_be_bytes());
	response[8..10].copy_from_slice(&0_u16.to_be_bytes());
	response[10..12].copy_from_slice(&0_u16.to_be_bytes());
	if has_ipv4_answer {
		response[question_end..question_end + 2].copy_from_slice(&0xc00c_u16.to_be_bytes());
		response[question_end + 2..question_end + 4].copy_from_slice(&1_u16.to_be_bytes());
		response[question_end + 4..question_end + 6].copy_from_slice(&1_u16.to_be_bytes());
		response[question_end + 6..question_end + 10].copy_from_slice(&60_u32.to_be_bytes());
		response[question_end + 10..question_end + 12].copy_from_slice(&4_u16.to_be_bytes());
		response[question_end + 12..response_length].copy_from_slice(&config.address.octets());
	}
	Some(response_length)
}

fn question_end(request: &[u8]) -> Option<usize> {
	let mut offset = 12;
	loop {
		let length = *request.get(offset)? as usize;
		offset += 1;
		if length == 0 {
			return offset.checked_add(4).filter(|end| *end <= request.len());
		}
		if length & 0xc0 != 0 || length > 63 {
			return None;
		}
		offset = offset.checked_add(length)?;
		request.get(offset - 1)?;
	}
}

fn matches_hostname(encoded: &[u8], hostname: &str) -> bool {
	let hostname = hostname.strip_suffix('.').unwrap_or(hostname).as_bytes();
	let mut encoded_offset = 0;
	let mut hostname_offset = 0;

	while encoded_offset < encoded.len() {
		let label_length = encoded[encoded_offset] as usize;
		encoded_offset += 1;
		if label_length == 0 || label_length > 63 || encoded_offset + label_length > encoded.len() {
			return false;
		}
		if hostname_offset != 0 {
			if hostname.get(hostname_offset) != Some(&b'.') {
				return false;
			}
			hostname_offset += 1;
		}
		let label = &encoded[encoded_offset..encoded_offset + label_length];
		let Some(host_label) = hostname.get(hostname_offset..hostname_offset + label_length) else {
			return false;
		};
		if !label.eq_ignore_ascii_case(host_label) {
			return false;
		}
		encoded_offset += label_length;
		hostname_offset += label_length;
	}

	hostname_offset == hostname.len()
}
