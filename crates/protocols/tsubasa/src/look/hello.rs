//! TLS 1.3 handshake messages shared by the UDP and TCP carriers (§§8.2, 9).
use super::invalid;
use crate::crypto::Hybrid;
use rivulet_tls::crypto::{random, random_u64, x25519_keypair};
use std::io;
use zeroize::Zeroize;

const SUITES: &[u8] = &[0x13, 1, 0x13, 2, 0x13, 3];
const HYBRID: u16 = 0x11ec;
const HELLO_RETRY: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

fn vector(bytes: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(bytes.len() + 2);
    result.extend((bytes.len() as u16).to_be_bytes());
    result.extend_from_slice(bytes);
    result
}

fn entry(out: &mut Vec<u8>, kind: u16, bytes: &[u8]) {
    out.extend(kind.to_be_bytes());
    out.extend(vector(bytes));
}

pub(crate) fn client_hello(
    hybrid: &Hybrid,
    name: &str,
    session_id: &[u8],
    quic: bool,
) -> io::Result<Vec<u8>> {
    if session_id.len() > 32
        || name.len() > 253
        || name.parse::<std::net::IpAddr>().is_ok()
        || name.split('.').any(|s| {
            s.is_empty()
                || s.len() > 63
                || s.starts_with('-')
                || s.ends_with('-')
                || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Tsubasa ClientHello parameters",
        ));
    }
    let (eph, ek) = hybrid.public();
    let mut shares = Vec::new();
    entry(&mut shares, HYBRID, &[ek, eph].concat());
    // On an initial connection bit 16 has not yet been learned from this peer.
    entry(&mut shares, 29, eph);

    let mut ext = Vec::new();
    let mut sni = vec![0];
    sni.extend(vector(name.as_bytes()));
    entry(&mut ext, 0, &vector(&sni));
    entry(&mut ext, 10, &vector(&[0x11, 0xec, 0, 29, 0, 23, 0, 24]));
    entry(
        &mut ext,
        13,
        &vector(&[4, 3, 8, 4, 4, 1, 5, 3, 8, 5, 5, 1, 8, 6, 6, 1]),
    );
    let protocols: &[u8] = if quic {
        b"\x02h3"
    } else {
        b"\x02h2\x08http/1.1"
    };
    entry(&mut ext, 16, &vector(protocols));
    entry(&mut ext, 43, &[2, 3, 4]);
    entry(&mut ext, 45, &[1, 1]);
    entry(&mut ext, 51, &vector(&shares));
    if quic {
        // Empty initial_source_connection_id, idle timeout, connection and
        // stream flow control limits, stream counts and active CID limit.
        entry(
            &mut ext,
            57,
            &[
                15, 0, 1, 4, 0x80, 0, 0x75, 0x30, 4, 4, 0x81, 0, 0, 0, 5, 4, 0x80, 0x60, 0, 0, 6,
                4, 0x80, 0x60, 0, 0, 7, 4, 0x80, 0x60, 0, 0, 8, 2, 0x40, 100, 9, 2, 0x40, 100, 14,
                1, 4,
            ],
        );
    }
    let (mut unused, enc) = x25519_keypair();
    unused.zeroize();
    let mut ech = vec![0, 0, 1, 0, 1, random_u64() as u8];
    ech.extend(vector(&enc));
    ech.extend(vector(
        &hybrid.init(144 + 32 * (random_u64() as usize % 4))?,
    ));
    entry(&mut ext, 0xfe0d, &ech);

    let mut hello = vec![1, 0, 0, 0, 3, 3];
    let mut nonce = [0; 32];
    random(&mut nonce);
    hello.extend(nonce);
    hello.push(session_id.len() as u8);
    hello.extend_from_slice(session_id);
    hello.extend(vector(SUITES));
    hello.extend([1, 0]);
    // Keep the two Initial packets' CRYPTO byte counts equal (§8.2).
    if quic && !(hello.len() + ext.len()).is_multiple_of(2) {
        entry(&mut ext, 21, &[0]);
    }
    hello.extend(vector(&ext));
    let len = (hello.len() - 4) as u32;
    hello[1..4].copy_from_slice(&len.to_be_bytes()[1..]);
    Ok(hello)
}

pub(super) fn server_len(bytes: &[u8]) -> Option<usize> {
    match bytes.first_chunk::<4>()? {
        [2, 0, hi, lo] => Some(4 + usize::from(u16::from_be_bytes([*hi, *lo]))),
        _ => None,
    }
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> io::Result<&'a [u8]> {
    let (value, rest) = input.split_at_checked(len).ok_or_else(invalid)?;
    *input = rest;
    Ok(value)
}

fn read_vector<'a>(input: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let size = u16::from_be_bytes(take(input, 2)?.try_into().unwrap());
    take(input, usize::from(size))
}

pub(crate) fn server_hello<'a>(
    hello: &'a [u8],
    session_id: &[u8],
) -> io::Result<(&'a [u8; 32], &'a [u8])> {
    if server_len(hello) != Some(hello.len()) || session_id.len() > 32 {
        return Err(invalid());
    }
    let mut input = &hello[4..];
    if take(&mut input, 2)? != [3, 3]
        || take(&mut input, 32)? == HELLO_RETRY
        || take(&mut input, 1)? != [session_id.len() as u8]
        || take(&mut input, session_id.len())? != session_id
    {
        return Err(invalid());
    }
    let suite = take(&mut input, 2)?;
    if !SUITES.as_chunks::<2>().0.iter().any(|s| s == suite) || take(&mut input, 1)? != [0] {
        return Err(invalid());
    }
    let mut extensions = read_vector(&mut input)?;
    if !input.is_empty() {
        return Err(invalid());
    }
    let mut version = false;
    let mut key = None;
    while !extensions.is_empty() {
        let kind = take(&mut extensions, 2)?;
        let mut value = read_vector(&mut extensions)?;
        match kind {
            [0, 43] if !version && value == [3, 4] => version = true,
            [0, 51] if key.is_none() && take(&mut value, 2)? == HYBRID.to_be_bytes() => {
                let share = read_vector(&mut value)?;
                if share.len() != 1088 + 32 || !value.is_empty() {
                    return Err(invalid());
                }
                let (ct, peer) = share.split_at(1088);
                key = Some((peer.try_into().unwrap(), ct));
            }
            _ => return Err(invalid()),
        }
    }
    key.filter(|_| version).ok_or_else(invalid)
}
