//! UDP datagrams.
use super::{ParseError, be16};

/// A validated UDP datagram.
#[derive(Clone, Copy, Debug)]
pub struct UdpDatagram<'a> {
    bytes: &'a [u8],
}
impl<'a> UdpDatagram<'a> {
    /// Header length.
    pub const HEADER_LEN: usize = 8;
    /// Offset of the checksum field within the header.
    pub const CHECKSUM_OFFSET: usize = 6;
    /// Validates the header and its length field against the IP payload.
    /// Bytes past the length field are ignored.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ParseError> {
        if bytes.len() < Self::HEADER_LEN {
            return Err(ParseError::Truncated);
        }
        let len = usize::from(be16(bytes, 4));
        if len < Self::HEADER_LEN || len > bytes.len() {
            return Err(ParseError::Length);
        }
        Ok(Self {
            bytes: &bytes[..len],
        })
    }
    /// Source port.
    pub fn src_port(&self) -> u16 {
        be16(self.bytes, 0)
    }
    /// Destination port.
    pub fn dst_port(&self) -> u16 {
        be16(self.bytes, 2)
    }
    /// Length field: header plus payload.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
    /// Always false: a parsed datagram has a header.
    pub fn is_empty(&self) -> bool {
        false
    }
    /// Stored checksum; zero means none was computed (IPv4 only).
    pub fn checksum(&self) -> u16 {
        be16(self.bytes, Self::CHECKSUM_OFFSET)
    }
    /// The payload after the header.
    pub fn payload(&self) -> &'a [u8] {
        &self.bytes[Self::HEADER_LEN..]
    }
    /// The whole datagram.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }
}
