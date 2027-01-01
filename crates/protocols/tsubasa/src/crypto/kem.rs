//! The two-step ML-KEM exchange (§6) and the final key schedule shared with §8.1.
use super::{AES_GCM_TAG_LEN, Secret, Session, expand, handshake_size, invalid};
use rivulet_tls::crypto::{Aes256Gcm, MlKem768, hmac_sha256, random_u64, sha256};
use std::io;
use zeroize::Zeroizing;

mod fec;
use fec::{Decoder, KEY_PIECES, PIECE};

const KEM: u8 = 0x0e;

pub(super) fn is_kem(frame: &[u8]) -> bool {
    frame.first().is_some_and(|ty| ty & 0x3f == KEM)
}

pub(super) fn traffic_keys(
    chain: &Secret,
    key: &MlKem768,
    ct: &[u8],
    domain: &[u8],
) -> io::Result<(Aes256Gcm, Aes256Gcm)> {
    let secret = Zeroizing::new(key.decapsulate(ct).map_err(io::Error::other)?);
    let prk = Zeroizing::new(hmac_sha256(&chain[..], &secret[..]));
    let hash = sha256(&[domain, key.public(), ct]);
    Ok((
        expand(&prk, &[b"tsubasa key c2s pq v1|", &hash])?,
        expand(&prk, &[b"tsubasa key s2c pq v1|", &hash])?,
    ))
}

pub(super) struct Exchange {
    chain: Secret,
    key: MlKem768,
    decoder: Decoder,
    started: bool,
    requests: u8,
    seed: u32,
}

impl Exchange {
    pub(super) fn new(chain: Secret) -> io::Result<Self> {
        Ok(Self {
            chain,
            key: MlKem768::generate().map_err(io::Error::other)?,
            decoder: Decoder::default(),
            started: false,
            requests: 0,
            seed: random_u64() as u32,
        })
    }

    fn flight(&mut self, overhead: usize) -> io::Result<Vec<Vec<u8>>> {
        let frame =
            |kind, n, index, seed, bytes: &[u8]| frame(overhead, kind, n, index, seed, bytes);
        let mut frames = Vec::new();
        if self.started {
            self.requests = self
                .requests
                .checked_add(1)
                .ok_or_else(|| io::Error::other("Tsubasa ML-KEM request counter exhausted"))?;
            frames.push(frame(5, self.decoder.rank(), self.requests, 0, &[]));
            if self.decoder.rank() != 0 {
                return Ok(frames);
            }
        }
        let mut pieces = [[0u8; PIECE]; KEY_PIECES];
        for (i, chunk) in self.key.public().chunks(PIECE).enumerate() {
            pieces[i][..chunk.len()].copy_from_slice(chunk);
            if !self.started {
                frames.push(frame(1, KEY_PIECES as u8, i as u8, 0, &pieces[i]));
            }
        }
        // If nothing has come back, send enough fresh repairs even for a
        // responder that missed every source. Keep the same encapsulation key.
        for _ in 0..KEY_PIECES + (random_u64() % 5) as usize {
            let coded = fec::repair(&pieces, self.seed);
            frames.push(frame(2, KEY_PIECES as u8, 0, self.seed, &coded));
            // Consecutive small seeds yield linearly dependent rows with
            // §5.5's xorshift. An odd stride spreads the bits without repeats.
            self.seed = self.seed.wrapping_add(0x9e37_79b9);
        }
        self.started = true;
        Ok(frames)
    }
}

fn frame(overhead: usize, kind: u8, n: u8, index: u8, seed: u32, data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; handshake_size() - overhead];
    bytes[..4].copy_from_slice(&[KEM, kind, n, index]);
    bytes[4..8].copy_from_slice(&seed.to_be_bytes());
    bytes[8] = data.len() as u8;
    bytes[9..9 + data.len()].copy_from_slice(data);
    bytes
}

impl Session {
    pub(crate) fn kem_flight(&mut self) -> io::Result<Vec<Vec<u8>>> {
        let overhead = self.header_len() + AES_GCM_TAG_LEN;
        let exchange = self
            .kem
            .as_mut()
            .ok_or_else(|| invalid("no pending Tsubasa ML-KEM exchange"))?;
        exchange
            .flight(overhead)?
            .into_iter()
            .map(|frame| self.seal_packet(0, &frame))
            .collect()
    }

    pub(crate) fn kem_receive(&mut self, packet: &[u8]) -> io::Result<bool> {
        if !self.kem.as_ref().is_some_and(|kem| kem.started) {
            return Err(invalid("no active Tsubasa ML-KEM exchange"));
        }
        let (_, _, frame) = self.open_packet(packet)?;
        let exchange = self.kem.as_mut().unwrap();
        let Some(ct) = exchange.decoder.receive(&frame)? else {
            return Ok(false);
        };
        // Never retain a usable phase-zero traffic key after this point.
        (self.send, self.recv) = traffic_keys(&exchange.chain, &exchange.key, &ct, b"")?;
        self.next.fill(0);
        self.received = Default::default();
        self.kem = None;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
