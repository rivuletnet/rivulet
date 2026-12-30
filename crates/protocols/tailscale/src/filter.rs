//! What peers may send to this node: answers to connections it opened,
//! and new connections the tailnet's ACL allows.
//!
//! The ACL comes from the network map (`PacketFilter` and the named
//! `PacketFilters`), as Go's `tailcfg.FilterRule`: a packet passes when its
//! protocol is listed (TCP, UDP, ICMP and ICMPv6 by default), its source is
//! in `SrcIPs` and its destination address and port in one of `DstPorts`.
//! Answers pass whatever the ACL says, as in Tailscale's own filter: the
//! node tracks the connections it opens and lets their return traffic in.
//! New connections are for this node's addresses, or for the subnets it
//! routes for the tailnet (and anything outside the tailnet when it is an
//! exit node); others are dropped before the ACL is asked.
use ipnet::IpNet;
use std::{
    collections::{BTreeSet, HashMap},
    net::IpAddr,
    time::{Duration, Instant},
};

const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMP: u8 = 1;
const ICMPV6: u8 = 58;
const DEFAULT_PROTOCOLS: [u8; 4] = [TCP, UDP, ICMP, ICMPV6];
/// Tracked connections idle this long are forgotten.
const TRACK_IDLE: Duration = Duration::from_secs(300);
/// Tracked connections at most; the least recently used ones go first.
const TRACK_LIMIT: usize = 16_384;

/// The parts of an IP packet the filter looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) protocol: u8,
    pub(crate) source: IpAddr,
    pub(crate) destination: IpAddr,
    /// Ports for TCP and UDP; ICMP type and code otherwise.
    pub(crate) source_port: u16,
    pub(crate) destination_port: u16,
    /// Offset of the transport header.
    transport: usize,
}

impl Header {
    /// Parses the IP and transport headers. IPv6 extension headers are not
    /// followed: such packets show the extension's number as protocol.
    pub(crate) fn parse(packet: &[u8]) -> Option<Self> {
        let (protocol, source, destination, transport): (u8, IpAddr, IpAddr, usize) =
            match packet.first()? >> 4 {
                4 => {
                    let ihl = usize::from(packet[0] & 0x0f) * 4;
                    if ihl < 20 || packet.len() < ihl {
                        return None;
                    }
                    let src: [u8; 4] = packet[12..16].try_into().ok()?;
                    let dst: [u8; 4] = packet[16..20].try_into().ok()?;
                    // Later fragments carry no transport header.
                    let offset = u16::from_be_bytes([packet[6], packet[7]]) & 0x1fff;
                    if offset != 0 {
                        return None;
                    }
                    (packet[9], src.into(), dst.into(), ihl)
                }
                6 => {
                    if packet.len() < 40 {
                        return None;
                    }
                    let src: [u8; 16] = packet[8..24].try_into().ok()?;
                    let dst: [u8; 16] = packet[24..40].try_into().ok()?;
                    (packet[6], src.into(), dst.into(), 40)
                }
                _ => return None,
            };
        let t = packet.get(transport..)?;
        let (source_port, destination_port) = match protocol {
            TCP | UDP => (
                u16::from_be_bytes([*t.first()?, *t.get(1)?]),
                u16::from_be_bytes([*t.get(2)?, *t.get(3)?]),
            ),
            ICMP | ICMPV6 => (u16::from(*t.first()?), u16::from(*t.get(1)?)),
            _ => (0, 0),
        };
        Some(Self {
            protocol,
            source,
            destination,
            source_port,
            destination_port,
            transport,
        })
    }

    /// A TCP connection's first packet from `source` to `destination`
    /// port `port`, for asking the ACL about it.
    pub(crate) fn tcp(source: IpAddr, destination: IpAddr, port: u16) -> Self {
        Self {
            protocol: TCP,
            source,
            destination,
            source_port: 0,
            destination_port: port,
            transport: 0,
        }
    }

    /// For an ICMP or ICMPv6 echo request (`Some(true)`) or reply
    /// (`Some(false)`), its identifier; the packet is `packet`.
    fn echo(&self, packet: &[u8]) -> Option<(bool, u16)> {
        let request = match (self.protocol, self.source_port, self.destination_port) {
            (ICMP, 8, 0) | (ICMPV6, 128, 0) => true,
            (ICMP, 0, 0) | (ICMPV6, 129, 0) => false,
            _ => return None,
        };
        let t = packet.get(self.transport + 4..self.transport + 6)?;
        Some((request, u16::from_be_bytes([t[0], t[1]])))
    }

    fn is_icmp_error(&self) -> bool {
        match self.protocol {
            // Destination unreachable, time exceeded, parameter problem.
            ICMP => matches!(self.source_port, 3 | 11 | 12),
            // Destination unreachable, packet too big, time exceeded,
            // parameter problem.
            ICMPV6 => matches!(self.source_port, 1..=4),
            _ => false,
        }
    }
}

/// One `DstPorts` entry.
#[derive(Clone, Debug, PartialEq)]
struct Destination {
    net: Range,
    ports: (u16, u16),
}

/// An address set: a prefix, a range, or everything.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Range {
    Any,
    Net(IpNet),
    Span(IpAddr, IpAddr),
}

impl Range {
    fn parse(text: &str) -> Option<Self> {
        if text == "*" {
            return Some(Self::Any);
        }
        if let Some((low, high)) = text.split_once('-') {
            let (low, high): (IpAddr, IpAddr) = (low.parse().ok()?, high.parse().ok()?);
            return (low.is_ipv4() == high.is_ipv4() && low <= high)
                .then_some(Self::Span(low, high));
        }
        text.parse::<IpNet>()
            .map(|n| Self::Net(n.trunc()))
            .or_else(|_| text.parse::<IpAddr>().map(|ip| Self::Net(IpNet::from(ip))))
            .ok()
    }
    fn contains(&self, ip: IpAddr) -> bool {
        match self {
            Self::Any => true,
            Self::Net(net) => net.contains(&ip),
            Self::Span(low, high) => low.is_ipv4() == ip.is_ipv4() && *low <= ip && ip <= *high,
        }
    }
}

/// One ACL rule.
#[derive(Clone, Debug, PartialEq)]
struct Rule {
    sources: Vec<Range>,
    destinations: Vec<Destination>,
    protocols: Vec<u8>,
}

/// Capabilities a rule grants sources towards destinations (a rule's
/// `CapGrant`), such as `https://tailscale.com/cap/file-send`.
#[derive(Clone, Debug, PartialEq)]
struct Grant {
    sources: Vec<Range>,
    destinations: Vec<IpNet>,
    caps: Vec<String>,
}

/// The ACL of a network map.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Acl {
    rules: Vec<Rule>,
    grants: Vec<Grant>,
}

impl Acl {
    /// Reads the rules of `PacketFilter` and of every named filter. Entries
    /// this node cannot read are skipped, which can only deny more.
    pub(crate) fn from_netmap(map: &crate::netmap::Netmap) -> Self {
        let mut rules = Vec::new();
        let mut grants = Vec::new();
        for list in map.packet_filters.values() {
            for rule in list.as_array().into_iter().flatten() {
                if let Some(rule) = Self::rule(rule) {
                    rules.push(rule);
                }
                grants.extend(Self::grants(rule));
            }
        }
        Self { rules, grants }
    }

    /// The `CapGrant` entries of a rule.
    fn grants(value: &serde_json::Value) -> Vec<Grant> {
        let sources: Vec<Range> = value
            .get("SrcIPs")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| Range::parse(v.as_str()?))
            .collect();
        if sources.is_empty() {
            return Vec::new();
        }
        value
            .get("CapGrant")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|grant| {
                let destinations: Vec<IpNet> = grant
                    .get("Dsts")?
                    .as_array()?
                    .iter()
                    .filter_map(|d| d.as_str()?.parse::<IpNet>().ok())
                    .collect();
                let mut caps: Vec<String> = grant
                    .get("Caps")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c.as_str().map(str::to_owned))
                    .collect();
                if let Some(map) = grant.get("CapMap").and_then(|v| v.as_object()) {
                    caps.extend(map.keys().cloned());
                }
                (!destinations.is_empty() && !caps.is_empty()).then(|| Grant {
                    sources: sources.clone(),
                    destinations,
                    caps,
                })
            })
            .collect()
    }

    /// Whether the ACL grants `source` the capability `cap` towards
    /// `destination` (Go's `PeerCaps`).
    pub(crate) fn grants_cap(&self, source: IpAddr, destination: IpAddr, cap: &str) -> bool {
        self.grants.iter().any(|g| {
            g.caps.iter().any(|c| c == cap)
                && g.sources.iter().any(|s| s.contains(source))
                && g.destinations.iter().any(|d| d.contains(&destination))
        })
    }

    fn rule(value: &serde_json::Value) -> Option<Rule> {
        let strings = |key: &str| -> Vec<String> {
            value
                .get(key)
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        let sources: Vec<Range> = strings("SrcIPs")
            .iter()
            .filter_map(|s| Range::parse(s))
            .collect();
        let destinations: Vec<Destination> = value
            .get("DstPorts")?
            .as_array()?
            .iter()
            .filter_map(|d| {
                let net = Range::parse(d.get("IP")?.as_str()?)?;
                let ports = d.get("Ports");
                let port = |key| {
                    ports
                        .and_then(|p| p.get(key))
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|p| u16::try_from(p).ok())
                };
                let (first, last) = (port("First").unwrap_or(0), port("Last").unwrap_or(u16::MAX));
                Some(Destination {
                    net,
                    ports: (first, last),
                })
            })
            .collect();
        let protocols: Vec<u8> = match value.get("IPProto").and_then(|v| v.as_array()) {
            Some(list) if !list.is_empty() => list
                .iter()
                .filter_map(|p| p.as_u64().and_then(|p| u8::try_from(p).ok()))
                .collect(),
            _ => DEFAULT_PROTOCOLS.to_vec(),
        };
        (!sources.is_empty() && !destinations.is_empty()).then_some(Rule {
            sources,
            destinations,
            protocols,
        })
    }

    /// Whether the ACL lets `header` in as a new connection.
    pub(crate) fn allows(&self, header: &Header) -> bool {
        let ports_matter = matches!(header.protocol, TCP | UDP);
        self.rules.iter().any(|rule| {
            rule.protocols.contains(&header.protocol)
                && rule.sources.iter().any(|s| s.contains(header.source))
                && rule.destinations.iter().any(|d| {
                    d.net.contains(header.destination)
                        && (!ports_matter
                            || (d.ports.0..=d.ports.1).contains(&header.destination_port))
                })
        })
    }
}

/// A connection by protocol, local and remote address and port.
type Key = (u8, IpAddr, u16, IpAddr, u16);

/// What [`Filter::inbound`] decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// An answer to a connection this node opened.
    Reply,
    /// A new connection the ACL allows.
    Allowed,
    /// Not for one of this node's addresses or the networks it routes.
    NotLocal,
    /// The ACL denies it.
    Denied,
    /// Not a well-formed IP packet.
    Malformed,
}

impl Verdict {
    /// Whether the packet goes on to the stack.
    pub(crate) fn passes(self) -> bool {
        matches!(self, Self::Reply | Self::Allowed)
    }
}

/// Where new connections may go besides this node's own addresses.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Served {
    /// Subnets this node routes for the tailnet.
    pub(crate) routes: Vec<IpNet>,
    /// This node is an exit node: every destination outside `tailnet`.
    pub(crate) exit: bool,
    /// The tailnet's own addresses (peers' and their subnets), which an exit
    /// node does not forward to.
    pub(crate) tailnet: Vec<IpNet>,
}

impl Served {
    fn contains(&self, ip: IpAddr) -> bool {
        self.routes.iter().any(|net| net.contains(&ip))
            || (self.exit && !self.tailnet.iter().any(|net| net.contains(&ip)))
    }
}

/// The ACL plus the connections this node opened.
#[derive(Debug, Default)]
pub(crate) struct Filter {
    acl: Acl,
    locals: Vec<IpAddr>,
    served: Served,
    tracked: HashMap<Key, Instant>,
    // A batch of outgoing packets shares a timestamp and can straddle
    // incoming replies. Evict by timestamp, even for out-of-order touches.
    oldest: BTreeSet<(Instant, Key)>,
    /// The peerAPI's port on this node's IPv4 and IPv6 addresses (0 for
    /// none). The ACL does not apply to it: the peerAPI checks who may do
    /// what itself, as in Go's `tstun`.
    peerapi: (u16, u16),
}

impl Filter {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.tracked.capacity() * size_of::<(Key, Instant)>()
            + self.oldest.len() * size_of::<(Instant, Key)>() * 3 / 2
            + self.locals.capacity() * size_of::<IpAddr>()
    }

    /// Sets the peerAPI's ports.
    pub(crate) fn set_peerapi(&mut self, ports: (u16, u16)) {
        self.peerapi = ports;
    }

    /// The ACL in effect.
    pub(crate) fn acl(&self) -> &Acl {
        &self.acl
    }

    fn is_peerapi(&self, h: &Header) -> bool {
        let port = if h.destination.is_ipv4() {
            self.peerapi.0
        } else {
            self.peerapi.1
        };
        h.protocol == TCP
            && port != 0
            && h.destination_port == port
            && self.locals.contains(&h.destination)
    }

    /// Replaces the ACL and this node's addresses.
    pub(crate) fn update(&mut self, acl: Acl, locals: Vec<IpAddr>) {
        self.acl = acl;
        self.locals = locals;
    }

    /// Replaces what this node routes for the tailnet.
    pub(crate) fn serve(&mut self, served: Served) {
        self.served = served;
    }

    /// Whether `ip` is one of this node's tailnet addresses.
    pub(crate) fn is_local(&self, ip: IpAddr) -> bool {
        self.locals.contains(&ip)
    }

    /// Records a packet this node sends, so its answers get in.
    pub(crate) fn outbound(&mut self, packet: &[u8], now: Instant) {
        let Some(h) = Header::parse(packet) else {
            return;
        };
        let key = match h.echo(packet) {
            // A ping from this node: its replies get in (by identifier).
            Some((true, ident)) => (h.protocol, h.source, ident, h.destination, 0),
            _ if matches!(h.protocol, TCP | UDP) => (
                h.protocol,
                h.source,
                h.source_port,
                h.destination,
                h.destination_port,
            ),
            _ => return,
        };
        if self.tracked.len() == TRACK_LIMIT && !self.tracked.contains_key(&key) {
            // Remove all expired entries, or just the oldest live one.
            while let Some(&(seen, oldest)) = self.oldest.first() {
                if self.tracked.len() < TRACK_LIMIT && now.duration_since(seen) < TRACK_IDLE {
                    break;
                }
                self.oldest.pop_first();
                self.tracked.remove(&oldest);
            }
        }
        if let Some(seen) = self.tracked.insert(key, now) {
            if seen == now {
                return;
            }
            self.oldest.remove(&(seen, key));
        }
        self.oldest.insert((now, key));
    }

    fn tracked(&mut self, key: &Key, now: Instant) -> bool {
        let Some(seen) = self.tracked.get_mut(key) else {
            return false;
        };
        if *seen == now {
            return true;
        }
        self.oldest.remove(&(*seen, *key));
        if now.duration_since(*seen) >= TRACK_IDLE {
            self.tracked.remove(key);
            return false;
        }
        *seen = now;
        self.oldest.insert((now, *key));
        true
    }

    /// Decides about a packet a peer sent.
    pub(crate) fn inbound(&mut self, packet: &[u8], now: Instant) -> Verdict {
        let Some(h) = Header::parse(packet) else {
            return Verdict::Malformed;
        };
        if !self.locals.contains(&h.destination) && !self.served.contains(h.destination) {
            return Verdict::NotLocal;
        }
        let key = (
            h.protocol,
            h.destination,
            h.destination_port,
            h.source,
            h.source_port,
        );
        if matches!(h.protocol, TCP | UDP) && self.tracked(&key, now) {
            return Verdict::Reply;
        }
        if let Some((false, ident)) = h.echo(packet)
            && self.tracked(&(h.protocol, h.destination, ident, h.source, 0), now)
        {
            return Verdict::Reply;
        }
        // An ICMP error quoting a packet of a tracked connection.
        if h.is_icmp_error()
            && let Some(quoted) = packet.get(h.transport + 8..)
            && let Some(q) = Header::parse_quoted(quoted)
            && self.tracked(
                &(
                    q.protocol,
                    q.source,
                    q.source_port,
                    q.destination,
                    q.destination_port,
                ),
                now,
            )
        {
            return Verdict::Reply;
        }
        if self.acl.allows(&h) || self.is_peerapi(&h) {
            Verdict::Allowed
        } else {
            Verdict::Denied
        }
    }
}

impl Header {
    /// Parses the start of a packet quoted in an ICMP error, which may be
    /// cut after the first 8 bytes of its transport header.
    fn parse_quoted(packet: &[u8]) -> Option<Self> {
        Self::parse(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netmap::Netmap;

    fn packet(protocol: u8, src: [u8; 4], sport: u16, dst: [u8; 4], dport: u16) -> Vec<u8> {
        let mut p = vec![0x45, 0, 0, 28, 0, 0, 0, 0, 64, protocol, 0, 0];
        p.extend_from_slice(&src);
        p.extend_from_slice(&dst);
        p.extend_from_slice(&sport.to_be_bytes());
        p.extend_from_slice(&dport.to_be_bytes());
        p.extend_from_slice(&[0; 4]);
        p
    }

    fn acl(json: serde_json::Value) -> Acl {
        let mut map = Netmap::default();
        map.packet_filters.insert("base".into(), json);
        Acl::from_netmap(&map)
    }

    const ME: [u8; 4] = [100, 64, 0, 1];
    const PEER: [u8; 4] = [100, 64, 0, 2];

    #[test]
    fn acl_rules() {
        let rules = acl(serde_json::json!([
            {"SrcIPs": ["100.64.0.2"], "DstPorts": [{"IP": "*", "Ports": {"First": 22, "Last": 22}}]},
            {"SrcIPs": ["100.64.0.5-100.64.0.9"], "DstPorts": [{"IP": "100.64.0.0/10", "Ports": {"First": 0, "Last": 65535}}], "IPProto": [17]},
            {"SrcIPs": ["bogus"], "DstPorts": [{"IP": "*"}]}
        ]));
        let check = |p: Vec<u8>| rules.allows(&Header::parse(&p).unwrap());
        assert!(check(packet(TCP, PEER, 1000, ME, 22)));
        assert!(!check(packet(TCP, PEER, 1000, ME, 80)), "port");
        assert!(!check(packet(TCP, [100, 64, 0, 3], 1000, ME, 22)), "source");
        assert!(
            check(packet(UDP, [100, 64, 0, 7], 1, ME, 53)),
            "range and protocol"
        );
        assert!(
            !check(packet(TCP, [100, 64, 0, 7], 1, ME, 53)),
            "protocol not listed"
        );
        assert!(
            !check(packet(UDP, [100, 64, 0, 10], 1, ME, 53)),
            "outside the range"
        );
        assert!(
            check(packet(ICMP, PEER, 0x0800, ME, 0)),
            "ICMP ignores ports"
        );
        assert_eq!(acl(serde_json::json!(null)), Acl::default());
        // Named filters add up.
        let mut map = Netmap::default();
        map.packet_filters.insert(
            "base".into(),
            serde_json::json!([{"SrcIPs": ["*"], "DstPorts": [{"IP": "*", "Ports": {"First": 0, "Last": 65535}}]}]),
        );
        let all = Acl::from_netmap(&map);
        assert!(all.allows(&Header::parse(&packet(TCP, [8, 8, 8, 8], 1, ME, 1)).unwrap()));
    }

    #[test]
    fn capability_grants() {
        let rules = acl(serde_json::json!([
            {"SrcIPs": ["100.64.0.2"], "CapGrant": [
                {"Dsts": ["100.64.0.1/32"], "CapMap": {"https://tailscale.com/cap/file-send": null}}
            ]},
            {"SrcIPs": ["100.64.0.3"], "CapGrant": [
                {"Dsts": ["100.64.0.0/10"], "Caps": ["https://tailscale.com/cap/file-sharing-target"]}
            ]}
        ]));
        let (me, peer, other) = (
            IpAddr::from(ME),
            IpAddr::from(PEER),
            IpAddr::from([100, 64, 0, 3]),
        );
        const SEND: &str = "https://tailscale.com/cap/file-send";
        assert!(rules.grants_cap(peer, me, SEND));
        assert!(!rules.grants_cap(other, me, SEND), "source");
        assert!(
            !rules.grants_cap(peer, IpAddr::from([100, 64, 0, 9]), SEND),
            "destination"
        );
        assert!(rules.grants_cap(other, me, "https://tailscale.com/cap/file-sharing-target"));
        // Grants open no ports.
        assert!(!rules.allows(&Header::parse(&packet(TCP, PEER, 1, ME, 80)).unwrap()));
    }

    #[test]
    fn replies_to_this_nodes_pings_get_in() {
        let echo = |kind: u8, src: [u8; 4], dst: [u8; 4], ident: u16| {
            let mut p = packet(ICMP, src, u16::from(kind) << 8, dst, 0);
            p[24..26].copy_from_slice(&ident.to_be_bytes());
            p
        };
        let mut filter = Filter::default();
        // An ACL that lets no peer in.
        filter.update(Acl::default(), vec![IpAddr::from(ME)]);
        let now = Instant::now();
        assert_eq!(filter.inbound(&echo(0, PEER, ME, 7), now), Verdict::Denied);
        filter.outbound(&echo(8, ME, PEER, 7), now);
        assert_eq!(filter.inbound(&echo(0, PEER, ME, 7), now), Verdict::Reply);
        // Another identifier, or a request, is not a reply.
        assert_eq!(filter.inbound(&echo(0, PEER, ME, 8), now), Verdict::Denied);
        assert_eq!(filter.inbound(&echo(8, PEER, ME, 7), now), Verdict::Denied);
        let refresh = now + TRACK_IDLE - Duration::from_secs(1);
        let reply = echo(0, PEER, ME, 7);
        assert_eq!(filter.inbound(&reply, refresh), Verdict::Reply);
        assert_eq!(
            filter.inbound(&reply, refresh + TRACK_IDLE),
            Verdict::Denied
        );
    }

    #[test]
    fn the_peerapi_port_ignores_the_acl() {
        let mut filter = Filter::default();
        filter.update(Acl::default(), vec![IpAddr::from(ME)]);
        filter.set_peerapi((40_000, 0));
        let now = Instant::now();
        assert_eq!(
            filter.inbound(&packet(TCP, PEER, 1234, ME, 40_000), now),
            Verdict::Allowed
        );
        assert_eq!(
            filter.inbound(&packet(UDP, PEER, 1234, ME, 40_000), now),
            Verdict::Denied
        );
        assert_eq!(
            filter.inbound(&packet(TCP, PEER, 1234, ME, 40_001), now),
            Verdict::Denied
        );
    }

    #[test]
    fn answers_pass_whatever_the_acl_says() {
        let mut filter = Filter::default();
        filter.update(Acl::default(), vec![IpAddr::from(ME)]);
        let now = Instant::now();
        assert_eq!(
            filter.inbound(&packet(TCP, PEER, 80, ME, 40000), now),
            Verdict::Denied
        );
        filter.outbound(&packet(TCP, ME, 40000, PEER, 80), now);
        assert_eq!(
            filter.inbound(&packet(TCP, PEER, 80, ME, 40000), now),
            Verdict::Reply
        );
        assert_eq!(
            filter.inbound(&packet(TCP, PEER, 81, ME, 40000), now),
            Verdict::Denied
        );
        assert_eq!(
            filter.inbound(&packet(UDP, PEER, 80, ME, 40000), now),
            Verdict::Denied
        );
        assert_eq!(
            filter.inbound(&packet(TCP, PEER, 80, [100, 64, 0, 9], 40000), now),
            Verdict::NotLocal
        );
        // An ICMP port unreachable quoting our UDP packet gets in.
        filter.outbound(&packet(UDP, ME, 5000, PEER, 53), now);
        let mut error = vec![0x45, 0, 0, 56, 0, 0, 0, 0, 64, ICMP, 0, 0];
        error.extend_from_slice(&PEER);
        error.extend_from_slice(&ME);
        error.extend_from_slice(&[3, 3, 0, 0, 0, 0, 0, 0]);
        error.extend_from_slice(&packet(UDP, ME, 5000, PEER, 53));
        assert_eq!(filter.inbound(&error, now), Verdict::Reply);
        // Idle connections are forgotten.
        let later = now + TRACK_IDLE;
        assert_eq!(
            filter.inbound(&packet(TCP, PEER, 80, ME, 40000), later),
            Verdict::Denied
        );
        assert_eq!(filter.inbound(&[0x45], now), Verdict::Malformed);
    }

    #[test]
    fn routed_destinations() {
        let mut filter = Filter::default();
        let all = acl(serde_json::json!([
            {"SrcIPs": ["*"], "DstPorts": [{"IP": "*", "Ports": {"First": 0, "Last": 65535}}]}
        ]));
        filter.update(all, vec![IpAddr::from(ME)]);
        let now = Instant::now();
        let to =
            |filter: &mut Filter, dst: [u8; 4]| filter.inbound(&packet(TCP, PEER, 1, dst, 80), now);
        assert_eq!(to(&mut filter, [192, 168, 1, 5]), Verdict::NotLocal);
        filter.serve(Served {
            routes: vec!["192.168.1.0/24".parse().unwrap()],
            ..Served::default()
        });
        assert_eq!(to(&mut filter, [192, 168, 1, 5]), Verdict::Allowed);
        assert_eq!(to(&mut filter, [8, 8, 8, 8]), Verdict::NotLocal);
        filter.serve(Served {
            exit: true,
            tailnet: vec!["100.64.0.0/10".parse().unwrap()],
            ..Served::default()
        });
        assert_eq!(to(&mut filter, [8, 8, 8, 8]), Verdict::Allowed);
        assert_eq!(
            to(&mut filter, [100, 64, 0, 3]),
            Verdict::NotLocal,
            "an exit node does not forward to other peers"
        );
        assert_eq!(to(&mut filter, ME), Verdict::Allowed);
    }

    #[test]
    fn tracking_matches_scan_under_pressure() {
        let mut filter = Filter::default();
        filter.update(Acl::default(), vec![ME.into()]);
        let start = Instant::now();
        let mut reference = HashMap::new();
        let key = |port| (UDP, ME.into(), port, PEER.into(), 53);
        let send = |port| packet(UDP, ME, port, PEER, 53);
        let reply = |port| packet(UDP, PEER, 53, ME, port);

        for port in 0..TRACK_LIMIT as u16 {
            let now = start + Duration::from_millis(port.into());
            filter.outbound(&send(port), now);
            reference.insert(key(port), now);
        }
        // Refresh both ways. A later packet in the outgoing batch bears
        // an earlier timestamp than the reply just received.
        let now = start + Duration::from_secs(20);
        assert_eq!(filter.inbound(&reply(0), now), Verdict::Reply);
        reference.insert(key(0), now);
        filter.outbound(&send(1), start);
        reference.insert(key(1), start);
        for offset in 1..=128 {
            let time = now + Duration::from_millis(offset);
            let port = TRACK_LIMIT as u16 + offset as u16;
            let oldest = *reference.iter().min_by_key(|(_, seen)| **seen).unwrap().0;
            reference.remove(&oldest);
            reference.insert(key(port), time);
            filter.outbound(&send(port), time);
        }
        assert_eq!(filter.tracked, reference);
        assert_eq!(filter.oldest.len(), TRACK_LIMIT);
        assert_eq!(filter.inbound(&reply(1), now), Verdict::Denied);

        let later = start + TRACK_IDLE + Duration::from_secs(17);
        reference.retain(|_, seen| later.duration_since(*seen) < TRACK_IDLE);
        reference.insert(key(1), later);
        filter.outbound(&send(1), later);
        assert_eq!(filter.tracked, reference);
        assert_eq!(filter.inbound(&reply(0), now + TRACK_IDLE), Verdict::Denied);
        assert_eq!(filter.oldest.len(), filter.tracked.len());
    }
}
