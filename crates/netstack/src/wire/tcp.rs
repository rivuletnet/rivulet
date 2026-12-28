//! TCP segments and their options.
use super::{ParseError, be16, be32};
use std::{fmt, ops};

/// TCP control flags.
#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub struct TcpFlags(pub u8);
impl TcpFlags {
    /// No more data from the sender.
    pub const FIN: Self = Self(0x01);
    /// Synchronize sequence numbers.
    pub const SYN: Self = Self(0x02);
    /// Reset the connection.
    pub const RST: Self = Self(0x04);
    /// Push function.
    pub const PSH: Self = Self(0x08);
    /// The acknowledgment field is significant.
    pub const ACK: Self = Self(0x10);
    /// The urgent pointer is significant.
    pub const URG: Self = Self(0x20);
    /// ECN echo.
    pub const ECE: Self = Self(0x40);
    /// Congestion window reduced.
    pub const CWR: Self = Self(0x80);
    /// Whether every flag in `other` is set.
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}
impl ops::BitOr for TcpFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}
impl fmt::Debug for TcpFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const NAMES: [&str; 8] = ["FIN", "SYN", "RST", "PSH", "ACK", "URG", "ECE", "CWR"];
        let mut list = f.debug_set();
        for (bit, name) in NAMES.iter().enumerate() {
            if self.0 & (1 << bit) != 0 {
                list.entry(&format_args!("{name}"));
            }
        }
        list.finish()
    }
}

/// A validated TCP segment: header, options and payload.
#[derive(Clone, Copy, Debug)]
pub struct TcpSegment<'a> {
    bytes: &'a [u8],
    header_len: usize,
}
impl<'a> TcpSegment<'a> {
    /// Length of a header without options.
    pub const MIN_LEN: usize = 20;
    /// Offset of the checksum field within the header.
    pub const CHECKSUM_OFFSET: usize = 16;
    /// Validates the header length; options are checked lazily by
    /// [`TcpSegment::options`].
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ParseError> {
        if bytes.len() < Self::MIN_LEN {
            return Err(ParseError::Truncated);
        }
        let header_len = usize::from(bytes[12] >> 4) * 4;
        if header_len < Self::MIN_LEN {
            return Err(ParseError::HeaderLength);
        }
        if bytes.len() < header_len {
            return Err(ParseError::Truncated);
        }
        Ok(Self { bytes, header_len })
    }
    /// Source port.
    pub fn src_port(&self) -> u16 {
        be16(self.bytes, 0)
    }
    /// Destination port.
    pub fn dst_port(&self) -> u16 {
        be16(self.bytes, 2)
    }
    /// Sequence number.
    pub fn seq(&self) -> u32 {
        be32(self.bytes, 4)
    }
    /// Acknowledgment number.
    pub fn ack(&self) -> u32 {
        be32(self.bytes, 8)
    }
    /// Header length in bytes, including options.
    pub fn header_len(&self) -> usize {
        self.header_len
    }
    /// Control flags.
    pub fn flags(&self) -> TcpFlags {
        TcpFlags(self.bytes[13])
    }
    /// Window field, before scaling.
    pub fn window(&self) -> u16 {
        be16(self.bytes, 14)
    }
    /// Stored checksum.
    pub fn checksum(&self) -> u16 {
        be16(self.bytes, Self::CHECKSUM_OFFSET)
    }
    /// Urgent pointer.
    pub fn urgent(&self) -> u16 {
        be16(self.bytes, 18)
    }
    /// Iterates the options.
    pub fn options(&self) -> TcpOptionIter<'a> {
        TcpOptionIter {
            bytes: &self.bytes[Self::MIN_LEN..self.header_len],
        }
    }
    /// The payload after the header.
    pub fn payload(&self) -> &'a [u8] {
        &self.bytes[self.header_len..]
    }
    /// The whole segment.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

/// SACK blocks of one option: `(left edge, right edge)` pairs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SackBlocks<'a> {
    bytes: &'a [u8],
}
impl SackBlocks<'_> {
    /// Number of blocks.
    pub fn len(&self) -> usize {
        self.bytes.len() / 8
    }
    /// Whether there are no blocks (never true for a parsed option).
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
    /// Iterates the blocks.
    pub fn iter(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| (be32(b, 0), be32(b, 4)))
    }
}

/// One TCP option.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TcpOption<'a> {
    /// Maximum segment size (RFC 9293).
    Mss(u16),
    /// Window scale shift (RFC 7323).
    WindowScale(u8),
    /// SACK permitted (RFC 2018).
    SackPermitted,
    /// Selective acknowledgment blocks (RFC 2018).
    Sack(SackBlocks<'a>),
    /// Timestamps (RFC 7323).
    Timestamps {
        /// TSval.
        value: u32,
        /// TSecr.
        echo: u32,
    },
    /// An option this parser does not interpret, including a known kind with
    /// a length that does not match its definition.
    Unknown {
        /// Option kind.
        kind: u8,
        /// Option data after the kind and length bytes.
        data: &'a [u8],
    },
}

/// Iterator over TCP options. Skips no-ops and stops at end-of-list. Yields
/// [`ParseError::TcpOptions`] once and then stops when an option's length is
/// invalid or runs past the header.
#[derive(Clone, Debug)]
pub struct TcpOptionIter<'a> {
    bytes: &'a [u8],
}
impl<'a> Iterator for TcpOptionIter<'a> {
    type Item = Result<TcpOption<'a>, ParseError>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (&kind, rest) = self.bytes.split_first()?;
            match kind {
                0 => {
                    self.bytes = &[];
                    return None;
                }
                1 => {
                    self.bytes = rest;
                    continue;
                }
                _ => {}
            }
            let len = match rest.first() {
                Some(&len) if usize::from(len) >= 2 && usize::from(len) <= self.bytes.len() => {
                    usize::from(len)
                }
                _ => {
                    self.bytes = &[];
                    return Some(Err(ParseError::TcpOptions));
                }
            };
            let data = &self.bytes[2..len];
            self.bytes = &self.bytes[len..];
            return Some(Ok(match (kind, data.len()) {
                (2, 2) => TcpOption::Mss(be16(data, 0)),
                (3, 1) => TcpOption::WindowScale(data[0]),
                (4, 0) => TcpOption::SackPermitted,
                (5, n) if n > 0 && n % 8 == 0 => TcpOption::Sack(SackBlocks { bytes: data }),
                (8, 8) => TcpOption::Timestamps {
                    value: be32(data, 0),
                    echo: be32(data, 4),
                },
                _ => TcpOption::Unknown { kind, data },
            }));
        }
    }
}
