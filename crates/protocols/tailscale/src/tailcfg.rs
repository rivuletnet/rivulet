//! The control protocol's JSON messages: the subset of Go's `tailcfg`
//! package a node needs to register, poll the network map and reach peers.
//!
//! Field names follow Go's encoding (exported field names, with the
//! acronyms Go spells in capitals). Unknown fields are ignored and missing
//! ones take their zero value, as Go's decoder does, so newer servers stay
//! compatible.
//!
//! Go writes a nil slice, map or pointer as `null`, and Tailscale's control
//! server does so freely (Headscale tends to send empty values instead).
//! Go's decoder reads `null` into any field as "leave it at its zero value",
//! so every list, map, nested struct and key here does the same; `null`
//! entries in lists and maps of pointers are skipped, as Go's client skips
//! them. Addresses and endpoints that do not parse are skipped one by one
//! rather than failing the whole message: a peer reached through fewer
//! routes is better than no network map.
use crate::key::{DiscoPublic, MachinePublic, NodePublic};
use ipnet::IpNet;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeMap, net::SocketAddr, str::FromStr};

/// The capability version this node declares to the control server.
/// It switches on behaviour, not features: 152 is the first to cover hybrid
/// post-quantum WireGuard handshakes, and from 144 on a node sends its disco
/// key over TSMP after each new session. Raising it means doing what the
/// server and peers may then expect.
pub const CAPABILITY_VERSION: u16 = 152;

/// A node's numeric identifier, unique within the control server.
pub type NodeId = i64;
/// A DERP region's identifier.
pub type RegionId = i32;

/// A Go `time.Time` as RFC 3339 text, kept as Unix seconds. Go's zero time
/// (`0001-01-01T00:00:00Z`) and JSON `null` mean "unset".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct GoTime(pub Option<i64>);

impl GoTime {
    /// Parses RFC 3339 text with an optional fraction and a `Z` or numeric
    /// offset.
    pub fn parse(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        let digits = |range: std::ops::Range<usize>| -> Option<i64> {
            let part = text.get(range)?;
            part.bytes()
                .all(|c| c.is_ascii_digit())
                .then(|| part.parse().ok())?
        };
        if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't') {
            return None;
        }
        let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
        let (hour, minute, second) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
        if b[13] != b':' || b[16] != b':' || !(1..=12).contains(&month) || !(1..=31).contains(&day)
        {
            return None;
        }
        let mut rest = &text[19..];
        if let Some(fraction) = rest.strip_prefix('.') {
            let end = fraction
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(fraction.len());
            if end == 0 {
                return None;
            }
            rest = &fraction[end..];
        }
        let offset = match rest {
            "Z" | "z" => 0,
            _ if rest.len() == 6 && rest.as_bytes()[3] == b':' => {
                let sign = match rest.as_bytes()[0] {
                    b'+' => 1,
                    b'-' => -1,
                    _ => return None,
                };
                let hours: i64 = rest[1..3].parse().ok()?;
                let minutes: i64 = rest[4..6].parse().ok()?;
                sign * (hours * 3600 + minutes * 60)
            }
            _ => return None,
        };
        if year == 1 && month == 1 && day == 1 && hour == 0 && minute == 0 && second == 0 {
            return Some(Self(None));
        }
        // Days from the civil date (Howard Hinnant's algorithm).
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (month + 9) % 12;
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        Some(Self(Some(
            days * 86_400 + hour * 3600 + minute * 60 + second - offset,
        )))
    }

    /// Whether the time is set and before `now` (Unix seconds).
    pub fn is_before(&self, now: i64) -> bool {
        self.0.is_some_and(|t| t < now)
    }
}

impl<'de> Deserialize<'de> for GoTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = Option::<std::borrow::Cow<'de, str>>::deserialize(d)?;
        match text {
            None => Ok(Self(None)),
            Some(text) => Self::parse(&text)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid time {text:?}"))),
        }
    }
}

/// Facts about the device that the control server shows and uses.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct Hostinfo {
    /// Version of the client software.
    #[serde(rename = "IPNVersion", skip_serializing_if = "String::is_empty")]
    pub ipn_version: String,
    /// Operating system.
    #[serde(rename = "OS", skip_serializing_if = "String::is_empty")]
    pub os: String,
    /// Version of the operating system, such as `14.5` or `6.8.0-45-generic`.
    #[serde(rename = "OSVersion", skip_serializing_if = "String::is_empty")]
    pub os_version: String,
    /// Name of the device; the control server derives the node name from it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hostname: String,
    /// Name of the application embedding the client.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    /// Address prefixes the device offers to route for the tailnet.
    #[serde(
        rename = "RoutableIPs",
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "text_list"
    )]
    pub routable_ips: Vec<IpNet>,
    /// ACL tags the device asks to be given, such as `tag:server`.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub request_tags: Vec<String>,
    /// Network conditions, including the home DERP region.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_info: Option<NetInfo>,
    /// Services the node runs, such as its peerAPI (`peerapi4`,
    /// `peerapi6`) and DNS proxy (`peerapi-dns-proxy`). This node reports
    /// its peerAPI.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub services: Vec<Service>,
}

/// A service a node announces in its `Hostinfo`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", default)]
pub struct Service {
    /// What it is, such as `peerapi4`.
    pub proto: String,
    /// The port it listens on.
    pub port: u16,
    /// What it is, for people; peerAPI services leave it empty.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// Network conditions the node reports.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct NetInfo {
    /// Whether the NAT maps the node's UDP socket to a different address
    /// for each destination (a "hard" NAT, where direct paths rarely work);
    /// unknown until measured.
    #[serde(
        rename = "MappingVariesByDestIP",
        skip_serializing_if = "Option::is_none"
    )]
    pub mapping_varies_by_dest_ip: Option<bool>,
    /// Whether IPv6 UDP reached a STUN server.
    #[serde(rename = "WorkingIPv6", skip_serializing_if = "Option::is_none")]
    pub working_ipv6: Option<bool>,
    /// Whether UDP reached a STUN server at all.
    #[serde(rename = "WorkingUDP", skip_serializing_if = "Option::is_none")]
    pub working_udp: Option<bool>,
    /// The home DERP region, where peers send packets for this node; 0 when
    /// unknown.
    #[serde(rename = "PreferredDERP")]
    pub preferred_derp: RegionId,
    /// STUN round trips in seconds, keyed `<region>-v4` or `<region>-v6`.
    #[serde(
        rename = "DERPLatency",
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_default"
    )]
    pub derp_latency: BTreeMap<String, f64>,
    /// Whether the node holds a port mapping on its router.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub have_port_map: bool,
    /// Whether UPnP answered on the LAN; unknown until probed.
    #[serde(rename = "UPnP", skip_serializing_if = "Option::is_none")]
    pub upnp: Option<bool>,
    /// Whether NAT-PMP answered on the LAN; unknown until probed.
    #[serde(rename = "PMP", skip_serializing_if = "Option::is_none")]
    pub pmp: Option<bool>,
    /// Whether PCP answered on the LAN; unknown until probed.
    #[serde(rename = "PCP", skip_serializing_if = "Option::is_none")]
    pub pcp: Option<bool>,
}

/// How a node learned one of its UDP endpoints, as Go's
/// `tailcfg.EndpointType` numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EndpointType {
    /// A local address of the machine.
    Local = 1,
    /// The address a STUN server saw.
    Stun = 2,
    /// The external address of a port mapping on the router.
    Portmapped = 3,
}

/// Credentials attached to a registration.
#[derive(Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RegisterAuth {
    /// A pre-authorized key.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub auth_key: String,
}

impl std::fmt::Debug for RegisterAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RegisterAuth(..)")
    }
}

/// `POST /machine/register`: registers a node key for this machine.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RegisterRequest {
    /// Capability version.
    pub version: u16,
    /// The node key to register.
    pub node_key: NodePublic,
    /// The node key being replaced, or zero.
    pub old_node_key: NodePublic,
    /// Credentials for a non-interactive registration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<RegisterAuth>,
    /// An auth URL from an earlier response: the server answers once a user
    /// has approved it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub followup: String,
    /// Facts about the device.
    pub hostinfo: Hostinfo,
    /// Whether the node is removed once it goes offline.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral: bool,
}

/// A user, as registration and the network map describe one.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct User {
    /// Identifier.
    #[serde(rename = "ID")]
    pub id: i64,
    /// Name to show.
    pub display_name: String,
}

/// A login, as registration describes one.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct Login {
    /// Login name, such as an email address.
    pub login_name: String,
    /// Name to show.
    pub display_name: String,
}

/// The answer to a [`RegisterRequest`].
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct RegisterResponse {
    /// The user that owns the node.
    #[serde(deserialize_with = "null_default")]
    pub user: User,
    /// The login that registered the node.
    #[serde(deserialize_with = "null_default")]
    pub login: Login,
    /// The node key has expired; register a new one.
    pub node_key_expired: bool,
    /// The node may join the tailnet.
    pub machine_authorized: bool,
    /// A URL a user must visit to approve the node.
    #[serde(rename = "AuthURL")]
    pub auth_url: String,
    /// A message from the server explaining a failure.
    pub error: String,
}

/// `POST /machine/map`: starts or updates a network map session.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct MapRequest {
    /// Capability version.
    pub version: u16,
    /// Compression of the responses; `zstd`.
    pub compress: &'static str,
    /// Ask the server to send empty keep-alive messages.
    pub keep_alive: bool,
    /// The node's current key.
    pub node_key: NodePublic,
    /// The node's disco key.
    pub disco_key: DiscoPublic,
    /// Keep the response open and stream updates.
    pub stream: bool,
    /// Facts about the device.
    pub hostinfo: Hostinfo,
    /// Only update the server's view of this node; send no network map.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub omit_peers: bool,
    /// The node's UDP endpoints.
    pub endpoints: Vec<SocketAddr>,
    /// Kinds of the endpoints, one per endpoint ([`EndpointType`] numbers).
    pub endpoint_types: Vec<i32>,
}

/// A node of the tailnet: a peer or this node itself.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct Node {
    /// Identifier.
    #[serde(rename = "ID")]
    pub id: NodeId,
    /// Identifier that survives re-registration.
    #[serde(rename = "StableID")]
    pub stable_id: String,
    /// Fully qualified MagicDNS name, with a trailing dot.
    pub name: String,
    /// Owning user.
    pub user: i64,
    /// WireGuard public key.
    pub key: NodePublic,
    /// When the node key expires; unset for keys that do not.
    pub key_expiry: GoTime,
    /// Machine key.
    pub machine: MachinePublic,
    /// Disco key.
    pub disco_key: DiscoPublic,
    /// The node's tailnet addresses (single-address prefixes).
    #[serde(deserialize_with = "text_list")]
    pub addresses: Vec<IpNet>,
    /// Destinations routed to the node: its addresses and the subnets it
    /// serves. Since capability version 112 an absent or `null` list means
    /// the same as `addresses`; Tailscale's server sends `null`.
    #[serde(rename = "AllowedIPs", deserialize_with = "opt_text_list")]
    pub allowed_ips: Option<Vec<IpNet>>,
    /// Direct UDP endpoints.
    #[serde(deserialize_with = "text_list")]
    pub endpoints: Vec<SocketAddr>,
    /// Home DERP region; 0 when unknown.
    #[serde(rename = "HomeDERP")]
    pub home_derp: RegionId,
    /// Home DERP region in the legacy form `127.3.3.40:<region>`.
    #[serde(rename = "DERP")]
    pub legacy_derp: String,
    /// Facts the node reported.
    #[serde(deserialize_with = "null_default")]
    pub hostinfo: Hostinfo,
    /// The node's capability version.
    pub cap: u16,
    /// Subnet routes the control server made this node primary for.
    #[serde(deserialize_with = "text_list")]
    pub primary_routes: Vec<IpNet>,
    /// Whether the node is connected to the control server, if known.
    pub online: Option<bool>,
    /// When the node was last connected, if known.
    pub last_seen: GoTime,
    /// The node's key has expired; it cannot be reached.
    pub expired: bool,
    /// Whether the node is authorized to join.
    pub machine_authorized: bool,
    /// The node speaks plain WireGuard only (no disco, no DERP), like an
    /// exit node of a VPN provider.
    pub is_wire_guard_only: bool,
    /// ACL tags.
    #[serde(deserialize_with = "null_default")]
    pub tags: Vec<String>,
    /// Node capabilities, such as `https://tailscale.com/cap/file-sharing`
    /// (the older list form of [`Node::cap_map`]).
    #[serde(deserialize_with = "null_default")]
    pub capabilities: Vec<String>,
    /// Node capabilities with their arguments.
    #[serde(deserialize_with = "null_default")]
    pub cap_map: std::collections::BTreeMap<String, serde_json::Value>,
    /// The IPv4 source address this node must use towards the peer instead
    /// of its own, set for WireGuard-only peers that assign addresses
    /// themselves.
    #[serde(
        rename = "SelfNodeV4MasqAddrForThisPeer",
        deserialize_with = "opt_addr"
    )]
    pub masq_v4: Option<std::net::IpAddr>,
    /// The same for IPv6.
    #[serde(
        rename = "SelfNodeV6MasqAddrForThisPeer",
        deserialize_with = "opt_addr"
    )]
    pub masq_v6: Option<std::net::IpAddr>,
}

impl Node {
    /// The name shown for the node: its MagicDNS name without the final
    /// dot, or its host name when it has none.
    pub fn display_name(&self) -> String {
        let name = self.name.trim_end_matches('.');
        if name.is_empty() {
            self.hostinfo.hostname.clone()
        } else {
            name.to_owned()
        }
    }
    /// The node's stable identifier, or its numeric one when the control
    /// server gives none.
    pub fn stable_key(&self) -> String {
        if self.stable_id.is_empty() {
            self.id.to_string()
        } else {
            self.stable_id.clone()
        }
    }
    /// Whether the node has the capability `cap`, in either form.
    pub fn has_cap(&self, cap: &str) -> bool {
        self.cap_map.contains_key(cap) || self.capabilities.iter().any(|c| c == cap)
    }

    /// The node's port for the peerAPI over IPv4 and IPv6 (0 when it has
    /// none), from `Hostinfo.Services`.
    pub fn peerapi_ports(&self) -> (u16, u16) {
        let mut ports = (0, 0);
        for service in &self.hostinfo.services {
            match service.proto.as_str() {
                "peerapi4" => ports.0 = service.port,
                "peerapi6" => ports.1 = service.port,
                _ => {}
            }
        }
        ports
    }

    /// The home DERP region, from the current or the legacy field.
    pub fn derp_region(&self) -> RegionId {
        if self.home_derp != 0 {
            return self.home_derp;
        }
        self.legacy_derp
            .strip_prefix("127.3.3.40:")
            .and_then(|region| region.parse().ok())
            .unwrap_or(0)
    }

    /// The destinations routed to the node.
    pub fn routes(&self) -> &[IpNet] {
        self.allowed_ips.as_deref().unwrap_or(&self.addresses)
    }
}

/// A change to some fields of a peer, applied over its last state.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct PeerChange {
    /// The peer.
    #[serde(rename = "NodeID")]
    pub node_id: NodeId,
    /// New home DERP region; 0 means unchanged.
    #[serde(rename = "DERPRegion")]
    pub derp_region: RegionId,
    /// New capability version; 0 means unchanged.
    pub cap: u16,
    /// New endpoints.
    #[serde(deserialize_with = "opt_text_list")]
    pub endpoints: Option<Vec<SocketAddr>>,
    /// New node key.
    pub key: Option<NodePublic>,
    /// New disco key.
    pub disco_key: Option<DiscoPublic>,
    /// New online state.
    pub online: Option<bool>,
    /// New last-seen time.
    pub last_seen: Option<GoTime>,
    /// New key expiry.
    pub key_expiry: Option<GoTime>,
}

/// One DERP server.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct DerpNode {
    /// Unique name.
    pub name: String,
    /// Region the server belongs to.
    #[serde(rename = "RegionID")]
    pub region_id: RegionId,
    /// Host name to connect to and, unless `cert_name` is set, to verify.
    pub host_name: String,
    /// Name to verify in the certificate instead of `host_name`.
    pub cert_name: String,
    /// IPv4 address to use instead of resolving `host_name`; `none`
    /// disables IPv4.
    #[serde(rename = "IPv4")]
    pub ipv4: String,
    /// IPv6 address to use instead of resolving `host_name`; `none`
    /// disables IPv6.
    #[serde(rename = "IPv6")]
    pub ipv6: String,
    /// STUN port; 0 means 3478 and -1 disables STUN.
    #[serde(rename = "STUNPort")]
    pub stun_port: i32,
    /// The server only does STUN, not DERP.
    #[serde(rename = "STUNOnly")]
    pub stun_only: bool,
    /// HTTPS port; 0 means 443.
    #[serde(rename = "DERPPort")]
    pub derp_port: u16,
    /// Skip certificate verification. Only test setups set this; this node
    /// refuses such servers.
    pub insecure_for_tests: bool,
}

/// A DERP region: servers that forward to each other.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct DerpRegion {
    /// Identifier.
    #[serde(rename = "RegionID")]
    pub region_id: RegionId,
    /// Short code, such as `fra`.
    pub region_code: String,
    /// Human-readable name.
    pub region_name: String,
    /// Do not pick this region as home unless already connected.
    pub avoid: bool,
    /// Do not measure or pick this region as home.
    pub no_measure_no_home: bool,
    /// Servers, in order of preference.
    #[serde(deserialize_with = "list")]
    pub nodes: Vec<DerpNode>,
}

/// Tuning for the choice of home region.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DerpHomeParams {
    /// Multipliers applied to a region's measured latency.
    pub region_score: BTreeMap<RegionId, f64>,
}

/// All DERP regions, as the map messages so far define them.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct DerpMap {
    /// Tuning for the home region choice.
    pub home_params: Option<DerpHomeParams>,
    /// Regions by identifier.
    pub regions: BTreeMap<RegionId, DerpRegion>,
}

impl DerpMap {
    /// Applies the DERP map of a map message. As in Go's client, a part
    /// that is absent or `null` keeps its last value: the regions, the home
    /// parameters and, within those, the region scores.
    pub fn apply(&mut self, update: DerpMapUpdate) {
        if let Some(regions) = update.regions {
            self.regions = regions;
        }
        if let Some(params) = update.home_params {
            let old = self.home_params.take().map(|p| p.region_score);
            self.home_params = Some(DerpHomeParams {
                region_score: params.region_score.or(old).unwrap_or_default(),
            });
        }
    }
}

/// The DERP map of one map message: a change to [`DerpMap`].
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct DerpMapUpdate {
    /// New home region tuning; `None` keeps the last.
    pub home_params: Option<DerpHomeParamsUpdate>,
    /// All regions by identifier; `None` keeps the last. Regions that are
    /// `null` are skipped, as in Go's client.
    #[serde(deserialize_with = "region_map")]
    pub regions: Option<BTreeMap<RegionId, DerpRegion>>,
}

/// The home region tuning of one map message.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct DerpHomeParamsUpdate {
    /// New region scores; `None` keeps the last.
    pub region_score: Option<BTreeMap<RegionId, f64>>,
}

/// A user profile from the network map.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct UserProfile {
    /// Identifier.
    #[serde(rename = "ID")]
    pub id: i64,
    /// Login name.
    pub login_name: String,
    /// Name to show.
    pub display_name: String,
}

/// The control server's request to show that the node is alive: a `HEAD`
/// of `URL` when `Types` is empty; otherwise a ping of `IP` whose result
/// is posted to `URL`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct PingRequest {
    /// Where to answer.
    #[serde(rename = "URL")]
    pub url: String,
    /// Send the answer over the Noise connection (`URL`'s path only).
    #[serde(rename = "URLIsNoise")]
    pub url_is_noise: bool,
    /// The kinds of ping wanted, comma-separated (`disco`, `TSMP`, `ICMP`,
    /// `peerapi`); empty for a `HEAD`.
    pub types: String,
    /// The peer to ping.
    #[serde(rename = "IP", deserialize_with = "opt_addr")]
    pub ip: Option<std::net::IpAddr>,
    /// For `c2n`: the HTTP request to answer, whole.
    #[serde(deserialize_with = "base64_bytes")]
    pub payload: Vec<u8>,
    /// The server wants the answer logged.
    pub log: bool,
}

/// Go's `[]byte` in JSON: standard base64, or `null`.
fn base64_bytes<'de, D>(d: D) -> Result<Vec<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use base64ct::Encoding;
    let text: Option<String> = Option::deserialize(d)?;
    match text {
        None => Ok(Vec::new()),
        Some(text) => base64ct::Base64::decode_vec(&text)
            .map_err(|e| serde::de::Error::custom(format!("base64: {e}"))),
    }
}

/// One message of a network map session.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct MapResponse {
    /// Only keeps the session alive; carries nothing else.
    pub keep_alive: bool,
    /// A URL to show the user, for example to re-authenticate.
    #[serde(rename = "PopBrowserURL")]
    pub pop_browser_url: String,
    /// Asks the node to show it is alive (or to ping a peer).
    pub ping_request: Option<PingRequest>,
    /// This node, when it changed.
    pub node: Option<Node>,
    /// The DERP map, when it changed.
    #[serde(rename = "DERPMap")]
    pub derp_map: Option<DerpMapUpdate>,
    /// When non-empty, the complete peer list. Tailscale's server sends
    /// the first peer list as `PeersChanged` instead.
    #[serde(deserialize_with = "opt_list")]
    pub peers: Option<Vec<Node>>,
    /// Peers added or replaced.
    #[serde(deserialize_with = "opt_list")]
    pub peers_changed: Option<Vec<Node>>,
    /// Peers removed.
    pub peers_removed: Option<Vec<NodeId>>,
    /// Partial changes to peers.
    #[serde(deserialize_with = "opt_list")]
    pub peers_changed_patch: Option<Vec<PeerChange>>,
    /// Peers whose last-seen time changed: `true` means "seen now".
    #[serde(deserialize_with = "node_id_map")]
    pub peer_seen_change: BTreeMap<NodeId, bool>,
    /// Peers whose online state changed.
    #[serde(deserialize_with = "node_id_map")]
    pub online_change: BTreeMap<NodeId, bool>,
    /// DNS settings, when they changed, as JSON: MagicDNS reads the parts
    /// it uses and tolerates the rest.
    #[serde(rename = "DNSConfig")]
    pub dns_config: Option<serde_json::Value>,
    /// The tailnet's domain, when it changed.
    pub domain: String,
    /// The packet filter, when it changed, as JSON (the ACL reads it rule
    /// by rule and skips what it cannot use).
    pub packet_filter: Option<serde_json::Value>,
    /// Named packet filters, when they changed, as JSON.
    pub packet_filters: Option<serde_json::Value>,
    /// User profiles to add or replace.
    #[serde(deserialize_with = "list")]
    pub user_profiles: Vec<UserProfile>,
}

/// Reads `null` as the zero value, as Go's decoder does.
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A Go slice of pointers (`[]*T`), kept apart from absence: `null`
/// elements are skipped.
fn opt_list<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let list = Option::<Vec<Option<T>>>::deserialize(d)?;
    Ok(list.map(|list| list.into_iter().flatten().collect()))
}

/// A Go slice where `null` (the list or an element) means nothing.
fn list<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(opt_list(d)?.unwrap_or_default())
}

/// A list of values in text form (prefixes, endpoints), kept apart from
/// absence. Elements that do not parse are skipped.
fn opt_text_list<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr,
{
    let Some(list) = Option::<Vec<Option<String>>>::deserialize(d)? else {
        return Ok(None);
    };
    let parsed = list
        .into_iter()
        .flatten()
        .filter_map(|text| {
            let value = text.parse().ok();
            if value.is_none() {
                tracing::debug!(%text, "skipping a value that does not parse");
            }
            value
        })
        .collect();
    Ok(Some(parsed))
}

/// [`opt_text_list`] where `null` means an empty list.
fn text_list<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr,
{
    Ok(opt_text_list(d)?.unwrap_or_default())
}

/// An address in text form, `null` or one that does not parse being none.
fn opt_addr<'de, D>(d: D) -> Result<Option<std::net::IpAddr>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(d)?.and_then(|text| text.parse().ok()))
}

/// DERP regions by identifier; Go's client drops `null` regions, which
/// Headscale was seen to send.
fn region_map<'de, D>(d: D) -> Result<Option<BTreeMap<RegionId, DerpRegion>>, D::Error>
where
    D: Deserializer<'de>,
{
    let regions = Option::<BTreeMap<RegionId, Option<DerpRegion>>>::deserialize(d)?;
    Ok(regions.map(|regions| {
        regions
            .into_iter()
            .filter_map(|(id, region)| region.map(|region| (id, region)))
            .collect()
    }))
}

// JSON object keys are strings; Go writes integer map keys in decimal.
fn node_id_map<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<NodeId, bool>, D::Error> {
    let raw = Option::<BTreeMap<String, bool>>::deserialize(d)?.unwrap_or_default();
    raw.into_iter()
        .map(|(k, v)| {
            k.parse()
                .map(|k| (k, v))
                .map_err(|_| serde::de::Error::custom(format!("invalid node id {k:?}")))
        })
        .collect()
}

/// The control server's public keys, from `GET /key`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerKeys {
    /// Key of the ts2021 Noise protocol.
    pub public_key: MachinePublic,
}

/// Writes a [`GoTime`] the way Go does (unused fields stay zero).
impl Serialize for GoTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            None => s.serialize_str("0001-01-01T00:00:00Z"),
            Some(t) => {
                let days = t.div_euclid(86_400);
                let secs = t.rem_euclid(86_400);
                let z = days + 719_468;
                let era = z.div_euclid(146_097);
                let doe = z - era * 146_097;
                let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
                let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
                let mp = (5 * doy + 2) / 153;
                let day = doy - (153 * mp + 2) / 5 + 1;
                let month = if mp < 10 { mp + 3 } else { mp - 9 };
                let year = yoe + era * 400 + i64::from(month <= 2);
                s.serialize_str(&format!(
                    "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
                    secs / 3600,
                    secs / 60 % 60,
                    secs % 60
                ))
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn null_lists_read_as_empty() {
        let node: Node = serde_json::from_str(
            r#"{"ID": 1, "Addresses": null, "Endpoints": null, "PrimaryRoutes": null,
                "Tags": null, "Hostinfo": {"RoutableIPs": null}}"#,
        )
        .unwrap();
        assert!(node.addresses.is_empty() && node.endpoints.is_empty() && node.tags.is_empty());
        let map: MapResponse = serde_json::from_str(
            r#"{"UserProfiles": null, "PeerSeenChange": null,
                "DERPMap": {"HomeParams": {"RegionScore": null},
                            "Regions": {"1": {"RegionID": 1, "Nodes": null}}}}"#,
        )
        .unwrap();
        assert!(map.user_profiles.is_empty());
        assert!(map.derp_map.unwrap().regions.unwrap()[&1].nodes.is_empty());
        let empty: DerpMapUpdate = serde_json::from_str(r#"{"Regions": null}"#).unwrap();
        assert_eq!(empty.regions, None, "null regions keep the last ones");
    }

    #[test]
    fn null_structs_and_keys_read_as_zero() {
        let node: Node = serde_json::from_str(
            r#"{"ID": 1, "Hostinfo": null, "Key": null, "Machine": null, "DiscoKey": null,
                "KeyExpiry": null, "LastSeen": null, "AllowedIPs": null}"#,
        )
        .unwrap();
        assert_eq!(node.hostinfo, Hostinfo::default());
        assert!(node.key.is_zero() && node.machine.is_zero() && node.disco_key.is_zero());
        assert_eq!(
            (node.key_expiry, node.last_seen),
            (GoTime(None), GoTime(None))
        );
        assert_eq!(
            node.allowed_ips, None,
            "null AllowedIPs means the addresses"
        );
        let register: RegisterResponse = serde_json::from_str(
            r#"{"User": null, "Login": null, "NodeKeySignature": null,
                "MachineAuthorized": true, "AuthURL": ""}"#,
        )
        .unwrap();
        assert!(register.machine_authorized && register.user == User::default());
    }

    #[test]
    fn null_entries_of_pointer_lists_are_skipped() {
        let map: MapResponse = serde_json::from_str(
            r#"{"Peers": [null, {"ID": 2}], "PeersChanged": [null],
                "PeersChangedPatch": [null, {"NodeID": 2, "Endpoints": null}],
                "UserProfiles": [null, {"ID": 7}]}"#,
        )
        .unwrap();
        assert_eq!(map.peers.unwrap()[0].id, 2);
        assert_eq!(map.peers_changed, Some(vec![]));
        let patches = map.peers_changed_patch.unwrap();
        assert_eq!((patches.len(), patches[0].endpoints.as_ref()), (1, None));
        assert_eq!(map.user_profiles[0].id, 7);
    }

    #[test]
    fn unparsable_addresses_are_skipped() {
        let node: Node = serde_json::from_str(
            r#"{"Addresses": ["100.64.0.1/32", "", null],
                "AllowedIPs": ["100.64.0.1/32", "bogus", "10.0.0.0/8"],
                "Endpoints": ["192.0.2.1:41641", "[fe80::1%en0]:41641", "[2001:db8::1]:41641"],
                "PrimaryRoutes": ["10.0.0.0/8"],
                "Hostinfo": {"RoutableIPs": ["10.0.0.0/8", "x"]}}"#,
        )
        .unwrap();
        assert_eq!(node.addresses.len(), 1);
        assert_eq!(node.routes().len(), 2);
        assert_eq!(
            node.endpoints,
            [
                "192.0.2.1:41641".parse().unwrap(),
                "[2001:db8::1]:41641".parse().unwrap()
            ]
        );
        assert_eq!(node.hostinfo.routable_ips.len(), 1);
        let patch: PeerChange =
            serde_json::from_str(r#"{"NodeID": 1, "Endpoints": ["x", "192.0.2.1:1"]}"#).unwrap();
        assert_eq!(patch.endpoints.unwrap().len(), 1);
    }

    #[test]
    fn go_times() {
        assert_eq!(GoTime::parse("1970-01-01T00:00:00Z"), Some(GoTime(Some(0))));
        assert_eq!(GoTime::parse("0001-01-01T00:00:00Z"), Some(GoTime(None)));
        assert_eq!(
            GoTime::parse("2026-11-27T08:30:00.123456789+08:00"),
            Some(GoTime(Some(1_795_739_400)))
        );
        assert_eq!(
            GoTime::parse("2000-02-29T23:59:59Z"),
            Some(GoTime(Some(951_868_799)))
        );
        assert_eq!(GoTime::parse("2026-13-01T00:00:00Z"), None);
        assert_eq!(GoTime::parse("2026-11-27 08:30:00Z"), None);
        assert_eq!(GoTime::parse("2026-11-27T08:30:00"), None);
        for t in [0, 951_868_799, 1_795_739_400, -86_400] {
            let text = serde_json::to_string(&GoTime(Some(t))).unwrap();
            assert_eq!(
                serde_json::from_str::<GoTime>(&text).unwrap(),
                GoTime(Some(t))
            );
        }
        let none: GoTime = serde_json::from_str("null").unwrap();
        assert_eq!(none, GoTime(None));
        assert!(GoTime(Some(5)).is_before(6) && !GoTime(None).is_before(6));
    }

    /// Shaped like Headscale's first response, trimmed.
    pub(crate) const GO_MAP: &str = r#"{
          "KeepAlive": false,
          "Node": {
            "ID": 1, "StableID": "1", "Name": "rivulet.example.ts.net.",
            "User": 1, "Key": "nodekey:0101010101010101010101010101010101010101010101010101010101010101",
            "KeyExpiry": "0001-01-01T00:00:00Z",
            "Machine": "mkey:0202020202020202020202020202020202020202020202020202020202020202",
            "DiscoKey": "discokey:0303030303030303030303030303030303030303030303030303030303030303",
            "Addresses": ["100.64.0.1/32", "fd7a:115c:a1e0::1/128"],
            "AllowedIPs": ["100.64.0.1/32", "fd7a:115c:a1e0::1/128"],
            "Endpoints": [], "DERP": "127.3.3.40:999", "HomeDERP": 0,
            "Hostinfo": {"Hostname": "rivulet", "NetInfo": {"PreferredDERP": 999}},
            "Created": "2026-11-27T08:00:00Z", "Cap": 138, "Online": true,
            "MachineAuthorized": true, "CapMap": {"some-cap": null}
          },
          "DERPMap": {"Regions": {"999": {"RegionID": 999, "RegionCode": "headscale",
            "Nodes": [{"Name": "999a", "RegionID": 999, "HostName": "127.0.0.1",
                       "IPv4": "127.0.0.1", "STUNPort": 3478, "DERPPort": 8443}]}}},
          "Peers": [{"ID": 2, "Key": "nodekey:0404040404040404040404040404040404040404040404040404040404040404",
                     "Addresses": ["100.64.0.2/32"], "HomeDERP": 999, "LastSeen": null}],
          "PeerSeenChange": {"2": true},
          "DNSConfig": {"Domains": ["example.ts.net"]},
          "PacketFilter": [{"SrcIPs": ["*"], "DstPorts": [{"IP": "*", "Ports": {"First": 0, "Last": 65535}}]}],
          "UserProfiles": [{"ID": 1, "LoginName": "user", "DisplayName": "User"}],
          "ControlTime": "2026-11-27T08:00:00Z"
        }"#;

    #[test]
    fn decodes_a_go_map_response() {
        let response: MapResponse = serde_json::from_str(GO_MAP).unwrap();
        let node = response.node.unwrap();
        assert_eq!(node.derp_region(), 999);
        assert_eq!(node.addresses.len(), 2);
        assert_eq!(node.key_expiry, GoTime(None));
        assert_eq!(node.hostinfo.net_info.unwrap().preferred_derp, 999);
        let region = &response.derp_map.unwrap().regions.unwrap()[&999];
        assert_eq!(region.nodes[0].derp_port, 8443);
        let peers = response.peers.unwrap();
        assert_eq!(peers[0].derp_region(), 999);
        assert_eq!(peers[0].routes(), &peers[0].addresses[..]);
        assert!(response.peer_seen_change[&2]);
    }

    #[test]
    fn encodes_requests_like_go() {
        let request = RegisterRequest {
            version: CAPABILITY_VERSION,
            node_key: NodePublic([1; 32]),
            old_node_key: NodePublic::default(),
            auth: Some(RegisterAuth {
                auth_key: "tskey-placeholder".into(),
            }),
            followup: String::new(),
            hostinfo: Hostinfo {
                hostname: "rivulet".into(),
                ..Hostinfo::default()
            },
            ephemeral: false,
        };
        let json: serde_json::Value = serde_json::to_value(&request).unwrap();
        assert_eq!(json["Version"], 152);
        assert_eq!(json["Auth"]["AuthKey"], "tskey-placeholder");
        assert_eq!(
            json["OldNodeKey"],
            "nodekey:0000000000000000000000000000000000000000000000000000000000000000"
        );
        assert_eq!(json["Hostinfo"], serde_json::json!({"Hostname": "rivulet"}));
        assert!(json.get("Followup").is_none() && json.get("Ephemeral").is_none());
        assert!(!format!("{request:?}").contains("placeholder"));
    }
}
