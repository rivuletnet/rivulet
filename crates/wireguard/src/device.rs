//! WireGuard without I/O: IP packets in, encrypted datagrams out, and the
//! reverse. The caller carries datagrams and calls [`Device::tick`] when
//! [`Device::next_deadline`] comes, for retransmissions and keep-alives; an
//! idle device has no deadline, so its caller need not wake at all.
//!
//! Follows the WireGuard paper: the IKpsk2 handshake with an all-zero
//! pre-shared key (as Tailscale uses it), or with peers that support it
//! (capability version 152) Tailscale's hybrid post-quantum IKhfs+psk2
//! (larger handshake messages carrying ML-KEM-768; both sides must agree, as
//! in Tailscale's `wireguard-go`, Copyright (C) 2017-2023 WireGuard LLC,
//! MIT, and a retransmitted hybrid message has the top bit of its type
//! field set), `mac1` and cookie `mac2` on
//! handshake messages, counters with a sliding replay window, and the
//! timers of section 6. Under load (more than [`UNDER_LOAD`] handshake
//! messages within a second) handshakes must carry a valid `mac2` for their
//! source: those without get a cookie reply instead of an answer, and those
//! with one are rate limited per source (20 a second, bursts of 5, as
//! wireguard-go does).
use crate::{
    key::{PeerKey, PrivateKey, PublicKey},
    noise::{self, Initiator, Responder},
};
use ipnet::IpNet;
use rivulet_tls::crypto::{
    ChaCha20Poly1305, POLY1305_TAG_LEN, XChaCha20Poly1305, blake2s_mac128, blake2s256, random_u64,
};
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PROLOGUE: &[u8] = b"WireGuard v1 zx2c4 Jason@zx2c4.com";
const LABEL_MAC1: &[u8] = b"mac1----";
const LABEL_COOKIE: &[u8] = b"cookie--";

const TYPE_INITIATION: u8 = 1;
const TYPE_RESPONSE: u8 = 2;
const TYPE_COOKIE: u8 = 3;
const TYPE_TRANSPORT: u8 = 4;
const INITIATION_LEN: usize = 148;
const RESPONSE_LEN: usize = 92;
/// A hybrid initiation carries the sealed ML-KEM encapsulation key too.
const HYBRID_INITIATION_LEN: usize = INITIATION_LEN + noise::SEALED_KEM_KEY_LEN;
/// A hybrid response carries the sealed ML-KEM ciphertext too.
const HYBRID_RESPONSE_LEN: usize = RESPONSE_LEN + noise::SEALED_KEM_CIPHERTEXT_LEN;
/// The top bit of the (little-endian) type field: a retransmitted hybrid
/// handshake message.
const RETRY_FLAG: u8 = 0x80;
const COOKIE_LEN: usize = 64;
const TRANSPORT_HEADER_LEN: usize = 16;
const TIMESTAMP_LEN: usize = 12;

/// Section 6.1 of the WireGuard paper.
const REKEY_AFTER_MESSAGES: u64 = 1 << 60;
const REJECT_AFTER_MESSAGES: u64 = u64::MAX - (1 << 13) - 1;
const REKEY_AFTER_TIME: Duration = Duration::from_secs(120);
const REJECT_AFTER_TIME: Duration = Duration::from_secs(180);
/// How long a session lasts after its handshake ([`REJECT_AFTER_TIME`]):
/// a peer that shook hands within it can still be talking.
pub const SESSION_LIFETIME: Duration = REJECT_AFTER_TIME;
const REKEY_ATTEMPT_TIME: Duration = Duration::from_secs(90);
const REKEY_TIMEOUT: Duration = Duration::from_secs(5);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);
/// Data went out and nothing came back for this long, plus up to
/// [`NEW_HANDSHAKE_JITTER_MS`]: the peer may have lost the session (it
/// restarted), so a new handshake starts. wireguard-go's `newHandshake`
/// timer.
const NEW_HANDSHAKE_AFTER: Duration =
    Duration::from_secs(KEEPALIVE_TIMEOUT.as_secs() + REKEY_TIMEOUT.as_secs());
/// wireguard-go's `RekeyTimeoutJitterMaxMs`.
const NEW_HANDSHAKE_JITTER_MS: u64 = 334;
const COOKIE_LIFETIME: Duration = Duration::from_secs(120);
/// Handshake messages within a second beyond which the device is under
/// load; it stays so for another second (wireguard-go's
/// `UnderLoadAfterTime`).
const UNDER_LOAD: u32 = 64;
const UNDER_LOAD_AFTER: Duration = Duration::from_secs(1);
/// The per-source handshake rate under load, and its burst.
const HANDSHAKES_PER_SECOND: f64 = 20.0;
const HANDSHAKE_BURST: f64 = 5.0;
/// Sources the rate limiter remembers at most.
const LIMITER_SOURCES: usize = 4096;
/// Packets held per peer while a handshake is in progress.
const MAX_QUEUED: usize = 64;

/// What the device asks the caller to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Output<K> {
    /// Send this datagram to the peer.
    Datagram {
        /// The peer's node key.
        peer: K,
        /// WireGuard message bytes.
        data: Vec<u8>,
    },
    /// A decrypted IP packet from a peer.
    Packet {
        /// The peer's node key.
        peer: K,
        /// The IP packet.
        packet: Vec<u8>,
    },
    /// Send this datagram back where the message being handled came from
    /// (a cookie reply under load).
    Reply {
        /// WireGuard message bytes.
        data: Vec<u8>,
    },
}

/// Why an outgoing packet was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    /// The packet is not a well-formed IPv4 or IPv6 packet.
    #[error("not an IP packet")]
    Malformed,
    /// No peer's allowed IPs contain the destination.
    #[error("no peer for the destination")]
    NoRoute,
}

/// Traffic and handshake facts about one peer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeerStats {
    /// WireGuard message bytes received from the peer and accepted.
    pub rx_bytes: u64,
    /// When the last of them arrived.
    pub last_received: Option<Instant>,
    /// WireGuard message bytes sent to the peer.
    pub tx_bytes: u64,
    /// When the latest handshake with the peer completed.
    pub last_handshake: Option<SystemTime>,
    /// Whether that handshake was the hybrid post-quantum one.
    pub post_quantum: bool,
}

/// A peer and how to talk to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerConfig<K> {
    /// The peer's public key.
    pub key: K,
    /// Destinations routed to the peer, and the sources accepted from it.
    pub allowed_ips: Vec<IpNet>,
    /// Use the hybrid post-quantum handshake with this peer; the peer must
    /// agree, there is no fallback.
    pub hybrid: bool,
    /// The pre-shared key mixed into handshakes; none is all zeros.
    pub preshared_key: Option<[u8; 32]>,
    /// Send a keep-alive when nothing went to the peer for this long
    /// (WireGuard's persistent keep-alive), and start a handshake at once.
    pub persistent_keepalive: Option<Duration>,
    /// Written into the three reserved bytes of every message to the peer
    /// (Cloudflare WARP's client ID); zeros normally. Not with `hybrid`,
    /// whose retry flag lives there.
    pub reserved: [u8; 3],
    /// An IP packet sent ahead of everything else on each new session, as
    /// soon as it is established on this side (wireguard-go's priority
    /// message; Tailscale's TSMP disco key advertisement). It never starts
    /// a handshake.
    pub first_packet: Option<Vec<u8>>,
}

impl<K> PeerConfig<K> {
    /// A peer with nothing but its key and allowed IPs.
    pub fn new(key: K, allowed_ips: Vec<IpNet>) -> Self {
        Self {
            key,
            allowed_ips,
            hybrid: false,
            preshared_key: None,
            persistent_keepalive: None,
            reserved: [0; 3],
            first_packet: None,
        }
    }
}

/// Whether `message` is a WireGuard handshake initiation (either form).
pub fn is_initiation(message: &[u8]) -> bool {
    message.first() == Some(&TYPE_INITIATION)
        && matches!(message.len(), INITIATION_LEN | HYBRID_INITIATION_LEN)
}

/// Whether `message` is a retransmitted hybrid handshake initiation, which
/// is sent over DERP too: a direct path may not carry such large messages.
pub fn is_hybrid_retry(message: &[u8]) -> bool {
    message.len() == HYBRID_INITIATION_LEN
        && message[0] == TYPE_INITIATION
        && message[3] & RETRY_FLAG != 0
}

/// The message type, without the retry flag; `None` for a type field whose
/// middle bytes are not zero.
fn message_type(message: &[u8], reserved: bool) -> Option<u8> {
    let field = message.get(..4)?;
    if reserved {
        // Peers may fill the reserved bytes (WARP); there is no retry flag.
        return Some(field[0]);
    }
    (field[1] == 0 && field[2] == 0 && field[3] & !RETRY_FLAG == 0).then_some(field[0])
}

/// TAI64N (section 5.4.2), with the nanoseconds rounded down to about
/// 16 ms as wireguard-go does so the timestamp does not leak precise time.
fn tai64n(now: SystemTime) -> [u8; TIMESTAMP_LEN] {
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let mut out = [0; TIMESTAMP_LEN];
    out[..8].copy_from_slice(&((1u64 << 62) + 10 + since.as_secs()).to_be_bytes());
    out[8..].copy_from_slice(&(since.subsec_nanos() & !0x00ff_ffff).to_be_bytes());
    out
}

/// Source and destination of an IP packet.
fn addresses(packet: &[u8]) -> Option<(IpAddr, IpAddr)> {
    match packet.first()? >> 4 {
        4 if packet.len() >= 20 => {
            let src: [u8; 4] = packet[12..16].try_into().ok()?;
            let dst: [u8; 4] = packet[16..20].try_into().ok()?;
            Some((src.into(), dst.into()))
        }
        6 if packet.len() >= 40 => {
            let src: [u8; 16] = packet[8..24].try_into().ok()?;
            let dst: [u8; 16] = packet[24..40].try_into().ok()?;
            Some((src.into(), dst.into()))
        }
        _ => None,
    }
}

/// The IP packet's own length, which drops WireGuard's padding.
fn ip_length(packet: &[u8]) -> Option<usize> {
    let len = match packet.first()? >> 4 {
        4 => usize::from(u16::from_be_bytes([*packet.get(2)?, *packet.get(3)?])),
        6 => 40 + usize::from(u16::from_be_bytes([*packet.get(4)?, *packet.get(5)?])),
        _ => return None,
    };
    (len <= packet.len()).then_some(len)
}

/// A 2048-message sliding window of received counters (RFC 6479).
#[derive(Clone, Debug)]
struct ReplayWindow {
    bits: [u64; Self::WORDS],
    greatest: u64,
    any: bool,
}

impl ReplayWindow {
    const WORDS: usize = 32;
    const WINDOW: u64 = (Self::WORDS as u64 - 1) * 64;

    fn new() -> Self {
        Self {
            bits: [0; Self::WORDS],
            greatest: 0,
            any: false,
        }
    }

    fn word_bit(counter: u64) -> (usize, u64) {
        (
            ((counter / 64) % Self::WORDS as u64) as usize,
            1 << (counter % 64),
        )
    }

    /// Whether `counter` may still be accepted.
    fn check(&self, counter: u64) -> bool {
        if counter >= REJECT_AFTER_MESSAGES {
            return false;
        }
        if !self.any || counter > self.greatest {
            return true;
        }
        if self.greatest - counter >= Self::WINDOW {
            return false;
        }
        let (word, bit) = Self::word_bit(counter);
        self.bits[word] & bit == 0
    }

    /// Records `counter` after it authenticated.
    fn set(&mut self, counter: u64) {
        if !self.any || counter > self.greatest {
            let from = if self.any { self.greatest / 64 + 1 } else { 0 };
            let to = counter / 64;
            let clear = (to + 1).saturating_sub(from).min(Self::WORDS as u64);
            for i in 0..clear {
                self.bits[((to - i) % Self::WORDS as u64) as usize] = 0;
            }
            self.greatest = counter;
            self.any = true;
        }
        let (word, bit) = Self::word_bit(counter);
        self.bits[word] |= bit;
    }
}

/// One set of transport keys.
struct Session {
    local_index: u32,
    remote_index: u32,
    send: ChaCha20Poly1305,
    recv: ChaCha20Poly1305,
    send_counter: u64,
    replay: ReplayWindow,
    created: Instant,
    initiator: bool,
    /// Made by a hybrid post-quantum handshake.
    hybrid: bool,
    /// The peer's reserved bytes.
    reserved: [u8; 3],
}

impl Session {
    fn new(
        keys: &noise::TransportKeys,
        local: u32,
        remote: u32,
        now: Instant,
        initiator: bool,
        hybrid: bool,
        reserved: [u8; 3],
    ) -> Self {
        Self {
            local_index: local,
            remote_index: remote,
            send: ChaCha20Poly1305::new(&keys.send),
            recv: ChaCha20Poly1305::new(&keys.recv),
            send_counter: 0,
            replay: ReplayWindow::new(),
            created: now,
            initiator,
            hybrid,
            reserved,
        }
    }

    fn usable(&self, now: Instant) -> bool {
        now.duration_since(self.created) < REJECT_AFTER_TIME
            && self.send_counter < REJECT_AFTER_MESSAGES
    }

    fn encrypt(&mut self, plaintext: &[u8]) -> Vec<u8> {
        let padded = plaintext.len().next_multiple_of(16);
        let mut out = Vec::with_capacity(TRANSPORT_HEADER_LEN + padded + POLY1305_TAG_LEN);
        let [r0, r1, r2] = self.reserved;
        out.extend_from_slice(&[TYPE_TRANSPORT, r0, r1, r2]);
        out.extend_from_slice(&self.remote_index.to_le_bytes());
        out.extend_from_slice(&self.send_counter.to_le_bytes());
        out.extend_from_slice(plaintext);
        out.resize(TRANSPORT_HEADER_LEN + padded, 0);
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.send_counter.to_le_bytes());
        self.send_counter += 1;
        let tag = self
            .send
            .seal_in_place(&nonce, &mut out[TRANSPORT_HEADER_LEN..], &[]);
        out.extend_from_slice(&tag);
        out
    }
}

struct PendingHandshake {
    initiator: Initiator,
    hybrid: bool,
    local_index: u32,
    sent: Instant,
    started: Instant,
}

struct Peer<K> {
    key: K,
    allowed_ips: Vec<IpNet>,
    hybrid: bool,
    preshared_key: Option<[u8; 32]>,
    persistent_keepalive: Option<Duration>,
    reserved: [u8; 3],
    first_packet: Option<Vec<u8>>,
    /// When something last went to the peer, kept for the persistent
    /// keep-alive only.
    last_sent: Option<Instant>,
    mac1_key: [u8; 32],
    cookie_key: [u8; 32],
    cookie: Option<([u8; 16], Instant)>,
    last_mac1: [u8; 16],
    handshake: Option<PendingHandshake>,
    current: Option<Session>,
    previous: Option<Session>,
    /// A session from an initiation this side answered, until the initiator
    /// confirms it with its first transport message.
    next: Option<Session>,
    queue: VecDeque<Vec<u8>>,
    greatest_timestamp: [u8; TIMESTAMP_LEN],
    /// Data arrived and nothing was sent since: when, for the passive
    /// keep-alive.
    unanswered_since: Option<Instant>,
    /// Data went out and nothing authenticated came back since: when a new
    /// handshake is due ([`NEW_HANDSHAKE_AFTER`]).
    unheard_until: Option<Instant>,
    /// The next packet sent starts a handshake although the session still
    /// carries data: the peer restarted and lost it.
    handshake_on_send: bool,
    stats: PeerStats,
}

impl<K: PeerKey> Peer<K> {
    fn new(config: PeerConfig<K>) -> Self {
        Self {
            mac1_key: blake2s256(&[LABEL_MAC1, config.key.as_bytes()]),
            cookie_key: blake2s256(&[LABEL_COOKIE, config.key.as_bytes()]),
            key: config.key,
            allowed_ips: config.allowed_ips,
            hybrid: config.hybrid,
            preshared_key: config.preshared_key,
            persistent_keepalive: config.persistent_keepalive,
            reserved: if config.hybrid {
                [0; 3]
            } else {
                config.reserved
            },
            first_packet: config.first_packet,
            last_sent: None,
            cookie: None,
            last_mac1: [0; 16],
            handshake: None,
            current: None,
            previous: None,
            next: None,
            queue: VecDeque::new(),
            greatest_timestamp: [0; TIMESTAMP_LEN],
            unanswered_since: None,
            unheard_until: None,
            handshake_on_send: false,
            stats: PeerStats::default(),
        }
    }

    #[cfg(test)]
    fn sessions(&self) -> impl Iterator<Item = &Session> {
        [&self.current, &self.previous, &self.next]
            .into_iter()
            .flatten()
    }

    /// Fills in `mac1` and `mac2` at the end of a handshake message.
    fn write_macs(&mut self, message: &mut [u8], now: Instant) {
        let len = message.len();
        let mac1 = blake2s_mac128(&self.mac1_key, &[&message[..len - 32]]).expect("32-byte key");
        message[len - 32..len - 16].copy_from_slice(&mac1);
        self.last_mac1 = mac1;
        let mac2 = match self.cookie {
            Some((cookie, received)) if now.duration_since(received) < COOKIE_LIFETIME => {
                blake2s_mac128(&cookie, &[&message[..len - 16]]).expect("16-byte key")
            }
            _ => [0; 16],
        };
        message[len - 16..].copy_from_slice(&mac2);
    }

    /// Data went out: unless something comes back first, a new handshake
    /// starts after [`NEW_HANDSHAKE_AFTER`].
    fn note_data_sent(&mut self, now: Instant) {
        if self.unheard_until.is_none() {
            let jitter = Duration::from_millis(random_u64() % NEW_HANDSHAKE_JITTER_MS);
            self.unheard_until = Some(now + NEW_HANDSHAKE_AFTER + jitter);
        }
    }

    /// A new session carries data from now on.
    fn note_new_session(&mut self) {
        self.handshake_on_send = false;
    }
}

/// Prefixes in network address order. Overlapping CIDRs nest, so a
/// predecessor and its enclosing prefixes are the only possible matches.
struct Route<K> {
    net: IpNet,
    key: K,
    parent: Option<usize>,
}

/// The WireGuard state of this node and all its peers.
pub struct Device<K = PublicKey> {
    private: PrivateKey,
    mac1_key: [u8; 32],
    /// Seals cookie replies (`HASH(LABEL_COOKIE || our public key)`).
    cookie_reply_key: [u8; 32],
    /// The secret cookies are made from, and when it was made.
    cookie_secret: ([u8; 32], Instant),
    load: Load,
    peers: HashMap<K, Peer<K>>,
    indices: HashMap<u32, K>,
    routes: Vec<Route<K>>,
    /// Some peer fills the reserved bytes, so they are not checked.
    reserved: bool,
    /// The peer the message being received authenticated as, if any.
    authenticated: Option<K>,
}

impl<K> std::fmt::Debug for Device<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Device")
            .field("peers", &self.peers.len())
            .finish_non_exhaustive()
    }
}

impl<K: PeerKey> Device<K> {
    /// Storage of one peer table entry, excluding queued packets and
    /// dynamically allocated routes, for endpoint memory estimates.
    pub const fn peer_entry_bytes() -> usize {
        size_of::<(K, Peer<K>)>()
    }

    /// A device with the node's private key and no peers.
    pub fn new(private: PrivateKey) -> Self {
        let public = private.public();
        let mut secret = [0; 32];
        rivulet_tls::crypto::random(&mut secret);
        Self {
            mac1_key: blake2s256(&[LABEL_MAC1, &public]),
            cookie_reply_key: blake2s256(&[LABEL_COOKIE, &public]),
            cookie_secret: (secret, Instant::now()),
            load: Load::default(),
            private,
            peers: HashMap::new(),
            indices: HashMap::new(),
            routes: Vec::new(),
            reserved: false,
            authenticated: None,
        }
    }

    /// Replaces the peer set. Peers that stay keep their sessions.
    pub fn set_peers(&mut self, peers: impl IntoIterator<Item = PeerConfig<K>>) {
        let mut kept = HashMap::new();
        for config in peers {
            let peer = match self.peers.remove(&config.key) {
                Some(mut peer) => {
                    peer.allowed_ips = config.allowed_ips;
                    peer.persistent_keepalive = config.persistent_keepalive;
                    peer.first_packet = config.first_packet;
                    if peer.preshared_key != config.preshared_key
                        || peer.reserved != config.reserved
                    {
                        // Sessions made with the old key or bytes go.
                        peer.preshared_key = config.preshared_key;
                        peer.reserved = if config.hybrid {
                            [0; 3]
                        } else {
                            config.reserved
                        };
                        let sessions =
                            [peer.current.take(), peer.previous.take(), peer.next.take()];
                        for session in sessions.into_iter().flatten() {
                            self.indices.remove(&session.local_index);
                        }
                        if let Some(pending) = peer.handshake.take() {
                            self.indices.remove(&pending.local_index);
                        }
                    }
                    if peer.hybrid != config.hybrid {
                        // The next handshake uses the other form; one in
                        // flight could never complete.
                        peer.hybrid = config.hybrid;
                        if let Some(pending) = peer.handshake.take() {
                            self.indices.remove(&pending.local_index);
                        }
                    }
                    peer
                }
                None => Peer::new(config),
            };
            kept.insert(peer.key, peer);
        }
        self.peers = kept;
        self.reserved = self.peers.values().any(|p| p.reserved != [0; 3]);
        self.indices.retain(|_, key| self.peers.contains_key(key));
        self.routes = self
            .peers
            .values()
            .flat_map(|p| {
                p.allowed_ips.iter().map(|net| Route {
                    net: net.trunc(),
                    key: p.key,
                    parent: None,
                })
            })
            .collect();
        // Stable sort and keep the first peer in table order on a tie,
        // as in a stable longest-prefix-first scan.
        self.routes
            .sort_by_key(|r| (r.net.addr(), r.net.prefix_len()));
        self.routes.dedup_by_key(|r| r.net);
        for i in 1..self.routes.len() {
            let mut parent = Some(i - 1);
            while let Some(j) = parent {
                if self.routes[j].net.contains(&self.routes[i].net.addr()) {
                    break;
                }
                parent = self.routes[j].parent;
            }
            self.routes[i].parent = parent;
        }
    }

    /// The node keys of the current peers.
    pub fn peer_keys(&self) -> impl Iterator<Item = &K> {
        self.peers.keys()
    }

    /// Traffic and handshake facts about each current peer.
    pub fn stats(&self) -> impl Iterator<Item = (&K, &PeerStats)> {
        self.peers.iter().map(|(key, peer)| (key, &peer.stats))
    }

    /// Counts the datagrams in `out` as sent.
    fn count_sent(&mut self, out: &[Output<K>], now: Instant) {
        for output in out {
            if let Output::Datagram { peer, data } = output
                && let Some(peer) = self.peers.get_mut(peer)
            {
                peer.stats.tx_bytes += data.len() as u64;
                if peer.persistent_keepalive.is_some() {
                    peer.last_sent = Some(now);
                }
            }
        }
    }

    fn count_received(&mut self, key: &K, len: usize, now: Instant) {
        if let Some(peer) = self.peers.get_mut(key) {
            peer.stats.rx_bytes += len as u64;
            peer.stats.last_received = Some(now);
        }
    }

    /// The peer an IP packet would be sent to.
    pub fn peer_for(&self, packet: &[u8]) -> Option<K> {
        let (_, destination) = addresses(packet)?;
        self.route(destination)
    }

    fn route(&self, destination: IpAddr) -> Option<K> {
        let end = self.routes.partition_point(|r| r.net.addr() <= destination);
        let mut route = self.routes[..end].last()?;
        while !route.net.contains(&destination) {
            route = &self.routes[route.parent?];
        }
        Some(route.key)
    }

    fn new_index(&mut self, peer: K) -> u32 {
        loop {
            let index = random_u64() as u32;
            if let std::collections::hash_map::Entry::Vacant(slot) = self.indices.entry(index) {
                slot.insert(peer);
                return index;
            }
        }
    }

    fn release(&mut self, session: Option<Session>) {
        if let Some(session) = session {
            self.indices.remove(&session.local_index);
        }
    }

    /// Encrypts an IP packet for the peer that owns its destination,
    /// starting a handshake first if needed.
    pub fn send(&mut self, packet: &[u8], now: Instant) -> Result<Vec<Output<K>>, SendError> {
        let (_, destination) = addresses(packet).ok_or(SendError::Malformed)?;
        let key = self.route(destination).ok_or(SendError::NoRoute)?;
        Ok(self.send_to(key, packet, now))
    }

    /// Like [`Self::send`], allowing the caller to rewrite the source
    /// for the selected peer. Changing the destination is an error.
    pub fn send_with_source(
        &mut self,
        packet: &mut [u8],
        now: Instant,
        prepare: impl FnOnce(K, &mut [u8]),
    ) -> Result<Vec<Output<K>>, SendError> {
        let (_, destination) = addresses(packet).ok_or(SendError::Malformed)?;
        let key = self.route(destination).ok_or(SendError::NoRoute)?;
        prepare(key, packet);
        if addresses(packet).map(|(_, dst)| dst) != Some(destination) {
            return Err(SendError::Malformed);
        }
        Ok(self.send_to(key, packet, now))
    }

    fn send_to(&mut self, key: K, packet: &[u8], now: Instant) -> Vec<Output<K>> {
        let mut out = Vec::new();
        let peer = self.peers.get_mut(&key).expect("routes point at peers");
        match peer.current.as_mut().filter(|s| s.usable(now)) {
            Some(session) => {
                let data = session.encrypt(packet);
                let rekey = peer.handshake_on_send
                    || (session.initiator
                        && (now.duration_since(session.created) >= REKEY_AFTER_TIME
                            || session.send_counter >= REKEY_AFTER_MESSAGES));
                peer.unanswered_since = None;
                peer.note_data_sent(now);
                out.push(Output::Datagram { peer: key, data });
                if rekey && peer.handshake.is_none() {
                    self.initiate(key, now, false, &mut out);
                }
            }
            None => {
                if peer.queue.len() == MAX_QUEUED {
                    peer.queue.pop_front();
                }
                peer.queue.push_back(packet.to_vec());
                if peer.handshake.is_none() {
                    self.initiate(key, now, false, &mut out);
                }
            }
        }
        self.count_sent(&out, now);
        out
    }

    /// Sends a handshake initiation to `key`; `retry` marks a
    /// retransmission (flagged in hybrid messages).
    fn initiate(&mut self, key: K, now: Instant, retry: bool, out: &mut Vec<Output<K>>) {
        let index = self.new_index(key);
        let peer = self.peers.get_mut(&key).expect("peer exists");
        let started = peer.handshake.as_ref().map_or(now, |h| h.started);
        if let Some(old) = peer.handshake.take() {
            self.indices.remove(&old.local_index);
        }
        let peer = self.peers.get_mut(&key).expect("peer exists");
        let hybrid = peer.hybrid;
        let (protocol, len) = if hybrid {
            (noise::IKHFS_PSK2, HYBRID_INITIATION_LEN)
        } else {
            (noise::IKPSK2, INITIATION_LEN)
        };
        let flags = if hybrid && retry { RETRY_FLAG } else { 0 };
        let mut message = Vec::with_capacity(len);
        let [r0, r1, r2] = peer.reserved;
        message.extend_from_slice(&[TYPE_INITIATION, r0, r1, flags | r2]);
        message.extend_from_slice(&index.to_le_bytes());
        let timestamp = tai64n(SystemTime::now());
        let Ok(initiator) = Initiator::start(
            protocol,
            PROLOGUE,
            &self.private,
            key.as_bytes(),
            PrivateKey::generate(),
            &timestamp,
            &mut message,
        ) else {
            // The peer's key has small order; it can never complete.
            self.indices.remove(&index);
            return;
        };
        message.resize(len, 0);
        peer.write_macs(&mut message, now);
        peer.handshake = Some(PendingHandshake {
            initiator,
            hybrid,
            local_index: index,
            sent: now,
            started,
        });
        peer.unanswered_since = None;
        peer.handshake_on_send = false;
        out.push(Output::Datagram {
            peer: key,
            data: message,
        });
    }

    /// Handles a datagram from the peer with node key `from` (the DERP
    /// source), using the key as its source for cookies. Handshake messages
    /// may come from any peer; their own keys decide.
    pub fn receive(&mut self, from: K, data: &[u8], now: Instant) -> Vec<Output<K>> {
        self.receive_from(from, from.as_bytes(), data.to_vec(), now)
    }

    /// Handles a datagram whose sender is known only by `source` (the bytes
    /// of its UDP address, which cookies under load are bound to). Returns,
    /// besides what to do, the peer the datagram authenticated as: a valid
    /// handshake message or transport data of one of its sessions. A peer
    /// that roams is followed this way.
    pub fn receive_authenticated(
        &mut self,
        source: &[u8],
        data: Vec<u8>,
        now: Instant,
    ) -> (Option<K>, Vec<Output<K>>) {
        self.authenticated = None;
        let out = self.receive_from(K::from_bytes([0; 32]), source, data, now);
        (self.authenticated.take(), out)
    }

    /// Handles a datagram that came from `source` (the bytes of a UDP
    /// address, or a DERP node key), which cookies under load are bound to;
    /// `from` is the peer it is believed to come from, for logs. A packet in
    /// it is decrypted in place and keeps its buffer.
    pub fn receive_from(
        &mut self,
        from: K,
        source: &[u8],
        message: Vec<u8>,
        now: Instant,
    ) -> Vec<Output<K>> {
        let mut out = Vec::new();
        let data = &message[..];
        let kind = message_type(data, self.reserved);
        let handshake = matches!(
            (kind, data.len()),
            (
                Some(TYPE_INITIATION),
                INITIATION_LEN | HYBRID_INITIATION_LEN
            ) | (Some(TYPE_RESPONSE), RESPONSE_LEN | HYBRID_RESPONSE_LEN)
        );
        if handshake && !self.admit_handshake(source, data, now, &mut out) {
            self.count_sent(&out, now);
            return out;
        }
        // Only hybrid handshake messages may carry the retry flag.
        let flagged = !self.reserved && data.get(3).is_some_and(|b| b & RETRY_FLAG != 0);
        match (kind, data.len()) {
            (Some(TYPE_INITIATION), INITIATION_LEN) if !flagged => {
                self.on_initiation(data, now, &mut out)
            }
            (Some(TYPE_INITIATION), HYBRID_INITIATION_LEN) => {
                self.on_initiation(data, now, &mut out)
            }
            (Some(TYPE_RESPONSE), RESPONSE_LEN) if !flagged => {
                self.on_response(data, now, &mut out)
            }
            (Some(TYPE_RESPONSE), HYBRID_RESPONSE_LEN) => self.on_response(data, now, &mut out),
            (Some(TYPE_COOKIE), COOKIE_LEN) if !flagged => self.on_cookie(data, now),
            (Some(TYPE_TRANSPORT), len)
                if !flagged && len >= TRANSPORT_HEADER_LEN + POLY1305_TAG_LEN =>
            {
                self.on_transport(message, now, &mut out)
            }
            _ => {
                tracing::trace!(peer = %from.short(), len = data.len(), "dropped malformed WireGuard message")
            }
        }
        self.count_sent(&out, now);
        out
    }

    /// Decides whether a handshake message is handled: always when not
    /// under load; under load, only with a valid `mac2` for `source` (else a
    /// cookie reply goes back) and within the source's rate.
    fn admit_handshake(
        &mut self,
        source: &[u8],
        message: &[u8],
        now: Instant,
        out: &mut Vec<Output<K>>,
    ) -> bool {
        if !self.load.note(now) {
            return true;
        }
        if !self.mac1_valid(message) {
            return false;
        }
        if now.duration_since(self.cookie_secret.1) >= COOKIE_LIFETIME {
            rivulet_tls::crypto::random(&mut self.cookie_secret.0);
            self.cookie_secret.1 = now;
        }
        let cookie = blake2s_mac128(&self.cookie_secret.0, &[source]).expect("32-byte key");
        let len = message.len();
        let mac2 = blake2s_mac128(&cookie, &[&message[..len - 16]]).expect("16-byte key");
        if !rivulet_tls::crypto::constant_time_eq(&mac2, &message[len - 16..]) {
            out.push(Output::Reply {
                data: self.cookie_reply(message, &cookie),
            });
            return false;
        }
        self.load.allow(source, now)
    }

    /// A cookie reply to `message`: the cookie sealed with the message's
    /// `mac1` as associated data.
    fn cookie_reply(&self, message: &[u8], cookie: &[u8; 16]) -> Vec<u8> {
        let len = message.len();
        let mut nonce = [0; 24];
        rivulet_tls::crypto::random(&mut nonce);
        let mut sealed = *cookie;
        let tag = XChaCha20Poly1305::new(&self.cookie_reply_key).seal_in_place(
            &nonce,
            &mut sealed,
            &message[len - 32..len - 16],
        );
        let mut reply = Vec::with_capacity(COOKIE_LEN);
        reply.extend_from_slice(&[TYPE_COOKIE, 0, 0, 0]);
        // The sender index of the initiation or response.
        reply.extend_from_slice(&message[4..8]);
        reply.extend_from_slice(&nonce);
        reply.extend_from_slice(&sealed);
        reply.extend_from_slice(&tag);
        reply
    }

    fn mac1_valid(&self, message: &[u8]) -> bool {
        let len = message.len();
        let mac1 = blake2s_mac128(&self.mac1_key, &[&message[..len - 32]]).expect("32-byte key");
        rivulet_tls::crypto::constant_time_eq(&mac1, &message[len - 32..len - 16])
    }

    fn on_initiation(&mut self, data: &[u8], now: Instant, out: &mut Vec<Output<K>>) {
        if !self.mac1_valid(data) {
            return;
        }
        let hybrid = data.len() == HYBRID_INITIATION_LEN;
        let retry = hybrid && data[3] & RETRY_FLAG != 0;
        let protocol = if hybrid {
            noise::IKHFS_PSK2
        } else {
            noise::IKPSK2
        };
        let Ok(responder) =
            Responder::read(protocol, PROLOGUE, &self.private, &data[8..data.len() - 32])
        else {
            return;
        };
        let key = K::from_bytes(responder.remote_static);
        let Some(peer) = self.peers.get_mut(&key) else {
            tracing::debug!(peer = %key.short(), "initiation from an unknown peer");
            return;
        };
        if peer.hybrid != hybrid {
            tracing::debug!(peer = %key.short(), hybrid, "initiation of the other handshake form");
            return;
        }
        let timestamp: [u8; TIMESTAMP_LEN] = responder
            .payload
            .as_slice()
            .try_into()
            .unwrap_or([0; TIMESTAMP_LEN]);
        if timestamp <= peer.greatest_timestamp {
            tracing::debug!(peer = %key.short(), "replayed initiation");
            return;
        }
        peer.greatest_timestamp = timestamp;
        let remote_index = u32::from_le_bytes(data[4..8].try_into().expect("4 bytes"));
        let index = self.new_index(key);
        let len = if hybrid {
            HYBRID_RESPONSE_LEN
        } else {
            RESPONSE_LEN
        };
        let mut message = Vec::with_capacity(len);
        let [r0, r1, r2] = self.peers[&key].reserved;
        message.extend_from_slice(&[TYPE_RESPONSE, r0, r1, if retry { RETRY_FLAG } else { r2 }]);
        message.extend_from_slice(&index.to_le_bytes());
        message.extend_from_slice(&remote_index.to_le_bytes());
        let psk = self.peers[&key].preshared_key;
        let Ok(keys) = responder.reply(&PrivateKey::generate(), psk.as_ref(), &[], &mut message)
        else {
            self.indices.remove(&index);
            return;
        };
        message.resize(len, 0);
        let peer = self.peers.get_mut(&key).expect("peer exists");
        peer.write_macs(&mut message, now);
        let old = peer.next.replace(Session::new(
            &keys,
            index,
            remote_index,
            now,
            false,
            hybrid,
            peer.reserved,
        ));
        peer.unanswered_since = None;
        // Any authenticated message: the peer has the session, or is
        // making a new one.
        peer.unheard_until = None;
        self.release(old);
        self.count_received(&key, data.len(), now);
        self.authenticated = Some(key);
        out.push(Output::Datagram {
            peer: key,
            data: message,
        });
    }

    fn on_response(&mut self, data: &[u8], now: Instant, out: &mut Vec<Output<K>>) {
        if !self.mac1_valid(data) {
            return;
        }
        let receiver = u32::from_le_bytes(data[8..12].try_into().expect("4 bytes"));
        let Some(&key) = self.indices.get(&receiver) else {
            return;
        };
        let peer = self.peers.get_mut(&key).expect("indices point at peers");
        let hybrid = data.len() == HYBRID_RESPONSE_LEN;
        let Some(pending) = peer
            .handshake
            .as_ref()
            .filter(|h| h.local_index == receiver && h.hybrid == hybrid)
        else {
            return;
        };
        let Ok((keys, _)) = pending
            .initiator
            .finish(&data[12..data.len() - 32], peer.preshared_key.as_ref())
        else {
            return;
        };
        let remote_index = u32::from_le_bytes(data[4..8].try_into().expect("4 bytes"));
        peer.handshake = None;
        peer.unheard_until = None;
        peer.note_new_session();
        peer.stats.last_handshake = Some(SystemTime::now());
        peer.stats.post_quantum = hybrid;
        peer.stats.rx_bytes += data.len() as u64;
        peer.stats.last_received = Some(now);
        let session = Session::new(
            &keys,
            receiver,
            remote_index,
            now,
            true,
            hybrid,
            peer.reserved,
        );
        self.authenticated = Some(key);
        let old = peer.previous.take();
        peer.previous = peer.current.replace(session);
        self.release(old);
        self.flush_queue(key, now, out);
    }

    /// The session just became current: sends the peer's first packet,
    /// then queued packets, or a keep-alive so the responder can confirm
    /// the new session.
    fn flush_queue(&mut self, key: K, now: Instant, out: &mut Vec<Output<K>>) {
        let peer = self.peers.get_mut(&key).expect("peer exists");
        let Some(session) = peer.current.as_mut() else {
            return;
        };
        let before = out.len();
        if let Some(packet) = &peer.first_packet {
            out.push(Output::Datagram {
                peer: key,
                data: session.encrypt(packet),
            });
        }
        if peer.queue.is_empty() && session.initiator && session.send_counter == 0 {
            out.push(Output::Datagram {
                peer: key,
                data: session.encrypt(&[]),
            });
        }
        let data = peer.first_packet.is_some() || !peer.queue.is_empty();
        while let Some(packet) = peer.queue.pop_front() {
            out.push(Output::Datagram {
                peer: key,
                data: session.encrypt(&packet),
            });
        }
        if data {
            peer.note_data_sent(now);
        }
        if out.len() > before {
            peer.unanswered_since = None;
        }
    }

    fn on_cookie(&mut self, data: &[u8], now: Instant) {
        let receiver = u32::from_le_bytes(data[4..8].try_into().expect("4 bytes"));
        let Some(key) = self.indices.get(&receiver) else {
            return;
        };
        let peer = self.peers.get_mut(key).expect("indices point at peers");
        let nonce: [u8; 24] = data[8..32].try_into().expect("24 bytes");
        let mut cookie: [u8; 16] = data[32..48].try_into().expect("16 bytes");
        let tag: [u8; 16] = data[48..64].try_into().expect("16 bytes");
        if XChaCha20Poly1305::new(&peer.cookie_key)
            .open_in_place(&nonce, &mut cookie, &tag, &peer.last_mac1)
            .is_ok()
        {
            peer.cookie = Some((cookie, now));
        }
    }

    fn on_transport(&mut self, mut data: Vec<u8>, now: Instant, out: &mut Vec<Output<K>>) {
        let received = data.len();
        let receiver = u32::from_le_bytes(data[4..8].try_into().expect("4 bytes"));
        let counter = u64::from_le_bytes(data[8..16].try_into().expect("8 bytes"));
        let Some(&key) = self.indices.get(&receiver) else {
            return;
        };
        let peer = self.peers.get_mut(&key).expect("indices point at peers");
        let slot = [&mut peer.current, &mut peer.previous, &mut peer.next]
            .into_iter()
            .position(|s| s.as_ref().is_some_and(|s| s.local_index == receiver));
        let Some(slot) = slot else {
            return;
        };
        let session = match slot {
            0 => peer.current.as_mut(),
            1 => peer.previous.as_mut(),
            _ => peer.next.as_mut(),
        }
        .expect("slot holds the session");
        if now.duration_since(session.created) >= REJECT_AFTER_TIME
            || !session.replay.check(counter)
        {
            return;
        }
        let (sealed, tag) = data.split_at_mut(received - POLY1305_TAG_LEN);
        let plaintext = &mut sealed[TRANSPORT_HEADER_LEN..];
        let tag: &[u8; 16] = (&*tag).try_into().expect("16 bytes");
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&counter.to_le_bytes());
        if session
            .recv
            .open_in_place(&nonce, plaintext, tag, &[])
            .is_err()
        {
            return;
        }
        session.replay.set(counter);
        peer.unheard_until = None;
        peer.stats.rx_bytes += received as u64;
        peer.stats.last_received = Some(now);
        self.authenticated = Some(key);
        let stale_initiator = session.initiator
            && now.duration_since(session.created)
                >= REJECT_AFTER_TIME - KEEPALIVE_TIMEOUT - REKEY_TIMEOUT;
        if slot == 2 {
            // The initiator used the session we answered: it is confirmed.
            peer.stats.last_handshake = Some(SystemTime::now());
            peer.stats.post_quantum = peer.next.as_ref().is_some_and(|s| s.hybrid);
            let confirmed = peer.next.take();
            let old = peer.previous.take();
            peer.previous = std::mem::replace(&mut peer.current, confirmed);
            peer.note_new_session();
            self.release(old);
            self.flush_queue(key, now, out);
        }
        let peer = self.peers.get_mut(&key).expect("peer exists");
        if stale_initiator && peer.handshake.is_none() {
            self.initiate(key, now, false, out);
        }
        let plaintext = TRANSPORT_HEADER_LEN..received - POLY1305_TAG_LEN;
        if plaintext.is_empty() {
            return; // keep-alive
        }
        let peer = self.peers.get_mut(&key).expect("peer exists");
        let Some(len) = ip_length(&data[plaintext.clone()]) else {
            return;
        };
        data.copy_within(plaintext.start..plaintext.start + len, 0);
        data.truncate(len);
        let Some((source, _)) = addresses(&data) else {
            return;
        };
        if !peer.allowed_ips.iter().any(|net| net.contains(&source)) {
            tracing::debug!(peer = %key.short(), %source, "dropped packet from a source the peer may not use");
            return;
        }
        peer.unanswered_since.get_or_insert(now);
        out.push(Output::Packet {
            peer: key,
            packet: data,
        });
    }

    /// When [`Device::tick`] next has something to do, or `None` while no
    /// timer runs (no handshake under way, no session, no keep-alive
    /// owed). The earliest of: a handshake's retransmission or giving up,
    /// the passive keep-alive owed for data received, the persistent
    /// keep-alive (at once when none was sent yet), the current session
    /// expiring (which changes [`Device::has_session`]) and the erasure of
    /// old keys. A time already past means at once.
    ///
    /// Never later than the timer it stands for, so ticking at it (or
    /// earlier: an early tick does nothing and the deadline stays) misses
    /// nothing. Anything that changed the device (sending, receiving, new
    /// peers) can move it earlier: ask again after each.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut at = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        for peer in self.peers.values() {
            let usable = peer.current.as_ref().is_some_and(|s| s.usable(now));
            if let Some(pending) = &peer.handshake {
                at((pending.sent + REKEY_TIMEOUT).min(pending.started + REKEY_ATTEMPT_TIME));
            }
            if let Some(received) = peer.unanswered_since
                && usable
            {
                at(received + KEEPALIVE_TIMEOUT);
            }
            if let Some(until) = peer.unheard_until {
                at(until);
            }
            // Without a usable session the keep-alive waits for the
            // handshake under way, whose own timers stand for it.
            if let Some(interval) = peer.persistent_keepalive
                && (usable || peer.handshake.is_none())
            {
                at(peer.last_sent.map_or(now, |sent| sent + interval));
            }
            if let Some(current) = &peer.current {
                let expiry = current.created + REJECT_AFTER_TIME;
                if expiry > now {
                    at(expiry);
                }
            }
            for session in [&peer.current, &peer.previous, &peer.next]
                .into_iter()
                .flatten()
            {
                at(session.created + 3 * REJECT_AFTER_TIME);
            }
        }
        next
    }

    /// Runs the timers: handshake retransmission and expiry, passive
    /// keep-alives and key erasure. Call when [`Device::next_deadline`]
    /// comes; calling earlier or more often does no harm.
    pub fn tick(&mut self, now: Instant) -> Vec<Output<K>> {
        let mut out = Vec::new();
        let keys: Vec<K> = self.peers.keys().copied().collect();
        for key in keys {
            let peer = self.peers.get_mut(&key).expect("peer exists");
            if let Some(pending) = &peer.handshake {
                if now.duration_since(pending.started) >= REKEY_ATTEMPT_TIME {
                    let index = pending.local_index;
                    peer.handshake = None;
                    peer.queue.clear();
                    self.indices.remove(&index);
                    tracing::debug!(peer = %key.short(), "handshake gave up");
                } else if now.duration_since(pending.sent) >= REKEY_TIMEOUT {
                    self.initiate(key, now, true, &mut out);
                }
            }
            let peer = self.peers.get_mut(&key).expect("peer exists");
            // Data went out and nothing came back: the peer may have lost
            // the session.
            if peer.unheard_until.is_some_and(|until| now >= until) {
                peer.unheard_until = None;
                if peer.handshake.is_none() {
                    tracing::debug!(peer = %key.short(), "no reply to data; new handshake");
                    self.initiate(key, now, false, &mut out);
                }
            }
            let peer = self.peers.get_mut(&key).expect("peer exists");
            // A keep-alive when data arrived but nothing went back.
            if let (Some(received), Some(session)) = (peer.unanswered_since, peer.current.as_mut())
                && now.duration_since(received) >= KEEPALIVE_TIMEOUT
                && session.usable(now)
            {
                out.push(Output::Datagram {
                    peer: key,
                    data: session.encrypt(&[]),
                });
                peer.unanswered_since = None;
            }
            // The persistent keep-alive: also the first handshake, at once.
            if let Some(interval) = peer.persistent_keepalive
                && peer
                    .last_sent
                    .is_none_or(|at| now.duration_since(at) >= interval)
            {
                match peer.current.as_mut().filter(|s| s.usable(now)) {
                    Some(session) => {
                        out.push(Output::Datagram {
                            peer: key,
                            data: session.encrypt(&[]),
                        });
                        peer.last_sent = Some(now);
                    }
                    None if peer.handshake.is_none() => {
                        peer.last_sent = Some(now);
                        self.initiate(key, now, false, &mut out);
                    }
                    None => {}
                }
            }
            let peer = self.peers.get_mut(&key).expect("peer exists");
            // Erase keys three reject-times old, as the paper requires.
            let mut expired = Vec::new();
            for slot in [&mut peer.current, &mut peer.previous, &mut peer.next] {
                if slot
                    .as_ref()
                    .is_some_and(|s| now.duration_since(s.created) >= 3 * REJECT_AFTER_TIME)
                {
                    expired.push(slot.take());
                }
            }
            for session in expired {
                self.release(session);
            }
        }
        self.count_sent(&out, now);
        out
    }

    /// Starts a new handshake with every peer that was in use (a session,
    /// a handshake under way or a persistent keep-alive), without waiting
    /// for the timers: after the network changed or the machine woke, the
    /// old path may be gone. Sessions stay usable until the new ones replace
    /// them.
    pub fn rehandshake(&mut self, now: Instant) -> Vec<Output<K>> {
        let mut out = Vec::new();
        let keys: Vec<K> = self
            .peers
            .values()
            .filter(|p| {
                p.current.is_some() || p.handshake.is_some() || p.persistent_keepalive.is_some()
            })
            .map(|p| p.key)
            .collect();
        for key in keys {
            let retry = self.peers[&key].handshake.is_some();
            self.initiate(key, now, retry, &mut out);
        }
        self.count_sent(&out, now);
        out
    }

    /// Starts a handshake with the next packet sent to `peer` while its
    /// session still carries data: the peer restarted, and the session
    /// died with it. Without a session nothing changes: the next packet
    /// starts one anyway. wireguard-go's `ScheduleHandshakeOnUserSend`.
    pub fn handshake_on_send(&mut self, peer: &K) {
        if let Some(peer) = self.peers.get_mut(peer)
            && peer.current.is_some()
        {
            peer.handshake_on_send = true;
        }
    }

    /// Whether the peer has a session that can carry data now.
    pub fn has_session(&self, peer: &K, now: Instant) -> bool {
        self.peers
            .get(peer)
            .and_then(|p| p.current.as_ref())
            .is_some_and(|s| s.usable(now))
    }

    #[cfg(test)]
    fn session_count(&self) -> usize {
        self.peers.values().map(|p| p.sessions().count()).sum()
    }
}

/// How busy the device is with handshakes, and the per-source limiter used
/// while it is.
#[derive(Debug)]
struct Load {
    window: Instant,
    count: u32,
    until: Option<Instant>,
    /// Tokens left per source, and when they were counted.
    sources: HashMap<Vec<u8>, (f64, Instant)>,
}

impl Default for Load {
    fn default() -> Self {
        Self {
            window: Instant::now(),
            count: 0,
            until: None,
            sources: HashMap::new(),
        }
    }
}

impl Load {
    /// Counts a handshake message; returns whether the device is under load.
    fn note(&mut self, now: Instant) -> bool {
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            self.window = now;
            self.count = 0;
        }
        self.count += 1;
        if self.count > UNDER_LOAD {
            self.until = Some(now + UNDER_LOAD_AFTER);
        }
        let under = self.until.is_some_and(|until| now < until);
        if !under {
            self.sources.clear();
        }
        under
    }

    /// Takes a token of `source`'s bucket.
    fn allow(&mut self, source: &[u8], now: Instant) -> bool {
        if self.sources.len() >= LIMITER_SOURCES && !self.sources.contains_key(source) {
            self.sources.clear();
        }
        let (tokens, at) = self
            .sources
            .entry(source.to_vec())
            .or_insert((HANDSHAKE_BURST, now));
        *tokens = (*tokens + now.duration_since(*at).as_secs_f64() * HANDSHAKES_PER_SECOND)
            .min(HANDSHAKE_BURST);
        *at = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// A random 24-byte value, for tests that build cookie replies.
#[cfg(test)]
fn random_nonce() -> [u8; 24] {
    let mut nonce = [0; 24];
    rivulet_tls::crypto::random(&mut nonce);
    nonce
}

#[cfg(test)]
#[path = "../../core/tests/support/damage.rs"]
mod damage;

#[cfg(test)]
mod tests {
    use super::*;

    fn ipv4_packet(src: [u8; 4], dst: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut packet = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 1, 0, 0];
        packet.extend_from_slice(&src);
        packet.extend_from_slice(&dst);
        packet.extend_from_slice(payload);
        let len = packet.len() as u16;
        packet[2..4].copy_from_slice(&len.to_be_bytes());
        packet
    }

    /// The messages to send to the peer.
    fn sent(outputs: Vec<Output<PublicKey>>) -> Vec<Vec<u8>> {
        let sent = outputs.into_iter().filter_map(|out| match out {
            Output::Datagram { data, .. } => Some(data),
            _ => None,
        });
        sent.collect()
    }

    /// Anybody can send datagrams to the port; a peer can seal anything.
    #[test]
    fn damaged_messages_leave_the_session_working() {
        let mut damage = damage::Damage::new(6);
        let packet = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"hello");
        for hybrid in [false, true].repeat(8) {
            let Pair {
                mut a,
                mut b,
                a_key,
                b_key,
                ..
            } = pair_with(hybrid, hybrid);
            let now = Instant::now();
            let mut to_b = sent(a.send(&packet, now).unwrap());
            for _ in 0..4 {
                assert!(!to_b.is_empty(), "hybrid {hybrid}");
                let mut to_a = Vec::new();
                for message in &to_b {
                    // Few enough that nobody is under load. Some are as good:
                    // nothing guards the last bytes of a handshake message.
                    for _ in 0..UNDER_LOAD / 2 {
                        to_a.extend(sent(b.receive(a_key, &damage.of(message), now)));
                    }
                    to_a.extend(sent(b.receive(a_key, message, now)));
                }
                to_b.clear();
                for message in &to_a {
                    for _ in 0..UNDER_LOAD / 2 {
                        to_b.extend(sent(a.receive(b_key, &damage.of(message), now)));
                    }
                    to_b.extend(sent(a.receive(b_key, message, now)));
                }
                to_b.extend(sent(a.send(&packet, now).unwrap()));
            }
            for _ in 0..500 {
                b.receive(a_key, &damage.noise(200), now);
            }
            // What is inside a tunnel is up to the peer.
            for _ in 0..2000 {
                let inner = damage.of(&packet);
                for message in sent(a.send(&inner, now).unwrap_or_default()) {
                    b.receive(a_key, &message, now);
                }
                b.peer_for(&inner);
                crate::echo::reply(&inner);
            }
            let last = sent(a.send(&packet, now).unwrap());
            let mut got = last.iter().flat_map(|m| b.receive(a_key, m, now));
            assert!(
                got.any(|out| matches!(out, Output::Packet { .. })),
                "hybrid {hybrid}"
            );
        }
    }

    struct Pair {
        a: Device,
        b: Device,
        a_key: PublicKey,
        b_key: PublicKey,
        b_private: PrivateKey,
    }

    fn new_pair() -> Pair {
        pair_with(false, false)
    }

    /// A pair where `a` and `b` use the hybrid handshake with each other as
    /// given.
    fn pair_with(a_hybrid: bool, b_hybrid: bool) -> Pair {
        let (a_private, b_private) = (PrivateKey::generate(), PrivateKey::generate());
        let (a_key, b_key) = (PublicKey::of(&a_private), PublicKey::of(&b_private));
        let mut a = Device::new(a_private);
        let mut b = Device::new(b_private.clone());
        a.set_peers([PeerConfig {
            key: b_key,
            allowed_ips: vec![
                "100.64.0.2/32".parse().unwrap(),
                "10.0.0.0/8".parse().unwrap(),
            ],
            hybrid: a_hybrid,
            ..PeerConfig::new(b_key, Vec::new())
        }]);
        b.set_peers([PeerConfig {
            key: a_key,
            allowed_ips: vec!["100.64.0.1/32".parse().unwrap()],
            hybrid: b_hybrid,
            ..PeerConfig::new(a_key, Vec::new())
        }]);
        Pair {
            a,
            b,
            a_key,
            b_key,
            b_private,
        }
    }

    /// `b` restarts with its key: its sessions are gone.
    fn restart_b(pair: &mut Pair) {
        pair.b = Device::new(pair.b_private.clone());
        pair.b.set_peers([PeerConfig::new(
            pair.a_key,
            vec!["100.64.0.1/32".parse().unwrap()],
        )]);
    }

    /// Hands what `from` sent to `to`, as from the peer `key`.
    fn deliver(to: &mut Device, key: PublicKey, sent: Vec<Output<PublicKey>>, now: Instant) {
        for output in sent {
            if let Output::Datagram { data, .. } = output {
                to.receive(key, &data, now);
            }
        }
    }

    #[test]
    fn hybrid_handshake() {
        let mut pair = pair_with(true, true);
        let now = Instant::now();
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"quantum");
        let first = pair.a.send(&ping, now).unwrap();
        let [Output::Datagram { data: init, .. }] = &first[..] else {
            panic!("{first:?}")
        };
        assert_eq!(init.len(), 1348, "Tailscale's hybrid initiation size");
        assert!(is_initiation(init) && !is_hybrid_retry(init));
        // The response is 1196 bytes.
        let reply = pair.b.receive(pair.a_key, init, now);
        let [Output::Datagram { data: response, .. }] = &reply[..] else {
            panic!("{reply:?}")
        };
        assert_eq!(response.len(), 1196);
        let to_b = pair.a.receive(pair.b_key, response, now);
        let (_, at_b) = run(&mut pair, to_b, now);
        assert_eq!(at_b, vec![ping]);
        let stats =
            |d: &Device<PublicKey>, k: &PublicKey| *d.stats().find(|(p, _)| *p == k).unwrap().1;
        assert!(stats(&pair.a, &pair.b_key).post_quantum);
        assert!(stats(&pair.b, &pair.a_key).post_quantum);

        // A retransmission carries the retry flag and is answered in kind.
        let mut pair = pair_with(true, true);
        let start = Instant::now();
        let _lost = pair
            .a
            .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b""), start)
            .unwrap();
        let retry = pair.a.tick(start + REKEY_TIMEOUT);
        let [Output::Datagram { data: again, .. }] = &retry[..] else {
            panic!("{retry:?}")
        };
        assert!(is_hybrid_retry(again));
        let answer = pair.b.receive(pair.a_key, again, start + REKEY_TIMEOUT);
        let [Output::Datagram { data: response, .. }] = &answer[..] else {
            panic!("{answer:?}")
        };
        assert_eq!(response[3] & RETRY_FLAG, RETRY_FLAG);
        let to_b = pair.a.receive(pair.b_key, response, start + REKEY_TIMEOUT);
        let (_, at_b) = run(&mut pair, to_b, start + REKEY_TIMEOUT);
        assert_eq!(at_b.len(), 1, "the queued packet");
    }

    #[test]
    fn both_sides_must_agree_on_the_handshake_form() {
        for (a, b) in [(true, false), (false, true)] {
            let mut pair = pair_with(a, b);
            let now = Instant::now();
            let first = pair
                .a
                .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x"), now)
                .unwrap();
            let (_, at_b) = run(&mut pair, first, now);
            assert!(at_b.is_empty(), "a={a} b={b}");
            assert!(!pair.a.has_session(&pair.b_key, now));
        }
        // Changing the form drops a handshake in flight; the next one uses
        // the new form.
        let mut pair = pair_with(false, true);
        let now = Instant::now();
        let first = pair
            .a
            .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x"), now)
            .unwrap();
        assert!(
            matches!(&first[..], [Output::Datagram { data, .. }] if data.len() == INITIATION_LEN)
        );
        let b_key = pair.b_key;
        pair.a.set_peers([PeerConfig {
            key: b_key,
            allowed_ips: vec!["100.64.0.2/32".parse().unwrap()],
            hybrid: true,
            ..PeerConfig::new(b_key, Vec::new())
        }]);
        let first = pair
            .a
            .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"y"), now)
            .unwrap();
        let (_, at_b) = run(&mut pair, first, now);
        assert_eq!(
            at_b.len(),
            2,
            "both queued packets, after a hybrid handshake"
        );
        // A flagged classic message is malformed.
        let mut pair = new_pair();
        let first = pair
            .a
            .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x"), now)
            .unwrap();
        let Output::Datagram { mut data, .. } = first.into_iter().next().unwrap() else {
            panic!()
        };
        data[3] |= RETRY_FLAG;
        assert!(pair.b.receive(pair.a_key, &data, now).is_empty());
    }

    /// Delivers datagrams back and forth until none are left, returning
    /// the IP packets each side received.
    fn run(
        pair: &mut Pair,
        mut to_b: Vec<Output<PublicKey>>,
        now: Instant,
    ) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let (mut at_a, mut at_b) = (Vec::new(), Vec::new());
        let mut to_a = Vec::new();
        while !to_a.is_empty() || !to_b.is_empty() {
            for output in std::mem::take(&mut to_b) {
                match output {
                    Output::Datagram { peer, data } => {
                        assert_eq!(peer, pair.b_key);
                        to_a.extend(pair.b.receive(pair.a_key, &data, now));
                    }
                    Output::Packet { packet, .. } => at_a.push(packet),
                    Output::Reply { .. } => panic!("no load in these tests"),
                }
            }
            for output in std::mem::take(&mut to_a) {
                match output {
                    Output::Datagram { peer, data } => {
                        assert_eq!(peer, pair.a_key);
                        to_b.extend(pair.a.receive(pair.b_key, &data, now));
                    }
                    Output::Packet { packet, .. } => at_b.push(packet),
                    Output::Reply { .. } => panic!("no load in these tests"),
                }
            }
        }
        (at_a, at_b)
    }

    /// A pair with each side's view of the other changed by `a` and `b`.
    fn pair_configured(
        a: impl Fn(PeerConfig<PublicKey>) -> PeerConfig<PublicKey>,
        b: impl Fn(PeerConfig<PublicKey>) -> PeerConfig<PublicKey>,
    ) -> Pair {
        let mut pair = new_pair();
        let (a_key, b_key) = (pair.a_key, pair.b_key);
        pair.a.set_peers([a(PeerConfig::new(
            b_key,
            vec!["100.64.0.2/32".parse().unwrap()],
        ))]);
        pair.b.set_peers([b(PeerConfig::new(
            a_key,
            vec!["100.64.0.1/32".parse().unwrap()],
        ))]);
        pair
    }

    fn ping_through(pair: &mut Pair, now: Instant) -> usize {
        let first = pair
            .a
            .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x"), now)
            .unwrap();
        let (at_a, at_b) = run(pair, first, now);
        at_a.len() + at_b.len()
    }

    #[test]
    fn routes_match_stable_longest_prefix_scan_after_peer_changes() {
        let mut device = Device::new(PrivateKey::generate());
        let mut peers = vec![PeerConfig::new(
            PublicKey([0; 32]),
            vec!["0.0.0.0/0".parse().unwrap(), "::/0".parse().unwrap()],
        )];
        let mut destinations = Vec::new();
        for i in 1..=255u8 {
            peers.push(PeerConfig::new(
                PublicKey([i; 32]),
                vec![
                    format!("10.{i}.1.2/16").parse().unwrap(),
                    // Each level of the same subtree has a different owner.
                    format!("10.{}.0.0/25", i.wrapping_add(1)).parse().unwrap(),
                    format!("10.{}.0.0/32", i.wrapping_add(2)).parse().unwrap(),
                    format!("2001:db8:{i:x}::1/48").parse().unwrap(),
                    format!("2001:db8:{:x}::/128", i.wrapping_add(1))
                        .parse()
                        .unwrap(),
                    // Different host bits, same prefix and priority.
                    format!("192.0.2.{i}/24").parse().unwrap(),
                ],
            ));
            for last in [0, 1, 127, 128, 255] {
                destinations.push(IpAddr::from([10, i, 0, last]));
                destinations.push(format!("2001:db8:{i:x}::{last:x}").parse().unwrap());
            }
        }
        destinations.extend(
            ["0.0.0.0", "192.0.2.1", "255.255.255.255", "::", "ffff::"]
                .map(|s| s.parse::<IpAddr>().unwrap()),
        );
        for configs in [&peers[..], &peers[1..64], &peers[1..2], &[]] {
            device.set_peers(configs.iter().cloned());
            let mut scan: Vec<_> = device
                .peers
                .values()
                .flat_map(|p| p.allowed_ips.iter().map(|net| (net.trunc(), p.key)))
                .collect();
            scan.sort_by_key(|(net, _)| std::cmp::Reverse(net.prefix_len()));
            for &ip in &destinations {
                let expected = scan
                    .iter()
                    .find(|(net, _)| net.contains(&ip))
                    .map(|(_, key)| *key);
                assert_eq!(device.route(ip), expected, "{ip}");
            }
        }
    }

    #[test]
    fn source_rewrite_and_inbound_authorization_use_the_selected_peer() {
        let mut pair = new_pair();
        let now = Instant::now();
        let other = PublicKey([42; 32]);
        pair.b.set_peers([
            PeerConfig::new(pair.a_key, vec!["10.0.0.0/8".parse().unwrap()]),
            PeerConfig::new(other, vec!["10.0.0.1/32".parse().unwrap()]),
        ]);
        // The reverse route selects another peer, but A may still use
        // this source. The rewrite must happen before queueing the packet.
        assert_eq!(pair.b.route([10, 0, 0, 1].into()), Some(other));
        let mut packet = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"test");
        let out = pair
            .a
            .send_with_source(&mut packet, now, |key, bytes| {
                assert_eq!(key, pair.b_key);
                bytes[12..16].copy_from_slice(&[10, 0, 0, 1]);
            })
            .unwrap();
        assert_eq!(run(&mut pair, out, now).1, [packet.clone()]);
        packet[12] = 11;
        let out = pair.a.send(&packet, now).unwrap();
        assert!(run(&mut pair, out, now).1.is_empty());
        assert_eq!(
            pair.a
                .send_with_source(&mut packet, now, |_, bytes| bytes[19] = 3),
            Err(SendError::Malformed)
        );
    }

    #[test]
    fn accepts_reordered_transport_once_per_counter() {
        let mut pair = new_pair();
        let now = Instant::now();
        assert_eq!(ping_through(&mut pair, now), 1);
        let packets = (*b"abc").map(|byte| ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], &[byte]));
        let datagrams = packets.each_ref().map(|packet| {
            let [Output::Datagram { data, .. }]: [Output<PublicKey>; 1] =
                pair.a.send(packet, now).unwrap().try_into().unwrap()
            else {
                panic!("expected a transport datagram");
            };
            data
        });
        let mut forged = datagrams[0].clone();
        forged[TRANSPORT_HEADER_LEN] ^= 1;
        assert!(pair.b.receive(pair.a_key, &forged, now).is_empty());

        for index in [2, 0, 1] {
            assert_eq!(
                pair.b.receive(pair.a_key, &datagrams[index], now),
                [Output::Packet {
                    peer: pair.a_key,
                    packet: packets[index].clone(),
                }],
            );
            assert!(
                pair.b
                    .receive(pair.a_key, &datagrams[index], now)
                    .is_empty()
            );
        }
    }

    #[test]
    fn a_preshared_key_must_match() {
        let with = |key| {
            move |c: PeerConfig<PublicKey>| PeerConfig {
                preshared_key: key,
                ..c
            }
        };
        let now = Instant::now();
        let mut pair = pair_configured(with(Some([7; 32])), with(Some([7; 32])));
        assert_eq!(ping_through(&mut pair, now), 1);
        assert!(pair.a.has_session(&pair.b_key, now));
        for (a, b) in [(Some([7; 32]), Some([8; 32])), (Some([7; 32]), None)] {
            let mut pair = pair_configured(with(a), with(b));
            assert_eq!(ping_through(&mut pair, now), 0, "{a:?} {b:?}");
            assert!(!pair.a.has_session(&pair.b_key, now));
        }
    }

    #[test]
    fn reserved_bytes_go_into_every_message() {
        let reserved = |c: PeerConfig<PublicKey>| PeerConfig {
            reserved: [1, 2, 3],
            ..c
        };
        let now = Instant::now();
        let mut pair = pair_configured(reserved, reserved);
        let first = pair
            .a
            .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"warp"), now)
            .unwrap();
        let [Output::Datagram { data: init, .. }] = &first[..] else {
            panic!("{first:?}")
        };
        assert_eq!(&init[..4], &[TYPE_INITIATION, 1, 2, 3]);
        let reply = pair.b.receive(pair.a_key, init, now);
        let [Output::Datagram { data: response, .. }] = &reply[..] else {
            panic!("{reply:?}")
        };
        assert_eq!(&response[..4], &[TYPE_RESPONSE, 1, 2, 3]);
        let out = pair.a.receive(pair.b_key, response, now);
        let Some(Output::Datagram {
            data: transport, ..
        }) = out.first()
        else {
            panic!("{out:?}")
        };
        assert_eq!(&transport[..4], &[TYPE_TRANSPORT, 1, 2, 3]);
        let delivered = pair.b.receive(pair.a_key, transport, now);
        assert!(
            matches!(&delivered[..], [Output::Packet { .. }]),
            "{delivered:?}"
        );
    }

    #[test]
    fn a_persistent_keepalive_starts_the_handshake_and_keeps_sending() {
        let keepalive = |c: PeerConfig<PublicKey>| PeerConfig {
            persistent_keepalive: Some(Duration::from_secs(25)),
            ..c
        };
        let start = Instant::now();
        let mut pair = pair_configured(keepalive, |c| c);
        // At once, without any packet to send.
        let first = pair.a.tick(start);
        assert!(
            matches!(&first[..], [Output::Datagram { data, .. }] if is_initiation(data)),
            "{first:?}"
        );
        run(&mut pair, first, start);
        assert!(pair.a.has_session(&pair.b_key, start));
        assert!(pair.a.tick(start + Duration::from_secs(10)).is_empty());
        let later = pair.a.tick(start + Duration::from_secs(26));
        let [Output::Datagram { data, .. }] = &later[..] else {
            panic!("{later:?}")
        };
        assert_eq!(
            data.len(),
            TRANSPORT_HEADER_LEN + POLY1305_TAG_LEN,
            "a keep-alive"
        );
    }

    #[test]
    fn received_datagrams_name_the_peer_they_authenticated_as() {
        let mut pair = new_pair();
        let now = Instant::now();
        let first = pair
            .a
            .send(&ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x"), now)
            .unwrap();
        let [Output::Datagram { data: init, .. }] = &first[..] else {
            panic!("{first:?}")
        };
        let (peer, reply) = pair
            .b
            .receive_authenticated(b"10.0.0.1:1", init.to_vec(), now);
        assert_eq!(peer, Some(pair.a_key));
        let [Output::Datagram { data: response, .. }] = &reply[..] else {
            panic!("{reply:?}")
        };
        let (peer, _) = pair
            .a
            .receive_authenticated(b"10.0.0.2:2", response.to_vec(), now);
        assert_eq!(peer, Some(pair.b_key));
        let mut forged = response.clone();
        forged[20] ^= 1;
        let (peer, _) = pair
            .a
            .receive_authenticated(b"10.0.0.2:2", forged.to_vec(), now);
        assert_eq!(peer, None);
    }

    #[test]
    fn rehandshake_starts_over_with_peers_in_use() {
        let mut pair = new_pair();
        let now = Instant::now();
        assert!(pair.a.rehandshake(now).is_empty(), "no peer in use yet");
        assert_eq!(ping_through(&mut pair, now), 1);
        let again = pair.a.rehandshake(now + Duration::from_secs(1));
        assert!(
            matches!(&again[..], [Output::Datagram { data, .. }] if is_initiation(data)),
            "{again:?}"
        );
    }

    #[test]
    fn handshake_then_traffic_both_ways() {
        let mut pair = new_pair();
        let now = Instant::now();
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"hello");
        let first = pair.a.send(&ping, now).unwrap();
        assert!(
            matches!(&first[..], [Output::Datagram { data, .. }] if data.len() == INITIATION_LEN)
        );
        let (_, at_b) = run(&mut pair, first, now);
        assert_eq!(
            at_b,
            vec![ping.clone()],
            "queued packet delivered after the handshake"
        );
        assert!(pair.a.has_session(&pair.b_key, now) && pair.b.has_session(&pair.a_key, now));

        let reply = ipv4_packet([100, 64, 0, 2], [100, 64, 0, 1], b"world, padded");
        let out = pair.b.send(&reply, now).unwrap();
        assert!(matches!(&out[..], [Output::Datagram { data, .. }] if data.len() == 16 + 48 + 16));
        let mut at_a = Vec::new();
        for output in out {
            if let Output::Datagram { data, .. } = output {
                for o in pair.a.receive(pair.b_key, &data, now) {
                    if let Output::Packet { packet, .. } = o {
                        at_a.push(packet);
                    }
                }
            }
        }
        assert_eq!(at_a, vec![reply], "padding removed");
        // Both sides count the messages and know when the handshake was.
        let stats =
            |d: &Device<PublicKey>, k: &PublicKey| *d.stats().find(|(p, _)| *p == k).unwrap().1;
        let (a, b) = (stats(&pair.a, &pair.b_key), stats(&pair.b, &pair.a_key));
        assert!(a.last_handshake.is_some() && b.last_handshake.is_some());
        let transport = (16 + 48 + 16) as u64;
        assert_eq!(a.rx_bytes, RESPONSE_LEN as u64 + transport);
        assert_eq!(b.tx_bytes, a.rx_bytes);
        assert_eq!(b.rx_bytes, a.tx_bytes);
        assert!(a.tx_bytes > INITIATION_LEN as u64);

        // Packets for a subnet route reach the peer too; unknown ones fail.
        assert_eq!(
            pair.a
                .send(&ipv4_packet([100, 64, 0, 1], [10, 1, 2, 3], b""), now)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            pair.a
                .send(&ipv4_packet([100, 64, 0, 1], [192, 0, 2, 1], b""), now),
            Err(SendError::NoRoute)
        );
        assert_eq!(pair.a.send(&[0x45, 0], now), Err(SendError::Malformed));
    }

    #[test]
    fn rejects_replays_spoofed_sources_and_forgeries() {
        let mut pair = new_pair();
        let now = Instant::now();
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        let first = pair.a.send(&ping, now).unwrap();
        let Output::Datagram {
            data: initiation, ..
        } = &first[0]
        else {
            panic!()
        };
        let initiation = initiation.clone();
        run(&mut pair, first, now);
        // A replayed initiation is ignored.
        assert!(pair.b.receive(pair.a_key, &initiation, now).is_empty());
        // So is one with a broken mac1.
        let mut bad = initiation.clone();
        bad[130] ^= 1;
        assert!(pair.b.receive(pair.a_key, &bad, now).is_empty());

        let out = pair.a.send(&ping, now).unwrap();
        let Output::Datagram { data, .. } = &out[0] else {
            panic!()
        };
        assert_eq!(pair.b.receive(pair.a_key, data, now).len(), 1);
        assert!(
            pair.b.receive(pair.a_key, data, now).is_empty(),
            "replayed counter"
        );
        let mut forged = data.clone();
        *forged.last_mut().unwrap() ^= 1;
        assert!(pair.b.receive(pair.a_key, &forged, now).is_empty());

        // B only accepts 100.64.0.1 from A.
        let spoofed = ipv4_packet([100, 64, 0, 9], [100, 64, 0, 2], b"x");
        // Route it from A anyway by sending to B's address.
        let out = pair.a.send(&spoofed, now).unwrap();
        let Output::Datagram { data, .. } = &out[0] else {
            panic!()
        };
        assert!(pair.b.receive(pair.a_key, data, now).is_empty());
    }

    #[test]
    fn timers_retransmit_expire_and_keep_alive() {
        let mut pair = new_pair();
        let start = Instant::now();
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        let lost = pair.a.send(&ping, start).unwrap();
        assert_eq!(lost.len(), 1);
        assert!(pair.a.tick(start + Duration::from_secs(1)).is_empty());
        let retry = pair.a.tick(start + REKEY_TIMEOUT);
        assert!(
            matches!(&retry[..], [Output::Datagram { data, .. }] if data[0] == TYPE_INITIATION)
        );
        // The retry completes the handshake and delivers the queued packet.
        let (_, at_b) = run(&mut pair, retry, start + REKEY_TIMEOUT);
        assert_eq!(at_b, vec![ping.clone()]);

        // B received data and sent nothing back: a keep-alive follows.
        let later = start + REKEY_TIMEOUT + KEEPALIVE_TIMEOUT;
        let keepalive = pair.b.tick(later);
        assert!(matches!(&keepalive[..], [Output::Datagram { data, .. }] if data.len() == 32));
        assert!(pair.b.tick(later + Duration::from_secs(1)).is_empty());

        // Sessions are re-keyed by the initiator after REKEY_AFTER_TIME.
        let rekey = pair
            .a
            .send(&ping, start + REKEY_AFTER_TIME + REKEY_TIMEOUT)
            .unwrap();
        assert_eq!(rekey.len(), 2, "data plus a new initiation");

        // A handshake nobody answers is abandoned with its queue.
        let mut lonely = new_pair();
        lonely.a.send(&ping, start).unwrap();
        let mut t = start;
        while t < start + REKEY_ATTEMPT_TIME + REKEY_TIMEOUT {
            t += Duration::from_secs(1);
            lonely.a.tick(t);
        }
        assert!(
            lonely
                .a
                .peers
                .values()
                .all(|p| p.handshake.is_none() && p.queue.is_empty())
        );
        assert!(lonely.a.indices.is_empty());

        // Old keys are erased.
        let end = start + 4 * REJECT_AFTER_TIME;
        pair.a.tick(end);
        pair.b.tick(end);
        assert_eq!(pair.a.session_count() + pair.b.session_count(), 0);
    }

    #[test]
    fn cookie_reply_adds_mac2() {
        let mut pair = new_pair();
        let now = Instant::now();
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        let out = pair.a.send(&ping, now).unwrap();
        let Output::Datagram {
            data: initiation, ..
        } = &out[0]
        else {
            panic!()
        };
        assert_eq!(&initiation[132..], &[0; 16], "no cookie yet");
        // B, under load, answers with a cookie sealed to the initiation's mac1.
        let cookie = [5u8; 16];
        let cookie_key = blake2s256(&[LABEL_COOKIE, &pair.b_key.0]);
        let nonce = random_nonce();
        let mut sealed = cookie;
        let tag = XChaCha20Poly1305::new(&cookie_key).seal_in_place(
            &nonce,
            &mut sealed,
            &initiation[116..132],
        );
        let mut reply = vec![TYPE_COOKIE, 0, 0, 0];
        reply.extend_from_slice(&initiation[4..8]);
        reply.extend_from_slice(&nonce);
        reply.extend_from_slice(&sealed);
        reply.extend_from_slice(&tag);
        assert!(pair.a.receive(pair.b_key, &reply, now).is_empty());
        let retry = pair.a.tick(now + REKEY_TIMEOUT);
        let Output::Datagram { data, .. } = &retry[0] else {
            panic!()
        };
        let expected = blake2s_mac128(&cookie, &[&data[..132]]).unwrap();
        assert_eq!(&data[132..], &expected);
    }

    #[test]
    fn under_load_handshakes_need_a_cookie_and_are_limited() {
        let mut pair = new_pair();
        let now = Instant::now();
        pair.b.load.until = Some(now + Duration::from_secs(60));
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        let out = pair.a.send(&ping, now).unwrap();
        let Output::Datagram { data: first, .. } = &out[0] else {
            panic!()
        };
        // No mac2: a cookie reply instead of a response.
        let answer = pair
            .b
            .receive_from(pair.a_key, b"source", first.to_vec(), now);
        let [Output::Reply { data: reply }] = answer.as_slice() else {
            panic!("{answer:?}")
        };
        assert_eq!((reply[0], reply.len()), (TYPE_COOKIE, COOKIE_LEN));
        assert!(pair.a.receive(pair.b_key, reply, now).is_empty());
        // The retransmission carries mac2 and is answered.
        let retry = pair.a.tick(now + REKEY_TIMEOUT);
        let Output::Datagram { data: second, .. } = &retry[0] else {
            panic!()
        };
        let later = now + REKEY_TIMEOUT;
        let answer = pair
            .b
            .receive_from(pair.a_key, b"source", second.to_vec(), later);
        assert!(
            matches!(answer.as_slice(), [Output::Datagram { data, .. }] if data[0] == TYPE_RESPONSE),
            "{answer:?}"
        );
        // A cookie is bound to its source.
        let answer = pair
            .b
            .receive_from(pair.a_key, b"elsewhere", second.to_vec(), later);
        assert!(matches!(answer.as_slice(), [Output::Reply { .. }]));
        // Beyond the burst, the source is dropped.
        let mut answered = 0;
        for _ in 0..10 {
            let answer = pair
                .b
                .receive_from(pair.a_key, b"source", second.to_vec(), later);
            answered += answer
                .iter()
                .filter(|o| matches!(o, Output::Datagram { .. }))
                .count();
        }
        assert!(answered <= 4, "{answered} answers beyond the burst");
        let mut load = Load::default();
        let allowed = (0..10).filter(|_| load.allow(b"x", later)).count();
        assert_eq!(allowed, 5, "the burst");
        assert!(
            load.allow(b"x", later + Duration::from_millis(60)),
            "refilled"
        );
        assert!(load.allow(b"y", later), "another source");
        // Not under load: no cookie needed.
        let mut calm = new_pair();
        let out = calm.a.send(&ping, now).unwrap();
        let Output::Datagram { data, .. } = &out[0] else {
            panic!()
        };
        assert!(matches!(
            calm.b
                .receive_from(calm.a_key, b"source", data.to_vec(), now)
                .as_slice(),
            [Output::Datagram { .. }]
        ));
    }

    #[test]
    fn replay_window() {
        let mut window = ReplayWindow::new();
        assert!(window.check(0));
        window.set(0);
        assert!(!window.check(0));
        window.set(5);
        assert!(window.check(3) && !window.check(5));
        window.set(3);
        assert!(!window.check(3));
        window.set(5000);
        assert!(!window.check(5000 - ReplayWindow::WINDOW), "too old");
        assert!(window.check(5000 - 100));
        window.set(5000 - 100);
        assert!(!window.check(5000 - 100));
        assert!(window.check(5001));
        // A big jump clears bits that wrapped around.
        window.set(5000 + 64 * 40);
        assert!(window.check(5000 + 64 * 40 - 64 * 5));
        assert!(!window.check(REJECT_AFTER_MESSAGES));
    }

    #[test]
    fn timestamps_and_ip_parsing() {
        let t = UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789);
        let stamp = tai64n(t);
        assert_eq!(
            u64::from_be_bytes(stamp[..8].try_into().unwrap()),
            (1 << 62) + 10 + 1_700_000_000
        );
        assert_eq!(
            u32::from_be_bytes(stamp[8..].try_into().unwrap()),
            123_456_789 & !0xff_ffff
        );
        let mut v6 = vec![0x60, 0, 0, 0, 0, 4, 58, 64];
        v6.extend_from_slice(&[0xfd; 16]);
        v6.extend_from_slice(&[0xfe; 16]);
        v6.extend_from_slice(&[1, 2, 3, 4, 0, 0]);
        assert_eq!(ip_length(&v6), Some(44));
        let (src, dst) = addresses(&v6).unwrap();
        assert!(src.is_ipv6() && dst.is_ipv6());
        assert_eq!(ip_length(&[0x45, 0, 0, 200]), None);
    }

    /// Ticks `device` only when its deadline comes, from `from` until
    /// `until`, and returns what each tick sent, with when. After a tick
    /// the deadline must lie ahead, or a caller sleeping until it would
    /// spin.
    fn drive(
        device: &mut Device,
        from: Instant,
        until: Instant,
    ) -> Vec<(Instant, Vec<Output<PublicKey>>)> {
        let mut now = from;
        let mut log = Vec::new();
        while let Some(at) = device.next_deadline(now) {
            if at > until {
                break;
            }
            now = now.max(at);
            let out = device.tick(now);
            assert!(
                device.next_deadline(now).is_none_or(|next| next > now),
                "the deadline did not move past {:?}",
                now - from
            );
            log.push((now, out));
        }
        log
    }

    fn initiations(log: &[(Instant, Vec<Output<PublicKey>>)]) -> Vec<Instant> {
        log.iter()
            .filter(|(_, out)| {
                out.iter()
                    .any(|o| matches!(o, Output::Datagram { data, .. } if is_initiation(data)))
            })
            .map(|(at, _)| *at)
            .collect()
    }

    fn keepalives(log: &[(Instant, Vec<Output<PublicKey>>)]) -> Vec<Instant> {
        let len = TRANSPORT_HEADER_LEN + POLY1305_TAG_LEN;
        log.iter()
            .filter(|(_, out)| {
                out.iter()
                    .any(|o| matches!(o, Output::Datagram { data, .. } if data.len() == len))
            })
            .map(|(at, _)| *at)
            .collect()
    }

    #[test]
    fn an_idle_device_has_no_deadline() {
        let mut pair = new_pair();
        let start = Instant::now();
        assert_eq!(pair.a.next_deadline(start), None, "peers, nothing sent");
        assert!(drive(&mut pair.a, start, start + Duration::from_secs(3600)).is_empty());
        // After traffic the timers run down and the deadline goes away. B's
        // passive keep-alive tells A that B still has the session.
        assert_eq!(ping_through(&mut pair, start), 1);
        let keepalive = pair.b.tick(start + KEEPALIVE_TIMEOUT);
        deliver(
            &mut pair.a,
            pair.b_key,
            keepalive,
            start + KEEPALIVE_TIMEOUT,
        );
        let end = start + 4 * REJECT_AFTER_TIME;
        let a = drive(&mut pair.a, start, end);
        let b = drive(&mut pair.b, start, end);
        assert!(a.len() + b.len() <= 6, "{} and {} ticks", a.len(), b.len());
        assert_eq!(pair.a.next_deadline(end), None);
        assert_eq!(pair.b.next_deadline(end), None);
    }

    #[test]
    fn the_deadline_retransmits_and_gives_up_on_handshakes() {
        let mut lonely = new_pair();
        let start = Instant::now();
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        lonely.a.send(&ping, start).unwrap();
        assert!(lonely.a.next_deadline(start) <= Some(start + REKEY_TIMEOUT));
        let log = drive(&mut lonely.a, start, start + 2 * REKEY_ATTEMPT_TIME);
        let retries = initiations(&log);
        assert_eq!(retries.first(), Some(&(start + REKEY_TIMEOUT)));
        let mut sent = start;
        for at in &retries {
            assert!(*at - sent <= REKEY_TIMEOUT, "a retransmission came late");
            sent = *at;
        }
        // It gave up in time, with its queue, and nothing is left to do.
        let last = log.last().unwrap().0;
        assert!(last <= start + REKEY_ATTEMPT_TIME);
        assert!(
            lonely
                .a
                .peers
                .values()
                .all(|p| p.handshake.is_none() && p.queue.is_empty())
        );
        assert_eq!(lonely.a.next_deadline(last), None);
    }

    #[test]
    fn unanswered_data_starts_a_new_handshake() {
        let mut pair = new_pair();
        let start = Instant::now();
        assert_eq!(ping_through(&mut pair, start), 1);
        restart_b(&mut pair);
        // A's data dies at the restarted B, which has no session.
        let t = start + Duration::from_secs(1);
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        let sent = pair.a.send(&ping, t).unwrap();
        let (_, at_b) = run(&mut pair, sent, t);
        assert!(at_b.is_empty(), "B lost the session");
        // Nothing came back since the first unanswered data, which went
        // with the handshake at `start`: a new handshake, within the jitter.
        let due = start + NEW_HANDSHAKE_AFTER;
        assert!(
            pair.a.next_deadline(t) <= Some(due + Duration::from_millis(NEW_HANDSHAKE_JITTER_MS))
        );
        let log = drive(&mut pair.a, t, due + Duration::from_secs(1));
        let initiated = initiations(&log);
        let [at] = initiated[..] else {
            panic!("{initiated:?}")
        };
        assert!(
            at >= due && at < due + Duration::from_millis(NEW_HANDSHAKE_JITTER_MS),
            "{:?}",
            at - start
        );
        let initiation = log.into_iter().find(|(when, _)| *when == at).unwrap().1;
        run(&mut pair, initiation, at);
        let sent = pair.a.send(&ping, at).unwrap();
        let (_, at_b) = run(&mut pair, sent, at);
        assert_eq!(at_b, vec![ping]);

        // Data that is answered (here by B's passive keep-alive) needs no
        // new handshake.
        let mut pair = new_pair();
        assert_eq!(ping_through(&mut pair, start), 1);
        let keepalive = pair.b.tick(start + KEEPALIVE_TIMEOUT);
        assert_eq!(keepalive.len(), 1);
        deliver(
            &mut pair.a,
            pair.b_key,
            keepalive,
            start + KEEPALIVE_TIMEOUT,
        );
        let log = drive(&mut pair.a, start, start + 2 * NEW_HANDSHAKE_AFTER);
        assert!(initiations(&log).is_empty(), "{log:?}");
    }

    #[test]
    fn each_new_session_starts_with_the_first_packet() {
        let first_a = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"a's key");
        let first_b = ipv4_packet([100, 64, 0, 2], [100, 64, 0, 1], b"b's key");
        let with = |packet: &Vec<u8>| {
            let packet = packet.clone();
            move |c: PeerConfig<PublicKey>| PeerConfig {
                first_packet: Some(packet.clone()),
                ..c
            }
        };
        let mut pair = pair_configured(with(&first_a), with(&first_b));
        let start = Instant::now();
        // Alone it starts nothing.
        assert!(pair.a.tick(start).is_empty());
        assert_eq!(pair.a.next_deadline(start), None);
        // The initiator sends it ahead of the queued packet, the responder
        // once the session is confirmed.
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        let sent = pair.a.send(&ping, start).unwrap();
        let (at_a, at_b) = run(&mut pair, sent, start);
        assert_eq!(at_b, vec![first_a.clone(), ping.clone()]);
        assert_eq!(at_a, vec![first_b.clone()]);
        // Data on the session sends it again only with the next session.
        let sent = pair.a.send(&ping, start).unwrap();
        let (_, at_b) = run(&mut pair, sent, start);
        assert_eq!(at_b, vec![ping.clone()]);
        // Both handshakes fall in one timestamp step of the wall clock.
        pair.b
            .peers
            .get_mut(&pair.a_key)
            .unwrap()
            .greatest_timestamp = [0; TIMESTAMP_LEN];
        let later = start + REKEY_AFTER_TIME;
        let sent = pair.a.send(&ping, later).unwrap();
        let (at_a, at_b) = run(&mut pair, sent, later);
        assert_eq!(at_b, vec![ping, first_a]);
        assert_eq!(at_a, vec![first_b]);
    }

    #[test]
    fn a_restarted_peer_gets_a_handshake_with_the_next_packet() {
        let mut pair = new_pair();
        let start = Instant::now();
        assert_eq!(ping_through(&mut pair, start), 1);
        restart_b(&mut pair);
        let b_key = pair.b_key;
        pair.a.handshake_on_send(&b_key);
        // The packet goes with the old session (lost), and a handshake
        // starts with it.
        let ping = ipv4_packet([100, 64, 0, 1], [100, 64, 0, 2], b"x");
        let t = start + Duration::from_secs(1);
        let sent = pair.a.send(&ping, t).unwrap();
        assert_eq!(sent.len(), 2, "data plus an initiation");
        assert!(matches!(&sent[1], Output::Datagram { data, .. } if is_initiation(data)));
        run(&mut pair, sent, t);
        // The next packet takes the new session; no more handshakes.
        let sent = pair.a.send(&ping, t).unwrap();
        assert_eq!(sent.len(), 1);
        let (_, at_b) = run(&mut pair, sent, t);
        assert_eq!(at_b, vec![ping.clone()]);
        // Without a session there is nothing to mark: the first packet
        // starts the handshake anyway.
        let mut fresh = new_pair();
        let b_key = fresh.b_key;
        fresh.a.handshake_on_send(&b_key);
        assert!(!fresh.a.peers[&b_key].handshake_on_send);
        assert_eq!(fresh.a.send(&ping, t).unwrap().len(), 1);
    }

    #[test]
    fn the_deadline_sends_the_passive_keepalive_in_time() {
        let mut pair = new_pair();
        let start = Instant::now();
        // B receives data and sends nothing back.
        assert_eq!(ping_through(&mut pair, start), 1);
        assert!(pair.b.next_deadline(start) <= Some(start + KEEPALIVE_TIMEOUT));
        let log = drive(&mut pair.b, start, start + 2 * KEEPALIVE_TIMEOUT);
        assert_eq!(keepalives(&log), [start + KEEPALIVE_TIMEOUT]);
    }

    #[test]
    fn the_deadline_sends_persistent_keepalives_in_time() {
        let interval = Duration::from_secs(25);
        let keepalive = |c: PeerConfig<PublicKey>| PeerConfig {
            persistent_keepalive: Some(interval),
            ..c
        };
        let mut pair = pair_configured(keepalive, |c| c);
        let start = Instant::now();
        // At once, before anything was sent: the handshake.
        assert_eq!(pair.a.next_deadline(start), Some(start));
        let first = pair.a.tick(start);
        run(&mut pair, first, start);
        assert!(pair.a.has_session(&pair.b_key, start));
        let log = drive(&mut pair.a, start, start + 4 * interval);
        let sent = keepalives(&log);
        assert_eq!(sent.len(), 4, "{sent:?}");
        let mut last = start;
        for at in sent {
            assert_eq!(at - last, interval);
            last = at;
        }
    }

    #[test]
    fn the_deadline_covers_session_expiry_and_key_erasure() {
        let mut pair = new_pair();
        let start = Instant::now();
        assert_eq!(ping_through(&mut pair, start), 1);
        let keepalive = pair.b.tick(start + KEEPALIVE_TIMEOUT);
        deliver(
            &mut pair.a,
            pair.b_key,
            keepalive,
            start + KEEPALIVE_TIMEOUT,
        );
        let expiry = start + REJECT_AFTER_TIME;
        assert!(pair.a.next_deadline(start) <= Some(expiry));
        assert!(
            pair.a
                .has_session(&pair.b_key, expiry - Duration::from_millis(1))
        );
        assert!(!pair.a.has_session(&pair.b_key, expiry));
        // Past the expiry, the erasure is next.
        let erasure = start + 3 * REJECT_AFTER_TIME;
        assert!(pair.a.next_deadline(expiry) <= Some(erasure));
        assert!(pair.a.next_deadline(expiry) > Some(expiry));
        pair.a.tick(erasure);
        assert_eq!(pair.a.session_count(), 0);
        assert_eq!(pair.a.next_deadline(erasure), None);
    }
}
