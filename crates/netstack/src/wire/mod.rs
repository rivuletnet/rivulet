//! Zero-copy views over IPv4, IPv6, TCP, UDP and ICMP packets, and emitters
//! that write their headers into a buffer's headroom.
//!
//! Every `parse` checks lengths before exposing a view, so accessors never
//! index out of bounds and no input can make parsing panic. Views borrow the
//! packet bytes; payloads are sub-slices, never copies.
mod build;
mod icmp;
mod ip;
mod tcp;
mod udp;

pub use build::{BuildError, ChecksumMode, IcmpRepr, IpRepr, TcpOptions, TcpRepr, UdpRepr};
pub use icmp::{IcmpPacket, icmpv4, icmpv6};
pub use ip::{IpHeader, IpPacket, Ipv4Header, Ipv6Header};
pub use tcp::{SackBlocks, TcpFlags, TcpOption, TcpOptionIter, TcpSegment};
pub use udp::UdpDatagram;

use std::{fmt, net::IpAddr};

/// An IP protocol number (IPv4 `protocol`, IPv6 `next header`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct IpProtocol(pub u8);
impl IpProtocol {
    /// IPv6 hop-by-hop options.
    pub const HOP_BY_HOP: Self = Self(0);
    /// ICMP for IPv4.
    pub const ICMP: Self = Self(1);
    /// TCP.
    pub const TCP: Self = Self(6);
    /// UDP.
    pub const UDP: Self = Self(17);
    /// IPv6 routing header.
    pub const IPV6_ROUTING: Self = Self(43);
    /// IPv6 fragment header.
    pub const IPV6_FRAGMENT: Self = Self(44);
    /// Encapsulating security payload.
    pub const ESP: Self = Self(50);
    /// Authentication header.
    pub const AH: Self = Self(51);
    /// ICMP for IPv6.
    pub const ICMPV6: Self = Self(58);
    /// IPv6 "no next header".
    pub const IPV6_NONE: Self = Self(59);
    /// IPv6 destination options.
    pub const IPV6_DEST_OPTS: Self = Self(60);
    /// Mobility header.
    pub const MOBILITY: Self = Self(135);
    /// Host identity protocol.
    pub const HIP: Self = Self(139);
    /// Shim6.
    pub const SHIM6: Self = Self(140);
}

/// Why bytes are not an acceptable packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ParseError {
    /// Fewer bytes than a header or a length field requires.
    Truncated,
    /// The IP version is neither 4 nor 6.
    Version,
    /// A header length field is smaller than the fixed header.
    HeaderLength,
    /// The IPv4 header checksum does not verify.
    HeaderChecksum,
    /// The packet is an IP fragment; reassembly is not supported.
    Fragment,
    /// The IPv6 extension header chain is too long or uses a jumbogram.
    ExtensionHeaders,
    /// A TCP option has an invalid length or runs past the header.
    TcpOptions,
    /// A transport length field is inconsistent with the IP payload.
    Length,
}
impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "truncated packet",
            Self::Version => "unknown IP version",
            Self::HeaderLength => "invalid header length",
            Self::HeaderChecksum => "bad IPv4 header checksum",
            Self::Fragment => "IP fragment",
            Self::ExtensionHeaders => "unsupported IPv6 extension headers",
            Self::TcpOptions => "malformed TCP options",
            Self::Length => "inconsistent transport length",
        })
    }
}
impl std::error::Error for ParseError {}

/// Reads a big-endian `u16` at `at`; callers have checked the length.
fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}
/// Reads a big-endian `u32` at `at`; callers have checked the length.
fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Whether `ip` names a single host: not multicast, broadcast or unspecified.
pub(crate) fn unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => !(a.is_multicast() || a.is_broadcast() || a.is_unspecified()),
        IpAddr::V6(a) => !(a.is_multicast() || a.is_unspecified()),
    }
}
