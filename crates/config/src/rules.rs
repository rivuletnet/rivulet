//! Ordered route and DNS policies, with a shared recursive condition schema.
mod identity;
pub(crate) mod mihomo;
mod pattern;
pub use mihomo::{Classical, classical};
pub use pattern::validate_domain_regex;

use crate::{
    source::Node,
    validate::{Names, Space},
};
use ipnet::IpNet;
use rivulet_core::{addr::DomainName, component::ResolveStrategy, tag::Tag};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::IpAddr, ops::RangeInclusive, time::Duration};

/// Ordered rules and optional fallback for one policy.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    /// First matching rule selects the action.
    pub rules: Vec<Rule>,
    /// Default outbound/endpoint or DNS server, according to the section.
    pub fallback: Option<Tag>,
}
/// Routing policy and rule-set descriptors.
#[derive(Clone, Debug, Default)]
pub struct Route {
    /// Ordered traffic policy.
    pub policy: Policy,
    /// Rule sets indexed by tag.
    pub rule_sets: BTreeMap<Tag, RuleSet>,
}
/// DNS selection policy.
#[derive(Clone, Debug)]
pub struct Dns {
    /// Ordered server selection rules.
    pub policy: Policy,
    /// Explicit address-family strategy, if configured.
    pub strategy: Option<ResolveStrategy>,
    /// `suppress_https_records`, if configured: whether hijacked HTTPS (type 65)
    /// queries get an empty answer. The engine's default is `true`.
    pub suppress_https_records: Option<bool>,
    /// Fixed answers, keyed by normalized host name.
    pub hosts: BTreeMap<String, Vec<IpAddr>>,
    /// Consult the operating system's hosts file.
    pub system_hosts: bool,
}
impl Default for Dns {
    fn default() -> Self {
        Self {
            policy: Policy::default(),
            strategy: None,
            suppress_https_records: None,
            hosts: BTreeMap::new(),
            system_hosts: true,
        }
    }
}
/// A rule-set resource. Parsing never opens the path or the URL.
#[derive(Clone, Debug)]
pub struct RuleSet {
    /// Where the rules come from.
    pub source: RuleSetSource,
    /// Encoding and interpretation of the file.
    pub format: RuleSetFormat,
}
/// Where a rule set's content comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleSetSource {
    /// A local file (`type: local`).
    Local {
        /// User-supplied local path.
        path: String,
    },
    /// A download (`type: remote`), cached as a local file.
    Remote(RemoteRuleSet),
}
/// A rule set downloaded over HTTP(S) and cached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRuleSet {
    /// The `http` or `https` URL, as configured.
    pub url: String,
    /// The parsed URL.
    pub parsed: HttpUrl,
    /// Time between update checks when nothing else says it.
    pub update_interval: Duration,
    /// The configuration itself says so, which a provider cannot change.
    pub interval_set: bool,
    /// Outbound or endpoint to download through; the system dialer when
    /// unset.
    pub download_detour: Option<Tag>,
}
impl RemoteRuleSet {
    /// Time between update checks of what comes from a provider that asked
    /// for `given`.
    pub fn interval(&self, given: Option<Duration>) -> Duration {
        given
            .filter(|_| !self.interval_set)
            .unwrap_or(self.update_interval)
    }
}
/// Default `update_interval` of a remote rule set: one day.
pub const DEFAULT_UPDATE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// An absolute `http` or `https` URL without user information; a fragment
/// is dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpUrl {
    /// Whether the scheme is `https`.
    pub tls: bool,
    /// Lowercase host name or IP address, without IPv6 brackets.
    pub host: String,
    /// Explicit port, or the scheme's default.
    pub port: u16,
    /// Path and query, starting with `/`.
    pub path: String,
}
impl HttpUrl {
    /// Parses an absolute URL such as `https://example.com/rules.srs`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (tls, rest) = if let Some(rest) = strip_prefix_ignore_case(text, "https://") {
            (true, rest)
        } else if let Some(rest) = strip_prefix_ignore_case(text, "http://") {
            (false, rest)
        } else {
            return Err("expected an http:// or https:// URL".into());
        };
        let rest = rest.split('#').next().unwrap_or_default();
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        if authority.contains('@') {
            return Err("user information in URLs is not supported".into());
        }
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (host, after) = bracketed
                .split_once(']')
                .ok_or("unterminated IPv6 address")?;
            host.parse::<std::net::Ipv6Addr>()
                .map_err(|_| "invalid IPv6 address")?;
            let port = match after {
                "" => None,
                p => Some(p.strip_prefix(':').ok_or("invalid authority")?),
            };
            (host, port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            }
        };
        if host.is_empty() {
            return Err("missing host".into());
        }
        if !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b':'))
        {
            return Err(format!("invalid host '{host}'"));
        }
        let default = if tls { 443 } else { 80 };
        let port = match port {
            None => default,
            Some(p) => p
                .parse::<u16>()
                .ok()
                .filter(|&p| p != 0)
                .ok_or_else(|| format!("invalid port '{p}'"))?,
        };
        if path.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return Err("spaces and control characters must be percent-encoded".into());
        }
        let path = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/{path}")
        };
        Ok(Self {
            tls,
            host: host.to_ascii_lowercase(),
            port,
            path,
        })
    }
    /// The `Host` header value: the host, bracketed if IPv6, with the port
    /// unless it is the scheme's default.
    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == if self.tls { 443 } else { 80 } {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
    /// Resolves a redirect `Location` against this URL: absolute URLs,
    /// scheme-relative (`//host/path`), absolute and relative paths.
    pub fn join(&self, location: &str) -> Result<Self, String> {
        let scheme = if self.tls { "https" } else { "http" };
        if location.starts_with("//") {
            Self::parse(&format!("{scheme}:{location}"))
        } else if location.starts_with('/') {
            Self::parse(&format!("{scheme}://{}{location}", self.authority()))
        } else if location.contains("://") {
            Self::parse(location)
        } else {
            let path = self.path.split('?').next().unwrap_or("/");
            let dir = &path[..=path.rfind('/').unwrap_or(0)];
            Self::parse(&format!("{scheme}://{}{dir}{location}", self.authority()))
        }
    }
}
/// The normalized URL: lowercase scheme and host, no default port, no
/// fragment.
impl std::fmt::Display for HttpUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scheme = if self.tls { "https" } else { "http" };
        write!(f, "{scheme}://{}{}", self.authority(), self.path)
    }
}
fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Parses a duration such as `90s`, `30m`, `12h` or `1d` (also `ms`).
pub fn parse_duration(s: &str) -> Option<Duration> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = s.split_at(split);
    let n: u64 = number.parse().ok()?;
    Some(match unit {
        "ms" => Duration::from_millis(n),
        "s" => Duration::from_secs(n),
        "m" => Duration::from_secs(n.checked_mul(60)?),
        "h" => Duration::from_secs(n.checked_mul(3600)?),
        "d" => Duration::from_secs(n.checked_mul(86_400)?),
        _ => return None,
    })
}
/// Rule-set representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleSetFormat {
    /// JSON rules.
    Json,
    /// Binary SRS rules.
    Srs,
    /// YAML with a payload list.
    MihomoYaml(MihomoBehavior),
    /// A line-delimited mihomo provider.
    MihomoText(MihomoBehavior),
    /// A binary mihomo provider with an optional behavior assertion.
    MihomoMrs(Option<MihomoBehavior>),
    /// A line-delimited Surge domain set.
    SurgeDomain,
}
impl RuleSetFormat {
    /// Canonical configuration spelling.
    pub fn name(self) -> &'static str {
        match self {
            Self::Json => "source",
            Self::Srs => "binary",
            Self::MihomoYaml(_) => "mihomo-yaml",
            Self::MihomoText(_) => "mihomo-text",
            Self::MihomoMrs(_) => "mihomo-mrs",
            Self::SurgeDomain => "surge-domain",
        }
    }
}
/// The kind of entries in a mihomo rule provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MihomoBehavior {
    /// Clash domain patterns.
    Domain,
    /// IPv4 or IPv6 prefixes.
    Ipcidr,
    /// Typed routing rules.
    Classical,
}
/// A complete rule with one terminal action.
#[derive(Clone, Debug)]
pub struct Rule {
    /// Optional label for explanations.
    pub name: Option<String>,
    /// Skip this rule during evaluation.
    pub disabled: bool,
    /// Permit destination IP predicates to use DNS for domain targets.
    pub resolve: bool,
    /// Match expression.
    pub condition: Condition,
    /// Action on match.
    pub action: Action,
}
/// Terminal action, extensible without changing condition parsing.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Action {
    /// Select an outbound or endpoint.
    Route(Tag),
    /// Reject a traffic flow.
    Reject(RejectMethod),
    /// Select a DNS server.
    Server(Tag),
}
/// Response to a rejected connection or query.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectMethod {
    /// Send a transport-level error.
    Default,
    /// Return DNS REFUSED.
    Refused,
    /// Silently discard the request.
    Drop,
}
/// Transport protocol as seen by routing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// Stream connection.
    Tcp,
    /// Datagram session.
    Udp,
    /// Control message.
    Icmp,
}
/// Kind of the network the device is on.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkType {
    /// Wi-Fi.
    Wifi,
    /// Wired Ethernet.
    Wired,
    /// Cellular data.
    Cellular,
    /// Anything else, such as another VPN's interface.
    Other,
}

impl NetworkType {
    /// Name used in rules.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Wired => "wired",
            Self::Cellular => "cellular",
            Self::Other => "other",
        }
    }
}
/// Source of a DNS query.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Intercepted client query.
    Hijack,
    /// Lookup requested by a traffic rule.
    Route,
    /// Outbound server bootstrap.
    Outbound,
}
/// Application protocol identified from the first payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    /// TLS ClientHello.
    Tls,
    /// HTTP/1.x request.
    Http,
    /// QUIC v1 or v2 Initial.
    Quic,
    /// BitTorrent handshake, uTP or DHT.
    Bittorrent,
    /// DNS query.
    Dns,
    /// STUN message.
    Stun,
}

impl Protocol {
    /// Every protocol, in the order explanations list them.
    pub const ALL: [Self; 6] = [
        Self::Quic,
        Self::Tls,
        Self::Http,
        Self::Bittorrent,
        Self::Dns,
        Self::Stun,
    ];
    /// Whether the first payload over `network` can be identified as this.
    pub fn runs_over(self, network: Network) -> bool {
        match self {
            Self::Tls | Self::Http => network == Network::Tcp,
            Self::Quic => network == Network::Udp,
            Self::Bittorrent | Self::Dns | Self::Stun => {
                matches!(network, Network::Tcp | Network::Udp)
            }
        }
    }
    /// Name used in rules and flow reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::Http => "http",
            Self::Quic => "quic",
            Self::Bittorrent => "bittorrent",
            Self::Dns => "dns",
            Self::Stun => "stun",
        }
    }
}

/// Recursively composed predicate.
#[derive(Clone, Debug)]
pub enum Condition {
    /// One field with its alternatives.
    Field(Matcher),
    /// Conjunction.
    All(Vec<Condition>),
    /// Disjunction.
    Any(Vec<Condition>),
    /// Negation.
    Not(Box<Condition>),
}
/// Process or package identifiers and their optional configuration-field location.
#[derive(Clone, Debug)]
pub struct ProcessMatch {
    /// Names or paths that can match.
    pub values: Vec<String>,
    /// JSON Pointer in the configuration, absent in imported rule-set data.
    pub path: Option<String>,
}

/// Typed match operands, in configuration order within each field.
#[derive(Clone, Debug)]
pub enum Matcher {
    /// Exact normalized domains.
    Domain(Vec<DomainName>),
    /// Domain suffix strings, retaining an explicit leading dot.
    DomainSuffix(Vec<String>),
    /// Literal substrings.
    DomainKeyword(Vec<String>),
    /// Regular expression source.
    DomainRegex(Vec<String>),
    /// Shell-style domain patterns.
    DomainWildcard(Vec<String>),
    /// Source address prefixes.
    SourceIpCidr(Vec<IpNet>),
    /// Private source address predicate.
    SourceIpIsPrivate(bool),
    /// Source ports.
    SourcePort(Vec<u16>),
    /// Inclusive source port intervals.
    SourcePortRange(Vec<RangeInclusive<u16>>),
    /// Authenticated ingress users.
    AuthUser(Vec<String>),
    /// DNS resource record types.
    QueryType(Vec<u16>),
    /// DNS query origin.
    Origin(Vec<Origin>),
    /// Destination IP prefixes.
    IpCidr(Vec<IpNet>),
    /// Private destination predicate.
    IpIsPrivate(bool),
    /// Destination ports.
    Port(Vec<u16>),
    /// Inclusive destination port intervals.
    PortRange(Vec<RangeInclusive<u16>>),
    /// Ingress network types.
    Network(Vec<Network>),
    /// Application protocols.
    Protocol(Vec<Protocol>),
    /// Executable file names.
    ProcessName(ProcessMatch),
    /// Full executable paths.
    ProcessPath(ProcessMatch),
    /// Android package names.
    PackageName(ProcessMatch),
    /// IP protocol numbers (6 TCP, 17 UDP, 1 ICMP, 58 ICMPv6, 47 GRE, ...).
    IpProtocol(Vec<u8>),
    /// Inbound identities.
    Inbound(Vec<Tag>),
    /// Local rule-set identities.
    RuleSet(Vec<Tag>),
    /// Runtime mode names.
    Mode(Vec<String>),
    /// Kinds of the network the device is on.
    NetworkType(Vec<NetworkType>),
    /// Names of the Wi-Fi network the device is on.
    WifiSsid(Vec<String>),
    /// Components whose claims include the destination: outbounds or
    /// endpoints in routing rules, DNS servers in DNS rules.
    PreferredBy(Vec<Tag>),
}
impl Matcher {
    /// The field of a rule this matches on, such as `domain_suffix`.
    pub fn field(&self) -> &'static str {
        match self {
            Self::Domain(_) => "domain",
            Self::DomainSuffix(_) => "domain_suffix",
            Self::DomainKeyword(_) => "domain_keyword",
            Self::DomainRegex(_) => "domain_regex",
            Self::DomainWildcard(_) => "domain_wildcard",
            Self::SourceIpCidr(_) => "source_ip_cidr",
            Self::SourceIpIsPrivate(_) => "source_ip_is_private",
            Self::SourcePort(_) => "source_port",
            Self::SourcePortRange(_) => "source_port_range",
            Self::AuthUser(_) => "auth_user",
            Self::QueryType(_) => "query_type",
            Self::Origin(_) => "origin",
            Self::IpCidr(_) => "ip_cidr",
            Self::IpIsPrivate(_) => "ip_is_private",
            Self::Port(_) => "port",
            Self::PortRange(_) => "port_range",
            Self::Network(_) => "network",
            Self::Protocol(_) => "protocol",
            Self::ProcessName(_) => "process_name",
            Self::ProcessPath(_) => "process_path",
            Self::PackageName(_) => "package_name",
            Self::IpProtocol(_) => "ip_protocol",
            Self::Inbound(_) => "inbound",
            Self::RuleSet(_) => "rule_set",
            Self::Mode(_) => "mode",
            Self::NetworkType(_) => "network_type",
            Self::WifiSsid(_) => "wifi_ssid",
            Self::PreferredBy(_) => "preferred_by",
        }
    }
}
pub(crate) fn sets(node: &Node<'_>, names: &Names) -> BTreeMap<Tag, RuleSet> {
    let mut result = BTreeMap::new();
    for entry in node.array_field("rule_sets") {
        if !entry.object() {
            continue;
        }
        let remote = match entry.value.get("type").map(|t| t.as_str()) {
            None | Some(Some("local")) => false,
            Some(Some("remote")) => true,
            Some(_) => {
                entry
                    .field("type")
                    .error("expected local or remote rule set");
                continue;
            }
        };
        let tag = entry.field("tag").read();
        let behavior = entry.field("behavior");
        let format = entry.field("format").read::<String>().and_then(|format| {
            let format = match format.as_str() {
                "mihomo-yaml" => return behavior.read().map(RuleSetFormat::MihomoYaml),
                "mihomo-text" => return behavior.read().map(RuleSetFormat::MihomoText),
                "mihomo-mrs" => {
                    return if entry.value.get("behavior").is_none() {
                        Some(RuleSetFormat::MihomoMrs(None))
                    } else {
                        match behavior.read()? {
                            MihomoBehavior::Classical => {
                                behavior.error("mihomo-mrs supports domain or ipcidr");
                                None
                            }
                            kind => Some(RuleSetFormat::MihomoMrs(Some(kind))),
                        }
                    };
                }
                "source" | "json" => RuleSetFormat::Json,
                "binary" | "srs" => RuleSetFormat::Srs,
                "surge-domain" => RuleSetFormat::SurgeDomain,
                _ => {
                    entry.field("format").error("unknown rule-set format");
                    return None;
                }
            };
            if entry.value.get("behavior").is_some() {
                behavior.error("behavior is only supported for mihomo formats");
            }
            Some(format)
        });
        let source = if remote {
            entry.fields(&[
                "tag",
                "type",
                "format",
                "behavior",
                "url",
                "update_interval",
                "download_detour",
            ]);
            remote_settings(&entry, names).map(RuleSetSource::Remote)
        } else {
            entry.fields(&["tag", "type", "format", "behavior", "path"]);
            let path = entry.field("path").read::<String>();
            if path.as_deref() == Some("") {
                entry.field("path").error("empty rule-set path");
            }
            path.map(|path| RuleSetSource::Local { path })
        };
        if let (Some(tag), Some(source), Some(format)) = (tag, source, format)
            && result.insert(tag, RuleSet { source, format }).is_some()
        {
            entry.field("tag").error("duplicate rule-set tag");
        }
    }
    result
}
pub(crate) fn remote_settings(entry: &Node<'_>, names: &Names) -> Option<RemoteRuleSet> {
    read_download(entry, DEFAULT_UPDATE_INTERVAL, |field| names.route(field))
}

pub(crate) fn read_download(
    entry: &Node<'_>,
    default_interval: Duration,
    detour: impl FnOnce(&Node<'_>) -> Option<Tag>,
) -> Option<RemoteRuleSet> {
    let url_field = entry.field("url");
    let url = url_field.read::<String>();
    let parsed = url.as_deref().and_then(|url| match HttpUrl::parse(url) {
        Ok(parsed) => Some(parsed),
        Err(e) => {
            url_field.error(e);
            None
        }
    });
    let update_interval = if entry.has("update_interval") {
        let field = entry.field("update_interval");
        field.read::<String>().and_then(|text| {
            let parsed = parse_duration(&text).filter(|d| !d.is_zero());
            if parsed.is_none() {
                field.error("expected a positive duration such as 12h or 1d");
            }
            parsed
        })
    } else {
        Some(default_interval)
    };
    let download_detour = if entry.has("download_detour") {
        Some(detour(&entry.field("download_detour")))
    } else {
        None
    };
    Some(RemoteRuleSet {
        url: url?,
        parsed: parsed?,
        update_interval: update_interval?,
        interval_set: entry.has("update_interval"),
        download_detour: download_detour.map_or(Some(None), |d| d.map(Some))?,
    })
}
enum PolicyKind {
    Traffic,
    Dns,
}
impl PolicyKind {
    fn action(&self, n: &Node<'_>, names: &Names) -> Option<Action> {
        let action = n.value.get("action").map_or(Some("route"), |v| v.as_str());
        let (field, other) = match self {
            Self::Traffic => ("outbound", "server"),
            Self::Dns => ("server", "outbound"),
        };
        if n.has(other) {
            n.field(other).error("target is invalid for this section");
        }
        if n.has("method") && action != Some("reject") {
            n.field("method").error("method requires reject");
        }
        match action {
            Some("route") => self.target(&n.field(field), names).map(|tag| match self {
                PolicyKind::Traffic => Action::Route(tag),
                PolicyKind::Dns => Action::Server(tag),
            }),
            Some("reject") => {
                if n.has(field) {
                    n.field(field).error("reject does not accept a target");
                }
                let method = match (self, n.value.get("method").map(|m| m.as_str())) {
                    (_, Some(Some("drop"))) => RejectMethod::Drop,
                    (Self::Traffic, None | Some(Some("default"))) => RejectMethod::Default,
                    (Self::Dns, None | Some(Some("refused"))) => RejectMethod::Refused,
                    _ => {
                        n.field("method").error("invalid reject method");
                        return None;
                    }
                };
                Some(Action::Reject(method))
            }
            _ => {
                n.field("action").error("unsupported action");
                None
            }
        }
    }

    fn target(&self, n: &Node<'_>, names: &Names) -> Option<Tag> {
        match self {
            Self::Traffic => names.route(n),
            Self::Dns => names.dns_server(n),
        }
    }
}
pub(crate) fn policies(
    root: &Node<'_>,
    names: &Names,
    rule_sets: BTreeMap<Tag, RuleSet>,
) -> (Route, Dns) {
    let r = root.field("route");
    let d = root.field("dns");
    if root.has("route") {
        r.object();
        r.fields(&["rules", "rule_sets", "final"]);
    }
    if root.has("dns") {
        d.object();
        d.fields(&[
            "servers",
            "rules",
            "final",
            "strategy",
            "suppress_https_records",
            "hosts",
            "system_hosts",
        ]);
    }
    let route = policy(
        &r,
        PolicyKind::Traffic,
        names,
        &rule_sets,
        !root.has("managed") && !root.has("follow"),
    );
    let dns = policy(&d, PolicyKind::Dns, names, &rule_sets, false);
    answerable(&d);
    let strategy = d
        .has("strategy")
        .then(|| d.field("strategy").read())
        .flatten();
    let suppress_https_records = d
        .has("suppress_https_records")
        .then(|| d.field("suppress_https_records").read())
        .flatten();
    let system_hosts = d
        .has("system_hosts")
        .then(|| d.field("system_hosts").read())
        .flatten()
        .unwrap_or(true);
    let hosts = if d.has("hosts") {
        fixed_hosts(&d.field("hosts"))
    } else {
        BTreeMap::new()
    };
    (
        Route {
            policy: route,
            rule_sets,
        },
        Dns {
            policy: dns,
            strategy,
            suppress_https_records,
            hosts,
            system_hosts,
        },
    )
}

/// Reports DNS servers wired so that ordinary names can never resolve.
fn answerable(dns: &Node<'_>) {
    let servers = dns.array_field("servers");
    let find = |tag: &serde_json::Value| servers.iter().find(|s| s.value.get("tag") == Some(tag));
    let fake = |n: &Node<'_>| find(n.value).is_some_and(|s| s.value["type"] == "fakeip");
    for server in &servers {
        // These need real addresses, and a group takes the first answer.
        for key in ["bootstrap", "otherwise"] {
            if server.has(key) && fake(&server.field(key)) {
                server
                    .field(key)
                    .error("a FakeIP server gives no real address");
            }
        }
        if server.value["type"] == "group" {
            for member in server.array_field("servers") {
                if fake(&member) {
                    member.error("a FakeIP server gives no real address");
                }
            }
        }
    }
    // Names outside the tailnet are NXDOMAIN there.
    let tailnet_only = |tag: &serde_json::Value| {
        find(tag).is_some_and(|s| {
            s.value["type"] == "tailscale" && s.value["accept_default_resolvers"] != true
        })
    };
    let Some(last) = dns.value.get("final").filter(|tag| tailnet_only(tag)) else {
        return;
    };
    let others = dns.value["rules"].as_array().is_some_and(|rules| {
        rules.iter().any(|r| {
            r.get("server")
                .is_some_and(|tag| tag != last && !tailnet_only(tag))
        })
    });
    if !others {
        dns.field("final").error(
            "this server answers only tailnet names; choose another one or set accept_default_resolvers",
        );
    }
}

fn fixed_hosts(node: &Node<'_>) -> BTreeMap<String, Vec<IpAddr>> {
    let mut hosts = BTreeMap::new();
    if let Some(entries) = node.value.as_object() {
        for key in entries.keys() {
            let entry = node.field(key);
            let name = match DomainName::new(key) {
                Ok(name) => name,
                Err(error) => {
                    entry.error(error);
                    continue;
                }
            };
            let addresses = entry.array().iter().filter_map(Node::read).collect();
            if hosts.insert(name.as_str().to_owned(), addresses).is_some() {
                entry.error("duplicate normalized host name");
            }
        }
    } else {
        node.error("expected object");
    }
    hosts
}
fn alternatives<T>(n: &Node<'_>, f: impl Fn(&Node<'_>) -> Option<T>) -> Vec<T> {
    let items = n.choices();
    if items.is_empty() {
        n.error("expected at least one alternative");
    }
    items.iter().filter_map(f).collect()
}
fn parse_string<T>(n: &Node<'_>, f: impl FnOnce(&str) -> Option<T>, message: &str) -> Option<T> {
    let s = n.read::<String>()?;
    f(&s).or_else(|| {
        n.error(message);
        None
    })
}
fn condition(
    n: &Node<'_>,
    names: &Names,
    sets: &BTreeMap<Tag, RuleSet>,
    kind: &PolicyKind,
    top: bool,
) -> Option<Condition> {
    let obj = n.value.as_object().or_else(|| {
        n.error("expected condition object");
        None
    })?;
    let mut parts = Vec::new();
    for key in obj.keys() {
        let field = n.field(key);
        match key.as_str() {
            "action" | "outbound" | "server" | "method" | "disabled" | "resolve" | "name"
                if top => {}
            "any" | "all" => {
                let children = field.array();
                if children.is_empty() {
                    field.error("expected at least one condition");
                }
                let children = children
                    .iter()
                    .filter_map(|c| condition(c, names, sets, kind, false))
                    .collect();
                parts.push(if key == "any" {
                    Condition::Any(children)
                } else {
                    Condition::All(children)
                });
            }
            "not" => {
                if let Some(child) = condition(&field, names, sets, kind, false) {
                    parts.push(Condition::Not(Box::new(child)))
                }
            }
            "query_type" | "origin" if matches!(kind, PolicyKind::Traffic) => {
                field.error("DNS-only condition")
            }
            "protocol" | "process_name" | "process_path" | "package_name"
                if matches!(kind, PolicyKind::Dns) =>
            {
                field.error("unknown condition field")
            }
            "process_name" | "process_path" | "package_name" => {
                let values = field.array();
                if values.is_empty() {
                    field.error("expected at least one value");
                }
                let values = ProcessMatch {
                    values: values.iter().filter_map(|v| v.read()).collect(),
                    path: Some(field.path.clone()),
                };
                let matcher = match key.as_str() {
                    "process_name" => Matcher::ProcessName(values),
                    "process_path" => Matcher::ProcessPath(values),
                    _ => Matcher::PackageName(values),
                };
                parts.push(Condition::Field(matcher));
            }
            "protocol" => {
                let values = field.array();
                if values.is_empty() {
                    field.error("expected at least one protocol");
                }
                parts.push(Condition::Field(Matcher::Protocol(
                    values.iter().filter_map(|v| v.read()).collect(),
                )));
            }
            "preferred_by" => parts.push(Condition::Field(Matcher::PreferredBy(alternatives(
                &field,
                |v| match kind {
                    PolicyKind::Traffic => names.route(v),
                    PolicyKind::Dns => names.dns_preference(v),
                },
            )))),
            _ => {
                if let Some(m) = matcher(key, &field, names, sets) {
                    parts.push(Condition::Field(m))
                }
            }
        }
    }
    Some(Condition::All(parts))
}
/// Parses a single address or CIDR prefix.
pub fn prefix(s: &str) -> Option<IpNet> {
    s.parse()
        .ok()
        .or_else(|| s.parse::<std::net::IpAddr>().ok().map(IpNet::from))
}
/// Parses an inclusive range with at least one endpoint.
pub fn port_range(s: &str) -> Option<RangeInclusive<u16>> {
    let (a, b) = s.split_once(':')?;
    if a.is_empty() && b.is_empty() {
        return None;
    }
    let a = if a.is_empty() { 0 } else { a.parse().ok()? };
    let b = if b.is_empty() {
        u16::MAX
    } else {
        b.parse().ok()?
    };
    (a <= b).then_some(a..=b)
}
fn matcher(
    key: &str,
    n: &Node<'_>,
    names: &Names,
    sets: &BTreeMap<Tag, RuleSet>,
) -> Option<Matcher> {
    Some(match key {
        "domain" => Matcher::Domain(alternatives(n, |v| {
            parse_string(v, |s| DomainName::new(s).ok(), "invalid domain")
        })),
        "domain_suffix" => Matcher::DomainSuffix(alternatives(n, |v| {
            parse_string(
                v,
                |s| {
                    DomainName::new(s.strip_prefix('.').unwrap_or(s))
                        .ok()
                        .map(|_| s.into())
                },
                "invalid domain suffix",
            )
        })),
        "domain_keyword" => Matcher::DomainKeyword(alternatives(n, |v| v.read())),
        "domain_regex" => Matcher::DomainRegex(alternatives(n, |v| {
            parse_string(
                v,
                |s| regex_syntax::Parser::new().parse(s).ok().map(|_| s.into()),
                "invalid regular expression",
            )
        })),
        "domain_wildcard" => Matcher::DomainWildcard(alternatives(n, |v| v.read())),
        "auth_user" => Matcher::AuthUser(alternatives(n, |v| v.read())),
        "origin" => Matcher::Origin(alternatives(n, |v| v.read())),
        "query_type" => Matcher::QueryType(alternatives(n, |v| {
            if let Some(s) = v.value.as_str() {
                query_type(s).or_else(|| {
                    v.error("unknown DNS query type");
                    None
                })
            } else {
                v.read()
            }
        })),
        "ip_cidr" | "source_ip_cidr" => {
            let values = alternatives(n, |v| parse_string(v, prefix, "invalid IP prefix"));
            if key == "ip_cidr" {
                Matcher::IpCidr(values)
            } else {
                Matcher::SourceIpCidr(values)
            }
        }
        "ip_is_private" => Matcher::IpIsPrivate(n.read()?),
        "source_ip_is_private" => Matcher::SourceIpIsPrivate(n.read()?),
        "port" => Matcher::Port(alternatives(n, |v| v.read())),
        "source_port" => Matcher::SourcePort(alternatives(n, |v| v.read())),
        "port_range" | "source_port_range" => {
            let values = alternatives(n, |v| {
                parse_string(v, port_range, "invalid inclusive port range")
            });
            if key == "port_range" {
                Matcher::PortRange(values)
            } else {
                Matcher::SourcePortRange(values)
            }
        }
        "network" => Matcher::Network(alternatives(n, |v| v.read())),
        "ip_protocol" => Matcher::IpProtocol(alternatives(n, |v| {
            if let Some(s) = v.value.as_str() {
                ip_protocol(s).or_else(|| {
                    v.error("unknown IP protocol");
                    None
                })
            } else {
                v.read()
            }
        })),
        "inbound" => Matcher::Inbound(alternatives(n, |v| names.arrival(v))),
        "rule_set" => Matcher::RuleSet(alternatives(n, |v| {
            let tag = v.read()?;
            if !sets.contains_key(&tag) {
                v.error("unknown rule set");
            }
            names.used(Space::RuleSet, &tag, v);
            Some(tag)
        })),
        "mode" => Matcher::Mode(alternatives(n, |v| v.read())),
        "network_type" => Matcher::NetworkType(alternatives(n, |v| v.read())),
        "wifi_ssid" => Matcher::WifiSsid(alternatives(n, |v| {
            parse_string(v, |s| (!s.is_empty()).then(|| s.into()), "empty Wi-Fi name")
        })),
        _ => {
            n.error("unknown condition field");
            return None;
        }
    })
}

fn policy(
    section: &Node<'_>,
    kind: PolicyKind,
    names: &Names,
    rule_sets: &BTreeMap<Tag, RuleSet>,
    require_final: bool,
) -> Policy {
    let fallback = section
        .has("final")
        .then(|| kind.target(&section.field("final"), names))
        .flatten();
    if !section.has("final")
        && (require_final
            || section.value["servers"]
                .as_array()
                .is_some_and(|v| !v.is_empty()))
    {
        section.field("final").error("explicit final required");
    }
    let rules = section
        .array_field("rules")
        .into_iter()
        .filter_map(|n| {
            if !n.object() {
                return None;
            }
            let cond = condition(&n, names, rule_sets, &kind, true);
            let action = kind.action(&n, names);
            Some(Rule {
                name: n.has("name").then(|| n.field("name").read()).flatten(),
                resolve: n.has("resolve") && n.field("resolve").read().unwrap_or(false),
                disabled: n.has("disabled") && n.field("disabled").read().unwrap_or(false),
                condition: cond?,
                action: action?,
            })
        })
        .collect();
    Policy { rules, fallback }
}

/// The IP protocol names `ip_protocol` accepts, with their IANA numbers.
pub const IP_PROTOCOLS: &[(&str, u8)] = &[
    ("icmp", 1),
    ("igmp", 2),
    ("ipip", 4),
    ("tcp", 6),
    ("udp", 17),
    ("ipv6", 41),
    ("rsvp", 46),
    ("gre", 47),
    ("esp", 50),
    ("ah", 51),
    ("icmpv6", 58),
    ("ipv6-icmp", 58),
    ("ospf", 89),
    ("pim", 103),
    ("vrrp", 112),
    ("l2tp", 115),
    ("sctp", 132),
    ("udplite", 136),
];

/// Looks up an IP protocol by name (see [`IP_PROTOCOLS`], any case) or
/// decimal number.
pub fn ip_protocol(s: &str) -> Option<u8> {
    let lower = s.to_ascii_lowercase();
    IP_PROTOCOLS
        .iter()
        .find(|(name, _)| *name == lower)
        .map(|(_, n)| *n)
        .or_else(|| s.parse().ok())
}

/// Looks up an IANA DNS RR type mnemonic or decimal type number.
pub fn query_type(s: &str) -> Option<u16> {
    Some(match s.to_ascii_uppercase().as_str() {
        "A" => 1,
        "NS" => 2,
        "MD" => 3,
        "MF" => 4,
        "CNAME" => 5,
        "SOA" => 6,
        "MB" => 7,
        "MG" => 8,
        "MR" => 9,
        "NULL" => 10,
        "WKS" => 11,
        "PTR" => 12,
        "HINFO" => 13,
        "MINFO" => 14,
        "MX" => 15,
        "TXT" => 16,
        "RP" => 17,
        "AFSDB" => 18,
        "X25" => 19,
        "ISDN" => 20,
        "RT" => 21,
        "NSAP" => 22,
        "NSAP-PTR" => 23,
        "SIG" => 24,
        "KEY" => 25,
        "PX" => 26,
        "GPOS" => 27,
        "AAAA" => 28,
        "LOC" => 29,
        "NXT" => 30,
        "EID" => 31,
        "NIMLOC" => 32,
        "SRV" => 33,
        "ATMA" => 34,
        "NAPTR" => 35,
        "KX" => 36,
        "CERT" => 37,
        "A6" => 38,
        "DNAME" => 39,
        "SINK" => 40,
        "OPT" => 41,
        "APL" => 42,
        "DS" => 43,
        "SSHFP" => 44,
        "IPSECKEY" => 45,
        "RRSIG" => 46,
        "NSEC" => 47,
        "DNSKEY" => 48,
        "DHCID" => 49,
        "NSEC3" => 50,
        "NSEC3PARAM" => 51,
        "TLSA" => 52,
        "SMIMEA" => 53,
        "DELEGPARAM" => 54,
        "HIP" => 55,
        "NINFO" => 56,
        "RKEY" => 57,
        "TALINK" => 58,
        "CDS" => 59,
        "CDNSKEY" => 60,
        "OPENPGPKEY" => 61,
        "CSYNC" => 62,
        "ZONEMD" => 63,
        "SVCB" => 64,
        "HTTPS" => 65,
        "DSYNC" => 66,
        "HHIT" => 67,
        "BRID" => 68,
        "UNECE" => 69,
        "ISO" => 70,
        "SPF" => 99,
        "UINFO" => 100,
        "UID" => 101,
        "GID" => 102,
        "UNSPEC" => 103,
        "NID" => 104,
        "L32" => 105,
        "L64" => 106,
        "LP" => 107,
        "EUI48" => 108,
        "EUI64" => 109,
        "NXNAME" => 128,
        "TKEY" => 249,
        "TSIG" => 250,
        "IXFR" => 251,
        "AXFR" => 252,
        "MAILB" => 253,
        "MAILA" => 254,
        "URI" => 256,
        "CAA" => 257,
        "AVC" => 258,
        "DOA" => 259,
        "AMTRELAY" => 260,
        "RESINFO" => 261,
        "WALLET" => 262,
        "CLA" => 263,
        "IPN" => 264,
        "TA" => 32768,
        "DLV" => 32769,
        "DELEG" => 61440,
        "ANY" | "*" => 255,
        s => return s.strip_prefix("TYPE").unwrap_or(s).parse().ok(),
    })
}
