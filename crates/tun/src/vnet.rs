//! The Linux `virtio_net_hdr` that precedes every packet on a TUN descriptor
//! opened with `IFF_VNET_HDR`, and its mapping to [`Offload`].
//!
//! The header is the legacy 10-byte form (no `num_buffers`). Its 16-bit fields
//! are in the host's byte order, which is what the kernel uses for TUN unless
//! `TUNSETVNETLE`/`TUNSETVNETBE` is set.
use rivulet_core::packet::{ChecksumOffload, Gso, GsoKind, Offload, OffloadCaps};
use std::fmt;

/// Size of `struct virtio_net_hdr`.
pub(crate) const HEADER_LEN: usize = 10;

const F_NEEDS_CSUM: u8 = 1;
const F_DATA_VALID: u8 = 2;

const GSO_NONE: u8 = 0;
const GSO_TCPV4: u8 = 1;
#[cfg(test)]
const GSO_UDP: u8 = 3;
const GSO_TCPV6: u8 = 4;
const GSO_UDP_L4: u8 = 5;
#[cfg(test)]
const GSO_ECN: u8 = 0x80;

const TCP_MIN_HEADER: usize = 20;
const UDP_HEADER: usize = 8;

/// Why a header could not be decoded or encoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VnetError {
    /// The frame is shorter than the header, or offsets point past the packet.
    Truncated,
    /// A segmentation type this crate does not negotiate or understand.
    UnsupportedGso(u8),
    /// Segmentation was requested without a partial checksum to finish.
    GsoWithoutChecksum,
    /// The GSO type disagrees with the packet's IP version.
    VersionMismatch,
    /// The transport header at the checksum start is not valid.
    BadTransportHeader,
    /// Zero segment size with segmentation requested.
    ZeroSegmentSize,
    /// The packet asks for an offload the device did not negotiate.
    NotNegotiated,
}

impl fmt::Display for VnetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_ne_bytes([bytes[at], bytes[at + 1]])
}

/// Decodes the header at the start of `frame` (header followed by the IP
/// packet) received from the kernel.
///
/// The kernel's `hdr_len` is only a hint (it reports the linear part of the
/// buffer), so [`Gso::header_len`] is computed from the packet itself.
pub(crate) fn decode(frame: &[u8]) -> Result<Offload, VnetError> {
    if frame.len() < HEADER_LEN {
        return Err(VnetError::Truncated);
    }
    let flags = frame[0];
    let gso_type = frame[1];
    let gso_size = u16_at(frame, 4);
    let csum_start = u16_at(frame, 6);
    let csum_offset = u16_at(frame, 8);
    let packet = &frame[HEADER_LEN..];

    let mut offload = Offload::none();
    if flags & F_NEEDS_CSUM != 0 {
        let checksum = ChecksumOffload {
            start: csum_start,
            offset: csum_offset,
        };
        check_checksum(&checksum, packet.len())?;
        offload = offload.with_checksum(checksum);
    }
    let _ = flags & F_DATA_VALID; // Verified checksum: nothing left for the stack to do.

    let kind = match gso_type {
        GSO_NONE => return Ok(offload),
        GSO_TCPV4 => GsoKind::TcpV4,
        GSO_TCPV6 => GsoKind::TcpV6,
        GSO_UDP_L4 => GsoKind::Udp,
        other => return Err(VnetError::UnsupportedGso(other)),
    };
    let checksum = offload.checksum.ok_or(VnetError::GsoWithoutChecksum)?;
    if gso_size == 0 {
        return Err(VnetError::ZeroSegmentSize);
    }
    check_version(kind, packet)?;
    let header_len = transport_end(kind, checksum.start, packet)?;
    Ok(offload.with_gso(Gso {
        kind,
        header_len,
        segment_size: gso_size,
    }))
}

/// Encodes the header for sending a packet of `len` bytes that starts with
/// `head` (a [`Packet`](rivulet_core::packet::Packet)'s buffer, followed by its
/// tail) with `offload` on a device that negotiated `caps`. The headers the
/// offload points at must lie within `head`.
pub(crate) fn encode(
    offload: &Offload,
    head: &[u8],
    len: usize,
    caps: &OffloadCaps,
) -> Result<[u8; HEADER_LEN], VnetError> {
    let mut header = [0u8; HEADER_LEN];
    if let Some(checksum) = offload.checksum {
        if !caps.checksum {
            return Err(VnetError::NotNegotiated);
        }
        check_checksum(&checksum, head.len())?;
        header[0] = F_NEEDS_CSUM;
        header[6..8].copy_from_slice(&checksum.start.to_ne_bytes());
        header[8..10].copy_from_slice(&checksum.offset.to_ne_bytes());
    }
    if let Some(gso) = offload.gso {
        let checksum = offload.checksum.ok_or(VnetError::GsoWithoutChecksum)?;
        let (gso_type, negotiated) = match gso.kind {
            GsoKind::TcpV4 => (GSO_TCPV4, caps.tcp_gso),
            GsoKind::TcpV6 => (GSO_TCPV6, caps.tcp_gso),
            GsoKind::Udp => (GSO_UDP_L4, caps.udp_gso),
            _ => return Err(VnetError::UnsupportedGso(GSO_NONE)),
        };
        if !negotiated {
            return Err(VnetError::NotNegotiated);
        }
        if gso.segment_size == 0 {
            return Err(VnetError::ZeroSegmentSize);
        }
        check_version(gso.kind, head)?;
        let header_len = transport_end(gso.kind, checksum.start, head)?;
        if gso.header_len != header_len || usize::from(header_len) > len {
            return Err(VnetError::BadTransportHeader);
        }
        header[1] = gso_type;
        header[2..4].copy_from_slice(&gso.header_len.to_ne_bytes());
        header[4..6].copy_from_slice(&gso.segment_size.to_ne_bytes());
    }
    Ok(header)
}

fn check_checksum(checksum: &ChecksumOffload, len: usize) -> Result<(), VnetError> {
    let end = usize::from(checksum.start) + usize::from(checksum.offset) + 2;
    if end > len {
        return Err(VnetError::Truncated);
    }
    Ok(())
}

fn check_version(kind: GsoKind, packet: &[u8]) -> Result<(), VnetError> {
    let version = packet.first().map(|b| b >> 4);
    let ok = match kind {
        GsoKind::TcpV4 => version == Some(4),
        GsoKind::TcpV6 => version == Some(6),
        _ => matches!(version, Some(4 | 6)),
    };
    if ok {
        Ok(())
    } else {
        Err(VnetError::VersionMismatch)
    }
}

/// Returns the offset just past the transport header that starts at `start`.
fn transport_end(kind: GsoKind, start: u16, packet: &[u8]) -> Result<u16, VnetError> {
    let start = usize::from(start);
    let len = match kind {
        GsoKind::TcpV4 | GsoKind::TcpV6 => {
            let offset_byte = *packet.get(start + 12).ok_or(VnetError::Truncated)?;
            let len = usize::from(offset_byte >> 4) * 4;
            if len < TCP_MIN_HEADER {
                return Err(VnetError::BadTransportHeader);
            }
            len
        }
        _ => UDP_HEADER,
    };
    let end = start + len;
    if end > packet.len() {
        return Err(VnetError::Truncated);
    }
    u16::try_from(end).map_err(|_| VnetError::Truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(tcp: bool, udp: bool, csum: bool) -> OffloadCaps {
        let mut caps = OffloadCaps::default();
        caps.tcp_gso = tcp;
        caps.udp_gso = udp;
        caps.checksum = csum;
        caps.max_packet = 65535;
        caps
    }

    /// An IPv4 + TCP packet (20-byte IP header, `tcp_words` * 4 TCP header)
    /// with `payload` bytes of data.
    fn tcp_v4(tcp_words: u8, payload: usize) -> Vec<u8> {
        let mut p = vec![0u8; 20 + usize::from(tcp_words) * 4 + payload];
        p[0] = 0x45;
        p[9] = 6;
        p[20 + 12] = tcp_words << 4;
        p
    }

    fn tcp_v6(payload: usize) -> Vec<u8> {
        let mut p = vec![0u8; 40 + 20 + payload];
        p[0] = 0x60;
        p[6] = 6;
        p[40 + 12] = 5 << 4;
        p
    }

    fn udp_v4(payload: usize) -> Vec<u8> {
        let mut p = vec![0u8; 20 + 8 + payload];
        p[0] = 0x45;
        p[9] = 17;
        p
    }

    fn frame(header: [u8; HEADER_LEN], packet: &[u8]) -> Vec<u8> {
        let mut f = header.to_vec();
        f.extend_from_slice(packet);
        f
    }

    #[test]
    fn plain_header_decodes_to_no_offload() {
        let packet = udp_v4(10);
        let f = frame([0; HEADER_LEN], &packet);
        assert_eq!(decode(&f).unwrap(), Offload::none());
        // DATA_VALID: checksum already verified, nothing to report.
        let mut header = [0; HEADER_LEN];
        header[0] = F_DATA_VALID;
        assert_eq!(decode(&frame(header, &packet)).unwrap(), Offload::none());
    }

    #[test]
    fn short_frame_is_truncated() {
        assert_eq!(decode(&[0; 9]), Err(VnetError::Truncated));
    }

    #[test]
    fn tcp_gso_round_trip() {
        let packet = tcp_v4(8, 4000); // 32-byte TCP header with options.
        let offload = Offload::none()
            .with_checksum(ChecksumOffload {
                start: 20,
                offset: 16,
            })
            .with_gso(Gso {
                kind: GsoKind::TcpV4,
                header_len: 52,
                segment_size: 1448,
            });
        let header = encode(&offload, &packet, packet.len(), &caps(true, false, true)).unwrap();
        assert_eq!(header[0], F_NEEDS_CSUM);
        assert_eq!(header[1], GSO_TCPV4);
        assert_eq!(u16_at(&header, 2), 52);
        assert_eq!(u16_at(&header, 4), 1448);
        assert_eq!(u16_at(&header, 6), 20);
        assert_eq!(u16_at(&header, 8), 16);
        assert_eq!(decode(&frame(header, &packet)).unwrap(), offload);
    }

    #[test]
    fn encode_with_a_tail_needs_the_headers_in_the_head() {
        let packet = tcp_v4(8, 4000);
        let offload = Offload::none()
            .with_checksum(ChecksumOffload {
                start: 20,
                offset: 16,
            })
            .with_gso(Gso {
                kind: GsoKind::TcpV4,
                header_len: 52,
                segment_size: 1448,
            });
        let all = caps(true, false, true);
        // Headers in the head, payload in the tail: the same header as for
        // the contiguous packet.
        assert_eq!(
            encode(&offload, &packet[..52], packet.len(), &all),
            encode(&offload, &packet, packet.len(), &all)
        );
        // Headers cut by the tail boundary are refused.
        assert_eq!(
            encode(&offload, &packet[..40], packet.len(), &all),
            Err(VnetError::Truncated)
        );
        assert_eq!(
            encode(&offload, &packet[..52], 50, &all),
            Err(VnetError::BadTransportHeader)
        );
    }

    #[test]
    fn decode_ignores_kernel_hdr_len_hint() {
        let packet = tcp_v6(3000);
        let mut header = [0u8; HEADER_LEN];
        header[0] = F_NEEDS_CSUM;
        header[1] = GSO_TCPV6;
        header[2..4].copy_from_slice(&128u16.to_ne_bytes()); // linear length, not headers
        header[4..6].copy_from_slice(&1440u16.to_ne_bytes());
        header[6..8].copy_from_slice(&40u16.to_ne_bytes());
        header[8..10].copy_from_slice(&16u16.to_ne_bytes());
        let gso = decode(&frame(header, &packet)).unwrap().gso.unwrap();
        assert_eq!(gso.kind, GsoKind::TcpV6);
        assert_eq!(gso.header_len, 60);
        assert_eq!(gso.segment_size, 1440);
    }

    #[test]
    fn udp_l4_round_trip() {
        let packet = udp_v4(3000);
        let offload = Offload::none()
            .with_checksum(ChecksumOffload {
                start: 20,
                offset: 6,
            })
            .with_gso(Gso {
                kind: GsoKind::Udp,
                header_len: 28,
                segment_size: 1200,
            });
        let header = encode(&offload, &packet, packet.len(), &caps(false, true, true)).unwrap();
        assert_eq!(header[1], GSO_UDP_L4);
        assert_eq!(decode(&frame(header, &packet)).unwrap(), offload);
    }

    #[test]
    fn checksum_only_round_trip() {
        let packet = udp_v4(100);
        let offload = Offload::none().with_checksum(ChecksumOffload {
            start: 20,
            offset: 6,
        });
        let header = encode(&offload, &packet, packet.len(), &caps(false, false, true)).unwrap();
        assert_eq!(header[1], GSO_NONE);
        assert_eq!(decode(&frame(header, &packet)).unwrap(), offload);
    }

    #[test]
    fn rejects_unsupported_gso_types() {
        let packet = udp_v4(100);
        for gso_type in [GSO_UDP, GSO_TCPV4 | GSO_ECN, 7] {
            let mut header = [0u8; HEADER_LEN];
            header[0] = F_NEEDS_CSUM;
            header[1] = gso_type;
            header[4] = 1;
            header[6] = 20;
            header[8] = 6;
            assert!(
                matches!(
                    decode(&frame(header, &packet)),
                    Err(VnetError::UnsupportedGso(_))
                ),
                "{gso_type}"
            );
        }
    }

    #[test]
    fn rejects_inconsistent_metadata() {
        let packet = tcp_v4(5, 100);
        let gso = Gso {
            kind: GsoKind::TcpV4,
            header_len: 40,
            segment_size: 50,
        };
        let csum = ChecksumOffload {
            start: 20,
            offset: 16,
        };
        let all = caps(true, true, true);
        // Segmentation without checksum offload.
        assert_eq!(
            encode(&Offload::none().with_gso(gso), &packet, packet.len(), &all),
            Err(VnetError::GsoWithoutChecksum)
        );
        // Not negotiated.
        let both = Offload::none().with_checksum(csum).with_gso(gso);
        assert_eq!(
            encode(&both, &packet, packet.len(), &caps(false, true, true)),
            Err(VnetError::NotNegotiated)
        );
        assert_eq!(
            encode(&both, &packet, packet.len(), &OffloadCaps::default()),
            Err(VnetError::NotNegotiated)
        );
        // Wrong IP version.
        let v6 = Offload::none().with_checksum(csum).with_gso(Gso {
            kind: GsoKind::TcpV6,
            ..gso
        });
        assert_eq!(
            encode(&v6, &packet, packet.len(), &all),
            Err(VnetError::VersionMismatch)
        );
        // Header length disagrees with the TCP data offset.
        let wrong_len = Offload::none().with_checksum(csum).with_gso(Gso {
            header_len: 52,
            ..gso
        });
        assert_eq!(
            encode(&wrong_len, &packet, packet.len(), &all),
            Err(VnetError::BadTransportHeader)
        );
        // Checksum field past the end.
        let past = Offload::none().with_checksum(ChecksumOffload {
            start: 130,
            offset: 16,
        });
        assert_eq!(
            encode(&past, &packet, packet.len(), &all),
            Err(VnetError::Truncated)
        );
        // Zero segment size.
        let zero = Offload::none().with_checksum(csum).with_gso(Gso {
            segment_size: 0,
            ..gso
        });
        assert_eq!(
            encode(&zero, &packet, packet.len(), &all),
            Err(VnetError::ZeroSegmentSize)
        );
        assert!(encode(&both, &packet, packet.len(), &all).is_ok());
    }

    #[test]
    fn rejects_bad_tcp_data_offset_on_receive() {
        let mut packet = tcp_v4(5, 100);
        packet[32] = 4 << 4; // 16-byte TCP header is invalid.
        let mut header = [0u8; HEADER_LEN];
        header[0] = F_NEEDS_CSUM;
        header[1] = GSO_TCPV4;
        header[4] = 100;
        header[6] = 20;
        header[8] = 16;
        assert_eq!(
            decode(&frame(header, &packet)),
            Err(VnetError::BadTransportHeader)
        );
        header[0] = 0;
        assert_eq!(
            decode(&frame(header, &packet)),
            Err(VnetError::GsoWithoutChecksum)
        );
    }

    #[test]
    fn no_offload_encodes_zero_header() {
        let packet = udp_v4(10);
        assert_eq!(
            encode(
                &Offload::none(),
                &packet,
                packet.len(),
                &OffloadCaps::default()
            )
            .unwrap(),
            [0; HEADER_LEN]
        );
    }
}
