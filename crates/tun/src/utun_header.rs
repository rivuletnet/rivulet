//! The 4-byte protocol family header that precedes every packet on a macOS
//! `utun` control socket: the Darwin `AF_INET` or `AF_INET6` value as a
//! big-endian `u32`.

/// Size of the family header.
pub(crate) const HEADER_LEN: usize = 4;

/// Darwin `AF_INET`.
const AF_INET: u32 = 2;
/// Darwin `AF_INET6`.
const AF_INET6: u32 = 30;

/// Header for IPv4 packets.
pub(crate) static IPV4: [u8; HEADER_LEN] = AF_INET.to_be_bytes();
/// Header for IPv6 packets.
pub(crate) static IPV6: [u8; HEADER_LEN] = AF_INET6.to_be_bytes();

/// Returns the header for sending `packet`, chosen by its IP version, or
/// `None` if it is neither IPv4 nor IPv6.
pub(crate) fn for_packet(packet: &[u8]) -> Option<&'static [u8; HEADER_LEN]> {
    match packet.first().map(|b| b >> 4) {
        Some(4) => Some(&IPV4),
        Some(6) => Some(&IPV6),
        _ => None,
    }
}

/// Checks a received frame (header followed by the packet): the family must
/// be one this crate sends and match the packet's IP version.
pub(crate) fn check(frame: &[u8]) -> bool {
    match frame.split_first_chunk::<HEADER_LEN>() {
        Some((header, packet)) => for_packet(packet) == Some(header),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_follows_ip_version() {
        assert_eq!(for_packet(&[0x45, 0]), Some(&[0, 0, 0, 2]));
        assert_eq!(for_packet(&[0x60, 0]), Some(&[0, 0, 0, 30]));
        assert_eq!(for_packet(&[0x10]), None);
        assert_eq!(for_packet(&[]), None);
    }

    #[test]
    fn received_frames_are_checked() {
        assert!(check(&[0, 0, 0, 2, 0x45, 0, 0, 20]));
        assert!(check(&[0, 0, 0, 30, 0x60, 0, 0, 0]));
        // Family and version disagree.
        assert!(!check(&[0, 0, 0, 2, 0x60]));
        assert!(!check(&[0, 0, 0, 30, 0x45]));
        // Unknown family, or nothing after the header.
        assert!(!check(&[0, 0, 0, 1, 0x45]));
        assert!(!check(&[0, 0, 0, 2]));
        assert!(!check(&[0, 0]));
    }
}
