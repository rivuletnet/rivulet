//! IPv4 and IPv6 headers, including IPv6 extension header skipping.
use super::{IpProtocol, ParseError, be16, be32};
use crate::checksum;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Most IPv6 extension headers followed before giving up.
const MAX_EXTENSION_HEADERS: usize = 8;

/// A validated IPv4 header. The view covers the header including options.
#[derive(Clone, Copy, Debug)]
pub struct Ipv4Header<'a> {
    bytes: &'a [u8],
}
impl<'a> Ipv4Header<'a> {
    /// Length of a header without options.
    pub const MIN_LEN: usize = 20;
    /// Header length in bytes, including options.
    pub fn header_len(&self) -> usize {
        self.bytes.len()
    }
    /// DSCP and ECN bits.
    pub fn dscp_ecn(&self) -> u8 {
        self.bytes[1]
    }
    /// Total length field: header plus payload.
    pub fn total_len(&self) -> u16 {
        be16(self.bytes, 2)
    }
    /// Identification field.
    pub fn ident(&self) -> u16 {
        be16(self.bytes, 4)
    }
    /// The don't-fragment flag.
    pub fn dont_fragment(&self) -> bool {
        self.bytes[6] & 0x40 != 0
    }
    /// The more-fragments flag.
    pub fn more_fragments(&self) -> bool {
        self.bytes[6] & 0x20 != 0
    }
    /// Fragment offset in 8-byte units.
    pub fn fragment_offset(&self) -> u16 {
        be16(self.bytes, 6) & 0x1fff
    }
    /// Time to live.
    pub fn ttl(&self) -> u8 {
        self.bytes[8]
    }
    /// Payload protocol.
    pub fn protocol(&self) -> IpProtocol {
        IpProtocol(self.bytes[9])
    }
    /// Stored header checksum.
    pub fn checksum(&self) -> u16 {
        be16(self.bytes, 10)
    }
    /// Source address.
    pub fn src(&self) -> Ipv4Addr {
        Ipv4Addr::new(
            self.bytes[12],
            self.bytes[13],
            self.bytes[14],
            self.bytes[15],
        )
    }
    /// Destination address.
    pub fn dst(&self) -> Ipv4Addr {
        Ipv4Addr::new(
            self.bytes[16],
            self.bytes[17],
            self.bytes[18],
            self.bytes[19],
        )
    }
    /// Raw option bytes after the fixed header, possibly empty.
    pub fn options(&self) -> &'a [u8] {
        &self.bytes[Self::MIN_LEN..]
    }
    /// The header bytes.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

/// A validated IPv6 fixed header.
#[derive(Clone, Copy, Debug)]
pub struct Ipv6Header<'a> {
    bytes: &'a [u8],
}
impl<'a> Ipv6Header<'a> {
    /// Length of the fixed header.
    pub const LEN: usize = 40;
    /// Traffic class.
    pub fn traffic_class(&self) -> u8 {
        ((be16(self.bytes, 0) >> 4) & 0xff) as u8
    }
    /// Flow label (20 bits).
    pub fn flow_label(&self) -> u32 {
        be32(self.bytes, 0) & 0x000f_ffff
    }
    /// Payload length field: extension headers plus transport.
    pub fn payload_len(&self) -> u16 {
        be16(self.bytes, 4)
    }
    /// The first next-header value, before any extension header.
    pub fn next_header(&self) -> IpProtocol {
        IpProtocol(self.bytes[6])
    }
    /// Hop limit.
    pub fn hop_limit(&self) -> u8 {
        self.bytes[7]
    }
    /// Source address.
    pub fn src(&self) -> Ipv6Addr {
        Ipv6Addr::from(addr16(&self.bytes[8..24]))
    }
    /// Destination address.
    pub fn dst(&self) -> Ipv6Addr {
        Ipv6Addr::from(addr16(&self.bytes[24..40]))
    }
    /// The fixed header bytes.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

fn addr16(b: &[u8]) -> [u8; 16] {
    let mut a = [0; 16];
    a.copy_from_slice(b);
    a
}

/// The IP header of a parsed packet.
#[derive(Clone, Copy, Debug)]
pub enum IpHeader<'a> {
    /// IPv4.
    V4(Ipv4Header<'a>),
    /// IPv6 (the fixed header; extension headers are skipped).
    V6(Ipv6Header<'a>),
}

/// A validated IP packet: its header, the transport protocol after any IPv6
/// extension headers, and the transport bytes.
#[derive(Clone, Copy, Debug)]
pub struct IpPacket<'a> {
    bytes: &'a [u8],
    header: IpHeader<'a>,
    protocol: IpProtocol,
    transport: usize,
}
impl<'a> IpPacket<'a> {
    /// Parses and validates a packet starting at its IP header.
    ///
    /// Bytes past the length the header declares (link padding) are ignored.
    /// The IPv4 header checksum is verified. Fragments are refused with
    /// [`ParseError::Fragment`], which callers count and drop.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ParseError> {
        match bytes.first().map(|b| b >> 4) {
            Some(4) => Self::parse_v4(bytes),
            Some(6) => Self::parse_v6(bytes),
            Some(_) => Err(ParseError::Version),
            None => Err(ParseError::Truncated),
        }
    }

    fn parse_v4(bytes: &'a [u8]) -> Result<Self, ParseError> {
        if bytes.len() < Ipv4Header::MIN_LEN {
            return Err(ParseError::Truncated);
        }
        let header_len = usize::from(bytes[0] & 0x0f) * 4;
        let total = usize::from(be16(bytes, 2));
        if header_len < Ipv4Header::MIN_LEN || total < header_len {
            return Err(ParseError::HeaderLength);
        }
        if bytes.len() < total {
            return Err(ParseError::Truncated);
        }
        let bytes = &bytes[..total];
        let header = Ipv4Header {
            bytes: &bytes[..header_len],
        };
        if !checksum::verify(header.bytes) {
            return Err(ParseError::HeaderChecksum);
        }
        if header.more_fragments() || header.fragment_offset() != 0 {
            return Err(ParseError::Fragment);
        }
        Ok(Self {
            bytes,
            header: IpHeader::V4(header),
            protocol: header.protocol(),
            transport: header_len,
        })
    }

    fn parse_v6(bytes: &'a [u8]) -> Result<Self, ParseError> {
        if bytes.len() < Ipv6Header::LEN {
            return Err(ParseError::Truncated);
        }
        let payload = usize::from(be16(bytes, 4));
        let total = Ipv6Header::LEN + payload;
        if payload == 0 && bytes[6] == IpProtocol::HOP_BY_HOP.0 {
            // A jumbogram (RFC 2675) declares its length in an option instead.
            return Err(ParseError::ExtensionHeaders);
        }
        if bytes.len() < total {
            return Err(ParseError::Truncated);
        }
        let bytes = &bytes[..total];
        let header = Ipv6Header {
            bytes: &bytes[..Ipv6Header::LEN],
        };
        let mut protocol = header.next_header();
        let mut at = Ipv6Header::LEN;
        for _ in 0..=MAX_EXTENSION_HEADERS {
            let len = match protocol {
                IpProtocol::IPV6_FRAGMENT => return Err(ParseError::Fragment),
                IpProtocol::HOP_BY_HOP
                | IpProtocol::IPV6_ROUTING
                | IpProtocol::IPV6_DEST_OPTS
                | IpProtocol::MOBILITY
                | IpProtocol::HIP
                | IpProtocol::SHIM6 => {
                    // RFC 6564 uniform format: length in 8-byte units, minus one.
                    let ext = bytes.get(at..at + 2).ok_or(ParseError::Truncated)?;
                    (usize::from(ext[1]) + 1) * 8
                }
                IpProtocol::AH => {
                    // RFC 4302: length in 4-byte units, minus two.
                    let ext = bytes.get(at..at + 2).ok_or(ParseError::Truncated)?;
                    (usize::from(ext[1]) + 2) * 4
                }
                _ => {
                    return Ok(Self {
                        bytes,
                        header: IpHeader::V6(header),
                        protocol,
                        transport: at,
                    });
                }
            };
            if bytes.len() < at + len {
                return Err(ParseError::Truncated);
            }
            protocol = IpProtocol(bytes[at]);
            at += len;
        }
        Err(ParseError::ExtensionHeaders)
    }

    /// The IP header.
    pub fn header(&self) -> IpHeader<'a> {
        self.header
    }
    /// Source address.
    pub fn src(&self) -> IpAddr {
        match self.header {
            IpHeader::V4(h) => h.src().into(),
            IpHeader::V6(h) => h.src().into(),
        }
    }
    /// Destination address.
    pub fn dst(&self) -> IpAddr {
        match self.header {
            IpHeader::V4(h) => h.dst().into(),
            IpHeader::V6(h) => h.dst().into(),
        }
    }
    /// TTL or hop limit.
    pub fn hop_limit(&self) -> u8 {
        match self.header {
            IpHeader::V4(h) => h.ttl(),
            IpHeader::V6(h) => h.hop_limit(),
        }
    }
    /// The transport protocol, after IPv6 extension headers.
    pub fn protocol(&self) -> IpProtocol {
        self.protocol
    }
    /// Offset of the transport header: the IP header plus any extension
    /// headers.
    pub fn transport_offset(&self) -> usize {
        self.transport
    }
    /// The transport bytes (header and payload).
    pub fn payload(&self) -> &'a [u8] {
        &self.bytes[self.transport..]
    }
    /// The whole packet as declared by its length fields.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }
    /// Packet length as declared by its length fields.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
    /// Always false: a parsed packet has at least a header.
    pub fn is_empty(&self) -> bool {
        false
    }
}
