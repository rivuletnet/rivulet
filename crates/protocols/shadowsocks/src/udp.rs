//! UDP: the packet formats without I/O, and a datagram session over the
//! lower dialer's datagrams.
//!
//! ```text
//! AEAD:          salt | seal(address, data)                      (nonce zero, key per salt)
//! 2022 AES:      AES(session ID, packet ID) | identity headers
//!                | seal(type, timestamp, [client session ID,] padding length, padding, address, data)
//! 2022 ChaCha:   nonce | XChaCha(session ID, packet ID, type, timestamp,
//!                [client session ID,] padding length, padding, address, data)
//! ```
//!
//! In the 2022 AES format the 16-byte separate header is encrypted with
//! the AES block cipher under the first key of the chain (the server's
//! packets: the user key), the body under the session's subkey with the
//! last 12 bytes of the plain separate header as the nonce. Each client
//! session has a random ID and counts its packets from 1; replies carry
//! the server's own session ID and packet counter, and the client accepts
//! a packet ID of a server session only once (a sliding window).
use crate::{
    key::{Aead, EIH_LEN, Keys, Method, TAG_LEN, session_aead},
    tcp::{TIMESTAMP_TOLERANCE, random_padding, unix_now, wire_vec},
};
use rivulet_core::{
    addr::{Target, wire},
    buf::{AllocHint, Buf, BufPool},
    datagram::{Datagram, RecvDatagrams, SendDatagrams},
};
use rivulet_tls::crypto::{
    AES_BLOCK_LEN, XCHACHA20_POLY1305_NONCE_LEN, XChaCha20Poly1305, random, random_u64,
};
use std::{
    fmt, io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

const CLIENT_TYPE: u8 = 0;
const SERVER_TYPE: u8 = 1;
/// Type, timestamp and padding length.
const BODY_FIXED: usize = 1 + 8 + 2;
/// Server sessions whose packet windows a client session keeps.
pub const SERVER_SESSIONS: usize = 4;
/// Packet IDs below the highest seen that a window still tracks.
pub const WINDOW: u64 = 2048;

/// A received packet the client drops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UdpError {
    /// Too short for its format.
    Short,
    /// Failed authentication: another key, or tampering.
    Authentication,
    /// A 2022 packet of another type.
    Type(u8),
    /// A 2022 packet too far from our clock.
    Timestamp,
    /// A 2022 reply for another client session.
    Session,
    /// A 2022 packet ID seen before or behind the window (a replay).
    Replay,
    /// An address that does not parse.
    Address,
}

impl fmt::Display for UdpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::Short => "packet too short",
            Self::Authentication => "authentication failed",
            Self::Type(_) => "packet of the wrong type",
            Self::Timestamp => "timestamp outside the tolerance",
            Self::Session => "reply for another session",
            Self::Replay => "packet ID seen before",
            Self::Address => "invalid address",
        };
        f.write_str(text)
    }
}

impl std::error::Error for UdpError {}

fn xchacha_key(keys: &Keys) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(keys.key[..].try_into().expect("32-byte key"))
}

/// Space a packet needs before its payload: the largest header.
pub fn header_room(keys: &Keys) -> usize {
    let method = keys.method;
    wire::MAX_LEN
        + match method {
            Method::Blake3Aes128Gcm | Method::Blake3Aes256Gcm => {
                AES_BLOCK_LEN + keys.identity_count() * EIH_LEN + BODY_FIXED
            }
            Method::Blake3ChaCha20Poly1305 => XCHACHA20_POLY1305_NONCE_LEN + 16 + BODY_FIXED,
            _ => method.key_len(),
        }
}

/// The sending side of one client session.
pub struct Sealer {
    keys: Arc<Keys>,
    session_id: u64,
    packet_id: u64,
    /// 2022 AES: the session's subkey.
    aead: Option<Aead>,
    /// 2022 ChaCha.
    xchacha: Option<XChaCha20Poly1305>,
}

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sealer")
            .field("session_id", &self.session_id)
            .field("packet_id", &self.packet_id)
            .finish_non_exhaustive()
    }
}

impl Sealer {
    /// A client session with ID `session_id`.
    pub fn new(keys: Arc<Keys>, session_id: u64) -> Self {
        let method = keys.method;
        let aead = method
            .has_identities()
            .then(|| session_aead(method, &keys.key, &session_id.to_be_bytes()));
        let xchacha = (method == Method::Blake3ChaCha20Poly1305).then(|| xchacha_key(&keys));
        Self {
            keys,
            session_id,
            packet_id: 0,
            aead,
            xchacha,
        }
    }

    /// The session ID.
    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Seals `payload` to `target` into a packet, in place when `payload`
    /// has [`header_room`] of headroom and [`TAG_LEN`] of tailroom (a 2022
    /// packet without data also needs room for padding), otherwise in a new
    /// buffer from `pool` with `headroom` and `tailroom` of the layer below
    /// reserved.
    pub fn seal(
        &mut self,
        target: &Target,
        mut payload: Buf,
        now: u64,
        pool: &BufPool,
        headroom: usize,
        tailroom: usize,
    ) -> io::Result<Buf> {
        let method = self.keys.method;
        let padding = if method.is_2022() && payload.as_slice().is_empty() {
            random_padding()
        } else {
            0
        };
        let addr_len = wire::encoded_len(target);
        let head = match method {
            Method::Blake3Aes128Gcm | Method::Blake3Aes256Gcm => {
                AES_BLOCK_LEN + self.keys.identity_count() * EIH_LEN + BODY_FIXED + padding
            }
            Method::Blake3ChaCha20Poly1305 => {
                XCHACHA20_POLY1305_NONCE_LEN + 16 + BODY_FIXED + padding
            }
            _ => method.key_len(),
        } + addr_len;
        if payload.headroom() < head + headroom || payload.tailroom() < TAG_LEN + tailroom {
            let len = payload.as_slice().len();
            let mut copy = pool.allocate(head + headroom, len, TAG_LEN + tailroom);
            copy.append(payload.as_slice());
            payload = copy;
        }
        let packet_id = if method.is_2022() {
            self.packet_id = self
                .packet_id
                .checked_add(1)
                .ok_or_else(|| io::Error::other("UDP session packet IDs exhausted"))?;
            self.packet_id
        } else {
            0
        };
        let data_len = payload.as_slice().len();
        payload.prepend_zeroed(head).expect("room checked");
        payload.append_zeroed(TAG_LEN).expect("room checked");
        let packet = payload.as_mut_slice();
        match method {
            Method::Blake3Aes128Gcm | Method::Blake3Aes256Gcm => {
                let mut separate = [0u8; AES_BLOCK_LEN];
                separate[..8].copy_from_slice(&self.session_id.to_be_bytes());
                separate[8..].copy_from_slice(&packet_id.to_be_bytes());
                let identities = self.keys.identity_count() * EIH_LEN;
                let body = &mut packet[AES_BLOCK_LEN + identities..];
                body[0] = CLIENT_TYPE;
                body[1..9].copy_from_slice(&now.to_be_bytes());
                body[9..11].copy_from_slice(&(padding as u16).to_be_bytes());
                wire::encode(wire::SOCKS, target, &mut body[BODY_FIXED + padding..]);
                let nonce: [u8; 12] = separate[4..].try_into().expect("12 bytes");
                self.aead
                    .as_mut()
                    .expect("2022 AES")
                    .seal_tagged(&nonce, body);
                for (i, identity) in self.keys.identities.iter().enumerate() {
                    let mut block = identity.next_hash;
                    for (b, s) in block.iter_mut().zip(separate) {
                        *b ^= s;
                    }
                    identity.block.encrypt_block(&mut block);
                    let at = AES_BLOCK_LEN + i * EIH_LEN;
                    packet[at..at + EIH_LEN].copy_from_slice(&block);
                }
                self.keys
                    .udp_header
                    .as_ref()
                    .expect("2022 AES")
                    .encrypt_block(&mut separate);
                packet[..AES_BLOCK_LEN].copy_from_slice(&separate);
            }
            Method::Blake3ChaCha20Poly1305 => {
                let (nonce, body) = packet.split_at_mut(XCHACHA20_POLY1305_NONCE_LEN);
                random(nonce);
                body[..8].copy_from_slice(&self.session_id.to_be_bytes());
                body[8..16].copy_from_slice(&packet_id.to_be_bytes());
                body[16] = CLIENT_TYPE;
                body[17..25].copy_from_slice(&now.to_be_bytes());
                body[25..27].copy_from_slice(&(padding as u16).to_be_bytes());
                wire::encode(wire::SOCKS, target, &mut body[16 + BODY_FIXED + padding..]);
                let (data, tag) = body.split_at_mut(body.len() - TAG_LEN);
                let sealed = self.xchacha.as_mut().expect("2022 ChaCha").seal_in_place(
                    (&*nonce).try_into().expect("24 bytes"),
                    data,
                    &[],
                );
                tag.copy_from_slice(&sealed);
            }
            _ => {
                let salt_len = method.key_len();
                let (salt, body) = packet.split_at_mut(salt_len);
                random(salt);
                wire::encode(wire::SOCKS, target, body);
                session_aead(method, &self.keys.key, salt).seal_tagged(&[0; 12], body);
            }
        }
        debug_assert_eq!(payload.as_slice().len(), head + data_len + TAG_LEN);
        Ok(payload)
    }
}

/// Packet IDs of one server session seen so far, as a sliding window.
#[derive(Clone, Debug)]
pub struct Window {
    highest: Option<u64>,
    bits: [u64; (WINDOW / 64) as usize],
}

impl Default for Window {
    fn default() -> Self {
        Self {
            highest: None,
            bits: [0; (WINDOW / 64) as usize],
        }
    }
}

impl Window {
    fn bit(id: u64) -> (usize, u64) {
        let slot = id % WINDOW;
        ((slot / 64) as usize, 1 << (slot % 64))
    }

    /// Whether `id` is new (and records it): above every ID seen, or within
    /// [`WINDOW`] below the highest and not seen.
    pub fn accept(&mut self, id: u64) -> bool {
        let Some(highest) = self.highest else {
            self.highest = Some(id);
            let (word, mask) = Self::bit(id);
            self.bits[word] |= mask;
            return true;
        };
        if id > highest {
            if id - highest >= WINDOW {
                self.bits = [0; (WINDOW / 64) as usize];
            } else {
                for skipped in highest + 1..=id {
                    let (word, mask) = Self::bit(skipped);
                    self.bits[word] &= !mask;
                }
            }
            self.highest = Some(id);
        } else if highest - id >= WINDOW {
            return false;
        }
        let (word, mask) = Self::bit(id);
        if self.bits[word] & mask != 0 {
            return false;
        }
        self.bits[word] |= mask;
        true
    }
}

struct ServerSession {
    id: u64,
    /// 2022 AES: the server session's subkey.
    aead: Option<Aead>,
    window: Window,
    /// When it last delivered a packet, in packets received.
    used: u64,
}

/// The receiving side of one client session.
pub struct Opener {
    keys: Arc<Keys>,
    session_id: u64,
    xchacha: Option<XChaCha20Poly1305>,
    servers: Vec<ServerSession>,
    received: u64,
}

impl fmt::Debug for Opener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Opener")
            .field("session_id", &self.session_id)
            .field("servers", &self.servers.len())
            .finish_non_exhaustive()
    }
}

impl Opener {
    /// Opens replies to the client session `session_id`.
    pub fn new(keys: Arc<Keys>, session_id: u64) -> Self {
        let xchacha = (keys.method == Method::Blake3ChaCha20Poly1305).then(|| xchacha_key(&keys));
        Self {
            keys,
            session_id,
            xchacha,
            servers: Vec::new(),
            received: 0,
        }
    }

    /// Opens a packet from the server in place: on success the buffer holds
    /// the payload and the source address is returned. On failure the
    /// buffer's contents are unspecified.
    pub fn open(&mut self, packet: &mut Buf, now: u64) -> Result<Target, UdpError> {
        let method = self.keys.method;
        let bytes = packet.as_mut_slice();
        let len = bytes.len();
        let (start, server) = match method {
            Method::Blake3Aes128Gcm | Method::Blake3Aes256Gcm => {
                if len < AES_BLOCK_LEN + 8 + BODY_FIXED + TAG_LEN {
                    return Err(UdpError::Short);
                }
                let mut separate: [u8; AES_BLOCK_LEN] =
                    bytes[..AES_BLOCK_LEN].try_into().expect("16 bytes");
                self.keys
                    .udp_reply_header
                    .as_ref()
                    .expect("2022 AES")
                    .decrypt_block(&mut separate);
                let id = u64::from_be_bytes(separate[..8].try_into().expect("8 bytes"));
                let packet_id = u64::from_be_bytes(separate[8..].try_into().expect("8 bytes"));
                let nonce: [u8; 12] = separate[4..].try_into().expect("12 bytes");
                let body = &mut bytes[AES_BLOCK_LEN..];
                let known = self.servers.iter().position(|s| s.id == id);
                let mut fresh = None;
                let aead = match known {
                    Some(i) => self.servers[i].aead.as_mut().expect("2022 AES"),
                    None => fresh.insert(session_aead(method, &self.keys.key, &id.to_be_bytes())),
                };
                aead.open_tagged(&nonce, body)
                    .map_err(|_| UdpError::Authentication)?;
                (AES_BLOCK_LEN, (id, packet_id, known, fresh))
            }
            Method::Blake3ChaCha20Poly1305 => {
                let nonce_len = XCHACHA20_POLY1305_NONCE_LEN;
                if len < nonce_len + 16 + BODY_FIXED + 8 + TAG_LEN {
                    return Err(UdpError::Short);
                }
                let (nonce, body) = bytes.split_at_mut(nonce_len);
                let (data, tag) = body.split_at_mut(body.len() - TAG_LEN);
                self.xchacha
                    .as_mut()
                    .expect("2022 ChaCha")
                    .open_in_place(
                        (&*nonce).try_into().expect("24 bytes"),
                        data,
                        (&*tag).try_into().expect("16 bytes"),
                        &[],
                    )
                    .map_err(|_| UdpError::Authentication)?;
                let id = u64::from_be_bytes(data[..8].try_into().expect("8 bytes"));
                let packet_id = u64::from_be_bytes(data[8..16].try_into().expect("8 bytes"));
                let known = self.servers.iter().position(|s| s.id == id);
                (nonce_len + 16, (id, packet_id, known, None))
            }
            _ => {
                let salt_len = method.key_len();
                if len < salt_len + TAG_LEN {
                    return Err(UdpError::Short);
                }
                let (salt, body) = bytes.split_at_mut(salt_len);
                session_aead(method, &self.keys.key, salt)
                    .open_tagged(&[0; 12], body)
                    .map_err(|_| UdpError::Authentication)?;
                let (target, n) = wire::decode(wire::SOCKS, &body[..body.len() - TAG_LEN])
                    .map_err(|_| UdpError::Address)?;
                packet.advance(salt_len + n);
                packet.truncate(len - salt_len - n - TAG_LEN);
                return Ok(target);
            }
        };
        // A 2022 body, authenticated: check it, then account the packet.
        let body = &bytes[start..len - TAG_LEN];
        if body[0] != SERVER_TYPE {
            return Err(UdpError::Type(body[0]));
        }
        let sent = u64::from_be_bytes(body[1..9].try_into().expect("8 bytes"));
        if sent.abs_diff(now) > TIMESTAMP_TOLERANCE {
            return Err(UdpError::Timestamp);
        }
        let client = u64::from_be_bytes(body[9..17].try_into().expect("8 bytes"));
        if client != self.session_id {
            return Err(UdpError::Session);
        }
        let padding = usize::from(u16::from_be_bytes([body[17], body[18]]));
        let rest = body.get(19 + padding..).ok_or(UdpError::Short)?;
        let (target, n) = wire::decode(wire::SOCKS, rest).map_err(|_| UdpError::Address)?;
        let (id, packet_id, known, fresh) = server;
        self.received += 1;
        let index = match known {
            Some(i) => i,
            None => {
                if self.servers.len() == SERVER_SESSIONS {
                    let oldest = (0..self.servers.len())
                        .min_by_key(|&i| self.servers[i].used)
                        .expect("nonempty");
                    self.servers.swap_remove(oldest);
                }
                self.servers.push(ServerSession {
                    id,
                    aead: fresh,
                    window: Window::default(),
                    used: 0,
                });
                self.servers.len() - 1
            }
        };
        let server = &mut self.servers[index];
        if !server.window.accept(packet_id) {
            return Err(UdpError::Replay);
        }
        server.used = self.received;
        let header = start + 19 + padding + n;
        packet.advance(header);
        packet.truncate(len - header - TAG_LEN);
        Ok(target)
    }
}

/// Server side of the format, for tests and tools that play the server.
pub mod server {
    use super::*;

    /// A decoded client packet.
    #[derive(Debug, PartialEq, Eq)]
    pub struct ClientPacket {
        /// 2022: the client session and packet IDs.
        pub ids: Option<(u64, u64)>,
        /// The decrypted identity headers XORed back with the separate
        /// header: the identity hash of each next key.
        pub identities: Vec<[u8; EIH_LEN]>,
        /// The target.
        pub target: Target,
        /// The payload.
        pub payload: Vec<u8>,
    }

    /// Opens a client packet; `chain` are the identity PSKs in order, and
    /// `keys` the user's keys.
    pub fn open_client(
        keys: &Keys,
        chain: &[&[u8]],
        packet: &[u8],
    ) -> Result<ClientPacket, UdpError> {
        use rivulet_tls::crypto::AesBlock;
        let method = keys.method;
        let mut bytes = packet.to_vec();
        let (ids, identities, body) = match method {
            Method::Blake3Aes128Gcm | Method::Blake3Aes256Gcm => {
                let first = chain.first().copied().unwrap_or(&keys.key);
                let mut separate: [u8; 16] = bytes[..16].try_into().unwrap();
                AesBlock::new(first).unwrap().decrypt_block(&mut separate);
                let mut identities = Vec::new();
                for (i, psk) in chain.iter().enumerate() {
                    let at = 16 + i * EIH_LEN;
                    let mut block: [u8; 16] = bytes[at..at + 16].try_into().unwrap();
                    AesBlock::new(psk).unwrap().decrypt_block(&mut block);
                    for (b, s) in block.iter_mut().zip(separate) {
                        *b ^= s;
                    }
                    identities.push(block);
                }
                let sid = u64::from_be_bytes(separate[..8].try_into().unwrap());
                let pid = u64::from_be_bytes(separate[8..].try_into().unwrap());
                let nonce: [u8; 12] = separate[4..].try_into().unwrap();
                let body = &mut bytes[16 + chain.len() * EIH_LEN..];
                session_aead(method, &keys.key, &sid.to_be_bytes())
                    .open_tagged(&nonce, body)
                    .map_err(|_| UdpError::Authentication)?;
                (
                    Some((sid, pid)),
                    identities,
                    body[..body.len() - TAG_LEN].to_vec(),
                )
            }
            Method::Blake3ChaCha20Poly1305 => {
                let (nonce, body) = bytes.split_at_mut(24);
                let (data, tag) = body.split_at_mut(body.len() - TAG_LEN);
                xchacha_key(keys)
                    .open_in_place(
                        (&*nonce).try_into().unwrap(),
                        data,
                        (&*tag).try_into().unwrap(),
                        &[],
                    )
                    .map_err(|_| UdpError::Authentication)?;
                let sid = u64::from_be_bytes(data[..8].try_into().unwrap());
                let pid = u64::from_be_bytes(data[8..16].try_into().unwrap());
                (Some((sid, pid)), Vec::new(), data[16..].to_vec())
            }
            _ => {
                let (salt, body) = bytes.split_at_mut(method.key_len());
                session_aead(method, &keys.key, salt)
                    .open_tagged(&[0; 12], body)
                    .map_err(|_| UdpError::Authentication)?;
                let body = &body[..body.len() - TAG_LEN];
                let (target, n) = wire::decode(wire::SOCKS, body).map_err(|_| UdpError::Address)?;
                return Ok(ClientPacket {
                    ids: None,
                    identities: Vec::new(),
                    target,
                    payload: body[n..].to_vec(),
                });
            }
        };
        if body[0] != CLIENT_TYPE {
            return Err(UdpError::Type(body[0]));
        }
        let padding = usize::from(u16::from_be_bytes([body[9], body[10]]));
        let rest = &body[BODY_FIXED + padding..];
        let (target, n) = wire::decode(wire::SOCKS, rest).map_err(|_| UdpError::Address)?;
        Ok(ClientPacket {
            ids,
            identities,
            target,
            payload: rest[n..].to_vec(),
        })
    }

    /// Seals a server packet from `source` for the client session
    /// `client_id` (2022: from server session `server_id`, packet
    /// `packet_id`, with `padding` bytes of padding).
    #[allow(clippy::too_many_arguments)]
    pub fn seal_server(
        keys: &Keys,
        server_id: u64,
        packet_id: u64,
        client_id: u64,
        timestamp: u64,
        padding: usize,
        source: &Target,
        payload: &[u8],
    ) -> Vec<u8> {
        use rivulet_tls::crypto::AesBlock;
        let method = keys.method;
        let mut body = Vec::new();
        if method.is_2022() {
            body.push(SERVER_TYPE);
            body.extend(timestamp.to_be_bytes());
            body.extend(client_id.to_be_bytes());
            body.extend((padding as u16).to_be_bytes());
            body.resize(body.len() + padding, 0);
        }
        body.extend(wire_vec(source));
        body.extend(payload);
        body.resize(body.len() + TAG_LEN, 0);
        match method {
            Method::Blake3Aes128Gcm | Method::Blake3Aes256Gcm => {
                let mut separate = [0u8; 16];
                separate[..8].copy_from_slice(&server_id.to_be_bytes());
                separate[8..].copy_from_slice(&packet_id.to_be_bytes());
                let nonce: [u8; 12] = separate[4..].try_into().unwrap();
                session_aead(method, &keys.key, &server_id.to_be_bytes())
                    .seal_tagged(&nonce, &mut body);
                AesBlock::new(&keys.key)
                    .unwrap()
                    .encrypt_block(&mut separate);
                let mut out = separate.to_vec();
                out.extend(body);
                out
            }
            Method::Blake3ChaCha20Poly1305 => {
                let mut nonce = [0u8; 24];
                random(&mut nonce);
                let mut plain = server_id.to_be_bytes().to_vec();
                plain.extend(packet_id.to_be_bytes());
                plain.extend(&body[..body.len() - TAG_LEN]);
                let tag = xchacha_key(keys).seal_in_place(&nonce, &mut plain, &[]);
                let mut out = nonce.to_vec();
                out.extend(plain);
                out.extend(tag);
                out
            }
            _ => {
                let mut salt = vec![0; method.key_len()];
                random(&mut salt);
                session_aead(method, &keys.key, &salt).seal_tagged(&[0; 12], &mut body);
                let mut out = salt;
                out.extend(body);
                out
            }
        }
    }
}

/// The sending half of a Shadowsocks UDP session.
pub(crate) struct UdpSend {
    pub(crate) lower: Pin<Box<dyn SendDatagrams>>,
    pub(crate) sealer: Sealer,
    pub(crate) server: Target,
    pub(crate) pool: BufPool,
}

impl SendDatagrams for UdpSend {
    fn headroom(&self) -> usize {
        header_room(&self.sealer.keys) + self.lower.headroom()
    }
    fn tailroom(&self) -> usize {
        TAG_LEN + self.lower.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let this = &mut *self;
        let (headroom, tailroom) = (this.lower.headroom(), this.lower.tailroom());
        let payload = this.sealer.seal(
            &packet.peer,
            packet.payload,
            unix_now(),
            &this.pool,
            headroom,
            tailroom,
        )?;
        this.lower.as_mut().start_send(Datagram {
            peer: this.server.clone(),
            payload,
        })
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_close(cx)
    }
}

/// The receiving half: packets that fail to open are dropped.
pub(crate) struct UdpRecv {
    pub(crate) lower: Pin<Box<dyn RecvDatagrams>>,
    pub(crate) opener: Opener,
}

impl RecvDatagrams for UdpRecv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let this = &mut *self;
        loop {
            let Some(mut packet) = ready!(this.lower.as_mut().poll_recv(cx))? else {
                return Poll::Ready(Ok(None));
            };
            if let Ok(peer) = this.opener.open(&mut packet.payload, unix_now()) {
                return Poll::Ready(Ok(Some(Datagram {
                    peer,
                    payload: packet.payload,
                })));
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        // The header in front of the payload leaves room for at least as
        // much as the hint asks for.
        self.lower.as_mut().set_alloc_hint(hint);
    }
}

/// A random client session ID.
pub(crate) fn session_id() -> u64 {
    random_u64()
}

#[cfg(test)]
mod tests {
    use super::{server::*, *};
    use rivulet_core::addr::DomainName;

    const K16: &str = "AAECAwQFBgcICQoLDA0ODw==";
    const K32: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
    const OTHER16: &str = "EBESExQVFhcYGRobHB0eHw==";
    const USER16: &str = "ICEiIyQlJicoKSorLC0uLw==";

    fn keys(method: Method) -> Arc<Keys> {
        let password = if !method.is_2022() {
            "placeholder-password"
        } else if method.key_len() == 16 {
            K16
        } else {
            K32
        };
        Keys::new(method, password).unwrap()
    }

    fn buf(pool: &BufPool, keys: &Keys, data: &[u8], room: bool) -> Buf {
        let (h, t) = if room {
            (header_room(keys), TAG_LEN)
        } else {
            (0, 0)
        };
        let mut b = pool.allocate(h, data.len(), t);
        b.append(data);
        b
    }

    fn target() -> Target {
        Target::Domain(DomainName::new("example.com").unwrap(), 53)
    }

    #[test]
    fn client_packets_open_on_the_server() {
        let pool = BufPool::new(1 << 22);
        let now = 1_700_000_000;
        for method in Method::ALL {
            let keys = keys(method);
            let mut sealer = Sealer::new(keys.clone(), 42);
            for (data, room) in [(&b"query"[..], true), (b"query", false), (b"", true)] {
                let b = buf(&pool, &keys, data, room);
                let ptr = b.as_slice().as_ptr();
                let packet = sealer.seal(&target(), b, now, &pool, 0, 0).unwrap();
                if room && !data.is_empty() {
                    let range = packet.as_slice().as_ptr_range();
                    assert!(range.contains(&ptr), "{method}: sealed in place");
                }
                let opened = open_client(&keys, &[], packet.as_slice()).unwrap();
                assert_eq!(opened.target, target());
                assert_eq!(opened.payload, data);
                if method.is_2022() {
                    assert_eq!(opened.ids.unwrap().0, 42);
                }
            }
            if method.is_2022() {
                assert_eq!(sealer.packet_id, 3, "packet IDs count from 1");
            }
        }
    }

    #[test]
    fn server_packets_open_with_replay_and_session_checks() {
        let pool = BufPool::new(1 << 22);
        let now = 1_700_000_000;
        let source = Target::Socket("8.8.8.8:53".parse().unwrap());
        for method in Method::ALL {
            let keys = keys(method);
            let mut opener = Opener::new(keys.clone(), 7);
            let open = |opener: &mut Opener, bytes: Vec<u8>, now| {
                let mut b = pool.allocate(0, bytes.len(), 0);
                b.append(&bytes);
                opener.open(&mut b, now).map(|t| (t, b.as_slice().to_vec()))
            };
            let packet = seal_server(&keys, 99, 1, 7, now, 5, &source, b"answer");
            assert_eq!(
                open(&mut opener, packet.clone(), now + 30),
                Ok((source.clone(), b"answer".to_vec()))
            );
            if !method.is_2022() {
                let mut bad = packet;
                bad[20] ^= 1;
                assert_eq!(open(&mut opener, bad, now), Err(UdpError::Authentication));
                continue;
            }
            assert_eq!(open(&mut opener, packet, now), Err(UdpError::Replay));
            let old = seal_server(&keys, 99, 2, 7, now - 31, 0, &source, b"x");
            assert_eq!(open(&mut opener, old, now), Err(UdpError::Timestamp));
            let other = seal_server(&keys, 99, 3, 8, now, 0, &source, b"x");
            assert_eq!(open(&mut opener, other, now), Err(UdpError::Session));
            // A new server session has its own window.
            let fresh = seal_server(&keys, 100, 1, 7, now, 0, &source, b"y");
            assert_eq!(open(&mut opener, fresh, now).unwrap().1, b"y");
            let later = seal_server(&keys, 99, 4, 7, now, 0, &source, b"z");
            assert_eq!(open(&mut opener, later, now).unwrap().1, b"z");
            let wrong = Keys::new(
                method,
                if method.key_len() == 16 {
                    OTHER16
                } else {
                    "EBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8="
                },
            )
            .unwrap();
            let forged = seal_server(&wrong, 99, 5, 7, now, 0, &source, b"z");
            assert_eq!(
                open(&mut opener, forged, now),
                Err(UdpError::Authentication)
            );
        }
    }

    #[test]
    fn identity_headers_xor_the_separate_header() {
        let pool = BufPool::new(1 << 20);
        let keys = Keys::new(
            Method::Blake3Aes128Gcm,
            &format!("{K16}:{OTHER16}:{USER16}"),
        )
        .unwrap();
        let user = Keys::new(Method::Blake3Aes128Gcm, USER16).unwrap();
        let decode = |s: &str| {
            use base64ct::{Base64, Encoding};
            Base64::decode_vec(s).unwrap()
        };
        let (i1, i2, u) = (decode(K16), decode(OTHER16), decode(USER16));
        let mut sealer = Sealer::new(keys.clone(), 5);
        for _ in 0..2 {
            let packet = sealer
                .seal(&target(), buf(&pool, &keys, b"q", true), 1, &pool, 0, 0)
                .unwrap();
            let opened = open_client(&user, &[&i1, &i2], packet.as_slice()).unwrap();
            assert_eq!(
                opened.identities,
                [
                    crate::tcp::server::identity_hash(&i2),
                    crate::tcp::server::identity_hash(&u)
                ]
            );
            assert_eq!(opened.payload, b"q");
        }
        // Replies come under the user key.
        let mut opener = Opener::new(keys, 5);
        let reply = seal_server(&user, 1, 1, 5, 1, 0, &target(), b"r");
        let mut b = pool.allocate(0, reply.len(), 0);
        b.append(&reply);
        assert_eq!(opener.open(&mut b, 1), Ok(target()));
        assert_eq!(b.as_slice(), b"r");
    }

    #[test]
    fn window_accepts_each_id_once() {
        let mut w = Window::default();
        assert!(w.accept(5));
        assert!(!w.accept(5));
        assert!(w.accept(3));
        assert!(w.accept(10));
        assert!(!w.accept(3));
        assert!(w.accept(4));
        assert!(w.accept(10 + WINDOW - 1));
        assert!(!w.accept(10), "seen, at the window's far end");
        assert!(!w.accept(9), "behind the window");
        assert!(w.accept(5 * WINDOW));
        assert!(!w.accept(5 * WINDOW));
        assert!(w.accept(5 * WINDOW - 1));
        assert!(!w.accept(4 * WINDOW));
    }

    #[test]
    fn servers_are_bounded() {
        let pool = BufPool::new(1 << 20);
        let keys = keys(Method::Blake3Aes256Gcm);
        let mut opener = Opener::new(keys.clone(), 1);
        let source = target();
        for id in 0..10u64 {
            let p = seal_server(&keys, id, 1, 1, 1, 0, &source, b"x");
            let mut b = pool.allocate(0, p.len(), 0);
            b.append(&p);
            opener.open(&mut b, 1).unwrap();
        }
        assert_eq!(opener.servers.len(), SERVER_SESSIONS);
    }
}
