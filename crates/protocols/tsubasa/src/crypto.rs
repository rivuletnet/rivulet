//! Tsubasa v2 client handshake and data packets (§§2–4, 6–7, 8.1).
use rivulet_tls::crypto::{
    self, AES_GCM_TAG_LEN, Aes256Gcm, Argon2Params, MLKEM768_CIPHERTEXT_LEN, MlKem768, hmac_sha256,
    random, random_u64,
};
use std::io;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

mod kem;
mod obfs;
mod replay;
use obfs::Obfs;
use replay::Window;

const PQ: u64 = 1;
const VERSION: u8 = 2;
const HANDSHAKE: &[u8] = b"tsubasa-handshake-v1|";
const MIN_HANDSHAKE: usize = 128;
const MAX_INIT: usize = 280;
const PATHS: usize = 16;
const NUMBER_LIMIT: u64 = 1 << 56;
const HEADER: usize = 12;
pub(super) const SHORT: u64 = 1 << 15;
pub(super) const OVERHEAD: usize = HEADER + AES_GCM_TAG_LEN;

type Secret = Zeroizing<[u8; 32]>;

pub(crate) struct Psk(pub(crate) Secret);

impl std::fmt::Debug for Psk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Psk").finish_non_exhaustive()
    }
}

pub(crate) struct Handshake {
    psk: Secret,
    offered: u64,
    private: Mutex<Option<Secret>>,
    public: [u8; 32],
    obfs: Obfs,
}

pub(crate) struct Hybrid {
    handshake: Handshake,
    key: MlKem768,
    pub(crate) path: Option<([u8; 4], u8)>,
}

pub(crate) struct Session {
    capabilities: u64,
    kem: Option<Box<kem::Exchange>>,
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
fn expand_secret(prk: &[u8; 32], info: &[&[u8]]) -> Secret {
    let mut input = info.concat();
    input.push(1);
    Zeroizing::new(hmac_sha256(prk, &input))
}

fn expand(prk: &[u8; 32], info: &[&[u8]]) -> io::Result<Aes256Gcm> {
    let key = expand_secret(prk, info);
    Aes256Gcm::new(&key[..]).map_err(io::Error::other)
}

fn handshake_size() -> usize {
    let lengths = MAX_INIT - MIN_HANDSHAKE + 1;
    MIN_HANDSHAKE + (random_u64() % lengths as u64) as usize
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

    fn handshake(&self, obfs: bool, offered: u64) -> io::Result<Handshake> {
        let (private, public) = crypto::x25519_keypair();
        Ok(Handshake {
            psk: self.0.clone(),
            offered,
            private: Mutex::new(Some(Zeroizing::new(private))),
            public,
            obfs: Obfs::new(&self.0, obfs)?,
        })
    }

    pub(crate) fn initiate(
        &self,
        obfs: bool,
        capabilities: u64,
    ) -> io::Result<(Handshake, Vec<u8>)> {
        let handshake = self.handshake(obfs, capabilities)?;
        let packet = handshake.obfs.encode(handshake_size(), |packet| {
            packet[4..36].copy_from_slice(&handshake.public);
            handshake.write_init(&mut packet[36..], &[], &handshake.public, None)
        })?;
        Ok((handshake, packet))
    }

    pub(crate) fn hybrid(&self, capabilities: u64) -> io::Result<Hybrid> {
        Ok(Hybrid {
            handshake: self.handshake(false, capabilities)?,
            key: MlKem768::generate().map_err(io::Error::other)?,
            path: None,
        })
    }
}

impl Hybrid {
    pub(crate) fn public(&self) -> (&[u8; 32], &[u8]) {
        (&self.handshake.public, self.key.public())
    }

    pub(crate) fn init(&self, len: usize) -> io::Result<Vec<u8>> {
        // The carrier determines the length. Leave room for the nonce,
        // tag and at least 64 bytes of plaintext (§3.1).
        if !(12 + AES_GCM_TAG_LEN + 64..=u16::MAX as usize).contains(&len) {
            return Err(invalid("invalid Tsubasa hybrid init length"));
        }
        let (public, ek) = self.public();
        let mut packet = vec![0; len];
        self.handshake.write_init(
            &mut packet,
            b"tsubasa-hybrid-v1|init|",
            &[public.as_slice(), ek].concat(),
            self.path,
        )?;
        Ok(packet)
    }

    pub(crate) fn finish(&self, peer: &[u8; 32], ct: &[u8], reply: &[u8]) -> io::Result<Session> {
        // §9 can put only 56 bytes of a reply in the first TCP segment.
        if ct.len() != MLKEM768_CIPHERTEXT_LEN || reply.len() < 56 {
            return Err(invalid("invalid Tsubasa hybrid response length"));
        }
        self.handshake.accept(peer, reply, Some((&self.key, ct)))
    }
}

impl Handshake {
    fn write_init(
        &self,
        packet: &mut [u8],
        label: &[u8],
        aad: &[u8],
        path: Option<([u8; 4], u8)>,
    ) -> io::Result<()> {
        let mut key = expand(&self.psk, &[HANDSHAKE, label, &self.public])?;
        let (nonce, sealed) = packet.split_first_chunk_mut::<12>().unwrap();
        random(nonce);
        let (plain, tag) = sealed.split_at_mut(sealed.len() - AES_GCM_TAG_LEN);
        plain[..8].copy_from_slice(&now()?.to_be_bytes());
        plain[8..12].copy_from_slice(&[1, 2, VERSION, VERSION]);
        plain[12..14].copy_from_slice(&[2, 8]);
        plain[14..22].copy_from_slice(&self.offered.to_le_bytes());
        if let Some((session, index)) = path {
            // §3.3: bind a further QUIC flow to the existing session.
            plain[22..24].copy_from_slice(&[3, 5]);
            plain[24..28].copy_from_slice(&session);
            plain[28] = index;
        }
        key.seal_in_place(nonce, plain, tag, aad)
            .map_err(io::Error::other)
    }

    pub(crate) fn finish(&self, packet: &[u8]) -> io::Result<Session> {
        let packet = self.obfs.decode(packet)?;
        if packet.len() < MIN_HANDSHAKE {
            return Err(invalid("short Tsubasa response"));
        }
        let (peer, rest) = packet.split_first_chunk::<32>().unwrap();
        self.accept(peer, rest, None)
    }

    fn accept(
        &self,
        peer: &[u8; 32],
        reply: &[u8],
        hybrid: Option<(&MlKem768, &[u8])>,
    ) -> io::Result<Session> {
        let (nonce, sealed) = reply.split_first_chunk::<12>().unwrap();
        let mut plain = vec![0; sealed.len() - AES_GCM_TAG_LEN];
        let aad;
        let (label, associated): (&[u8], &[u8]) = if let Some((_, ct)) = hybrid {
            aad = [peer.as_slice(), ct].concat();
            (b"tsubasa-hybrid-v1|reply|", &aad)
        } else {
            (&[], peer)
        };
        expand(&self.psk, &[HANDSHAKE, label, &self.public, peer])?
            .open_to(nonce, sealed, associated, &mut plain)
            .map_err(|_| invalid("Tsubasa response authentication failed"))?;
        let timestamp = u64::from_be_bytes(plain[..8].try_into().unwrap());
        if timestamp.abs_diff(now()?) > 120 {
            return Err(invalid("stale Tsubasa response"));
        }
        let id: [u8; 4] = plain[8..12].try_into().unwrap();
        if id == [0; 4] {
            return Err(invalid("Tsubasa version refused"));
        }
        let mut capabilities = self.offered & check_fields(&plain[12..])?;
        if hybrid.is_some() {
            // §8.1 binds bit 0 into the chain regardless of announcements.
            capabilities |= PQ;
        } else if self.offered & PQ != 0 && capabilities & PQ == 0 {
            return Err(invalid("Tsubasa responder declined required ML-KEM"));
        }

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
        let chain = || {
            expand_secret(
                &prk,
                &[
                    b"tsubasa chain v1|",
                    &self.public,
                    peer,
                    &[VERSION],
                    &capabilities.to_le_bytes(),
                ],
            )
        };
        let mut kem = None;
        let (send, recv) = if let Some((key, ct)) = hybrid {
            kem::traffic_keys(&chain(), key, ct, b"tsubasa-hybrid-v1|")?
        } else {
            if capabilities & PQ != 0 {
                kem = Some(Box::new(kem::Exchange::new(chain())?));
            }
            (
                traffic(b"tsubasa key c2s v0|")?,
                traffic(b"tsubasa key s2c v0|")?,
            )
        };
        let session = Session {
            id,
            capabilities,
            kem,
            send,
            recv,
            next: [0; PATHS],
            received: Default::default(),
            obfs: self.obfs.clone(),
        };
        private.take();
        Ok(session)
    }
}

fn check_fields(mut fields: &[u8]) -> io::Result<u64> {
    let mut capabilities = None;
    let mut version = false;
    while let Some((&kind, rest)) = fields.split_first() {
        if kind == 0 {
            if version && rest.iter().all(|&byte| byte == 0) {
                return Ok(capabilities.unwrap_or_default());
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
        } else if kind == 2 {
            if capabilities.is_some() {
                return Err(invalid("duplicate Tsubasa capabilities"));
            }
            let mut bits = [0u8; 8];
            let n = value.len().min(bits.len());
            bits[..n].copy_from_slice(&value[..n]);
            capabilities = Some(u64::from_le_bytes(bits));
        }
        fields = rest;
    }
    Err(invalid("malformed Tsubasa response fields"))
}

impl Session {
    pub(crate) fn capabilities(&self) -> u64 {
        self.capabilities
    }

    pub(crate) fn short(&self) -> bool {
        self.capabilities & SHORT != 0
    }

    pub(crate) fn header_len(&self) -> usize {
        if self.short() { 8 } else { HEADER }
    }

    pub(crate) fn id(&self) -> [u8; 4] {
        self.id
    }

    pub(crate) fn sent(&self, path: usize) -> u64 {
        self.next[path]
    }

    pub(crate) fn needs_kem(&self) -> bool {
        self.kem.is_some()
    }

    fn phase(&self) -> u8 {
        if self.capabilities & PQ != 0 && !self.needs_kem() {
            0x80
        } else {
            0
        }
    }

    pub(crate) fn seal(&mut self, path: u8, frame: &[u8]) -> io::Result<Vec<u8>> {
        if self.needs_kem() || kem::is_kem(frame) {
            return Err(invalid("unexpected Tsubasa frame for key phase"));
        }
        self.seal_packet(path, frame)
    }

    fn seal_packet(&mut self, path: u8, frame: &[u8]) -> io::Result<Vec<u8>> {
        let phase = self.phase();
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
        let counter = ((u64::from(phase | path) << 56) | *next).to_be_bytes();
        *next += 1;
        let width = self.header_len();
        let mut seal = |packet: &mut [u8]| {
            let (header, sealed) = packet.split_at_mut(width);
            header[..4].copy_from_slice(&self.id);
            header[4] = counter[0];
            header[5..].copy_from_slice(&counter[HEADER - width + 1..]);
            let mut nonce = [0; 12];
            nonce[4..].copy_from_slice(&counter);
            self.send
                .seal_to(&nonce, frame, header, sealed)
                .map_err(io::Error::other)
        };
        let size = width + AES_GCM_TAG_LEN + frame.len();
        if width == 8 {
            let mut packet = vec![0; size];
            seal(&mut packet)?;
            self.obfs.mask(&mut packet);
            Ok(packet)
        } else {
            self.obfs.encode(size, seal)
        }
    }

    pub(crate) fn open(&mut self, packet: &[u8]) -> io::Result<(u8, u64, Vec<u8>)> {
        if self.needs_kem() {
            return Err(invalid("Tsubasa ML-KEM exchange pending"));
        }
        self.open_packet(packet)
    }

    fn open_packet(&mut self, packet: &[u8]) -> io::Result<(u8, u64, Vec<u8>)> {
        let width = self.header_len();
        let packet = if self.short() {
            self.obfs.unmask(packet)?
        } else {
            self.obfs.decode(packet)?
        };
        if packet.len() <= width + AES_GCM_TAG_LEN || packet[..4] != self.id {
            return Err(invalid("invalid Tsubasa packet header"));
        }
        let (header, sealed) = packet.split_at(width);
        let path = header[4] ^ self.phase();
        if usize::from(path) >= PATHS {
            return Err(invalid("invalid Tsubasa path or phase"));
        }
        let mut nonce = [0; 12];
        if self.short() {
            let next = self.received[usize::from(path)]
                .as_ref()
                .map_or(0, |w| w.next());
            let suffix = u32::from_be_bytes([0, header[5], header[6], header[7]]);
            let distance = ((suffix.wrapping_sub(next as u32) << 8) as i32) >> 8;
            let number = next
                .checked_add_signed(i64::from(distance))
                .filter(|n| *n < NUMBER_LIMIT)
                .ok_or_else(|| invalid("invalid short counter"))?;
            nonce[4..].copy_from_slice(&number.to_be_bytes());
            nonce[4] = header[4];
        } else {
            nonce[4..].copy_from_slice(&header[4..]);
        }
        let mut frame = vec![0; sealed.len() - AES_GCM_TAG_LEN];
        self.recv
            .open_to(&nonce, sealed, header, &mut frame)
            .map_err(|_| invalid("Tsubasa packet authentication failed"))?;
        if kem::is_kem(&frame) != self.needs_kem() {
            return Err(invalid("unexpected Tsubasa frame for key phase"));
        }
        let number = u64::from_be_bytes(nonce[4..].try_into().unwrap()) & (NUMBER_LIMIT - 1);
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
