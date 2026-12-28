//! Xray's Mux.Cool frames and [`xudp`], the UDP sessions VLESS and VMess
//! carry in them.
//!
//! A frame is a big-endian 16-bit metadata length, the metadata and, when
//! the metadata's option says so, a big-endian 16-bit data length and the
//! data. The metadata is a session ID (2 bytes), a [`Status`], an option
//! byte ([`OPTION_DATA`], [`OPTION_ERROR`]) and, for a new session (and in
//! XUDP for every datagram), a [`Network`] and a destination in the
//! [`wire::MUX_COOL`] layout (port first). A new UDP session may follow
//! with an 8-byte global ID. Metadata bytes past what the status needs are
//! ignored, so senders may pad.
//!
//! Only XUDP and [`stream`] (one TCP stream per connection, for v2ray-plugin)
//! use them; sharing a connection between TCP streams is not implemented,
//! although the frames are the same.
use crate::framer::Measure;
use rivulet_core::addr::{
    DomainName, Target,
    wire::{self, DecodeError},
};
use std::io;

pub mod stream;
pub mod xudp;

/// The destination an outer protocol connects to for a Mux.Cool
/// connection (`v1.mux.cool`, port 9527, as Xray writes it).
pub fn target() -> Target {
    Target::Domain(DomainName::new("v1.mux.cool").expect("valid name"), 9527)
}

/// Longest metadata Xray accepts; longer is refused as malformed.
pub const MAX_METADATA: usize = 512;
/// Longest frame header Rivulet writes: metadata length, the metadata of a
/// new UDP session with a domain destination and a global ID, and the data
/// length.
pub const MAX_HEADER: usize = 2 + 4 + 1 + wire::MAX_LEN + 8 + 2;

/// Frame bit: data follows the metadata.
pub const OPTION_DATA: u8 = 0x01;
/// Frame bit: the session ended with an error.
pub const OPTION_ERROR: u8 = 0x02;

/// What a frame does to its session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    /// Opens the session.
    New = 1,
    /// Carries data on an open session.
    Keep = 2,
    /// Ends the session.
    End = 3,
    /// Keeps the connection alive; any data is discarded.
    KeepAlive = 4,
}

/// A destination's network.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Network {
    /// A TCP stream.
    Tcp = 1,
    /// UDP datagrams.
    Udp = 2,
}

/// A frame's metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Metadata {
    /// Session ID; XUDP uses 0.
    pub session: u16,
    /// What the frame does.
    pub status: Status,
    /// [`OPTION_DATA`] and [`OPTION_ERROR`] bits.
    pub option: u8,
    /// Network and destination: always on [`Status::New`], and on
    /// [`Status::Keep`] in XUDP, where every datagram names its peer.
    pub target: Option<(Network, Target)>,
    /// XUDP's global ID, on a new UDP session.
    pub global_id: Option<[u8; 8]>,
}

/// A decoded frame header: the metadata and where the data is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Header {
    /// The metadata.
    pub metadata: Metadata,
    /// Length of everything before the data.
    pub len: usize,
    /// Length of the data (0 without [`OPTION_DATA`]).
    pub data_len: usize,
}

/// Encodes the header of a frame (metadata length, metadata and, with
/// [`OPTION_DATA`], the data length `data_len`) at the start of `out`, at
/// least [`MAX_HEADER`] bytes, and returns its length.
///
/// Panics if a [`Status::New`] frame has no target.
pub fn encode_header(metadata: &Metadata, data_len: u16, out: &mut [u8]) -> usize {
    out[2..4].copy_from_slice(&metadata.session.to_be_bytes());
    out[4] = metadata.status as u8;
    out[5] = metadata.option;
    let mut n = 6;
    assert!(
        metadata.status != Status::New || metadata.target.is_some(),
        "a new session names its destination"
    );
    if let Some((network, target)) = &metadata.target {
        out[n] = *network as u8;
        n += 1;
        n += wire::encode(wire::MUX_COOL, target, &mut out[n..]);
    }
    if let Some(id) = &metadata.global_id {
        out[n..n + 8].copy_from_slice(id);
        n += 8;
    }
    let meta_len = u16::try_from(n - 2).expect("metadata fits");
    out[..2].copy_from_slice(&meta_len.to_be_bytes());
    if metadata.option & OPTION_DATA != 0 {
        out[n..n + 2].copy_from_slice(&data_len.to_be_bytes());
        n += 2;
    }
    n
}

fn malformed(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Decodes the frame header at the start of `input`, the way Xray reads
/// it: `Ok(Err(n))` when more input is needed (the frame is at least `n`
/// bytes), an `InvalidData` error for metadata shorter than 4 or longer
/// than [`MAX_METADATA`] bytes, an unknown status or network, or a
/// malformed destination.
pub fn decode_header(input: &[u8]) -> io::Result<Result<Header, usize>> {
    let Some(len) = input.get(..2) else {
        return Ok(Err(2));
    };
    let meta_len = usize::from(u16::from_be_bytes([len[0], len[1]]));
    if !(4..=MAX_METADATA).contains(&meta_len) {
        return Err(malformed("Mux.Cool metadata length out of range"));
    }
    let Some(meta) = input.get(2..2 + meta_len) else {
        return Ok(Err(2 + meta_len));
    };
    let session = u16::from_be_bytes([meta[0], meta[1]]);
    let status = match meta[2] {
        1 => Status::New,
        2 => Status::Keep,
        3 => Status::End,
        4 => Status::KeepAlive,
        _ => return Err(malformed("unknown Mux.Cool session status")),
    };
    let option = meta[3];
    let mut target = None;
    let mut global_id = None;
    // Xray reads a destination on Keep only when it names UDP.
    if status == Status::New || (status == Status::Keep && meta.get(4) == Some(&2)) {
        let network = match meta.get(4) {
            Some(1) => Network::Tcp,
            Some(2) => Network::Udp,
            _ => return Err(malformed("unknown Mux.Cool network")),
        };
        let (addr, n) = wire::decode(wire::MUX_COOL, &meta[5..])
            .map_err(|_: DecodeError| malformed("malformed Mux.Cool destination"))?;
        let at = 5 + n;
        target = Some((network, addr));
        if status == Status::New
            && option & OPTION_DATA != 0
            && network == Network::Udp
            && let Some(id) = meta.get(at..at + 8)
        {
            global_id = Some(id.try_into().expect("8 bytes"));
        }
    }
    let mut len = 2 + meta_len;
    let mut data_len = 0;
    if option & OPTION_DATA != 0 {
        let Some(n) = input.get(len..len + 2) else {
            return Ok(Err(len + 2));
        };
        data_len = usize::from(u16::from_be_bytes([n[0], n[1]]));
        len += 2;
    }
    Ok(Ok(Header {
        metadata: Metadata {
            session,
            status,
            option,
            target,
            global_id,
        },
        len,
        data_len,
    }))
}

/// [`decode_header`] for the framer.
pub(crate) fn measure(input: &[u8]) -> io::Result<Measure<Metadata>> {
    Ok(match decode_header(input)? {
        Ok(header) => Measure::Frame {
            total: header.len + header.data_len,
            header_len: header.len,
            header: header.metadata,
        },
        Err(n) => Measure::Need(n),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(metadata: &Metadata, data_len: u16) -> Vec<u8> {
        let mut out = [0; MAX_HEADER];
        let n = encode_header(metadata, data_len, &mut out);
        out[..n].to_vec()
    }

    #[test]
    fn known_frames() {
        // An XUDP first datagram: session 0, new, data, UDP to 1.2.3.4:53,
        // a global ID, 2 bytes of data.
        let new = Metadata {
            session: 0,
            status: Status::New,
            option: OPTION_DATA,
            target: Some((Network::Udp, Target::Socket("1.2.3.4:53".parse().unwrap()))),
            global_id: Some([9; 8]),
        };
        let wire = encode(&new, 2);
        let mut want = vec![0, 20, 0, 0, 1, 1, 2, 0, 53, 1, 1, 2, 3, 4];
        want.extend_from_slice(&[9; 8]);
        want.extend_from_slice(&[0, 2]);
        assert_eq!(wire, want);
        let header = decode_header(&wire).unwrap().unwrap();
        assert_eq!(
            header,
            Header {
                metadata: new.clone(),
                len: wire.len(),
                data_len: 2
            }
        );
        for end in 0..wire.len() {
            let n = decode_header(&wire[..end]).unwrap().unwrap_err();
            assert!(n > end && n <= wire.len(), "{end}");
        }

        // End without data: the bare four bytes of metadata.
        let end = Metadata {
            session: 7,
            status: Status::End,
            option: OPTION_ERROR,
            target: None,
            global_id: None,
        };
        let wire = encode(&end, 0);
        assert_eq!(wire, [0, 4, 0, 7, 3, 2]);
        assert_eq!(decode_header(&wire).unwrap().unwrap().metadata, end);
    }

    #[test]
    fn ignores_padding_and_reads_keep_targets_only_for_udp() {
        // Keep with a UDP destination and two padding bytes.
        let wire = [
            0, 13, 0, 0, 2, 1, 2, 1, 187, 2, 3, b'a', b'.', b'b', 0xee, 0, 1, b'x',
        ];
        let header = decode_header(&wire).unwrap().unwrap();
        assert_eq!(header.len, wire.len() - 1);
        assert_eq!(header.data_len, 1);
        assert_eq!(
            header.metadata.target,
            Some((
                Network::Udp,
                Target::Domain(DomainName::new("a.b").unwrap(), 443)
            ))
        );
        // Keep whose extra metadata does not start with UDP: padding only.
        let wire = [0, 6, 0, 0, 2, 1, 0xaa, 0xbb, 0, 0];
        let header = decode_header(&wire).unwrap().unwrap();
        assert_eq!(header.metadata.target, None);
        assert_eq!(header.len, wire.len());
        // A new TCP session carries no global ID even with spare bytes.
        let wire = [
            0, 20, 0, 1, 1, 1, 1, 0, 80, 1, 1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0,
        ];
        let header = decode_header(&wire).unwrap().unwrap();
        assert_eq!(header.metadata.global_id, None);
    }

    #[test]
    fn rejects_malformed_metadata() {
        for wire in [
            &[0, 3, 0, 0, 2][..],
            &[0x02, 0x01][..],
            &[0, 4, 0, 0, 9, 0][..],
            &[0, 5, 0, 0, 1, 0, 3][..],
            &[0, 7, 0, 0, 1, 0, 2, 0, 80][..],
        ] {
            let error = decode_header(wire).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{wire:?}");
        }
    }
}
