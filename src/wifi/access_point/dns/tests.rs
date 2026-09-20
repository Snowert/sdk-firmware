use embassy_net::Ipv4Address;

use super::{DnsConfig, server::answer};

#[test]
fn returns_a_record_for_the_configured_hostname() {
    let request = [
        0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, b'd', b'e',
        b'v', b'i', b'c', b'e', 0x05, b'l', b'o', b'c', b'a', b'l', 0x00, 0x00, 0x01, 0x00, 0x01,
    ];
    let mut response = [0; 512];

    let length = answer(
        &request,
        DnsConfig {
            hostname: "device.local",
            address: Ipv4Address::new(192, 168, 4, 1),
        },
        &mut response,
    )
    .unwrap();

    assert_eq!(&response[2..4], &[0x84, 0x00]);
    assert_eq!(length, 46);
    assert_eq!(&response[length - 4..length], &[192, 168, 4, 1]);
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
