use super::{DnsConfig, server::answer};
use embassy_net::Ipv4Address;

#[test]
fn returns_a_record_for_the_configured_hostname() {
	let request = [
		0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, b'd', b'e',
		b'v', b'i', b'c', b'e', 0x04, b'h', b'o', b'm', b'e', 0x04, b'a', b'r', b'p', b'a', 0x00,
		0x00, 0x01, 0x00, 0x01,
	];
	let mut response = [0; 512];

	let length = answer(
		&request,
		DnsConfig {
			hostname: "device",
			address: Ipv4Address::new(192, 168, 4, 1),
		},
		&mut response,
	)
	.unwrap();

	assert_eq!(&response[2..4], &[0x84, 0x00]);
	assert_eq!(length, 50);
	assert_eq!(&response[length - 4..length], &[192, 168, 4, 1]);

	let mut edns_request = [0; 45];
	edns_request[..request.len()].copy_from_slice(&request);
	edns_request[10..12].copy_from_slice(&1_u16.to_be_bytes());
	edns_request[request.len()..].copy_from_slice(&[0, 0, 41, 4, 208, 0, 0, 0, 0, 0, 0]);
	let length = answer(
		&edns_request,
		DnsConfig {
			hostname: "device",
			address: Ipv4Address::new(192, 168, 4, 1),
		},
		&mut response,
	)
	.unwrap();
	assert_eq!(length, 50);
	assert_eq!(&response[2..4], &[0x85, 0x00]);
	assert_eq!(&response[10..12], &[0, 0]);

	let mut aaaa_request = request;
	let question_end = aaaa_request.len();
	aaaa_request[question_end - 4..question_end - 2].copy_from_slice(&28_u16.to_be_bytes());
	let length = answer(
		&aaaa_request,
		DnsConfig {
			hostname: "device",
			address: Ipv4Address::new(192, 168, 4, 1),
		},
		&mut response,
	)
	.unwrap();
	assert_eq!(length, question_end);
	assert_eq!(&response[6..8], &[0, 0]);
}

#[test]
fn ignores_other_hostnames() {
	let request = [
		0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, b'o', b't',
		b'h', b'e', b'r', 0x00, 0x00, 0x01, 0x00, 0x01,
	];
	let mut response = [0; 512];

	assert!(
		answer(
			&request,
			DnsConfig {
				hostname: "device.local",
				address: Ipv4Address::new(192, 168, 4, 1),
			},
			&mut response,
		)
		.is_none()
	);
}
