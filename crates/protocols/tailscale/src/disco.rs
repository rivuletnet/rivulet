//! Disco: the messages nodes exchange to find direct paths to each other.
//!
//! A disco packet is the magic `TS💬`, the sender's disco public key, a
//! 24-byte nonce and a nacl box (sealed from the sender's disco key to the
//! receiver's) around one message: a type byte, a version byte (0) and the
//! body. Packets travel over direct UDP and over DERP, where they share the
//! path with WireGuard and are told apart by the magic. The format follows
//! Go's `disco` package; this node speaks `Ping`, `Pong` and `CallMeMaybe`
//! and ignores the UDP relay messages.
use crate::key::{DiscoPublic, NodePublic, PrivateKey};
use rivulet_tls::crypto::{NACL_BOX_NONCE_LEN, NaclBox, random};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

/// The first bytes of every disco packet.
pub(crate) const MAGIC: &[u8; 6] = b"TS\xf0\x9f\x92\xac";
const KEY_LEN: usize = 32;
const HEADER_LEN: usize = MAGIC.len() + KEY_LEN + NACL_BOX_NONCE_LEN;
const TYPE_PING: u8 = 0x01;
const TYPE_PONG: u8 = 0x02;
const TYPE_CALL_ME_MAYBE: u8 = 0x03;
const VERSION: u8 = 0;
/// An endpoint on the wire: an IPv6 (or IPv4-mapped) address and a
/// big-endian port.
const ENDPOINT_LEN: usize = 18;

/// A ping or pong transaction identifier.
pub(crate) type TxId = [u8; 12];

/// The source a pong reports for a ping that arrived over DERP: Go's
/// `127.3.3.40`, with the DERP region as the port.
pub(crate) fn derp_magic(region: u16) -> SocketAddr {
    SocketAddr::new([127, 3, 3, 40].into(), region)
}

/// One disco message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Message {
    /// Asks the receiver to answer with a pong, proving the path works.
    Ping {
        /// The transaction.
        tx: TxId,
        /// The sender's node key, so a receiver that learns a new address
        /// knows whose it is.
        node_key: Option<NodePublic>,
    },
    /// Answers a ping.
    Pong {
        /// The ping's transaction.
        tx: TxId,
        /// Where the ping came from, as the receiver saw it.
        source: SocketAddr,
    },
    /// The sender's endpoints, sent over DERP: the receiver should ping
    /// them now, opening its own NAT towards the sender.
    CallMeMaybe {
        /// The sender's UDP endpoints.
        endpoints: Vec<SocketAddr>,
    },
}

fn put_endpoint(out: &mut Vec<u8>, addr: &SocketAddr) {
    let ip = match addr.ip() {
        IpAddr::V4(v4) => v4.to_ipv6_mapped(),
        IpAddr::V6(v6) => v6,
    };
    out.extend_from_slice(&ip.octets());
    out.extend_from_slice(&addr.port().to_be_bytes());
}

fn endpoint(b: &[u8]) -> SocketAddr {
    let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&b[..16]).expect("16 bytes"));
    let ip = ip.to_ipv4_mapped().map_or(IpAddr::V6(ip), IpAddr::V4);
    SocketAddr::new(ip, u16::from_be_bytes([b[16], b[17]]))
}

impl Message {
    /// The message's plaintext form.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        match self {
            Self::Ping { tx, node_key } => {
                out.extend_from_slice(&[TYPE_PING, VERSION]);
                out.extend_from_slice(tx);
                if let Some(key) = node_key {
                    out.extend_from_slice(&key.0);
                }
            }
            Self::Pong { tx, source } => {
                out.extend_from_slice(&[TYPE_PONG, VERSION]);
                out.extend_from_slice(tx);
                put_endpoint(&mut out, source);
            }
            Self::CallMeMaybe { endpoints } => {
                out.extend_from_slice(&[TYPE_CALL_ME_MAYBE, VERSION]);
                for addr in endpoints {
                    put_endpoint(&mut out, addr);
                }
            }
        }
        out
    }

    /// Reads a plaintext message; `None` for types this node does not
    /// speak and for malformed ones. Longer bodies than expected are
    /// accepted, as Go accepts them (pings carry padding).
    pub(crate) fn parse(b: &[u8]) -> Option<Self> {
        let (&kind, rest) = b.split_first()?;
        let (&version, body) = rest.split_first()?;
        match kind {
            TYPE_PING => {
                let tx = body.get(..12)?.try_into().expect("12 bytes");
                let node_key = body
                    .get(12..12 + KEY_LEN)
                    .map(|k| NodePublic(k.try_into().expect("32 bytes")))
                    .filter(|k| !k.is_zero());
                Some(Self::Ping { tx, node_key })
            }
            TYPE_PONG => {
                let tx = body.get(..12)?.try_into().expect("12 bytes");
                let source = endpoint(body.get(12..12 + ENDPOINT_LEN)?);
                Some(Self::Pong { tx, source })
            }
            TYPE_CALL_ME_MAYBE => {
                // Go reads an odd length, an unknown version or an empty
                // list as a call-me-maybe without endpoints.
                let endpoints =
                    if version != VERSION || body.is_empty() || body.len() % ENDPOINT_LEN != 0 {
                        Vec::new()
                    } else {
                        body.as_chunks::<ENDPOINT_LEN>()
                            .0
                            .iter()
                            .map(|c| endpoint(c))
                            .collect()
                    };
                Some(Self::CallMeMaybe { endpoints })
            }
            _ => None,
        }
    }
}

/// Whether `packet` is a disco packet.
pub(crate) fn looks_like_disco(packet: &[u8]) -> bool {
    packet.len() >= HEADER_LEN && packet.starts_with(MAGIC)
}

/// The sender's disco key of a disco packet.
pub(crate) fn sender(packet: &[u8]) -> Option<DiscoPublic> {
    looks_like_disco(packet).then(|| {
        DiscoPublic(
            packet[MAGIC.len()..MAGIC.len() + KEY_LEN]
                .try_into()
                .expect("32 bytes"),
        )
    })
}

/// The shared box between this node's disco key and a peer's.
pub(crate) fn shared_box(mine: &PrivateKey, theirs: &DiscoPublic) -> Option<NaclBox> {
    NaclBox::new(mine.as_bytes(), &theirs.0).ok()
}

/// Seals `message` from `mine` (whose public half is `my_public`) to the
/// peer of `boxed`.
pub(crate) fn seal(boxed: &NaclBox, my_public: &DiscoPublic, message: &Message) -> Vec<u8> {
    let mut nonce = [0; NACL_BOX_NONCE_LEN];
    random(&mut nonce);
    let sealed = boxed.seal(&nonce, &message.encode());
    let mut out = Vec::with_capacity(HEADER_LEN + sealed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&my_public.0);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    out
}

/// Opens a disco packet with the box shared with its sender. `None` if it
/// does not authenticate or holds no message this node speaks.
pub(crate) fn open(boxed: &NaclBox, packet: &[u8]) -> Option<Message> {
    if !looks_like_disco(packet) {
        return None;
    }
    let nonce = packet[MAGIC.len() + KEY_LEN..HEADER_LEN]
        .try_into()
        .expect("24 bytes");
    let plain = boxed.open(nonce, &packet[HEADER_LEN..]).ok()?;
    Message::parse(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_match_go() {
        let tx = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        // Go's disco tests: a ping with a node key, a pong with an IPv4
        // source, and a call-me-maybe with two endpoints.
        let key = NodePublic([0x11; 32]);
        let ping = Message::Ping {
            tx,
            node_key: Some(key),
        };
        let mut want = vec![1, 0];
        want.extend_from_slice(&tx);
        want.extend_from_slice(&[0x11; 32]);
        assert_eq!(ping.encode(), want);
        assert_eq!(Message::parse(&want), Some(ping));
        // Padding after the key is ignored.
        want.extend_from_slice(&[0; 100]);
        assert!(matches!(
            Message::parse(&want),
            Some(Message::Ping { node_key: Some(k), .. }) if k == key
        ));
        // An old ping without a key.
        let mut old = vec![1, 0];
        old.extend_from_slice(&tx);
        assert_eq!(
            Message::parse(&old),
            Some(Message::Ping { tx, node_key: None })
        );

        let pong = Message::Pong {
            tx,
            source: "2.3.4.5:1234".parse().unwrap(),
        };
        let encoded = pong.encode();
        assert_eq!(
            &encoded[14..],
            &[
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 2, 3, 4, 5, 0x04, 0xd2
            ]
        );
        assert_eq!(Message::parse(&encoded), Some(pong));

        let cmm = Message::CallMeMaybe {
            endpoints: vec![
                "1.2.3.4:567".parse().unwrap(),
                "[2001::3456]:789".parse().unwrap(),
            ],
        };
        let encoded = cmm.encode();
        assert_eq!(encoded.len(), 2 + 2 * ENDPOINT_LEN);
        assert_eq!(Message::parse(&encoded), Some(cmm));
        assert_eq!(
            Message::parse(&[3, 0, 1, 2, 3]),
            Some(Message::CallMeMaybe {
                endpoints: Vec::new()
            })
        );
        assert_eq!(Message::parse(&[4, 0, 0, 0]), None, "relay messages");
        assert_eq!(Message::parse(&[2, 0, 1]), None, "short pong");
    }

    #[test]
    fn sealed_packets_open_only_for_the_receiver() {
        let (a, b, c) = (
            PrivateKey::generate(),
            PrivateKey::generate(),
            PrivateKey::generate(),
        );
        let (a_pub, b_pub) = (DiscoPublic::of(&a), DiscoPublic::of(&b));
        let message = Message::CallMeMaybe {
            endpoints: vec!["198.51.100.7:41641".parse().unwrap()],
        };
        let packet = seal(&shared_box(&a, &b_pub).unwrap(), &a_pub, &message);
        assert!(looks_like_disco(&packet));
        assert_eq!(sender(&packet), Some(a_pub));
        assert_eq!(
            open(&shared_box(&b, &a_pub).unwrap(), &packet),
            Some(message)
        );
        assert_eq!(open(&shared_box(&c, &a_pub).unwrap(), &packet), None);
        let mut forged = packet.clone();
        *forged.last_mut().unwrap() ^= 1;
        assert_eq!(open(&shared_box(&b, &a_pub).unwrap(), &forged), None);
        assert!(!looks_like_disco(&packet[..HEADER_LEN - 1]));
    }
}
