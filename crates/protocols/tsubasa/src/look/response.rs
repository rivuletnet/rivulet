//! Match the server's public Initial and password-protected Handshake in
//! either order. An unauthenticated candidate must not pin handshake state.
use super::{
    Hybrid, Psk, Session, aes, expand,
    hello::server_len,
    initial::{self, Keys, Packet},
    server_hello,
};
use rivulet_tls::crypto::{constant_time_eq, hmac_sha256};
use std::collections::VecDeque;
use zeroize::Zeroizing;

const TAIL: usize = 64;
const CANDIDATES: usize = 16;

pub(super) struct Responses {
    server: Keys,
    mask: Zeroizing<[u8; TAIL]>,
    hellos: VecDeque<(u32, Vec<u8>)>,
    replies: VecDeque<(u8, Vec<u8>)>,
}

impl Responses {
    pub fn new(server: Keys, psk: &Psk, eph: &[u8; 32]) -> Self {
        let info: &[&[u8]] = &[b"tsubasa hello tail|", eph];
        let first = expand(psk, info);
        let mut input = Zeroizing::new(first.to_vec());
        input.extend(info.concat());
        input.push(2);
        let mut mask = Zeroizing::new([0; TAIL]);
        mask[..32].copy_from_slice(&first[..]);
        mask[32..].copy_from_slice(&hmac_sha256(&psk.0[..], &input));
        Self {
            server,
            mask,
            hellos: VecDeque::new(),
            replies: VecDeque::new(),
        }
    }

    pub fn receive(
        &mut self,
        mut datagram: &[u8],
        psk: &Psk,
        hybrid: &Hybrid,
    ) -> Option<(Session, u32, bool)> {
        while let Some(packet) = Packet::next(&mut datagram) {
            if !packet.destination.is_empty() {
                continue;
            }
            match packet.header[0] & 0x30 {
                0 if packet.source.len() == 8 => {
                    let Some((pn, plain)) = self.server.open(&packet) else {
                        continue;
                    };
                    let Some(prefix) = initial::crypto_prefix(&plain) else {
                        continue;
                    };
                    let Some(size) = server_len(&prefix) else {
                        continue;
                    };
                    if !(prefix.len()..=prefix.len() + TAIL).contains(&size) || size < TAIL {
                        continue;
                    }
                    for (first, reply) in &self.replies {
                        if let Some((session, large)) =
                            self.pair(psk, hybrid, &prefix, *first, reply)
                        {
                            return Some((session, pn, large));
                        }
                    }
                    self.hellos.push_front((pn, prefix));
                    self.hellos.truncate(CANDIDATES);
                }
                0x20 if packet.payload.len() >= 4 + 12 + 16 + 12 + TAIL => {
                    let first = packet.header[0];
                    for (pn, prefix) in &self.hellos {
                        if let Some((session, large)) =
                            self.pair(psk, hybrid, prefix, first, packet.payload)
                        {
                            return Some((session, *pn, large));
                        }
                    }
                    self.replies.push_front((first, packet.payload.to_vec()));
                    self.replies.truncate(CANDIDATES);
                }
                _ => {}
            }
        }
        None
    }

    fn pair(
        &self,
        psk: &Psk,
        hybrid: &Hybrid,
        prefix: &[u8],
        first: u8,
        payload: &[u8],
    ) -> Option<(Session, bool)> {
        let (pn, rest) = payload.split_first_chunk::<4>()?;
        let (reply, tail) = rest.split_last_chunk::<TAIL>()?;
        let mut end = *tail;
        for (byte, mask) in end.iter_mut().zip(self.mask.iter()) {
            *byte ^= mask;
        }
        let offset = server_len(prefix)?.checked_sub(TAIL)?;
        let (start, overlap) = prefix.split_at_checked(offset)?;
        if !constant_time_eq(overlap, end.get(..overlap.len())?) {
            return None;
        }
        let hello = [start, &end].concat();
        let (peer, ct) = server_hello(&hello, &[]).ok()?;
        let hp = aes(psk, &[b"tsubasa handshake hp|", hybrid.public().0, peer]).ok()?;
        let mut mask = *reply.first_chunk()?;
        hp.encrypt_block(&mut mask);
        // Long header: reserved bits zero, four bytes of packet number zero.
        if first ^ (mask[0] & 15) != 0xe3 || !constant_time_eq(pn, &mask[1..5]) {
            return None;
        }
        let session = hybrid.finish(peer, ct, reply).ok()?;
        // The QUIC ClientHello has an empty legacy session ID.
        Some((session, hello[39..41] == [0x13, 2]))
    }
}
