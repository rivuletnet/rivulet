//! Tsubasa v2 client handshake and long-header packets (§§2–4, 7).
use rivulet_tls::crypto::{
    self, AES_GCM_TAG_LEN, Aes256Gcm, Argon2Params, hmac_sha256, random, random_u64,
};
use std::io;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

mod obfs;
mod replay;
use obfs::Obfs;
use replay::Window;

const VERSION: u8 = 2;
const HANDSHAKE: &[u8] = b"tsubasa-handshake-v1|";
const MIN_HANDSHAKE: usize = 128;
const MAX_INIT: usize = 280;
const PATHS: usize = 16;
const NUMBER_LIMIT: u64 = 1 << 56;
const HEADER: usize = 12;
const OVERHEAD: usize = HEADER + AES_GCM_TAG_LEN;

type Secret = Zeroizing<[u8; 32]>;

pub(crate) struct Psk(pub(crate) Secret);

impl std::fmt::Debug for Psk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Psk").finish_non_exhaustive()
    }
}

pub(crate) struct Handshake {
    psk: Secret,
    private: Mutex<Option<Secret>>,
    public: [u8; 32],
    obfs: Obfs,
}

pub(crate) struct Session {
    id: [u8; 4],
    send: Aes256Gcm,
    recv: Aes256Gcm,
    next: [u64; PATHS],
    received: [Option<Box<Window>>; PATHS],
    obfs: Obfs,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn now() -> io::Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs())
}

// All HKDF-SHA256 expansions here need exactly one block, T(1) = HMAC(PRK, info || 1).
fn expand(prk: &[u8; 32], info: &[&[u8]]) -> io::Result<Aes256Gcm> {
    let mut input = info.concat();
    input.push(1);
    let key = Zeroizing::new(hmac_sha256(prk, &input));
    Aes256Gcm::new(&key[..]).map_err(io::Error::other)
}

impl Psk {
    pub(crate) fn derive(password: &str) -> io::Result<Self> {
        let mut psk = Zeroizing::new([0; 32]);
        crypto::argon2id_heap(
            password.as_bytes(),
            b"tsubasa-psk-v1\0\0",
            Argon2Params {
                time: 3,
                memory_kib: 64 * 1024,
                lanes: 4,
            },
            &mut psk[..],
        )
        .map_err(io::Error::other)?;
        Ok(Self(psk))
    }

    pub(crate) fn initiate(&self, obfs: bool) -> io::Result<(Handshake, Vec<u8>)> {
        let (private, public) = crypto::x25519_keypair();
        let handshake = Handshake {
            psk: self.0.clone(),
            private: Mutex::new(Some(Zeroizing::new(private))),
            public,
            obfs: Obfs::new(&self.0, obfs)?,
        };
        let mut key = expand(&self.0, &[HANDSHAKE, &public])?;
        let lengths = MAX_INIT - MIN_HANDSHAKE + 1;
        let len = MIN_HANDSHAKE + (random_u64() % lengths as u64) as usize;
        let packet = handshake.obfs.encode(len, |packet| {
            // The first four bytes and all padding start at zero.
            packet[4..36].copy_from_slice(&public);
            let (nonce, sealed) = packet[36..].split_first_chunk_mut::<12>().unwrap();
            random(nonce);
            let (plain, tag) = sealed.split_at_mut(sealed.len() - AES_GCM_TAG_LEN);
            plain[..8].copy_from_slice(&now()?.to_be_bytes());
            plain[8..12].copy_from_slice(&[1, 2, VERSION, VERSION]);
            plain[12..14].copy_from_slice(&[2, 8]); // Eight zero capability bytes.
            key.seal_in_place(nonce, plain, tag, &public)
                .map_err(io::Error::other)
        })?;
        Ok((handshake, packet))
    }
}

impl Handshake {
    pub(crate) fn finish(&self, packet: &[u8]) -> io::Result<Session> {
        let packet = self.obfs.decode(packet)?;
        if packet.len() < MIN_HANDSHAKE {
            return Err(invalid("short Tsubasa response"));
        }
        let (peer, rest) = packet.split_first_chunk::<32>().unwrap();
        let (nonce, sealed) = rest.split_first_chunk::<12>().unwrap();
        let mut plain = vec![0; sealed.len() - AES_GCM_TAG_LEN];
        expand(&self.psk, &[HANDSHAKE, &self.public, peer])?
            .open_to(nonce, sealed, peer, &mut plain)
            .map_err(|_| invalid("Tsubasa response authentication failed"))?;
        let timestamp = u64::from_be_bytes(plain[..8].try_into().unwrap());
        if timestamp.abs_diff(now()?) > 120 {
            return Err(invalid("stale Tsubasa response"));
        }
        let id: [u8; 4] = plain[8..12].try_into().unwrap();
        if id == [0; 4] {
            return Err(invalid("Tsubasa version refused"));
        }
        check_fields(&plain[12..])?;

        // A repeated response must never create a second session using the
        // same traffic keys and starting its counters at zero again.
        let mut private = self
            .private
            .lock()
            .map_err(|_| io::Error::other("Tsubasa handshake failed"))?;
        let secret = private
            .as_ref()
            .ok_or_else(|| invalid("Tsubasa handshake already complete"))?;
        let dh = Zeroizing::new(
            crypto::x25519(secret, peer).map_err(|_| invalid("invalid Tsubasa peer key"))?,
        );
        let prk = Zeroizing::new(hmac_sha256(&self.psk[..], &dh[..]));
        let traffic = |label: &[u8]| expand(&prk, &[label, &self.public, peer, &[VERSION]]);
        let session = Session {
            id,
            send: traffic(b"tsubasa key c2s v0|")?,
            recv: traffic(b"tsubasa key s2c v0|")?,
            next: [0; PATHS],
            received: Default::default(),
            obfs: self.obfs.clone(),
        };
        private.take();
        Ok(session)
    }
}

fn check_fields(mut fields: &[u8]) -> io::Result<()> {
    let mut version = false;
    while let Some((&kind, rest)) = fields.split_first() {
        if kind == 0 {
            if version && rest.iter().all(|&byte| byte == 0) {
                return Ok(());
            }
            break;
        }
        let Some((&len, rest)) = rest.split_first() else {
            break;
        };
        let Some((value, rest)) = rest.split_at_checked(usize::from(len)) else {
            break;
        };
        if kind == 1 {
            if version || value != [VERSION] {
                return Err(invalid("invalid Tsubasa version"));
            }
            version = true;
        }
        // No capabilities were offered, so the peer's bits cannot enable any.
        fields = rest;
    }
    Err(invalid("malformed Tsubasa response fields"))
}

impl Session {
    pub(crate) fn seal(&mut self, path: u8, frame: &[u8]) -> io::Result<Vec<u8>> {
        if frame.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty Tsubasa frame",
            ));
        }
        let next = self
            .next
            .get_mut(usize::from(path))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid Tsubasa path"))?;
        if *next >= NUMBER_LIMIT {
            return Err(io::Error::other("Tsubasa counter exhausted"));
        }
        let counter = ((u64::from(path) << 56) | *next).to_be_bytes();
        *next += 1;
        self.obfs.encode(OVERHEAD + frame.len(), |packet| {
            let (header, sealed) = packet.split_at_mut(HEADER);
            header[..4].copy_from_slice(&self.id);
            header[4..].copy_from_slice(&counter);
            let mut nonce = [0; 12];
            nonce[4..].copy_from_slice(&counter);
            self.send
                .seal_to(&nonce, frame, header, sealed)
                .map_err(io::Error::other)
        })
    }

    pub(crate) fn open(&mut self, packet: &[u8]) -> io::Result<(u8, u64, Vec<u8>)> {
        let packet = self.obfs.decode(packet)?;
        if packet.len() <= OVERHEAD || packet[..4] != self.id {
            return Err(invalid("invalid Tsubasa packet header"));
        }
        let (header, sealed) = packet.split_at(HEADER);
        // The high bit is the key phase, which must also be zero.
        let path = header[4];
        if usize::from(path) >= PATHS {
            return Err(invalid("invalid Tsubasa path or phase"));
        }
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&header[4..]);
        let mut frame = vec![0; sealed.len() - AES_GCM_TAG_LEN];
        self.recv
            .open_to(&nonce, sealed, header, &mut frame)
            .map_err(|_| invalid("Tsubasa packet authentication failed"))?;
        let number = u64::from_be_bytes(header[4..].try_into().unwrap()) & (NUMBER_LIMIT - 1);
        if !self.received[usize::from(path)]
            .get_or_insert_default()
            .accept(number)
        {
            return Err(invalid("replayed or expired Tsubasa packet"));
        }
        Ok((path, number, frame))
    }
}

#[cfg(test)]
mod tests;
