//! ICMPv4 and ICMPv6 messages.
use super::{ParseError, be16};

/// ICMPv4 message types and codes used by the stack.
pub mod icmpv4 {
    /// Echo reply.
    pub const ECHO_REPLY: u8 = 0;
    /// Destination unreachable.
    pub const DEST_UNREACHABLE: u8 = 3;
    /// Echo request.
    pub const ECHO_REQUEST: u8 = 8;
    /// Time exceeded.
    pub const TIME_EXCEEDED: u8 = 11;
    /// Destination unreachable code: port unreachable.
    pub const CODE_PORT_UNREACHABLE: u8 = 3;
    /// Destination unreachable code: fragmentation needed and DF set.
    pub const CODE_FRAG_NEEDED: u8 = 4;
    /// Destination unreachable code: communication administratively prohibited.
    pub const CODE_ADMIN_PROHIBITED: u8 = 13;
}
/// ICMPv6 message types and codes used by the stack.
pub mod icmpv6 {
    /// Destination unreachable.
    pub const DEST_UNREACHABLE: u8 = 1;
    /// Packet too big.
    pub const PACKET_TOO_BIG: u8 = 2;
    /// Time exceeded.
    pub const TIME_EXCEEDED: u8 = 3;
    /// Echo request.
    pub const ECHO_REQUEST: u8 = 128;
    /// Echo reply.
    pub const ECHO_REPLY: u8 = 129;
    /// Destination unreachable code: communication administratively prohibited.
    pub const CODE_ADMIN_PROHIBITED: u8 = 1;
    /// Destination unreachable code: port unreachable.
    pub const CODE_PORT_UNREACHABLE: u8 = 4;
}

/// A validated ICMPv4 or ICMPv6 message; which one follows from the IP
/// header it came in.
#[derive(Clone, Copy, Debug)]
pub struct IcmpPacket<'a> {
    bytes: &'a [u8],
}
impl<'a> IcmpPacket<'a> {
    /// Length of the type, code, checksum and four-byte rest-of-header.
    pub const HEADER_LEN: usize = 8;
    /// Offset of the checksum field.
    pub const CHECKSUM_OFFSET: usize = 2;
    /// Checks that the fixed header is present.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ParseError> {
        if bytes.len() < Self::HEADER_LEN {
            return Err(ParseError::Truncated);
        }
        Ok(Self { bytes })
    }
    /// Message type.
    pub fn kind(&self) -> u8 {
        self.bytes[0]
    }
    /// Message code.
    pub fn code(&self) -> u8 {
        self.bytes[1]
    }
    /// Stored checksum.
    pub fn checksum(&self) -> u16 {
        be16(self.bytes, Self::CHECKSUM_OFFSET)
    }
    /// The four bytes after the checksum (identifier and sequence for echo
    /// messages, the MTU for "packet too big", otherwise mostly unused).
    pub fn rest_of_header(&self) -> [u8; 4] {
        [self.bytes[4], self.bytes[5], self.bytes[6], self.bytes[7]]
    }
    /// Echo identifier (first half of the rest-of-header).
    pub fn echo_ident(&self) -> u16 {
        be16(self.bytes, 4)
    }
    /// Echo sequence number (second half of the rest-of-header).
    pub fn echo_seq(&self) -> u16 {
        be16(self.bytes, 6)
    }
    /// The message body after the fixed header: echo data, or the invoking
    /// packet for error messages.
    pub fn body(&self) -> &'a [u8] {
        &self.bytes[Self::HEADER_LEN..]
    }
    /// The whole message.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }
}
