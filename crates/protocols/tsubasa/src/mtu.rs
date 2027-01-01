//! Section 5.4 sizes refer to the UDP payload including the carrier.
//! One packet may be fragmented before its paths are chosen, so use the
//! smallest local path budget and the session-wide declaration together.
use std::{borrow::Cow, io};

pub(super) const DEFAULT: u16 = 1280;
const MIN_PAYLOAD: u16 = 512;

#[derive(Clone, Copy)]
pub(super) struct Sizes {
    pub(super) local: u16,
    overhead: usize,
    version: Option<u16>,
    low: u16,
    high: u16,
    largest: u16,
}

impl Sizes {
    pub(super) fn new(local: u16, wrapper: usize) -> Self {
        Self {
            local,
            overhead: crate::crypto::OVERHEAD + wrapper,
            version: None,
            low: 0,
            high: 0,
            largest: DEFAULT,
        }
    }

    pub(super) fn overhead(&self) -> usize {
        self.overhead
    }

    pub(super) fn short(&mut self) {
        self.overhead -= 4;
    }

    pub(super) fn needs_padding(&self, size: usize) -> bool {
        self.high < self.largest
            && (usize::from(self.low)..=usize::from(self.high)).contains(&(self.overhead + size))
    }

    pub(super) fn accept(&mut self, value: &[u8]) -> bool {
        let &[a, b, c, d, e, f, g, h] = value else {
            return false;
        };
        let version = u16::from_be_bytes([a, b]);
        let low = u16::from_be_bytes([c, d]);
        let high = u16::from_be_bytes([e, f]);
        let largest = u16::from_be_bytes([g, h]);
        if low > high || (low == 0 && high != 0) {
            return false;
        }
        let largest = if largest == 0 {
            self.local
        } else {
            largest.min(self.local)
        };
        // If padding above the excluded interval would cross the ceiling,
        // fragment below it instead. Bound the work one datagram can cause.
        let largest = if high >= largest && low != 0 {
            low - 1
        } else {
            largest
        };
        if largest < MIN_PAYLOAD {
            return false;
        }
        if self
            .version
            .is_none_or(|v| version.wrapping_sub(v) as i16 > 0)
        {
            self.version = Some(version);
            self.low = low;
            self.high = high;
            self.largest = largest;
        }
        true
    }

    // A new route may leave no room to pad above the peer's excluded range.
    pub(super) fn shrink(&mut self, payload: u16) -> bool {
        let mut largest = self.largest.min(payload);
        if self.low != 0 && self.high >= largest {
            largest = largest.min(self.low - 1);
        }
        if largest < MIN_PAYLOAD {
            return false;
        }
        self.local = payload;
        self.largest = largest;
        true
    }

    pub(super) fn frame_limit(&self) -> usize {
        usize::from(self.local.min(self.largest)) - self.overhead
    }

    // Pad only after coding the source symbols, and before any trailing
    // fields. Padding is outside the numbered bytes of a stream retry.
    pub(super) fn pad<'a>(&self, frame: &'a [u8]) -> Cow<'a, [u8]> {
        if !self.needs_padding(frame.len()) {
            return Cow::Borrowed(frame);
        }
        let fields = if frame[0] & 0x80 != 0 {
            usize::from(u16::from_be_bytes(*frame.last_chunk().unwrap())) + 2
        } else {
            0
        };
        let (body, tail) = frame.split_at(frame.len() - fields);
        let size = usize::from(self.high) + 1 - self.overhead;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(body);
        out.resize(size - fields, 0);
        out.extend_from_slice(tail);
        Cow::Owned(out)
    }
}

// A route change creates a new socket and re-reads the kernel's estimate.
// Without a route MTU, stay within a 1280-byte outer IP packet.
pub(super) fn connected(_socket: &tokio::net::UdpSocket, ipv6: bool) -> io::Result<u16> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let mtu = {
        use rustix::net::sockopt;
        if ipv6 {
            sockopt::set_ipv6_mtu_discover(_socket, sockopt::Ipv6PathMtuDiscovery::DO)?;
            sockopt::ipv6_mtu(_socket).ok()
        } else {
            sockopt::set_ip_mtu_discover(_socket, sockopt::Ipv4PathMtuDiscovery::DO)?;
            sockopt::ip_mtu(_socket).ok()
        }
    };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let mtu = None;
    udp_payload(ipv6, mtu)
}

fn udp_payload(ipv6: bool, mtu: Option<u32>) -> io::Result<u16> {
    let headers = if ipv6 { 48 } else { 28 };
    let size = mtu
        .unwrap_or(1280)
        .saturating_sub(headers)
        .min(u32::from(DEFAULT)) as u16;
    if size < MIN_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path MTU too small for Tsubasa",
        ));
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Frames, MTU};

    fn sizes(version: u16, low: u16, high: u16, max: u16) -> Vec<u8> {
        [version, low, high, max]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect()
    }

    #[test]
    fn outer_headers_and_declared_exclusions_reduce_the_plaintext_budget() {
        assert_eq!(udp_payload(true, None).unwrap(), 1232);
        assert_eq!(udp_payload(false, Some(1200)).unwrap(), 1172);
        assert!(udp_payload(false, Some(500)).is_err());
        let mut mtu = Sizes::new(1232, 17);
        assert_eq!(mtu.frame_limit(), 1187);
        assert!(mtu.accept(&sizes(u16::MAX, 900, 1200, 1100)));
        assert_eq!(mtu.frame_limit(), 899 - 45);
        assert!(mtu.accept(&sizes(0, 0, 0, 1000)));
        assert!(mtu.accept(&sizes(u16::MAX, 0, 0, 1200)));
        assert!(!mtu.accept(&sizes(1, 1000, 900, 1200)));
        assert!(!mtu.accept(&sizes(1, 10, 1200, 1100)));
        assert!(!mtu.accept(&sizes(1, 0, 0, 1)));
        assert!(!mtu.accept(&[1, 2]));
        assert_eq!(mtu.frame_limit(), 955);
        assert!(mtu.accept(&sizes(1, 0, 0, 0)));
        assert_eq!(mtu.frame_limit(), 1187);
        assert!(mtu.accept(&sizes(2, 900, 1200, 0)));
        assert!(mtu.shrink(1100));
        assert_eq!(mtu.frame_limit(), 899 - 45);
        assert!(mtu.accept(&sizes(3, 30, 1000, 0)));
        assert!(!mtu.shrink(900));
        assert_eq!(mtu.local, 1100);
    }

    #[test]
    fn padding_goes_before_fields_and_after_the_numbered_frame() {
        let mut mtu = Sizes::new(DEFAULT, 9);
        assert!(mtu.accept(&sizes(1, 38, 64, 1200)));
        assert_eq!(mtu.pad(&[3]).len(), 65 - 37);
        let frame = [0x83, 2, 3, 0x11, 0, 1, 0, 5];
        let padded = mtu.pad(&frame);
        assert_eq!(padded.len(), 65 - 37);
        assert_eq!(padded[0], 0x83);
        assert_eq!(&padded[21..], &frame[1..]);
        assert!(padded[1..21].iter().all(|&b| b == 0));
        assert!(matches!(mtu.pad(&[3; 28]), Cow::Borrowed(_)));
    }

    #[test]
    fn shrinking_a_path_retires_large_repairs_and_keeps_reassembly_intact() {
        let mut sender = Frames::new(true);
        let mut receiver = Frames::new(true);
        let old = sender.send(&[1; 1100]);
        let mut mtu = Sizes::new(DEFAULT, 17);
        assert!(mtu.accept(&sizes(1, 545, 585, 600)));
        sender.set_limit(mtu.frame_limit());
        assert!(sender.flush().is_empty());
        let mut frames = sender.send(&[2; MTU]);
        frames.extend(sender.flush());
        assert_ne!(frames[0][1..5], old[0][1..5]);
        let mut packets = Vec::new();
        for (i, frame) in frames.iter().enumerate() {
            let wire = mtu.pad(frame);
            let length = wire.len() + 45;
            assert!(length <= 600 && !(545..=585).contains(&length));
            if i != 0 {
                packets.extend(receiver.receive(&wire));
            }
        }
        assert_eq!(packets, [vec![2; MTU]]);
    }
}
