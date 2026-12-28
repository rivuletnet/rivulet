//! Reading the server name from a QUIC client's Initial packets (sniffing
//! for UDP, as [`crate::sniff`] does for streams).
//!
//! Initial packets are encrypted with keys anyone can derive from the
//! destination connection ID (RFC 9001 section 5.2 for QUIC v1, RFC 9369
//! for v2), so the ClientHello inside them can be read without being an
//! endpoint. The CRYPTO frames of the Initial packets the client sends are
//! put back together by offset (a ClientHello with a post-quantum key share
//! spans two or more packets, and may be cut in any order); once the
//! ClientHello is complete, its `server_name` is the host. The packets
//! themselves are only read, never changed.
use crate::sniff::{MAX_SNIFF, Sniffed, client_hello_host};
use rivulet_tls::crypto::{Aes128Gcm, AesBlock, hmac_sha256};
use std::collections::BTreeMap;

const V1: u32 = 0x0000_0001;
const V2: u32 = 0x6b33_43cf;
const V1_SALT: [u8; 20] = [
    0x38, 0x76, 0x2c, 0xf7, 0xf5, 0x59, 0x34, 0xb3, 0x4d, 0x17, 0x9a, 0xe6, 0xa4, 0xc8, 0x0c, 0xad,
    0xcc, 0xbb, 0x7f, 0x0a,
];
const V2_SALT: [u8; 20] = [
    0x0d, 0xed, 0xe3, 0xde, 0xf7, 0x00, 0xa6, 0xdb, 0x81, 0x93, 0x81, 0xbe, 0x6e, 0x26, 0x9d, 0xcb,
    0xf9, 0xbd, 0x2e, 0xd9,
];
/// Initial packets looked at before giving up.
const MAX_PACKETS: usize = 8;

/// The keys of one direction's Initial packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Keys {
    pub key: [u8; 16],
    pub iv: [u8; 12],
    pub hp: [u8; 16],
}

/// HKDF-Expand (RFC 5869) for at most one SHA-256 block.
fn expand(prk: &[u8; 32], info: &[u8], out: &mut [u8]) {
    let mut input = info.to_vec();
    input.push(1);
    let t = hmac_sha256(prk, &input);
    out.copy_from_slice(&t[..out.len()]);
}

/// HKDF-Expand-Label (RFC 8446 section 7.1) with an empty context.
fn expand_label(secret: &[u8; 32], label: &str, out: &mut [u8]) {
    let full = format!("tls13 {label}");
    let mut info = (out.len() as u16).to_be_bytes().to_vec();
    info.push(full.len() as u8);
    info.extend_from_slice(full.as_bytes());
    info.push(0);
    expand(secret, &info, out);
}

/// The client's Initial keys for `version` and destination connection ID.
pub(crate) fn client_keys(version: u32, dcid: &[u8]) -> Option<Keys> {
    let (salt, prefix) = match version {
        V1 => (&V1_SALT, "quic"),
        V2 => (&V2_SALT, "quicv2"),
        _ => return None,
    };
    let initial = hmac_sha256(salt, dcid);
    let mut client = [0u8; 32];
    expand_label(&initial, "client in", &mut client);
    let mut keys = Keys {
        key: [0; 16],
        iv: [0; 12],
        hp: [0; 16],
    };
    expand_label(&client, &format!("{prefix} key"), &mut keys.key);
    expand_label(&client, &format!("{prefix} iv"), &mut keys.iv);
    expand_label(&client, &format!("{prefix} hp"), &mut keys.hp);
    Some(keys)
}

/// Whether the datagram starts with an authenticated v1 or v2 client Initial.
pub(crate) fn is_initial(datagram: &[u8]) -> bool {
    initial(datagram).is_some()
}

/// A QUIC variable-length integer at the start of `data`, and its length.
fn varint(data: &[u8]) -> Option<(u64, usize)> {
    let first = *data.first()?;
    let len = 1usize << (first >> 6);
    let bytes = data.get(..len)?;
    let mut value = u64::from(first & 0x3f);
    for b in &bytes[1..] {
        value = value << 8 | u64::from(*b);
    }
    Some((value, len))
}

/// One Initial packet at the start of `data`: its decrypted payload and
/// the bytes it took. `None` if it is not a client Initial of a known
/// version or does not decrypt.
fn initial(data: &[u8]) -> Option<(Vec<u8>, usize)> {
    let first = *data.first()?;
    // Long header with the fixed bit.
    if first & 0xc0 != 0xc0 {
        return None;
    }
    let version = u32::from_be_bytes(data.get(1..5)?.try_into().ok()?);
    let initial_type = match version {
        V1 => 0,
        V2 => 1,
        _ => return None,
    };
    if (first >> 4) & 3 != initial_type {
        return None;
    }
    let mut at = 5;
    let dcid_len = usize::from(*data.get(at)?);
    if dcid_len > 20 {
        return None;
    }
    let dcid = data.get(at + 1..at + 1 + dcid_len)?;
    at += 1 + dcid_len;
    let scid_len = usize::from(*data.get(at)?);
    at += 1 + scid_len;
    let (token_len, n) = varint(data.get(at..)?)?;
    at += n + usize::try_from(token_len).ok()?;
    let (length, n) = varint(data.get(at..)?)?;
    at += n;
    let pn_offset = at;
    let length = usize::try_from(length).ok()?;
    let end = pn_offset.checked_add(length)?;
    if end > data.len() || length < 20 {
        return None;
    }
    let keys = client_keys(version, dcid)?;
    // Header protection: a sample 4 bytes after the packet number's start.
    let mut sample: [u8; 16] = data.get(pn_offset + 4..pn_offset + 20)?.try_into().ok()?;
    AesBlock::new(&keys.hp).ok()?.encrypt_block(&mut sample);
    let mask = sample;
    let first = first ^ (mask[0] & 0x0f);
    let pn_len = usize::from(first & 3) + 1;
    let mut header = data[..pn_offset + pn_len].to_vec();
    header[0] = first;
    let mut pn: u64 = 0;
    for i in 0..pn_len {
        header[pn_offset + i] ^= mask[1 + i];
        pn = pn << 8 | u64::from(header[pn_offset + i]);
    }
    let mut nonce = keys.iv;
    for (i, b) in pn.to_be_bytes().iter().enumerate() {
        nonce[4 + i] ^= b;
    }
    let sealed = &data[pn_offset + pn_len..end];
    if sealed.len() < 16 {
        return None;
    }
    let mut payload = vec![0u8; sealed.len() - 16];
    Aes128Gcm::new(&keys.key)
        .ok()?
        .open_to(&nonce, sealed, &header, &mut payload)
        .ok()?;
    Some((payload, end))
}

/// The CRYPTO frames of a decrypted Initial payload, as (offset, data).
/// `None` for a frame an Initial packet cannot carry.
fn crypto_frames(mut payload: &[u8]) -> Option<Vec<(u64, &[u8])>> {
    let mut out = Vec::new();
    while let Some(&kind) = payload.first() {
        match kind {
            // PADDING, PING.
            0x00 | 0x01 => payload = &payload[1..],
            // ACK, with or without ECN counts.
            0x02 | 0x03 => {
                let mut at = 1;
                let field = |at: &mut usize| -> Option<u64> {
                    let (v, n) = varint(payload.get(*at..)?)?;
                    *at += n;
                    Some(v)
                };
                field(&mut at)?;
                field(&mut at)?;
                let ranges = field(&mut at)?;
                field(&mut at)?;
                for _ in 0..ranges {
                    field(&mut at)?;
                    field(&mut at)?;
                }
                if kind == 0x03 {
                    for _ in 0..3 {
                        field(&mut at)?;
                    }
                }
                payload = payload.get(at..)?;
            }
            0x06 => {
                let (offset, a) = varint(payload.get(1..)?)?;
                let (len, b) = varint(payload.get(1 + a..)?)?;
                let start = 1 + a + b;
                let data = payload.get(start..start + usize::try_from(len).ok()?)?;
                out.push((offset, data));
                payload = &payload[start + data.len()..];
            }
            // CONNECTION_CLOSE ends the packet's useful part.
            0x1c => break,
            _ => return None,
        }
    }
    Some(out)
}

/// Puts the ClientHello of one QUIC connection back together from the
/// client's Initial packets.
#[derive(Debug, Default)]
pub(crate) struct QuicSniffer {
    crypto: BTreeMap<u64, Vec<u8>>,
    packets: usize,
    done: bool,
    /// What the ClientHello said, once it was put together.
    handshake: Option<rivulet_control::types::FlowHandshake>,
}

impl QuicSniffer {
    pub(crate) fn recognized(&self) -> bool {
        self.packets != 0
    }

    /// What the ClientHello said, once; `None` before it was complete.
    pub(crate) fn take_handshake(&mut self) -> Option<rivulet_control::types::FlowHandshake> {
        self.handshake.take()
    }

    /// Looks at one datagram (it may hold several coalesced packets) and
    /// says what is known so far.
    pub(crate) fn push(&mut self, datagram: &[u8]) -> Sniffed {
        if self.done {
            return Sniffed::Nothing;
        }
        let mut rest = datagram;
        let mut any = false;
        while !rest.is_empty() {
            let Some((payload, used)) = initial(rest) else {
                break;
            };
            any = true;
            self.packets += 1;
            match crypto_frames(&payload) {
                Some(frames) => {
                    for (offset, data) in frames {
                        if offset as usize + data.len() <= MAX_SNIFF {
                            self.crypto.insert(offset, data.to_vec());
                        }
                    }
                }
                None => return self.finish(Sniffed::Nothing),
            }
            rest = &rest[used..];
        }
        if !any && self.crypto.is_empty() {
            return self.finish(Sniffed::Nothing);
        }
        match self.client_hello() {
            Sniffed::NeedMore if self.packets >= MAX_PACKETS => self.finish(Sniffed::Nothing),
            other => other,
        }
    }

    fn finish(&mut self, result: Sniffed) -> Sniffed {
        self.done = !matches!(result, Sniffed::NeedMore);
        result
    }

    /// The ClientHello from the CRYPTO stream received so far.
    fn client_hello(&mut self) -> Sniffed {
        let mut stream = Vec::new();
        for (&offset, data) in &self.crypto {
            let offset = offset as usize;
            if offset > stream.len() {
                break;
            }
            let skip = stream.len() - offset;
            if skip < data.len() {
                stream.extend_from_slice(&data[skip..]);
            }
        }
        if stream.len() < 4 {
            return Sniffed::NeedMore;
        }
        if stream[0] != 0x01 {
            return self.finish(Sniffed::Nothing);
        }
        let len =
            usize::from(stream[1]) << 16 | usize::from(stream[2]) << 8 | usize::from(stream[3]);
        if stream.len() < 4 + len {
            return if 4 + len > MAX_SNIFF {
                self.finish(Sniffed::Nothing)
            } else {
                Sniffed::NeedMore
            };
        }
        let body = &stream[4..4 + len];
        self.handshake = crate::sniff::hello(body, true);
        let result = client_hello_host(body);
        self.finish(result)
    }
}

/// Builds a client Initial packet carrying `crypto` at `offset`, padded to
/// at least 1200 bytes, the way clients send them; for tests.
#[cfg(test)]
pub(crate) fn seal_initial(
    version: u32,
    dcid: &[u8],
    pn: u32,
    offset: u64,
    crypto: &[u8],
) -> Vec<u8> {
    let keys = client_keys(version, dcid).unwrap();
    let mut payload = vec![0x06];
    let put = |v: u64, out: &mut Vec<u8>| {
        // Four-byte varints throughout.
        out.extend_from_slice(&((v as u32) | 0x8000_0000).to_be_bytes());
    };
    put(offset, &mut payload);
    put(crypto.len() as u64, &mut payload);
    payload.extend_from_slice(crypto);
    let initial_type = if version == V2 { 1 } else { 0 };
    let mut header = vec![0xc0 | initial_type << 4 | 0x03];
    header.extend_from_slice(&version.to_be_bytes());
    header.push(dcid.len() as u8);
    header.extend_from_slice(dcid);
    header.push(0);
    header.push(0); // no token
    let target = 1200usize;
    let pn_len = 4;
    let fixed = header.len() + 2 + pn_len + 16;
    if fixed + payload.len() < target {
        payload.resize(target - fixed, 0);
    }
    let length = (pn_len + payload.len() + 16) as u16 | 0x4000;
    header.extend_from_slice(&length.to_be_bytes());
    let pn_offset = header.len();
    header.extend_from_slice(&pn.to_be_bytes());
    let mut nonce = keys.iv;
    for (i, b) in u64::from(pn).to_be_bytes().iter().enumerate() {
        nonce[4 + i] ^= b;
    }
    let mut sealed = vec![0u8; payload.len() + 16];
    Aes128Gcm::new(&keys.key)
        .unwrap()
        .seal_to(&nonce, &payload, &header, &mut sealed)
        .unwrap();
    let mut packet = header;
    packet.extend_from_slice(&sealed);
    let mut sample: [u8; 16] = packet[pn_offset + 4..pn_offset + 20].try_into().unwrap();
    AesBlock::new(&keys.hp).unwrap().encrypt_block(&mut sample);
    packet[0] ^= sample[0] & 0x0f;
    for i in 0..pn_len {
        packet[pn_offset + i] ^= sample[1 + i];
    }
    packet
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::DomainName;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// RFC 9001 appendix A.1 and RFC 9369 appendix A.1.
    #[test]
    fn initial_keys_match_the_rfc_vectors() {
        let dcid = hex("8394c8f03e515708");
        let v1 = client_keys(V1, &dcid).unwrap();
        assert_eq!(v1.key.to_vec(), hex("1f369613dd76d5467730efcbe3b1a22d"));
        assert_eq!(v1.iv.to_vec(), hex("fa044b2f42a3fd3b46fb255c"));
        assert_eq!(v1.hp.to_vec(), hex("9f50449e04a0e810283a1e9933adedd2"));
        let v2 = client_keys(V2, &dcid).unwrap();
        assert_eq!(v2.key.to_vec(), hex("8b1a0bc121284290a29e0971b5cd045d"));
        assert_eq!(v2.iv.to_vec(), hex("91f73e2351d8fa91660e909f"));
        assert_eq!(v2.hp.to_vec(), hex("45b95e15235d6f45a6b19cbcb0294ba9"));
        assert!(client_keys(0x0a0a_0a0a, &dcid).is_none());
    }

    /// The ClientHello handshake message (without a record header).
    fn hello(server: &str) -> Vec<u8> {
        crate::sniff::client_hello_handshake(server)
    }

    fn host(s: &str) -> Sniffed {
        Sniffed::Host(DomainName::new(s).unwrap())
    }

    #[test]
    fn a_client_hello_in_one_initial() {
        let dcid = hex("8394c8f03e515708");
        for version in [V1, V2] {
            let packet = seal_initial(version, &dcid, 0, 0, &hello("quic.example.com"));
            assert_eq!(packet.len(), 1200);
            assert!(is_initial(&packet));
            assert!(!is_initial(&packet[..packet.len() - 1]));
            let mut sniffer = QuicSniffer::default();
            assert_eq!(sniffer.push(&packet), host("quic.example.com"));
            let handshake = sniffer.take_handshake().unwrap();
            assert_eq!(handshake.sni.as_deref(), Some("quic.example.com"));
            assert!(handshake.quic);
            assert!(sniffer.take_handshake().is_none());
        }
    }

    #[test]
    fn a_client_hello_split_across_initials_in_any_order() {
        let dcid = hex("0011223344556677");
        let mut big = hello("split.example.org");
        // A large unknown extension, as a post-quantum key share makes it.
        let extra = 2400;
        let body_len = u32::from_be_bytes([0, big[1], big[2], big[3]]) as usize + 4 + extra;
        let ext_at = 4 + 2 + 32 + 1 + 4 + 2;
        let ext_len = u16::from_be_bytes([big[ext_at], big[ext_at + 1]]) as usize + 4 + extra;
        big[ext_at..ext_at + 2].copy_from_slice(&(ext_len as u16).to_be_bytes());
        let mut ext = vec![0x11, 0xec];
        ext.extend_from_slice(&(extra as u16).to_be_bytes());
        ext.extend(std::iter::repeat_n(0xaa, extra));
        big.splice(ext_at + 2..ext_at + 2, ext);
        big[1..4].copy_from_slice(&(body_len as u32).to_be_bytes()[1..]);
        let (a, b) = big.split_at(1000);
        let first = seal_initial(V1, &dcid, 0, 0, a);
        let second = seal_initial(V1, &dcid, 1, a.len() as u64, b);
        assert!(is_initial(&first));
        assert!(is_initial(&second));
        let mut sniffer = QuicSniffer::default();
        assert_eq!(sniffer.push(&second), Sniffed::NeedMore);
        assert_eq!(sniffer.push(&first), host("split.example.org"));
        let mut sniffer = QuicSniffer::default();
        assert_eq!(sniffer.push(&first), Sniffed::NeedMore);
        assert_eq!(sniffer.push(&second), host("split.example.org"));
    }

    #[test]
    fn anything_else_is_nothing() {
        let mut sniffer = QuicSniffer::default();
        assert_eq!(sniffer.push(b"\x16\x03\x01not quic"), Sniffed::Nothing);
        assert!(sniffer.take_handshake().is_none());
        // A short header (1-RTT) packet.
        let mut sniffer = QuicSniffer::default();
        assert_eq!(sniffer.push(&[0x40; 1200]), Sniffed::Nothing);
        // Tampered: does not decrypt.
        let mut packet = seal_initial(V1, b"abcdefgh", 0, 0, &hello("x.example"));
        let last = packet.len() - 1;
        packet[last] ^= 1;
        assert!(!is_initial(&packet));
        let mut sniffer = QuicSniffer::default();
        assert_eq!(sniffer.push(&packet), Sniffed::Nothing);
    }

    /// Real clients (`testdata/`): curl's two QUIC stacks, captured over
    /// loopback. Their datagrams, fed in order, give the name, however the
    /// ClientHello is split between them.
    #[test]
    fn real_clients_are_sniffed() {
        for sample in [
            include_str!("testdata/quic-curl-ngtcp2.txt"),
            include_str!("testdata/quic-curl-openssl.txt"),
        ] {
            let mut sniffer = QuicSniffer::default();
            let mut found = None;
            for line in sample.lines().filter(|l| !l.starts_with('#')) {
                match sniffer.push(&hex(line)) {
                    Sniffed::NeedMore => continue,
                    other => {
                        found = Some(other);
                        break;
                    }
                }
            }
            assert_eq!(found, Some(host("sample.quic.test")));
        }
    }
}
