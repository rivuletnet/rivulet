//! QUIC v1 long headers and the Initial packet number space (RFC 9000, RFC 9001).
use super::{SIZE, invalid};
use rivulet_tls::{
    crypto::random_u64,
    quic::{HeaderKey, PacketKey, TAG_LEN, TrafficSecret},
};
use std::io;

fn take<'a>(input: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = input.split_at_checked(n)?;
    *input = rest;
    Some(head)
}

fn var(input: &mut &[u8]) -> Option<u64> {
    let first = *input.first()?;
    let bytes = take(input, 1 << (first >> 6))?;
    Some(
        bytes[1..]
            .iter()
            .fold(u64::from(first & 63), |n, b| (n << 8) | u64::from(*b)),
    )
}

// Offsets and lengths in our flight are always below 2^14.
fn put(out: &mut Vec<u8>, value: usize) {
    if value < 64 {
        out.push(value as u8);
    } else {
        debug_assert!(value < 16384);
        out.extend((0x4000 | value as u16).to_be_bytes());
    }
}

fn cid<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = usize::from(take(input, 1)?[0]);
    (len <= 20).then_some(())?;
    take(input, len)
}

pub(super) struct Packet<'a> {
    pub destination: &'a [u8],
    pub source: &'a [u8],
    pub header: &'a [u8],
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    // Stop at trailing padding, a short header, or a malformed length.
    pub fn next(input: &mut &'a [u8]) -> Option<Self> {
        let start = *input;
        let prefix = take(input, 5)?;
        if prefix[0] & 0xc0 != 0xc0 || prefix[1..] != [0, 0, 0, 1] {
            return None;
        }
        let destination = cid(input)?;
        let source = cid(input)?;
        match prefix[0] & 0x30 {
            0 if var(input)? != 0 => return None, // No Retry or server tokens.
            0x30 => return None,
            _ => {}
        }
        let length = usize::try_from(var(input)?).ok()?;
        let header = &start[..start.len() - input.len()];
        let payload = take(input, length)?;
        Some(Self {
            destination,
            source,
            header,
            payload,
        })
    }
}

pub(super) struct Keys {
    packet: PacketKey,
    header: HeaderKey,
}

impl From<TrafficSecret> for Keys {
    fn from(secret: TrafficSecret) -> Self {
        let (packet, header) = secret.keys();
        Self { packet, header }
    }
}

impl Keys {
    pub fn seal(&self, dcid: &[u8; 8], number: u8, frames: &[u8]) -> io::Result<Vec<u8>> {
        let pn_len = if number == 1 { 2 } else { 1 };
        let mut datagram = long_header(0xc0 | (pn_len - 1) as u8, dcid);
        datagram.push(0);
        put(&mut datagram, SIZE - 18);
        let pn = datagram.len();
        datagram.extend(&u16::from(number).to_be_bytes()[2 - pn_len..]);
        let end = datagram.len();
        if end + frames.len() + TAG_LEN > SIZE {
            return Err(invalid());
        }
        datagram.extend_from_slice(frames);
        datagram.resize(SIZE, 0);
        let (header, body) = datagram.split_at_mut(end);
        self.packet.seal(u64::from(number), header, body);
        let mask = self.header.mask(datagram[pn + 4..].first_chunk().unwrap());
        datagram[0] ^= mask[0] & 15;
        for (n, m) in datagram[pn..end].iter_mut().zip(&mask[1..]) {
            *n ^= m;
        }
        Ok(datagram)
    }

    pub fn open(&self, packet: &Packet<'_>) -> Option<(u32, Vec<u8>)> {
        let mask = self.header.mask(packet.payload.get(4..)?.first_chunk()?);
        let mut header = packet.header.to_vec();
        header[0] ^= mask[0] & 15;
        if header[0] & 0xfc != 0xc0 {
            return None;
        }
        let n = usize::from(header[0] & 3) + 1;
        // This exchange starts at zero and ends after only a handful of packets.
        let mut number = 0u32;
        for (b, m) in packet.payload[..n].iter().zip(&mask[1..]) {
            number = (number << 8) | u32::from(b ^ m);
            header.push(b ^ m);
        }
        let mut body = packet.payload[n..].to_vec();
        let len = self
            .packet
            .open(u64::from(number), &header, &mut body)
            .ok()?;
        body.truncate(len);
        Some((number, body))
    }
}

fn long_header(first: u8, dest: &[u8; 8]) -> Vec<u8> {
    let mut bytes = vec![first, 0, 0, 0, 1, 8];
    bytes.extend(dest);
    bytes.push(0);
    bytes
}

pub(super) fn finished(dest: &[u8; 8], size: usize) -> Vec<u8> {
    // These closing Handshake packets have random contents (§8.2).
    let mut bytes = long_header(0xe0 | (random_u64() as u8 & 15), dest);
    let rest = size - bytes.len();
    put(&mut bytes, rest - if rest <= 64 { 1 } else { 2 });
    let offset = bytes.len();
    bytes.resize(size, 0);
    rivulet_tls::crypto::random(&mut bytes[offset..]);
    bytes
}

pub(super) fn ack(number: u32) -> Vec<u8> {
    let mut frame = vec![2];
    if number < 16384 {
        put(&mut frame, number as usize);
    } else if number < 1 << 30 {
        frame.extend((number | (1 << 31)).to_be_bytes());
    } else {
        frame.extend((u64::from(number) | (3 << 62)).to_be_bytes());
    }
    frame.extend([0, 0, 0]);
    frame
}

// Preserve the same CRYPTO stream across retransmissions, but choose fresh
// frame boundaries, PINGs and padding order for each new packet number.
pub(super) fn flight(hello: &[u8], prefix: usize) -> io::Result<[Vec<u8>; 2]> {
    let mid = prefix + hello.len() / 2;
    if mid >= hello.len() {
        return Err(invalid());
    }
    let make = |ranges: &[(usize, usize)]| -> io::Result<Vec<u8>> {
        let mut frames = vec![vec![1]];
        for &(mut offset, end) in ranges {
            while offset < end {
                let size = (end - offset).min(180 + random_u64() as usize % 300);
                let mut frame = vec![6];
                put(&mut frame, offset);
                put(&mut frame, size);
                frame.extend_from_slice(&hello[offset..offset + size]);
                frames.push(frame);
                offset += size;
            }
        }
        let room = SIZE - 18 - 2 - TAG_LEN;
        let pad = room
            .checked_sub(frames.iter().map(Vec::len).sum())
            .ok_or_else(invalid)?;
        let split = random_u64() as usize % (pad + 1);
        frames.push(vec![0; split]);
        frames.push(vec![0; pad - split]);
        for i in 1..frames.len() {
            frames.swap(i, random_u64() as usize % (i + 1));
        }
        Ok(frames.concat())
    };
    Ok([
        make(&[(0, prefix), (mid, hello.len())])?,
        make(&[(prefix, mid)])?,
    ])
}

// CRYPTO offsets are relative to the TLS byte stream, not the datagram.
// Return just the contiguous prefix: §8.2 supplies the missing tail separately.
pub(super) fn crypto_prefix(mut input: &[u8]) -> Option<Vec<u8>> {
    const MAX: usize = 2800;
    let mut bytes = Vec::new();
    let mut present = [false; MAX];
    while !input.is_empty() {
        match var(&mut input)? {
            0 | 1 => {}
            kind @ (2 | 3) => {
                var(&mut input)?;
                var(&mut input)?;
                let ranges = var(&mut input)?;
                var(&mut input)?;
                for _ in 0..ranges {
                    var(&mut input)?;
                    var(&mut input)?;
                }
                if kind == 3 {
                    for _ in 0..3 {
                        var(&mut input)?;
                    }
                }
            }
            6 => {
                let offset = usize::try_from(var(&mut input)?).ok()?;
                let len = usize::try_from(var(&mut input)?).ok()?;
                let end = offset.checked_add(len)?;
                let flags = present.get_mut(offset..end)?;
                let data = take(&mut input, len)?;
                bytes.resize(bytes.len().max(end), 0);
                for ((flag, slot), &value) in
                    flags.iter_mut().zip(&mut bytes[offset..end]).zip(data)
                {
                    if *flag && *slot != value {
                        return None;
                    }
                    *slot = value;
                    *flag = true;
                }
            }
            _ => return None,
        }
    }
    bytes.truncate(present.iter().take_while(|&&b| b).count());
    Some(bytes)
}
