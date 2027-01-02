//! Allocation-free RFC 6762 mDNS responder for IPv4 hostnames.
//!
//! Hardware-agnostic: depends only on `core`, `embassy-net`, `embassy-sync`,
//! `embassy-time`, and `heapless`. Supports live hostname updates without
//! restarting the responder or the device.

use core::cell::RefCell;
use embassy_net::{
	Ipv4Address, Stack,
	udp::{PacketMetadata, UdpSocket},
};
use embassy_sync::blocking_mutex::{Mutex as BlockingMutex, raw::CriticalSectionRawMutex};
use embassy_time::{Duration, Timer, with_timeout};
use heapless::String;

/// RFC 6762 IPv4 link-local multicast group used by mDNS.
pub const MDNS_MULTICAST_ADDR: Ipv4Address = Ipv4Address::new(224, 0, 0, 251);

/// Standard mDNS UDP port.
pub const MDNS_PORT: u16 = 5353;

/// Default TTL in seconds for advertised IPv4 `A` records.
pub const DEFAULT_TTL_SECONDS: u32 = 120;

/// Maximum length in ASCII bytes for the single-label hostname.
pub const MAX_HOSTNAME_LEN: usize = 32;

const MAX_COMPRESSION_JUMPS: usize = 8;
const DNS_HEADER_LEN: usize = 12;
const RECV_POLL_INTERVAL: Duration = Duration::from_millis(500);
const BIND_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Error returned when validating or updating an [`MdnsHostname`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdnsError {
	/// Hostname is empty, longer than [`MAX_HOSTNAME_LEN`], or contains
	/// characters invalid in a single DNS label.
	InvalidHostname,
}

struct HostnameState {
	label: String<MAX_HOSTNAME_LEN>,
	generation: u32,
}

/// Shared, live-updatable single-label hostname advertised as
/// `<label>.
///
/// Updating the hostname with [`Self::set`] increments an internal generation
/// counter so [`run_mdns`] immediately sends a fresh unsolicited announcement
/// on the next cycle without rebooting.
pub struct MdnsHostname {
	inner: BlockingMutex<CriticalSectionRawMutex, RefCell<HostnameState>>,
}

impl MdnsHostname {
	/// Creates a new [`MdnsHostname`] initialized from `initial`.
	///
	/// Accepts an optional trailing `.` suffix and normalizes
	/// ASCII letters to lowercase.
	pub fn new(initial: &str) -> Result<Self, MdnsError> {
		let label = normalize_label(initial)?;
		Ok(Self {
			inner: BlockingMutex::new(RefCell::new(HostnameState {
				label,
				generation: 1,
			})),
		})
	}

	/// Updates the advertised hostname.
	///
	/// Returns `Ok(true)` if the normalized label changed (which triggers a new
	/// mDNS announcement), or `Ok(false)` if it was unchanged.
	pub fn set(&self, hostname: &str) -> Result<bool, MdnsError> {
		let label = normalize_label(hostname)?;
		let changed = self.inner.lock(|cell| {
			let mut state = cell.borrow_mut();
			if state.label.as_str() == label.as_str() {
				false
			} else {
				state.label = label;
				state.generation = state.generation.wrapping_add(1);
				true
			}
		});
		Ok(changed)
	}

	/// Returns `(generation, label)` copied out of the critical section.
	pub fn snapshot(&self) -> (u32, String<MAX_HOSTNAME_LEN>) {
		self.inner.lock(|cell| {
			let state = cell.borrow();
			let mut copy = String::new();
			let _ = copy.push_str(state.label.as_str());
			(state.generation, copy)
		})
	}

	/// Replaces `out` with the current normalized hostname label.
	pub fn write_to<const N: usize>(&self, out: &mut String<N>) {
		self.inner.lock(|cell| {
			let state = cell.borrow();
			out.clear();
			let _ = out.push_str(state.label.as_str());
		});
	}
}

/// Runs an RFC 6762 IPv4 mDNS responder on UDP `224.0.0.251:5353`.
///
/// Waits for IPv4 configuration on `stack`, joins [`MDNS_MULTICAST_ADDR`],
/// announces `<hostname>` whenever the IPv4 address or hostname
/// generation changes, and answers `A` / `ANY` queries for `<hostname>`.
pub async fn run_mdns(stack: Stack<'static>, hostname: &MdnsHostname, ttl: u32) -> ! {
	stack.wait_config_up().await;

	let mut rx_meta = [PacketMetadata::EMPTY; 4];
	let mut tx_meta = [PacketMetadata::EMPTY; 2];
	let mut rx_buffer = [0u8; 512];
	let mut tx_buffer = [0u8; 512];
	let mut request = [0u8; 512];
	let mut response = [0u8; 128];

	let mut socket = UdpSocket::new(
		stack,
		&mut rx_meta,
		&mut rx_buffer,
		&mut tx_meta,
		&mut tx_buffer,
	);
	while socket.bind(MDNS_PORT).is_err() {
		Timer::after(BIND_RETRY_DELAY).await;
	}
	let _ = stack.join_multicast_group(MDNS_MULTICAST_ADDR);

	let mut last_announced: Option<(Ipv4Address, u32)> = None;
	loop {
		let (generation, label) = hostname.snapshot();
		let current_ip = stack.config_v4().map(|cfg| cfg.address.address());

		if let Some(ip) = current_ip
			&& last_announced != Some((ip, generation))
		{
			let _ = stack.join_multicast_group(MDNS_MULTICAST_ADDR);
			if let Some(len) = build_announcement(label.as_str(), ip, ttl, &mut response) {
				let _ = socket
					.send_to(&response[..len], (MDNS_MULTICAST_ADDR, MDNS_PORT))
					.await;
			}
			last_announced = Some((ip, generation));
		}

		if let Ok(Ok((length, meta))) =
			with_timeout(RECV_POLL_INTERVAL, socket.recv_from(&mut request)).await
			&& let Some(ip) = current_ip
			&& let Some((resp_len, prefer_unicast)) =
				build_query_response(&request[..length], label.as_str(), ip, ttl, &mut response)
		{
			let destination = if prefer_unicast || meta.endpoint.port != MDNS_PORT {
				meta.endpoint
			} else {
				(MDNS_MULTICAST_ADDR, MDNS_PORT).into()
			};
			let _ = socket.send_to(&response[..resp_len], destination).await;
		}
	}
}

/// Builds an unsolicited RFC 6762 mDNS IPv4 `A` announcement packet for
/// `<hostname>.`.
///
/// Returns `None` if `hostname` is invalid or `out` is too small.
pub fn build_announcement(
	hostname: &str,
	address: Ipv4Address,
	ttl: u32,
	out: &mut [u8],
) -> Option<usize> {
	let label = normalize_label(hostname).ok()?;
	let label_bytes = label.as_bytes();
	// Header (12) + <len><label> + 5 ("local") + 1 (null) + TYPE(2) + CLASS(2)
	// + TTL(4) + RDLEN(2) + RDATA(4)
	let total = DNS_HEADER_LEN + 1 + label_bytes.len() + 6 + 1 + 14;
	if out.len() < total {
		return None;
	}

	out[..DNS_HEADER_LEN].fill(0);
	out[2..4].copy_from_slice(&0x8400_u16.to_be_bytes()); // QR=1, AA=1
	out[6..8].copy_from_slice(&1_u16.to_be_bytes()); // ANCOUNT=1

	let mut idx = DNS_HEADER_LEN;
	out[idx] = label_bytes.len() as u8;
	idx += 1;
	out[idx..idx + label_bytes.len()].copy_from_slice(label_bytes);
	idx += label_bytes.len();
	out[idx] = 5;
	idx += 1;
	out[idx..idx + 5].copy_from_slice(b"local");
	idx += 5;
	out[idx] = 0;
	idx += 1;

	out[idx..idx + 2].copy_from_slice(&1_u16.to_be_bytes()); // TYPE=A
	out[idx + 2..idx + 4].copy_from_slice(&0x8001_u16.to_be_bytes()); // CLASS=IN | cache-flush
	out[idx + 4..idx + 8].copy_from_slice(&ttl.to_be_bytes());
	out[idx + 8..idx + 10].copy_from_slice(&4_u16.to_be_bytes()); // RDLENGTH=4
	out[idx + 10..idx + 14].copy_from_slice(&address.octets());
	Some(idx + 14)
}

/// Parses an mDNS query packet and builds an `A` answer when any question
/// matches `<hostname>.` (`QTYPE` `A` or `ANY`, `QCLASS` `IN`).
///
/// Returns `(response_len, prefer_unicast)` where `prefer_unicast` is `true`
/// when the matching question had the RFC 6762 `QU` bit (`0x8000`) set.
pub fn build_query_response(
	request: &[u8],
	hostname: &str,
	address: Ipv4Address,
	ttl: u32,
	out: &mut [u8],
) -> Option<(usize, bool)> {
	if request.len() < DNS_HEADER_LEN {
		return None;
	}
	let flags = u16::from_be_bytes([request[2], request[3]]);
	let questions = u16::from_be_bytes([request[4], request[5]]);
	// Must be a standard query (QR=0, OPCODE=0) with at least one question.
	if (flags & 0x8000) != 0 || (flags & 0x7800) != 0 || questions == 0 {
		return None;
	}
	let label = normalize_label(hostname).ok()?;

	let mut offset = DNS_HEADER_LEN;
	let mut matched = false;
	let mut prefer_unicast = false;
	for _ in 0..questions {
		let (is_match, next_offset) = match_local_name(request, offset, label.as_bytes())?;
		if next_offset.checked_add(4)? > request.len() {
			return None;
		}
		let qtype = u16::from_be_bytes([request[next_offset], request[next_offset + 1]]);
		let qclass = u16::from_be_bytes([request[next_offset + 2], request[next_offset + 3]]);
		offset = next_offset + 4;

		let is_in_class = (qclass & 0x7FFF) == 1;
		let is_addr_or_any = qtype == 1 || qtype == 255;
		if is_match && is_in_class && is_addr_or_any {
			matched = true;
			if (qclass & 0x8000) != 0 {
				prefer_unicast = true;
			}
		}
	}

	if !matched {
		return None;
	}
	let len = build_announcement(label.as_str(), address, ttl, out)?;
	Some((len, prefer_unicast))
}

fn normalize_label(raw: &str) -> Result<String<MAX_HOSTNAME_LEN>, MdnsError> {
	let trimmed = raw.trim().trim_end_matches('.');
	if trimmed.is_empty() || trimmed.len() > MAX_HOSTNAME_LEN {
		return Err(MdnsError::InvalidHostname);
	}
	let bytes = trimmed.as_bytes();
	if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
		return Err(MdnsError::InvalidHostname);
	}
	let mut out = String::new();
	for &b in bytes {
		if b.is_ascii_alphanumeric() || b == b'-' {
			let _ = out.push(b.to_ascii_lowercase() as char);
		} else {
			return Err(MdnsError::InvalidHostname);
		}
	}
	Ok(out)
}

/// Checks whether the DNS name starting at `start` equals `<expected>.`
/// (case-insensitive) while supporting bounded DNS compression pointers.
///
/// Returns `(matched, offset_after_name_in_original_stream)`.
fn match_local_name(packet: &[u8], start: usize, expected_label: &[u8]) -> Option<(bool, usize)> {
	let mut cursor = start;
	let mut end_offset: Option<usize> = None;
	let mut jumps = 0usize;
	let mut label_index = 0usize;
	let mut matched = true;

	loop {
		let byte = *packet.get(cursor)?;
		if byte == 0 {
			let after = end_offset.unwrap_or(cursor + 1);
			if label_index != 2 {
				matched = false;
			}
			return Some((matched, after));
		}
		if (byte & 0xC0) == 0xC0 {
			if jumps >= MAX_COMPRESSION_JUMPS {
				return None;
			}
			let low = *packet.get(cursor + 1)?;
			let target = (usize::from(byte & 0x3F) << 8) | usize::from(low);
			if target >= packet.len() {
				return None;
			}
			if end_offset.is_none() {
				end_offset = Some(cursor + 2);
			}
			cursor = target;
			jumps += 1;
			continue;
		}
		if (byte & 0xC0) != 0 || byte > 63 {
			return None;
		}
		let len = usize::from(byte);
		cursor += 1;
		let end = cursor.checked_add(len)?;
		let segment = packet.get(cursor..end)?;
		match label_index {
			0 => {
				if !segment.eq_ignore_ascii_case(expected_label) {
					matched = false;
				}
			}
			1 => {
				if !segment.eq_ignore_ascii_case(b"local") {
					matched = false;
				}
			}
			_ => matched = false,
		}
		label_index += 1;
		cursor = end;
	}
}

#[cfg(test)]
mod tests {
	use crate::net::mdns::{
		DEFAULT_TTL_SECONDS, MdnsError, MdnsHostname, build_announcement, build_query_response,
	};
	use embassy_net::Ipv4Address;
	use heapless::String;

	fn encode_query(
		labels: &[&[u8]],
		qtype: u16,
		qclass: u16,
		out: &mut [u8],
		count: u16,
	) -> usize {
		out[..12].fill(0);
		out[4..6].copy_from_slice(&count.to_be_bytes());
		let mut idx = 12;
		for label in labels {
			out[idx] = label.len() as u8;
			idx += 1;
			out[idx..idx + label.len()].copy_from_slice(label);
			idx += label.len();
		}
		out[idx] = 0;
		idx += 1;
		out[idx..idx + 2].copy_from_slice(&qtype.to_be_bytes());
		out[idx + 2..idx + 4].copy_from_slice(&qclass.to_be_bytes());
		idx + 4
	}

	fn append_question(out: &mut [u8], idx: &mut usize, labels: &[&[u8]], qtype: u16, qclass: u16) {
		for label in labels {
			out[*idx] = label.len() as u8;
			*idx += 1;
			out[*idx..*idx + label.len()].copy_from_slice(label);
			*idx += label.len();
		}
		out[*idx] = 0;
		*idx += 1;
		out[*idx..*idx + 2].copy_from_slice(&qtype.to_be_bytes());
		out[*idx + 2..*idx + 4].copy_from_slice(&qclass.to_be_bytes());
		*idx += 4;
	}

	#[test]
	fn mdns_hostname_normalizes_validates_and_tracks_generation() {
		let host = MdnsHostname::new("Aube-01.").ok();
		assert!(host.is_some());
		if let Some(h) = host {
			let (gen1, name1) = h.snapshot();
			assert_eq!(name1.as_str(), "aube-01");
			assert_eq!(h.set("aube-01"), Ok(false));
			let (gen_same, _) = h.snapshot();
			assert_eq!(gen_same, gen1);

			assert_eq!(h.set("Chambre"), Ok(true));
			let (gen2, name2) = h.snapshot();
			assert_eq!(name2.as_str(), "chambre");
			assert!(gen2 != gen1);

			let mut buf = String::<64>::new();
			let _ = buf.push_str("stale");
			h.write_to(&mut buf);
			assert_eq!(buf.as_str(), "chambre");
		}

		assert_eq!(
			MdnsHostname::new("").err(),
			Some(MdnsError::InvalidHostname)
		);
		assert_eq!(
			MdnsHostname::new("-bad").err(),
			Some(MdnsError::InvalidHostname)
		);
		assert_eq!(
			MdnsHostname::new("bad-").err(),
			Some(MdnsError::InvalidHostname)
		);
		assert_eq!(
			MdnsHostname::new("bad.home").err(),
			Some(MdnsError::InvalidHostname)
		);
		assert_eq!(
			MdnsHostname::new("a12345678901234567890123456789012").err(),
			Some(MdnsError::InvalidHostname)
		);
	}

	#[test]
	fn builds_rfc6762_announcement_record() {
		let mut out = [0u8; 64];
		let ip = Ipv4Address::new(192, 168, 1, 42);
		let len = build_announcement("aube", ip, DEFAULT_TTL_SECONDS, &mut out);
		assert_eq!(len, Some(12 + 5 + 6 + 1 + 14));
		let flags = u16::from_be_bytes([out[2], out[3]]);
		let ancount = u16::from_be_bytes([out[6], out[7]]);
		assert_eq!(flags, 0x8400);
		assert_eq!(ancount, 1);
		assert_eq!(&out[12..24], b"\x04aube\x05local\x00");
		assert_eq!(&out[24..26], &1_u16.to_be_bytes());
		assert_eq!(&out[26..28], &0x8001_u16.to_be_bytes());
		assert_eq!(&out[28..32], &DEFAULT_TTL_SECONDS.to_be_bytes());
		assert_eq!(&out[32..34], &4_u16.to_be_bytes());
		assert_eq!(&out[34..38], &[192, 168, 1, 42]);

		let mut too_small = [0u8; 16];
		assert_eq!(build_announcement("aube", ip, 120, &mut too_small), None);
	}

	#[test]
	fn answers_matching_queries_unicast_and_multi_question() {
		let ip = Ipv4Address::new(192, 168, 1, 77);
		let mut req = [0u8; 128];
		let mut resp = [0u8; 64];

		let qlen = encode_query(&[b"AUBE", b"Local"], 1, 0x0001, &mut req, 1);
		let ans = build_query_response(&req[..qlen], "aube", ip, 120, &mut resp);
		assert!(matches!(ans, Some((_, false))));

		let qlen_qu = encode_query(&[b"aube", b"local"], 255, 0x8001, &mut req, 1);
		let ans_qu = build_query_response(&req[..qlen_qu], "aube", ip, 120, &mut resp);
		assert!(matches!(ans_qu, Some((_, true))));

		// Non-matching first question, matching second question.
		let mut idx = 12;
		req[..12].fill(0);
		req[4..6].copy_from_slice(&2_u16.to_be_bytes());
		append_question(&mut req, &mut idx, &[b"other", b"local"], 1, 1);
		append_question(&mut req, &mut idx, &[b"aube", b"local"], 1, 0x8001);
		let ans_multi = build_query_response(&req[..idx], "aube", ip, 120, &mut resp);
		assert!(matches!(ans_multi, Some((_, true))));

		// AAAA query does not match IPv4 responder.
		let qlen_aaaa = encode_query(&[b"aube", b"local"], 28, 1, &mut req, 1);
		assert_eq!(
			build_query_response(&req[..qlen_aaaa], "aube", ip, 120, &mut resp),
			None
		);

		// Wrong domain suffix does not match.
		let qlen_home = encode_query(&[b"aube", b"home"], 1, 1, &mut req, 1);
		assert_eq!(
			build_query_response(&req[..qlen_home], "aube", ip, 120, &mut resp),
			None
		);
	}

	#[test]
	fn handles_compression_pointers_and_rejects_loops_or_responses() {
		let ip = Ipv4Address::new(10, 0, 0, 5);
		let mut req = [0u8; 64];
		let mut resp = [0u8; 64];

		// Response packet (QR=1) must be ignored.
		let qlen = encode_query(&[b"aube", b"local"], 1, 1, &mut req, 1);
		req[2] = 0x80;
		assert_eq!(
			build_query_response(&req[..qlen], "aube", ip, 120, &mut resp),
			None
		);

		// Second question uses compression pointer to offset 12.
		let mut idx = 12;
		req[..12].fill(0);
		req[4..6].copy_from_slice(&2_u16.to_be_bytes());
		append_question(&mut req, &mut idx, &[b"aube", b"local"], 28, 1); // AAAA
		req[idx] = 0xC0;
		req[idx + 1] = 12;
		idx += 2;
		req[idx..idx + 2].copy_from_slice(&1_u16.to_be_bytes()); // A
		req[idx + 2..idx + 4].copy_from_slice(&1_u16.to_be_bytes()); // IN
		idx += 4;
		assert!(matches!(
			build_query_response(&req[..idx], "aube", ip, 120, &mut resp),
			Some((_, false))
		));

		// Self-referencing compression pointer loop must return None safely.
		req[..12].fill(0);
		req[4..6].copy_from_slice(&1_u16.to_be_bytes());
		req[12] = 0xC0;
		req[13] = 12;
		assert_eq!(
			build_query_response(&req[..18], "aube", ip, 120, &mut resp),
			None
		);

		// Truncated packet must return None safely.
		assert_eq!(
			build_query_response(&req[..4], "aube", ip, 120, &mut resp),
			None
		);
	}
}
