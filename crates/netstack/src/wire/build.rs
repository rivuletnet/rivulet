//! Header emitters: they prepend transport and IP headers in front of a
//! payload already in a [`Buf`], using its headroom, so the payload is never
//! moved.
use super::{IcmpPacket, IpProtocol, TcpFlags, TcpSegment, UdpDatagram, ip::Ipv4Header};
use crate::checksum::{self, Checksum};
use rivulet_core::{
    buf::Buf,
    packet::{ChecksumOffload, Offload},
};
use std::{fmt, net::IpAddr};

/// How transport checksums are produced.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ChecksumMode {
    /// Compute the full checksum in software.
    #[default]
    Compute,
    /// Store only the pseudo-header sum and let the device finish it; the
    /// returned [`Offload`] describes where. Use only when the queue reports
    /// [`OffloadCaps::checksum`](rivulet_core::packet::OffloadCaps::checksum).
    /// ICMPv4 has no pseudo-header and is always computed.
    Offload,
}

/// Why headers could not be emitted. The buffer is left unchanged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum BuildError {
    /// The buffer's headroom is smaller than the headers.
    Headroom {
        /// Bytes of headroom the headers need.
        needed: usize,
    },
    /// Source and destination are of different address families, or the
    /// protocol does not exist in the family.
    AddressFamily,
    /// The packet would exceed the largest length its header can express.
    TooLong,
}
impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Headroom { needed } => write!(f, "headers need {needed} bytes of headroom"),
            Self::AddressFamily => f.write_str("mismatched address families"),
            Self::TooLong => f.write_str("packet too long"),
        }
    }
}
impl std::error::Error for BuildError {}

/// IP header fields for an outgoing packet. The protocol and lengths are
/// filled in by the transport emitter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IpRepr {
    /// Source address.
    pub src: IpAddr,
    /// Destination address; must be the same family as `src`.
    pub dst: IpAddr,
    /// TTL or hop limit.
    pub hop_limit: u8,
    /// IPv4 DSCP/ECN byte or IPv6 traffic class.
    pub traffic_class: u8,
    /// IPv4 identification (ignored for IPv6).
    pub ident: u16,
    /// IPv4 don't-fragment flag (ignored for IPv6).
    pub dont_fragment: bool,
    /// IPv6 flow label, 20 bits (ignored for IPv4).
    pub flow_label: u32,
}
impl IpRepr {
    /// Default hop limit for packets the stack originates.
    pub const DEFAULT_HOP_LIMIT: u8 = 64;
    /// Fields with defaults: hop limit 64, no DSCP, identification 0.
    pub const fn new(src: IpAddr, dst: IpAddr) -> Self {
        Self {
            src,
            dst,
            hop_limit: Self::DEFAULT_HOP_LIMIT,
            traffic_class: 0,
            ident: 0,
            dont_fragment: false,
            flow_label: 0,
        }
    }
    /// Length of the IP header this emits.
    pub fn header_len(&self) -> usize {
        match self.src {
            IpAddr::V4(_) => Ipv4Header::MIN_LEN,
            IpAddr::V6(_) => 40,
        }
    }
    fn check(&self) -> Result<(), BuildError> {
        if self.src.is_ipv4() == self.dst.is_ipv4() {
            Ok(())
        } else {
            Err(BuildError::AddressFamily)
        }
    }
    /// Writes the header for a payload of `payload_len` bytes into `out`,
    /// which must be [`IpRepr::header_len`] bytes.
    fn write(&self, protocol: IpProtocol, payload_len: usize, out: &mut [u8]) {
        match (self.src, self.dst) {
            (IpAddr::V4(src), IpAddr::V4(dst)) => {
                let total = (Ipv4Header::MIN_LEN + payload_len) as u16;
                out[0] = 0x45;
                out[1] = self.traffic_class;
                out[2..4].copy_from_slice(&total.to_be_bytes());
                out[4..6].copy_from_slice(&self.ident.to_be_bytes());
                out[6] = if self.dont_fragment { 0x40 } else { 0 };
                out[7] = 0;
                out[8] = self.hop_limit;
                out[9] = protocol.0;
                out[10..12].fill(0);
                out[12..16].copy_from_slice(&src.octets());
                out[16..20].copy_from_slice(&dst.octets());
                let sum = checksum::checksum(&out[..Ipv4Header::MIN_LEN]);
                out[10..12].copy_from_slice(&sum.to_be_bytes());
            }
            (IpAddr::V6(src), IpAddr::V6(dst)) => {
                let first = (6u32 << 28)
                    | (u32::from(self.traffic_class) << 20)
                    | (self.flow_label & 0x000f_ffff);
                out[0..4].copy_from_slice(&first.to_be_bytes());
                out[4..6].copy_from_slice(&(payload_len as u16).to_be_bytes());
                out[6] = protocol.0;
                out[7] = self.hop_limit;
                out[8..24].copy_from_slice(&src.octets());
                out[24..40].copy_from_slice(&dst.octets());
            }
            _ => unreachable!("checked by IpRepr::check"),
        }
    }
    /// Prepends the IP header for a payload of another `protocol` (the
    /// whole of `buf`), as is.
    pub fn emit_raw(&self, protocol: IpProtocol, buf: &mut Buf) -> Result<(), BuildError> {
        self.check()?;
        let len = self.header_len();
        if buf.headroom() < len {
            return Err(BuildError::Headroom { needed: len });
        }
        let payload = buf.as_slice().len();
        if payload > self.max_payload() {
            return Err(BuildError::TooLong);
        }
        let mut header = [0u8; 40];
        self.write(protocol, payload, &mut header[..len]);
        let fitted = buf.prepend(&header[..len]);
        debug_assert!(fitted, "headroom checked above");
        Ok(())
    }
    fn max_payload(&self) -> usize {
        match self.src {
            IpAddr::V4(_) => usize::from(u16::MAX) - Ipv4Header::MIN_LEN,
            IpAddr::V6(_) => usize::from(u16::MAX),
        }
    }
}

/// Where a transport header keeps its checksum and whether it covers a
/// pseudo-header.
struct TransportChecksum {
    offset: usize,
    pseudo: bool,
    /// UDP transmits a computed zero as all ones (RFC 768).
    zero_as_ones: bool,
}

/// Prepends `header` (checksum field zeroed) and the IP header. `tail` is
/// payload that follows `buf` on the wire (a packet's tail, in parts): it
/// counts in the lengths and the checksum.
fn emit(
    ip: &IpRepr,
    protocol: IpProtocol,
    header: &mut [u8],
    csum: TransportChecksum,
    mode: ChecksumMode,
    buf: &mut Buf,
    tail: &[&[u8]],
) -> Result<Offload, BuildError> {
    ip.check()?;
    let ip_len = ip.header_len();
    let needed = ip_len + header.len();
    if buf.headroom() < needed {
        return Err(BuildError::Headroom { needed });
    }
    let tail_len: usize = tail.iter().map(|part| part.len()).sum();
    let segment_len = header.len() + buf.as_slice().len() + tail_len;
    if segment_len > ip.max_payload() {
        return Err(BuildError::TooLong);
    }
    let mut sum = if csum.pseudo {
        checksum::pseudo_header(ip.src, ip.dst, protocol.0, segment_len as u32)
    } else {
        Checksum::new()
    };
    let mut offload = Offload::none();
    let value = if mode == ChecksumMode::Offload && csum.pseudo {
        offload = offload.with_checksum(ChecksumOffload {
            start: ip_len as u16,
            offset: csum.offset as u16,
        });
        sum.fold()
    } else {
        sum.add(header);
        sum.add(buf.as_slice());
        for part in tail {
            sum.add(part);
        }
        match sum.finish() {
            0 if csum.zero_as_ones => 0xffff,
            v => v,
        }
    };
    header[csum.offset..csum.offset + 2].copy_from_slice(&value.to_be_bytes());
    let mut ip_header = [0u8; 40];
    ip.write(protocol, segment_len, &mut ip_header[..ip_len]);
    let fitted = buf.prepend(header) && buf.prepend(&ip_header[..ip_len]);
    debug_assert!(fitted, "headroom checked above");
    Ok(offload)
}

/// UDP header fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UdpRepr {
    /// Source port.
    pub src_port: u16,
    /// Destination port.
    pub dst_port: u16,
}
impl UdpRepr {
    /// Prepends the UDP and IP headers to the payload in `buf`.
    pub fn emit(
        &self,
        ip: &IpRepr,
        buf: &mut Buf,
        mode: ChecksumMode,
    ) -> Result<Offload, BuildError> {
        let mut header = [0u8; UdpDatagram::HEADER_LEN];
        header[0..2].copy_from_slice(&self.src_port.to_be_bytes());
        header[2..4].copy_from_slice(&self.dst_port.to_be_bytes());
        let len = UdpDatagram::HEADER_LEN + buf.as_slice().len();
        // IPv6 has no room for larger datagrams without jumbograms; IPv4's
        // limit is stricter and checked by `emit`.
        let len = u16::try_from(len).map_err(|_| BuildError::TooLong)?;
        header[4..6].copy_from_slice(&len.to_be_bytes());
        let csum = TransportChecksum {
            offset: UdpDatagram::CHECKSUM_OFFSET,
            pseudo: true,
            zero_as_ones: true,
        };
        emit(ip, IpProtocol::UDP, &mut header, csum, mode, buf, &[])
    }
}

/// TCP options to emit. Emission order and padding follow common practice:
/// MSS, SACK-permitted with timestamps, window scale, then SACK blocks, each
/// aligned to four bytes with no-ops.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TcpOptions<'a> {
    /// Maximum segment size.
    pub mss: Option<u16>,
    /// Window scale shift.
    pub window_scale: Option<u8>,
    /// SACK permitted.
    pub sack_permitted: bool,
    /// Timestamps `(value, echo)`.
    pub timestamps: Option<(u32, u32)>,
    /// SACK blocks `(left, right)`. Blocks that do not fit in the 40-byte
    /// option space are left out, last first.
    pub sack: &'a [(u32, u32)],
}
impl TcpOptions<'_> {
    /// Most option bytes a TCP header holds.
    pub const MAX_LEN: usize = 40;
    fn fixed_len(&self) -> usize {
        let mut len = 0;
        if self.mss.is_some() {
            len += 4;
        }
        if self.timestamps.is_some() {
            len += 12;
        } else if self.sack_permitted {
            len += 4;
        }
        if self.window_scale.is_some() {
            len += 4;
        }
        len
    }
    /// SACK blocks that fit after the other options.
    fn sack_blocks(&self) -> usize {
        let room = Self::MAX_LEN.saturating_sub(self.fixed_len());
        if room < 12 {
            0
        } else {
            self.sack.len().min((room - 4) / 8)
        }
    }
    /// Length of the encoded options, a multiple of four.
    pub fn len(&self) -> usize {
        let blocks = self.sack_blocks();
        self.fixed_len() + if blocks > 0 { 4 + 8 * blocks } else { 0 }
    }
    /// Whether no option is set.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn write(&self, out: &mut [u8]) {
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        if let Some(mss) = self.mss {
            let [hi, lo] = mss.to_be_bytes();
            put(&[2, 4, hi, lo]);
        }
        match (self.timestamps, self.sack_permitted) {
            (Some((value, echo)), sack) => {
                put(if sack { &[4, 2, 8, 10] } else { &[1, 1, 8, 10] });
                put(&value.to_be_bytes());
                put(&echo.to_be_bytes());
            }
            (None, true) => put(&[1, 1, 4, 2]),
            (None, false) => {}
        }
        if let Some(shift) = self.window_scale {
            put(&[1, 3, 3, shift]);
        }
        let blocks = self.sack_blocks();
        if blocks > 0 {
            put(&[1, 1, 5, (2 + 8 * blocks) as u8]);
            for &(left, right) in &self.sack[..blocks] {
                put(&left.to_be_bytes());
                put(&right.to_be_bytes());
            }
        }
    }
}

/// TCP header fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TcpRepr<'a> {
    /// Source port.
    pub src_port: u16,
    /// Destination port.
    pub dst_port: u16,
    /// Sequence number.
    pub seq: u32,
    /// Acknowledgment number.
    pub ack: u32,
    /// Control flags.
    pub flags: TcpFlags,
    /// Window field, already scaled down.
    pub window: u16,
    /// Urgent pointer.
    pub urgent: u16,
    /// Options.
    pub options: TcpOptions<'a>,
}
impl TcpRepr<'_> {
    /// Header length including options.
    pub fn header_len(&self) -> usize {
        TcpSegment::MIN_LEN + self.options.len()
    }
    /// Prepends the TCP and IP headers to the payload in `buf`.
    pub fn emit(
        &self,
        ip: &IpRepr,
        buf: &mut Buf,
        mode: ChecksumMode,
    ) -> Result<Offload, BuildError> {
        self.emit_with_tail(ip, buf, &[], mode)
    }
    /// Prepends the TCP and IP headers to `buf` for a segment whose payload
    /// is the bytes in `buf` followed by the parts of `tail`, the bytes the
    /// packet's [tail](rivulet_core::packet::Packet::tail) will carry.
    /// Lengths and the checksum cover all of them.
    pub fn emit_with_tail(
        &self,
        ip: &IpRepr,
        buf: &mut Buf,
        tail: &[&[u8]],
        mode: ChecksumMode,
    ) -> Result<Offload, BuildError> {
        let mut storage = [0u8; TcpSegment::MIN_LEN + TcpOptions::MAX_LEN];
        let header = &mut storage[..self.header_len()];
        header[0..2].copy_from_slice(&self.src_port.to_be_bytes());
        header[2..4].copy_from_slice(&self.dst_port.to_be_bytes());
        header[4..8].copy_from_slice(&self.seq.to_be_bytes());
        header[8..12].copy_from_slice(&self.ack.to_be_bytes());
        header[12] = ((header.len() / 4) as u8) << 4;
        header[13] = self.flags.0;
        header[14..16].copy_from_slice(&self.window.to_be_bytes());
        header[18..20].copy_from_slice(&self.urgent.to_be_bytes());
        self.options.write(&mut header[TcpSegment::MIN_LEN..]);
        let csum = TransportChecksum {
            offset: TcpSegment::CHECKSUM_OFFSET,
            pseudo: true,
            zero_as_ones: false,
        };
        emit(ip, IpProtocol::TCP, header, csum, mode, buf, tail)
    }
}

/// An ICMP message header. The body (echo data or the invoking packet) is
/// the payload already in the buffer. The family follows from [`IpRepr`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IcmpRepr {
    /// Message type.
    pub kind: u8,
    /// Message code.
    pub code: u8,
    /// The four bytes after the checksum.
    pub rest: [u8; 4],
}
impl IcmpRepr {
    /// An echo request or reply header.
    pub fn echo(kind: u8, ident: u16, seq: u16) -> Self {
        let [a, b] = ident.to_be_bytes();
        let [c, d] = seq.to_be_bytes();
        Self {
            kind,
            code: 0,
            rest: [a, b, c, d],
        }
    }
    /// Prepends the ICMP and IP headers. ICMPv6 covers a pseudo-header;
    /// ICMPv4 does not. The checksum is always computed in software.
    pub fn emit(&self, ip: &IpRepr, buf: &mut Buf) -> Result<Offload, BuildError> {
        let mut header = [self.kind, self.code, 0, 0, 0, 0, 0, 0];
        header[4..8].copy_from_slice(&self.rest);
        let v6 = ip.src.is_ipv6();
        let protocol = if v6 {
            IpProtocol::ICMPV6
        } else {
            IpProtocol::ICMP
        };
        let csum = TransportChecksum {
            offset: IcmpPacket::CHECKSUM_OFFSET,
            pseudo: v6,
            zero_as_ones: false,
        };
        emit(
            ip,
            protocol,
            &mut header,
            csum,
            ChecksumMode::Compute,
            buf,
            &[],
        )
    }
}
