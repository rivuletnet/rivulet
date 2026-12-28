//! Pings of tailnet peers, as `tailscale ping` and the control server's
//! `PingRequest` do them (Go's `wgengine.Engine.Ping`):
//!
//! - **disco**: a disco ping over the direct path and DERP at once (the
//!   path layer, [`crate::node::Node::disco_ping`]); it shows how the peer is
//!   reached, not whether WireGuard works.
//! - **TSMP**: Tailscale's own message protocol (IP protocol 99) inside the
//!   tunnel: `p` and 8 bytes, answered with `o`, the same 8 bytes and the
//!   peer's peerAPI port. Proves the WireGuard session.
//! - **ICMP**: an echo request inside the tunnel.
//! - **peerAPI**: an HTTP request to the peer's peerAPI.
//!
//! [`Replies`] sits where packets from the tailnet arrive, before the
//! filter: it takes the replies pings wait for, and answers TSMP pings to
//! this node, as Go's `tstun.Wrapper` does.
//!
//! TSMP also carries the disco key advertisement (capability version 144):
//! `a` and the sender's 32-byte disco key, sent first on each new WireGuard
//! session so a peer learns a restarted node's disco key before the
//! control server says so.
use crate::tailcfg::RegionId;
use rivulet_core::component::BoxFuture;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::oneshot;

/// IP protocol number of TSMP.
pub(crate) const TSMP: u8 = 99;
const TSMP_PING: u8 = b'p';
const TSMP_PONG: u8 = b'o';
const TSMP_DISCO_KEY: u8 = b'a';
const ICMP: u8 = 1;
const ICMPV6: u8 = 58;
const TTL: u8 = 64;
/// How long a ping waits for its answer.
pub(crate) const PING_TIMEOUT: Duration = Duration::from_secs(10);

/// What kind of ping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PingKind {
    Disco,
    Tsmp,
    Icmp,
    PeerApi,
}

impl PingKind {
    /// The kind a `PingRequest.Types` entry names.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "disco" => Some(Self::Disco),
            "TSMP" | "tsmp" => Some(Self::Tsmp),
            "ICMP" | "icmp" => Some(Self::Icmp),
            "peerapi" => Some(Self::PeerApi),
            _ => None,
        }
    }

    /// The name `PingResponse.Type` uses.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Disco => "disco",
            Self::Tsmp => "TSMP",
            Self::Icmp => "ICMP",
            Self::PeerApi => "peerapi",
        }
    }
}

/// A ping's answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PingResult {
    pub(crate) latency: Duration,
    /// The tailnet address of the peer that answered (for an address of
    /// a subnet it routes, not the address pinged).
    pub(crate) node_ip: Option<IpAddr>,
    /// The peer's MagicDNS name.
    pub(crate) node_name: String,
    /// The direct address a disco pong came from.
    pub(crate) endpoint: Option<SocketAddr>,
    /// The DERP region a disco pong came over.
    pub(crate) derp_region: Option<RegionId>,
    /// The peer's peerAPI port, from a TSMP pong or the peerAPI ping.
    pub(crate) peerapi_port: Option<u16>,
}

impl PingResult {
    /// The JSON of Go's `tailcfg.PingResponse` for this result.
    pub(crate) fn response(
        &self,
        kind: PingKind,
        ip: IpAddr,
        region_code: Option<&str>,
    ) -> serde_json::Value {
        let mut out = serde_json::json!({
            "Type": kind.name(),
            "IP": ip.to_string(),
            "LatencySeconds": self.latency.as_secs_f64(),
        });
        if let Some(node_ip) = self.node_ip {
            out["NodeIP"] = node_ip.to_string().into();
        }
        if !self.node_name.is_empty() {
            out["NodeName"] = self.node_name.clone().into();
        }
        if let Some(endpoint) = self.endpoint {
            out["Endpoint"] = endpoint.to_string().into();
        }
        if let Some(region) = self.derp_region {
            out["DERPRegionID"] = region.into();
            if let Some(code) = region_code {
                out["DERPRegionCode"] = code.into();
            }
        }
        if let Some(port) = self.peerapi_port {
            out["PeerAPIPort"] = port.into();
        }
        out
    }
}

/// Pings peers; the endpoint does it, the node asks it to for the control
/// server.
pub(crate) trait Pinger: Send + Sync {
    /// Pings the peer that owns `ip` (its address or a subnet it routes).
    fn ping(&self, ip: IpAddr, kind: PingKind) -> BoxFuture<'_, Result<PingResult, String>>;
}

/// What the replies pings wait for are matched by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Awaited {
    Tsmp([u8; 8]),
    /// Echo identifier and sequence number, and the address pinged.
    Echo(u16, u16, IpAddr),
}

/// What became of a packet from the tailnet.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Inbound {
    /// Not for the pinger: on to the filter.
    Pass,
    /// A reply a ping waited for.
    Taken,
    /// A TSMP ping to this node: send this pong back.
    Answer(Vec<u8>),
}

/// The replies pings wait for, and this node's peerAPI ports for its own
/// TSMP pongs.
#[derive(Default)]
pub(crate) struct Replies {
    waiting: Mutex<HashMap<Awaited, oneshot::Sender<Option<u16>>>>,
    peerapi: Mutex<(u16, u16)>,
}

impl Replies {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Awaited, oneshot::Sender<Option<u16>>>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// This node's peerAPI ports (IPv4, IPv6), which its TSMP pongs carry.
    pub(crate) fn set_peerapi_ports(&self, ports: (u16, u16)) {
        *self.peerapi.lock().unwrap_or_else(|e| e.into_inner()) = ports;
    }

    /// A TSMP ping from `src` to `dst`, and the pong it waits for (which
    /// carries the peer's peerAPI port, when it has one).
    pub(crate) fn tsmp(
        &self,
        src: IpAddr,
        dst: IpAddr,
    ) -> Option<(Vec<u8>, oneshot::Receiver<Option<u16>>)> {
        let mut data = [0; 8];
        rivulet_tls::crypto::random(&mut data);
        let mut payload = vec![TSMP_PING];
        payload.extend_from_slice(&data);
        let packet = ip_packet(src, dst, TSMP, &payload)?;
        let (tx, rx) = oneshot::channel();
        self.lock().insert(Awaited::Tsmp(data), tx);
        Some((packet, rx))
    }

    /// An echo request from `src` to `dst`, and the reply it waits for.
    pub(crate) fn echo(
        &self,
        src: IpAddr,
        dst: IpAddr,
    ) -> Option<(Vec<u8>, oneshot::Receiver<Option<u16>>)> {
        let id = rivulet_tls::crypto::random_u64() as u16;
        let seq: u16 = 1;
        let mut icmp = vec![0; 8 + 8];
        icmp[0] = if dst.is_ipv4() { 8 } else { 128 };
        icmp[4..6].copy_from_slice(&id.to_be_bytes());
        icmp[6..8].copy_from_slice(&seq.to_be_bytes());
        icmp[8..16].copy_from_slice(b"rivulet!");
        let protocol = if dst.is_ipv4() { ICMP } else { ICMPV6 };
        let sum = if dst.is_ipv4() {
            rivulet_netstack::checksum::checksum(&icmp)
        } else {
            let mut sum =
                rivulet_netstack::checksum::pseudo_header(src, dst, ICMPV6, icmp.len() as u32);
            sum.add(&icmp);
            sum.finish()
        };
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        let packet = ip_packet(src, dst, protocol, &icmp)?;
        let (tx, rx) = oneshot::channel();
        self.lock().insert(Awaited::Echo(id, seq, dst), tx);
        Some((packet, rx))
    }

    /// Drops what a ping that gave up waited for.
    pub(crate) fn forget_closed(&self) {
        self.lock().retain(|_, tx| !tx.is_closed());
    }

    /// Looks at a packet from the tailnet (before the filter).
    pub(crate) fn inbound(&self, packet: &[u8], local: impl Fn(IpAddr) -> bool) -> Inbound {
        let Some(ip) = Ip::parse(packet) else {
            return Inbound::Pass;
        };
        let payload = &packet[ip.header..ip.end];
        match ip.protocol {
            TSMP if payload.first() == Some(&TSMP_PONG) && payload.len() >= 9 => {
                let data: [u8; 8] = payload[1..9].try_into().expect("8 bytes");
                let port = (payload.len() >= 11)
                    .then(|| u16::from_be_bytes([payload[9], payload[10]]))
                    .filter(|p| *p != 0);
                match self.lock().remove(&Awaited::Tsmp(data)) {
                    Some(tx) => {
                        let _ = tx.send(port);
                        Inbound::Taken
                    }
                    None => Inbound::Taken,
                }
            }
            TSMP if payload.first() == Some(&TSMP_PING) && payload.len() >= 9 => {
                if !local(ip.dst) {
                    return Inbound::Taken;
                }
                let ports = *self.peerapi.lock().unwrap_or_else(|e| e.into_inner());
                let port = if ip.dst.is_ipv4() { ports.0 } else { ports.1 };
                let mut pong = vec![TSMP_PONG];
                pong.extend_from_slice(&payload[1..9]);
                pong.extend_from_slice(&port.to_be_bytes());
                ip_packet(ip.dst, ip.src, TSMP, &pong).map_or(Inbound::Taken, Inbound::Answer)
            }
            // Other TSMP messages (rejected connections, disco keys) are
            // of no use here.
            TSMP => Inbound::Taken,
            ICMP | ICMPV6 if payload.len() >= 8 => {
                let reply = if ip.protocol == ICMP { 0 } else { 129 };
                if payload[0] != reply || payload[1] != 0 {
                    return Inbound::Pass;
                }
                let id = u16::from_be_bytes([payload[4], payload[5]]);
                let seq = u16::from_be_bytes([payload[6], payload[7]]);
                match self.lock().remove(&Awaited::Echo(id, seq, ip.src)) {
                    Some(tx) => {
                        let _ = tx.send(None);
                        Inbound::Taken
                    }
                    None => Inbound::Pass,
                }
            }
            _ => Inbound::Pass,
        }
    }
}

/// The TSMP disco key advertisement from `src` to `dst` (the same family),
/// Go's `packet.TSMPDiscoKeyAdvertisement`.
pub(crate) fn disco_key_advertisement(
    src: IpAddr,
    dst: IpAddr,
    key: &crate::key::DiscoPublic,
) -> Option<Vec<u8>> {
    let mut payload = vec![TSMP_DISCO_KEY];
    payload.extend_from_slice(&key.0);
    ip_packet(src, dst, TSMP, &payload)
}

/// The disco key a TSMP disco key advertisement carries (possibly the
/// zero key, which says nothing); `None` for any other packet.
pub(crate) fn advertised_disco_key(packet: &[u8]) -> Option<crate::key::DiscoPublic> {
    let ip = Ip::parse(packet)?;
    let payload = &packet[ip.header..ip.end];
    if ip.protocol != TSMP || payload.first() != Some(&TSMP_DISCO_KEY) {
        return None;
    }
    Some(crate::key::DiscoPublic(
        payload.get(1..33)?.try_into().expect("32 bytes"),
    ))
}

/// The parts of an IP header the pinger reads.
struct Ip {
    src: IpAddr,
    dst: IpAddr,
    protocol: u8,
    header: usize,
    end: usize,
}

impl Ip {
    fn parse(packet: &[u8]) -> Option<Self> {
        match *packet.first()? >> 4 {
            4 if packet.len() >= 20 => {
                let header = usize::from(packet[0] & 0x0f) * 4;
                let end = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
                let fragment = u16::from_be_bytes([packet[6], packet[7]]) & 0x3fff;
                if header < 20 || end < header || end > packet.len() || fragment != 0 {
                    return None;
                }
                let v4 = |at: usize| {
                    IpAddr::from(<[u8; 4]>::try_from(&packet[at..at + 4]).expect("4 bytes"))
                };
                Some(Self {
                    src: v4(12),
                    dst: v4(16),
                    protocol: packet[9],
                    header,
                    end,
                })
            }
            6 if packet.len() >= 40 => {
                let end = 40 + usize::from(u16::from_be_bytes([packet[4], packet[5]]));
                if end > packet.len() {
                    return None;
                }
                let v6 = |at: usize| {
                    IpAddr::from(<[u8; 16]>::try_from(&packet[at..at + 16]).expect("16 bytes"))
                };
                Some(Self {
                    src: v6(8),
                    dst: v6(24),
                    protocol: packet[6],
                    header: 40,
                    end,
                })
            }
            _ => None,
        }
    }
}

/// An IP packet from `src` to `dst` (the same family) carrying `payload`.
fn ip_packet(src: IpAddr, dst: IpAddr, protocol: u8, payload: &[u8]) -> Option<Vec<u8>> {
    match (src, dst) {
        (IpAddr::V4(src), IpAddr::V4(dst)) => {
            let total = u16::try_from(20 + payload.len()).ok()?;
            let mut packet = vec![0; 20];
            packet[0] = 0x45;
            packet[2..4].copy_from_slice(&total.to_be_bytes());
            packet[4..6].copy_from_slice(&(rivulet_tls::crypto::random_u64() as u16).to_be_bytes());
            packet[8] = TTL;
            packet[9] = protocol;
            packet[12..16].copy_from_slice(&src.octets());
            packet[16..20].copy_from_slice(&dst.octets());
            let sum = rivulet_netstack::checksum::checksum(&packet);
            packet[10..12].copy_from_slice(&sum.to_be_bytes());
            packet.extend_from_slice(payload);
            Some(packet)
        }
        (IpAddr::V6(src), IpAddr::V6(dst)) => {
            let length = u16::try_from(payload.len()).ok()?;
            let mut packet = vec![0; 40];
            packet[0] = 0x60;
            packet[4..6].copy_from_slice(&length.to_be_bytes());
            packet[6] = protocol;
            packet[7] = TTL;
            packet[8..24].copy_from_slice(&src.octets());
            packet[24..40].copy_from_slice(&dst.octets());
            packet.extend_from_slice(payload);
            Some(packet)
        }
        _ => None,
    }
}

/// The answer to a c2n ("control to node") request: the HTTP request the
/// control server sent in a `PingRequest`, answered with a whole HTTP
/// response. Only `/echo` (the body back, Go's test handler) is served; the
/// others (Go's debug, log and update handlers) concern tailscaled itself
/// and get 404.
pub(crate) fn c2n(request: &[u8]) -> Vec<u8> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut parsed = httparse::Request::new(&mut headers);
    let (status, body): (&str, Vec<u8>) = match parsed.parse(request) {
        Ok(httparse::Status::Complete(head)) => {
            let path = parsed.path.unwrap_or("/");
            let path = path.split('?').next().unwrap_or(path);
            let length = parsed
                .headers
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                .and_then(|h| {
                    std::str::from_utf8(h.value)
                        .ok()?
                        .trim()
                        .parse::<usize>()
                        .ok()
                });
            let rest = &request[head..];
            let body = length.map_or(rest, |n| &rest[..n.min(rest.len())]);
            match path {
                "/echo" => ("200 OK", body.to_vec()),
                _ => ("404 Not Found", b"unknown c2n path\n".to_vec()),
            }
        }
        _ => ("400 Bad Request", b"bad c2n request\n".to_vec()),
    };
    let mut out = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n", body.len());
    out.push_str("Content-Type: text/plain; charset=utf-8\r\n\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disco_key_advertisements_match_go() {
        // Go's `TestTSMPDiscoKeyAdvertisementMarshal`.
        let key = crate::key::DiscoPublic([b'a'; 32]);
        let hex = |s: &str| {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect::<Vec<u8>>()
        };
        let mut v4 = hex("45000035000000004063705d");
        v4.extend([1, 2, 3, 4, 4, 3, 2, 1, b'a']);
        v4.extend([b'a'; 32]);
        let src6: IpAddr = "2001:db8::1".parse().unwrap();
        let dst6: IpAddr = "2001:db8::2".parse().unwrap();
        let mut v6 = hex("6000000000216340");
        for ip in [src6, dst6] {
            let IpAddr::V6(ip) = ip else { unreachable!() };
            v6.extend(ip.octets());
        }
        v6.push(b'a');
        v6.extend([b'a'; 32]);
        assert_eq!(advertised_disco_key(&v4), Some(key));
        assert_eq!(advertised_disco_key(&v6), Some(key));
        let ours = disco_key_advertisement(src6, dst6, &key).unwrap();
        assert_eq!(ours, v6);
        let ours = disco_key_advertisement([1, 2, 3, 4].into(), [4, 3, 2, 1].into(), &key).unwrap();
        assert_eq!((ours.len(), &ours[12..]), (v4.len(), &v4[12..]));
        assert_eq!(advertised_disco_key(&ours), Some(key));
        // A TSMP ping is not one.
        let ping = ip_packet([1, 2, 3, 4].into(), [4, 3, 2, 1].into(), TSMP, b"p01234567");
        assert_eq!(advertised_disco_key(&ping.unwrap()), None);
    }

    #[test]
    fn tsmp_round_trip() {
        let me: IpAddr = "100.64.0.1".parse().unwrap();
        let peer: IpAddr = "100.64.0.2".parse().unwrap();
        let ours = Replies::default();
        let theirs = Replies::default();
        theirs.set_peerapi_ports((40123, 40124));
        let (ping, mut pong) = ours.tsmp(me, peer).unwrap();
        assert_eq!(ping[9], TSMP);
        assert!(rivulet_netstack::checksum::verify(&ping[..20]));
        // Not for the peer's own address: no answer.
        assert_eq!(theirs.inbound(&ping, |_| false), Inbound::Taken);
        let Inbound::Answer(answer) = theirs.inbound(&ping, |ip| ip == peer) else {
            panic!("a pong");
        };
        assert_eq!(&answer[12..16], &[100, 64, 0, 2]);
        assert_eq!(&answer[16..20], &[100, 64, 0, 1]);
        assert_eq!(answer[20], b'o');
        assert_eq!(answer[21..29], ping[21..29]);
        assert_eq!(ours.inbound(&answer, |_| false), Inbound::Taken);
        assert_eq!(pong.try_recv(), Ok(Some(40123)));
    }

    #[test]
    fn echo_replies_are_taken() {
        for (me, peer) in [
            ("100.64.0.1", "100.64.0.2"),
            ("fd7a:115c:a1e0::1", "fd7a:115c:a1e0::2"),
        ] {
            let (me, peer): (IpAddr, IpAddr) = (me.parse().unwrap(), peer.parse().unwrap());
            let ours = Replies::default();
            let (request, mut reply) = ours.echo(me, peer).unwrap();
            // The peer's stack answers with rivulet_wireguard::echo::reply.
            let answer = rivulet_wireguard::echo::reply(&request).expect("a valid echo request");
            assert_eq!(ours.inbound(&answer, |_| true), Inbound::Taken, "{peer}");
            assert_eq!(reply.try_recv(), Ok(None));
            // A second copy is no longer awaited: on to the filter.
            assert_eq!(ours.inbound(&answer, |_| true), Inbound::Pass);
            // Requests pass as before.
            assert_eq!(ours.inbound(&request, |_| true), Inbound::Pass);
        }
    }

    #[test]
    fn responses_for_the_control_server() {
        let result = PingResult {
            latency: Duration::from_millis(12),
            node_ip: Some("100.64.0.2".parse().unwrap()),
            node_name: "peer.tailnet.test".into(),
            derp_region: Some(999),
            ..PingResult::default()
        };
        let json = result.response(PingKind::Disco, "100.64.0.2".parse().unwrap(), Some("hs"));
        assert_eq!(
            json,
            serde_json::json!({"Type": "disco", "IP": "100.64.0.2", "LatencySeconds": 0.012,
                               "NodeIP": "100.64.0.2", "NodeName": "peer.tailnet.test",
                               "DERPRegionID": 999, "DERPRegionCode": "hs"})
        );
        assert_eq!(PingKind::parse("TSMP"), Some(PingKind::Tsmp));
        assert_eq!(PingKind::parse("bogus"), None);
    }

    #[test]
    fn c2n_echo() {
        let answer = c2n(b"POST /echo HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhello");
        let text = String::from_utf8(answer).unwrap();
        assert!(
            text.starts_with("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n"),
            "{text}"
        );
        assert!(text.ends_with("\r\n\r\nhello"), "{text}");
        let missing = String::from_utf8(c2n(b"GET /debug/goroutines HTTP/1.1\r\n\r\n")).unwrap();
        assert!(missing.starts_with("HTTP/1.1 404 "), "{missing}");
        assert!(
            String::from_utf8(c2n(b"nonsense"))
                .unwrap()
                .starts_with("HTTP/1.1 400 ")
        );
    }
}
