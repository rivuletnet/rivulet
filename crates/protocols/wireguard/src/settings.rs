//! Settings of the `wireguard` endpoint, field for field like sing-box's.
//! sing-box fields of features Rivulet does not have are accepted only at
//! their defaults, so a configuration never silently loses a feature
//! (`docs/reference/config/index.md` says why each one is missing).
use base64ct::{Base64, Encoding};
use ipnet::IpNet;
use rivulet_core::component::SettingsError;
use rivulet_wireguard::{PrivateKey, PublicKey};
use serde::Deserialize;
use std::{net::IpAddr, time::Duration};

/// The MTU when `mtu` is not set, as in sing-box.
pub const DEFAULT_MTU: usize = 1408;
/// How long a UDP session through the endpoint lives without traffic when
/// `udp_timeout` is not set, as in sing-box.
pub const DEFAULT_UDP_TIMEOUT: Duration = Duration::from_secs(300);
/// The smallest MTU accepted: IPv6's minimum.
const MIN_MTU: u32 = 1280;
/// The largest: a WireGuard datagram must fit in 65535 bytes of UDP.
const MAX_MTU: u32 = 65_000;

#[derive(Deserialize)]
#[serde(untagged)]
enum RawReserved {
    Bytes(Vec<u8>),
    Base64(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPeer {
    address: Option<String>,
    port: Option<u16>,
    public_key: String,
    pre_shared_key: Option<String>,
    #[serde(default)]
    allowed_ips: Vec<String>,
    persistent_keepalive_interval: Option<u64>,
    reserved: Option<RawReserved>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    address: Vec<String>,
    #[serde(default)]
    private_key: String,
    mtu: Option<u32>,
    listen_port: Option<u16>,
    #[serde(default)]
    peers: Vec<RawPeer>,
    udp_timeout: Option<String>,
    // sing-box fields of features Rivulet does not have.
    system: Option<bool>,
    name: Option<String>,
    workers: Option<u32>,
    on_demand: Option<bool>,
}

/// Where a peer is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerAddress {
    /// An address.
    Ip(IpAddr),
    /// A host name, resolved when the endpoint starts and whenever the
    /// network changes.
    Name(String),
}

/// A peer of the endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    /// Where the peer is reached; without one the peer must make contact
    /// first (and is then reached where it was last heard from).
    pub endpoint: Option<(PeerAddress, u16)>,
    /// The peer's public key.
    pub public_key: PublicKey,
    /// The pre-shared key.
    pub preshared_key: Option<[u8; 32]>,
    /// Destinations routed to the peer, and the sources accepted from it.
    pub allowed_ips: Vec<IpNet>,
    /// The persistent keep-alive.
    pub persistent_keepalive: Option<Duration>,
    /// The reserved bytes of its messages (WARP's client ID).
    pub reserved: [u8; 3],
}

/// Validated settings of a `wireguard` endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The endpoint's addresses with their prefixes.
    pub address: Vec<IpNet>,
    /// The private key's bytes.
    pub private_key: [u8; 32],
    /// The MTU of the tunnel's packets.
    pub mtu: usize,
    /// The UDP port to listen on; 0 for an ephemeral one.
    pub listen_port: u16,
    /// The peers.
    pub peers: Vec<Peer>,
    /// How long a UDP session lives without traffic.
    pub udp_timeout: Duration,
}

impl Settings {
    /// The private key.
    pub fn private_key(&self) -> PrivateKey {
        PrivateKey::from_bytes(self.private_key)
    }
    /// The endpoint's own addresses.
    pub fn locals(&self) -> Vec<IpAddr> {
        self.address.iter().map(IpNet::addr).collect()
    }
}

/// Parses a duration such as `90s`, `5m` or `1h` (also `ms`).
fn duration(s: &str) -> Option<Duration> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = s.split_at(split);
    let n: u64 = number.parse().ok()?;
    Some(match unit {
        "ms" => Duration::from_millis(n),
        "s" => Duration::from_secs(n),
        "m" => Duration::from_secs(n.checked_mul(60)?),
        "h" => Duration::from_secs(n.checked_mul(3600)?),
        _ => return None,
    })
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

fn key32(text: &str) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    match Base64::decode(text.trim(), &mut out) {
        Ok(bytes) if bytes.len() == 32 => Some(out),
        _ => None,
    }
}

impl Settings {
    /// Parses the endpoint's protocol fields (without `type`, `tag` and
    /// `detour`).
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        let raw: Raw = serde_path_to_error::deserialize(value).map_err(|issue| {
            use serde_path_to_error::Segment;
            let mut path = String::new();
            for segment in issue.path().iter() {
                match segment {
                    Segment::Seq { index } => path.push_str(&format!("/{index}")),
                    Segment::Map { key } => {
                        path.push('/');
                        path.push_str(&key.replace('~', "~0").replace('/', "~1"));
                    }
                    _ => break,
                }
            }
            vec![error(&path, issue.inner().to_string())]
        })?;
        let mut errors = Vec::new();
        let unsupported = [
            ("system", raw.system == Some(true)),
            ("name", raw.name.as_ref().is_some_and(|s| !s.is_empty())),
            ("on_demand", raw.on_demand == Some(true)),
        ];
        for (field, set) in unsupported {
            if set {
                errors.push(error(&format!("/{field}"), "not supported"));
            }
        }
        // `workers` only tunes how sing-box spreads the work: any value is
        // accepted and none changes anything here.
        let _ = raw.workers;
        let private_key = key32(&raw.private_key).unwrap_or_else(|| {
            errors.push(error(
                "/private_key",
                "expected a base64 key as `wg genkey` writes it",
            ));
            [0; 32]
        });
        let mut address = Vec::new();
        for (i, text) in raw.address.iter().enumerate() {
            let parsed = text
                .parse::<IpNet>()
                .or_else(|_| text.parse::<IpAddr>().map(IpNet::from));
            match parsed {
                Ok(net) => address.push(net),
                Err(_) => errors.push(error(
                    &format!("/address/{i}"),
                    "expected an address with its prefix, such as 10.0.0.2/32",
                )),
            }
        }
        if raw.address.is_empty() {
            errors.push(error("/address", "the endpoint needs an address"));
        }
        let mtu = match raw.mtu {
            None | Some(0) => DEFAULT_MTU,
            Some(mtu) if (MIN_MTU..=MAX_MTU).contains(&mtu) => mtu as usize,
            Some(_) => {
                errors.push(error("/mtu", format!("expected {MIN_MTU} to {MAX_MTU}")));
                DEFAULT_MTU
            }
        };
        let udp_timeout = match raw.udp_timeout.as_deref().filter(|s| !s.is_empty()) {
            None => DEFAULT_UDP_TIMEOUT,
            Some(text) => duration(text).filter(|d| !d.is_zero()).unwrap_or_else(|| {
                errors.push(error(
                    "/udp_timeout",
                    "expected a positive duration such as 5m",
                ));
                DEFAULT_UDP_TIMEOUT
            }),
        };
        if raw.peers.is_empty() {
            errors.push(error("/peers", "the endpoint needs at least one peer"));
        }
        let mut peers = Vec::new();
        for (i, p) in raw.peers.into_iter().enumerate() {
            let at = |field: &str| format!("/peers/{i}/{field}");
            let public_key = p.public_key.parse::<PublicKey>().unwrap_or_else(|_| {
                errors.push(error(&at("public_key"), "expected a base64 key"));
                PublicKey::default()
            });
            let preshared_key = p
                .pre_shared_key
                .as_deref()
                .filter(|s| !s.is_empty())
                .and_then(|text| {
                    let key = key32(text);
                    if key.is_none() {
                        errors.push(error(
                            &at("pre_shared_key"),
                            "expected a base64 key as `wg genpsk` writes it",
                        ));
                    }
                    key
                });
            let endpoint = match (p.address.as_deref().filter(|s| !s.is_empty()), p.port) {
                (None, None) => None,
                (Some(host), Some(port)) if port != 0 => {
                    let host = host.trim_start_matches('[').trim_end_matches(']');
                    Some(match host.parse::<IpAddr>() {
                        Ok(ip) => (PeerAddress::Ip(ip), port),
                        Err(_) => (PeerAddress::Name(host.to_owned()), port),
                    })
                }
                (Some(_), _) => {
                    errors.push(error(&at("port"), "a peer's address needs a port"));
                    None
                }
                (None, Some(_)) => {
                    errors.push(error(&at("address"), "a peer's port needs an address"));
                    None
                }
            };
            let mut allowed_ips = Vec::new();
            for (j, text) in p.allowed_ips.iter().enumerate() {
                match text.parse::<IpNet>() {
                    Ok(net) => allowed_ips.push(net.trunc()),
                    Err(_) => errors.push(error(
                        &format!("/peers/{i}/allowed_ips/{j}"),
                        "expected a prefix such as 0.0.0.0/0",
                    )),
                }
            }
            if p.allowed_ips.is_empty() {
                errors.push(error(&at("allowed_ips"), "the peer needs allowed IPs"));
            }
            let reserved = match p.reserved {
                None => [0; 3],
                Some(RawReserved::Bytes(bytes)) => <[u8; 3]>::try_from(bytes.as_slice())
                    .unwrap_or_else(|_| {
                        errors.push(error(&at("reserved"), "expected three bytes"));
                        [0; 3]
                    }),
                Some(RawReserved::Base64(text)) => {
                    let mut out = [0; 3];
                    match Base64::decode(text.trim(), &mut out) {
                        Ok(bytes) if bytes.len() == 3 => out,
                        _ => {
                            errors.push(error(&at("reserved"), "expected three bytes"));
                            [0; 3]
                        }
                    }
                }
            };
            peers.push(Peer {
                endpoint,
                public_key,
                preshared_key,
                allowed_ips,
                persistent_keepalive: p
                    .persistent_keepalive_interval
                    .filter(|s| *s > 0)
                    .map(Duration::from_secs),
                reserved,
            });
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            address,
            private_key,
            mtu,
            listen_port: raw.listen_port.unwrap_or(0),
            peers,
            udp_timeout,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PEER: &str = "HIgo9xNzJMWLKASShiTqIybxZ0U3wGLiUeJ1PKf8ykw=";

    #[test]
    fn a_sing_box_endpoint_reads() {
        let s = Settings::from_json(&json!({
            "system": false,
            "name": "",
            "mtu": 1280,
            "address": ["172.16.0.2/32", "2606:4700:110:8a36::2/128"],
            "private_key": KEY,
            "listen_port": 10000,
            "workers": 4,
            "udp_timeout": "1m",
            "peers": [{
                "address": "engage.cloudflareclient.com",
                "port": 2408,
                "public_key": PEER,
                "allowed_ips": ["0.0.0.0/0", "::/0"],
                "persistent_keepalive_interval": 25,
                "reserved": [1, 2, 3]
            }, {
                "public_key": PEER,
                "pre_shared_key": KEY,
                "allowed_ips": ["10.0.0.0/24"],
                "reserved": "AQID"
            }]
        }))
        .unwrap();
        assert_eq!(s.mtu, 1280);
        assert_eq!(s.listen_port, 10000);
        assert_eq!(s.udp_timeout, Duration::from_secs(60));
        assert_eq!(
            s.locals(),
            [
                "172.16.0.2".parse::<IpAddr>().unwrap(),
                "2606:4700:110:8a36::2".parse().unwrap()
            ]
        );
        let warp = &s.peers[0];
        assert_eq!(
            warp.endpoint,
            Some((
                PeerAddress::Name("engage.cloudflareclient.com".into()),
                2408
            ))
        );
        assert_eq!(warp.public_key.to_string(), PEER);
        assert_eq!(warp.persistent_keepalive, Some(Duration::from_secs(25)));
        assert_eq!(warp.reserved, [1, 2, 3]);
        let other = &s.peers[1];
        assert_eq!(other.endpoint, None);
        assert!(other.preshared_key.is_some());
        assert_eq!(
            other.reserved,
            [1, 2, 3],
            "base64 as older sing-box wrote it"
        );
    }

    #[test]
    fn defaults_and_errors() {
        let minimal = json!({
            "address": ["10.0.0.2"],
            "private_key": KEY,
            "peers": [{"address": "192.0.2.1", "port": 51820, "public_key": PEER, "allowed_ips": ["0.0.0.0/0"]}]
        });
        let s = Settings::from_json(&minimal).unwrap();
        assert_eq!(
            (s.mtu, s.listen_port, s.udp_timeout),
            (DEFAULT_MTU, 0, DEFAULT_UDP_TIMEOUT)
        );
        assert_eq!(s.address, ["10.0.0.2/32".parse::<IpNet>().unwrap()]);
        let errors = Settings::from_json(&json!({
            "system": true,
            "address": ["nope"],
            "private_key": "short",
            "mtu": 100,
            "peers": [{"address": "192.0.2.1", "public_key": "x", "allowed_ips": []}]
        }))
        .unwrap_err();
        let paths: Vec<&str> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/system",
                "/private_key",
                "/address/0",
                "/mtu",
                "/peers/0/public_key",
                "/peers/0/port",
                "/peers/0/allowed_ips"
            ]
        );
    }
}
