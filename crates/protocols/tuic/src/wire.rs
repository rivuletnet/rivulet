//! TUIC v5 command framing, https://github.com/tuic-protocol/tuic/blob/master/SPEC.md.
use bytes::{Buf, BufMut, Bytes, BytesMut};
use rivulet_core::addr::{
    Target,
    wire::{self, Layout},
};
use std::io;

const ADDRESS: Layout = Layout {
    ipv4: 1,
    ipv6: 2,
    domain: 0,
    port_first: false,
};
const NONE: u8 = 0xff;
pub(crate) const AUTHENTICATE: [u8; 2] = [5, 0];
const CONNECT: [u8; 2] = [5, 1];
const PACKET: [u8; 2] = [5, 2];
pub(crate) const HEARTBEAT: &[u8] = &[5, 4];

pub(crate) fn connect(target: &Target) -> Vec<u8> {
    let mut request = Vec::with_capacity(2 + wire::encoded_len(target));
    request.extend_from_slice(&CONNECT);
    wire::encode_to_vec(ADDRESS, target, &mut request);
    request
}

pub(crate) fn dissociate(id: u16) -> [u8; 4] {
    let [hi, lo] = id.to_be_bytes();
    [5, 3, hi, lo]
}

const FIXED: usize = 10;
pub(crate) const MAX_PAYLOAD: usize = u16::MAX as usize;
pub(crate) const MAX_FRAME: usize = FIXED + wire::MAX_LEN + MAX_PAYLOAD;

pub(crate) struct Fragment {
    pub(crate) association: u16,
    pub(crate) packet: u16,
    pub(crate) count: u8,
    pub(crate) index: u8,
    pub(crate) peer: Option<Target>,
    pub(crate) payload: Bytes,
}

impl Fragment {
    pub(crate) fn decode(mut frame: Bytes) -> Option<Self> {
        if frame.len() < FIXED + 1 || frame[..2] != PACKET {
            return None;
        }
        frame.advance(2);
        let association = frame.get_u16();
        let packet = frame.get_u16();
        let count = frame.get_u8();
        let index = frame.get_u8();
        let length = usize::from(frame.get_u16());
        if index >= count {
            return None;
        }
        let peer = if index == 0 {
            let (target, size) = wire::decode(ADDRESS, &frame).ok()?;
            frame.advance(size);
            Some(target)
        } else {
            if frame.get_u8() != NONE {
                return None;
            }
            None
        };
        (frame.len() == length).then_some(Self {
            association,
            packet,
            count,
            index,
            peer,
            payload: frame,
        })
    }
}

pub(crate) fn packet_size(peer: &Target, payload: &[u8]) -> usize {
    FIXED + wire::encoded_len(peer) + payload.len()
}

/// Only the first fragment carries the address. Use the full remaining MTU
/// after the one-byte None address on subsequent fragments.
pub(crate) fn frames<'a>(
    association: u16,
    packet: u16,
    peer: &'a Target,
    payload: &'a [u8],
    limit: usize,
) -> io::Result<impl DoubleEndedIterator<Item = Bytes> + 'a> {
    if payload.len() > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "UDP payload is too large",
        ));
    }
    let address = wire::encoded_len(peer);
    let first = limit
        .checked_sub(FIXED + address)
        .filter(|&n| n != 0)
        .ok_or_else(|| io::Error::other("TUIC datagram limit too small for address"))?;
    let next = limit - (FIXED + 1);
    let count = 1 + payload.len().saturating_sub(first).div_ceil(next);
    let count = u8::try_from(count)
        .map_err(|_| io::Error::other("TUIC datagram requires too many fragments"))?;
    Ok((0..count).map(move |index| {
        let (start, end, addr_len) = if index == 0 {
            (0, first, address)
        } else {
            let start = first + usize::from(index - 1) * next;
            (start, start + next, 1)
        };
        let part = &payload[start..end.min(payload.len())];
        let mut out = BytesMut::with_capacity(FIXED + addr_len + part.len());
        out.extend_from_slice(&PACKET);
        out.put_u16(association);
        out.put_u16(packet);
        out.put_u8(count);
        out.put_u8(index);
        out.put_u16(part.len() as u16);
        if index == 0 {
            out.resize(FIXED + address, 0);
            wire::encode(ADDRESS, peer, &mut out[FIXED..]);
        } else {
            out.put_u8(NONE);
        }
        out.extend_from_slice(part);
        out.freeze()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::DomainName;

    #[test]
    fn commands_use_tuic_address_types_and_big_endian_port() {
        let name = Target::Domain(DomainName::new("ab").unwrap(), 443);
        assert_eq!(connect(&name), [5, 1, 0, 2, b'a', b'b', 1, 187]);
        let ipv6 = Target::Socket("[::1]:53".parse().unwrap());
        assert_eq!(connect(&ipv6)[2], 2);
        let peer = Target::Socket("127.0.0.1:80".parse().unwrap());
        assert_eq!(connect(&peer), [5, 1, 1, 127, 0, 0, 1, 0, 80]);
        assert_eq!(dissociate(0xcafe), [5, 3, 0xca, 0xfe]);
        for target in [name, ipv6, peer] {
            let empty = frames(42, 12, &target, b"", 1200).unwrap().next().unwrap();
            let frame = Fragment::decode(empty).unwrap();
            assert_eq!(frame.peer, Some(target));
            assert!(frame.payload.is_empty());
        }
    }

    #[test]
    fn rejects_bad_lengths_fragments_and_addresses() {
        let peer = Target::Socket("127.0.0.1:80".parse().unwrap());
        let frame = frames(1, 2, &peer, b"abc", 1200).unwrap().next().unwrap();
        for end in 0..frame.len() {
            assert!(Fragment::decode(frame.slice(..end)).is_none());
        }
        for (offset, value) in [(0, 4), (1, 4), (6, 0), (7, 1), (9, 2), (10, 255)] {
            let mut bad = frame.to_vec();
            bad[offset] = value;
            assert!(Fragment::decode(bad.into()).is_none());
        }
        assert!(frames(1, 2, &peer, &vec![42; 65536], 1200).is_err());
    }
}
