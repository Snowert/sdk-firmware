//! Bounded NTPv4 client over a caller-owned Embassy UDP socket.

use embassy_net::{
	Ipv4Address,
	udp::{UdpMetadata, UdpSocket},
};
use embassy_time::{Duration, TimeoutError, with_timeout};

/// NTP packet size supported by this client.
pub const PACKET_BYTES: usize = 48;
const NTP_UNIX_EPOCH_OFFSET: u64 = 2_208_988_800;
const NTP_ERA_SECONDS: u64 = 1 << 32;

/// A UTC timestamp with millisecond precision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcTimestamp {
	/// Whole seconds since 1970-01-01 00:00:00 UTC.
	pub unix_seconds: u64,
	/// Milliseconds within `unix_seconds`, in the range 0 through 999.
	pub milliseconds: u16,
}

/// Failure while querying or validating an NTP server response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NtpError {
	/// The supplied local timestamp is invalid or predates the Unix epoch.
	InvalidLocalTime,
	/// No complete response arrived before the caller's timeout.
	Timeout,
	/// The UDP socket returned an error.
	Network,
	/// The response is malformed, unsynchronized, or does not match the
	/// request.
	InvalidResponse,
}

/// Sends one NTP request and waits for a validated UTC timestamp.
///
/// The caller owns and binds `socket`, chooses the IPv4 server address, and
/// provides the current approximate UTC time for NTP era disambiguation. NTP
/// is unauthenticated; use only a trusted network or add product-level server
/// policy. This function performs no DNS lookup and allocates no memory.
pub async fn query(
	socket: &mut UdpSocket<'_>,
	server: (Ipv4Address, u16),
	now: UtcTimestamp,
	timeout: Duration,
) -> Result<UtcTimestamp, NtpError> {
	let request = request_packet(now)?;
	socket
		.send_to(&request, server)
		.await
		.map_err(|_| NtpError::Network)?;

	let mut response = [0; PACKET_BYTES];
	let (length, source) = match with_timeout(timeout, socket.recv_from(&mut response)).await {
		Ok(Ok(received)) => received,
		Ok(Err(_)) => return Err(NtpError::Network),
		Err(TimeoutError) => return Err(NtpError::Timeout),
	};
	if source.endpoint != UdpMetadata::from(server).endpoint {
		return Err(NtpError::InvalidResponse);
	}
	let mut request_transmit = [0; 8];
	request_transmit.copy_from_slice(&request[40..48]);
	parse_response(&response[..length], request_transmit, now.unix_seconds)
}

/// Builds a client-mode NTPv4 request with `now` in its transmit timestamp.
pub fn request_packet(now: UtcTimestamp) -> Result<[u8; PACKET_BYTES], NtpError> {
	let mut packet = [0; PACKET_BYTES];
	packet[40..48].copy_from_slice(&timestamp_bytes(now)?);
	packet[0] = (4 << 3) | 3;
	packet[2] = 6;
	packet[3] = (-20_i8) as u8;
	Ok(packet)
}

/// Validates an NTP server response and converts its transmit timestamp to
/// Unix UTC time.
///
/// `request_transmit` must be the 8-byte transmit timestamp from the request.
/// `reference_unix_seconds` selects the nearest 32-bit NTP era, which is
/// necessary because the on-wire seconds field wraps every 136 years.
pub fn parse_response(
	packet: &[u8],
	request_transmit: [u8; 8],
	reference_unix_seconds: u64,
) -> Result<UtcTimestamp, NtpError> {
	if packet.len() < PACKET_BYTES {
		return Err(NtpError::InvalidResponse);
	}
	let leap = packet[0] >> 6;
	let version = (packet[0] >> 3) & 0x07;
	let mode = packet[0] & 0x07;
	if leap == 3
		|| !matches!(version, 3 | 4)
		|| mode != 4
		|| packet[1] == 0
		|| packet[1] > 15
		|| packet[24..32] != request_transmit
		|| packet[40..48] == [0; 8]
	{
		return Err(NtpError::InvalidResponse);
	}

	let seconds_low = u32::from_be_bytes([packet[40], packet[41], packet[42], packet[43]]) as u64;
	let fraction = u32::from_be_bytes([packet[44], packet[45], packet[46], packet[47]]) as u64;
	let reference_ntp = reference_unix_seconds
		.checked_add(NTP_UNIX_EPOCH_OFFSET)
		.ok_or(NtpError::InvalidResponse)?;
	let era = reference_ntp / NTP_ERA_SECONDS;
	let mut ntp_seconds = era
		.checked_mul(NTP_ERA_SECONDS)
		.and_then(|seconds| seconds.checked_add(seconds_low))
		.ok_or(NtpError::InvalidResponse)?;
	if ntp_seconds.saturating_add(NTP_ERA_SECONDS / 2) < reference_ntp {
		ntp_seconds = ntp_seconds
			.checked_add(NTP_ERA_SECONDS)
			.ok_or(NtpError::InvalidResponse)?;
	} else if ntp_seconds > reference_ntp.saturating_add(NTP_ERA_SECONDS / 2) {
		ntp_seconds = ntp_seconds
			.checked_sub(NTP_ERA_SECONDS)
			.ok_or(NtpError::InvalidResponse)?;
	}
	let unix_seconds = ntp_seconds
		.checked_sub(NTP_UNIX_EPOCH_OFFSET)
		.ok_or(NtpError::InvalidResponse)?;
	let milliseconds = ((u128::from(fraction) * 1000) >> 32) as u16;
	Ok(UtcTimestamp {
		unix_seconds,
		milliseconds,
	})
}

fn timestamp_bytes(timestamp: UtcTimestamp) -> Result<[u8; 8], NtpError> {
	if timestamp.milliseconds > 999 {
		return Err(NtpError::InvalidLocalTime);
	}
	let ntp_seconds = timestamp
		.unix_seconds
		.checked_add(NTP_UNIX_EPOCH_OFFSET)
		.ok_or(NtpError::InvalidLocalTime)?;
	let seconds_low = ntp_seconds as u32;
	let fraction = ((u128::from(timestamp.milliseconds) << 32) / 1000) as u32;
	let mut output = [0; 8];
	output[..4].copy_from_slice(&seconds_low.to_be_bytes());
	output[4..].copy_from_slice(&fraction.to_be_bytes());
	Ok(output)
}

#[cfg(test)]
mod tests {
	use super::{NTP_UNIX_EPOCH_OFFSET, NtpError, UtcTimestamp, parse_response, request_packet};

	fn response_for(request: &[u8; 48], unix_seconds: u64, fraction: u32) -> [u8; 48] {
		let mut response = [0; 48];
		response[0] = (4 << 3) | 4;
		response[1] = 2;
		response[24..32].copy_from_slice(&request[40..48]);
		response[40..44]
			.copy_from_slice(&((unix_seconds + NTP_UNIX_EPOCH_OFFSET) as u32).to_be_bytes());
		response[44..48].copy_from_slice(&fraction.to_be_bytes());
		response
	}

	#[test]
	fn request_encodes_client_mode_and_transmit_time() {
		let request = request_packet(UtcTimestamp {
			unix_seconds: 1_700_000_000,
			milliseconds: 500,
		})
		.unwrap();
		assert_eq!(request.len(), 48);
		assert_eq!(request[0], 0x23);
		assert_eq!(
			request[40..44],
			((1_700_000_000_u64 + NTP_UNIX_EPOCH_OFFSET) as u32).to_be_bytes()
		);
	}

	#[test]
	fn response_validates_originate_and_converts_fraction() {
		let request = request_packet(UtcTimestamp {
			unix_seconds: 1_700_000_000,
			milliseconds: 250,
		})
		.unwrap();
		let mut request_transmit = [0; 8];
		request_transmit.copy_from_slice(&request[40..48]);
		let response = response_for(&request, 1_700_000_002, 0x8000_0000);
		assert_eq!(
			parse_response(&response, request_transmit, 1_700_000_000),
			Ok(UtcTimestamp {
				unix_seconds: 1_700_000_002,
				milliseconds: 500,
			})
		);
	}

	#[test]
	fn response_rejects_unsynchronized_or_mismatched_packets() {
		let request = request_packet(UtcTimestamp {
			unix_seconds: 1_700_000_000,
			milliseconds: 0,
		})
		.unwrap();
		let mut request_transmit = [0; 8];
		request_transmit.copy_from_slice(&request[40..48]);
		let mut response = response_for(&request, 1_700_000_002, 0);
		response[0] |= 0xc0;
		assert_eq!(
			parse_response(&response, request_transmit, 1_700_000_000),
			Err(NtpError::InvalidResponse)
		);
		let mut response = response_for(&request, 1_700_000_002, 0);
		response[24] ^= 1;
		assert_eq!(
			parse_response(&response, request_transmit, 1_700_000_000),
			Err(NtpError::InvalidResponse)
		);
		let mut response = response_for(&request, 1_700_000_002, 0);
		response[1] = 0;
		assert_eq!(
			parse_response(&response, request_transmit, 1_700_000_000),
			Err(NtpError::InvalidResponse)
		);
		assert_eq!(
			parse_response(&response[..47], request_transmit, 1_700_000_000),
			Err(NtpError::InvalidResponse)
		);
	}

	#[test]
	fn response_selects_the_ntp_era_near_the_reference() {
		let request = request_packet(UtcTimestamp {
			unix_seconds: 2_100_000_000,
			milliseconds: 0,
		})
		.unwrap();
		let mut request_transmit = [0; 8];
		request_transmit.copy_from_slice(&request[40..48]);
		let rollover_unix = (1_u64 << 32) - NTP_UNIX_EPOCH_OFFSET;
		let mut response = response_for(&request, rollover_unix + 5, 0);
		response[40..44].copy_from_slice(&5_u32.to_be_bytes());
		assert_eq!(
			parse_response(&response, request_transmit, rollover_unix + 10),
			Ok(UtcTimestamp {
				unix_seconds: rollover_unix + 5,
				milliseconds: 0,
			})
		);
	}

	#[test]
	fn request_rejects_invalid_millisecond_values() {
		assert_eq!(
			request_packet(UtcTimestamp {
				unix_seconds: 1_700_000_000,
				milliseconds: 1000,
			}),
			Err(NtpError::InvalidLocalTime)
		);
	}
}
