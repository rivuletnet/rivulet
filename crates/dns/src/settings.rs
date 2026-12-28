//! Validation of DNS server settings, shared by all server types.
use ipnet::IpNet;
use rivulet_config::rules::{Condition, Matcher};
use rivulet_core::{addr::DomainName, component::SettingsError, tag::Tag};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{net::IpAddr, time::Duration};

/// A server address: a literal IP or a host name that needs a bootstrap.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Host {
    /// Numeric address.
    Ip(IpAddr),
    /// Host name, resolved through the server's bootstrap.
    Domain(DomainName),
}
impl Host {
    fn parse(s: &str) -> Option<Self> {
        let unbracketed = s
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(s);
        if let Ok(ip) = unbracketed.parse() {
            return Some(Self::Ip(ip));
        }
        DomainName::new(s).ok().map(Self::Domain)
    }
}
impl std::fmt::Display for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ip(ip) => ip.fmt(f),
            Self::Domain(name) => f.write_str(name.as_str()),
        }
    }
}

/// How a server whose address is a host name finds that name's addresses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Bootstrap {
    /// Fixed addresses, tried in order.
    Addresses(Vec<IpAddr>),
    /// Another DNS server, queried for A and AAAA records of the host name.
    Server(Tag),
}

/// Per-server cache behavior.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct CachePolicy {
    /// Store answers. Concurrent identical queries are merged either way.
    pub enabled: bool,
    /// Lower bound applied to answer TTLs, in seconds.
    pub min_ttl: u32,
    /// Upper bound applied to answer TTLs, in seconds.
    pub max_ttl: Option<u32>,
    /// Answer from an expired entry while refreshing it in the background.
    pub serve_stale: bool,
    /// How long after expiry an entry may still be served stale (RFC 8767's
    /// maximum stale timer); older entries are queried upstream again.
    #[serde(rename = "max_stale_secs", serialize_with = "seconds")]
    pub max_stale: Duration,
}
/// Default for [`CachePolicy::max_stale`]: one day, within RFC 8767's
/// suggested range of one to three days.
pub const DEFAULT_MAX_STALE: Duration = Duration::from_secs(24 * 3600);
impl Default for CachePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            min_ttl: 0,
            max_ttl: None,
            serve_stale: true,
            max_stale: DEFAULT_MAX_STALE,
        }
    }
}
fn seconds<S: serde::Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u64(d.as_secs())
}

/// Whether an answer must have all or at least one address satisfying the condition.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptMode {
    /// Every address satisfies the condition.
    AllIps,
    /// At least one address satisfies the condition.
    AnyIp,
}

#[derive(Clone, Debug)]
pub(crate) struct Remote {
    pub host: Host,
    pub port: u16,
    pub bootstrap: Option<Bootstrap>,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Tls {
    pub server_name: Option<String>,
    pub certificate: Option<String>,
}
#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub servers: Vec<Tag>,
    pub accept: Option<(AcceptMode, Condition)>,
    /// Rule sets the `accept` condition uses, with the settings-relative
    /// path of each use, in document order.
    pub rule_sets: Vec<(String, Tag)>,
    pub otherwise: Option<Tag>,
    pub speculative: bool,
    pub fail_on_nxdomain: bool,
}
#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Udp(Remote),
    Tcp(Remote),
    Dot(Remote, Tls),
    Doh(Remote, Tls, String),
    System,
    Group(Group),
    FakeIp(FakeIpSettings),
    Tailscale(crate::names::NamesSettings),
}
/// Settings of a `fakeip` server.
#[derive(Clone, Debug)]
pub(crate) struct FakeIpSettings {
    pub ranges: crate::fakeip::FakeIpRanges,
    pub ttl: u32,
}
/// Validated settings of one DNS server, stored as the factory's opaque settings.
#[derive(Clone, Debug)]
pub(crate) struct Settings {
    pub kind: Kind,
    pub timeout: Duration,
    pub client_subnet: Option<IpNet>,
    pub cache: CachePolicy,
}
impl Settings {
    pub fn remote(&self) -> Option<&Remote> {
        match &self.kind {
            Kind::Udp(r) | Kind::Tcp(r) | Kind::Dot(r, _) | Kind::Doh(r, _, _) => Some(r),
            Kind::System | Kind::Group(_) | Kind::FakeIp(_) | Kind::Tailscale(_) => None,
        }
    }
}

pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

struct Reader<'a> {
    object: &'a Map<String, Value>,
    errors: Vec<SettingsError>,
}
impl<'a> Reader<'a> {
    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(SettingsError {
            path: path.into(),
            message: message.into(),
        })
    }
    fn allow(&mut self, fields: &[&str]) {
        let unknown: Vec<_> = self
            .object
            .keys()
            .filter(|k| !fields.contains(&k.as_str()))
            .cloned()
            .collect();
        for key in unknown {
            self.error(format!("/{key}"), "unknown field");
        }
    }
    fn get(&self, key: &str) -> Option<&'a Value> {
        self.object.get(key)
    }
    fn string(&mut self, key: &str) -> Option<&'a str> {
        let value = self.get(key)?;
        let s = value.as_str();
        if s.is_none() {
            self.error(format!("/{key}"), "expected a string");
        }
        s
    }
    fn bool(&mut self, key: &str, default: bool) -> bool {
        match self.get(key) {
            None => default,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                self.error(format!("/{key}"), "expected a boolean");
                default
            }
        }
    }
    fn tag(&mut self, path: String, value: &Value) -> Option<Tag> {
        let tag = value.as_str().and_then(|s| Tag::new(s).ok());
        if tag.is_none() {
            self.error(path, "expected a server tag");
        }
        tag
    }
}

/// Parses a duration such as `500ms`, `5s`, `2m` or `1h`.
pub(crate) fn duration(s: &str) -> Option<Duration> {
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

fn subnet(s: &str) -> Option<IpNet> {
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(ip.into());
    }
    s.parse().ok()
}

const REMOTE: &[&str] = &[
    "server",
    "port",
    "bootstrap",
    "timeout",
    "client_subnet",
    "cache",
];

/// Validates the settings of the given server type.
pub(crate) fn parse(kind: &str, value: &Value) -> Result<Settings, Vec<SettingsError>> {
    let Some(object) = value.as_object() else {
        return Err(vec![SettingsError {
            path: String::new(),
            message: "expected an object".into(),
        }]);
    };
    let mut r = Reader {
        object,
        errors: Vec::new(),
    };
    let common = |r: &mut Reader<'_>| -> (Duration, Option<IpNet>, CachePolicy) {
        let timeout = match r.string("timeout") {
            None => DEFAULT_TIMEOUT,
            Some(s) => match duration(s).filter(|d| !d.is_zero()) {
                Some(d) => d,
                None => {
                    r.error("/timeout", "expected a positive duration such as 5s");
                    DEFAULT_TIMEOUT
                }
            },
        };
        let client_subnet = r.string("client_subnet").and_then(|s| {
            let net = subnet(s);
            if net.is_none() {
                r.error("/client_subnet", "expected an IP address or prefix");
            }
            net
        });
        let cache = cache(r);
        (timeout, client_subnet, cache)
    };
    let kind = match kind {
        "udp" | "tcp" | "dot" | "doh" => {
            let mut fields = REMOTE.to_vec();
            if kind == "dot" || kind == "doh" {
                fields.push("tls");
            }
            if kind == "doh" {
                fields.push("path");
            }
            r.allow(&fields);
            let default_port = match kind {
                "dot" => 853,
                "doh" => 443,
                _ => 53,
            };
            let remote = remote(&mut r, default_port);
            let tls = if kind == "dot" || kind == "doh" {
                tls(&mut r)
            } else {
                Tls::default()
            };
            let path = r.string("path").unwrap_or("/dns-query").to_owned();
            if !path.starts_with('/') || path.chars().any(|c| c.is_ascii_control() || c == ' ') {
                r.error("/path", "expected an absolute request path");
            }
            remote.map(|remote| match kind {
                "udp" => Kind::Udp(remote),
                "tcp" => Kind::Tcp(remote),
                "dot" => Kind::Dot(remote, tls),
                _ => Kind::Doh(remote, tls, path),
            })
        }
        "system" => {
            r.allow(&["timeout", "client_subnet", "cache"]);
            Some(Kind::System)
        }
        "fakeip" => {
            r.allow(&["inet4_range", "inet6_range", "ttl"]);
            fakeip(&mut r).map(Kind::FakeIp)
        }
        "tailscale" => {
            r.allow(&[
                "endpoint",
                "accept_default_resolvers",
                "accept_search_domain",
            ]);
            tailscale(&mut r).map(Kind::Tailscale)
        }
        "group" => {
            r.allow(&[
                "servers",
                "accept",
                "otherwise",
                "speculative",
                "fail_on_nxdomain",
                "cache",
            ]);
            group(&mut r).map(Kind::Group)
        }
        _ => {
            r.error("", "unknown DNS server type");
            None
        }
    };
    let (timeout, client_subnet, mut cache) = common(&mut r);
    if matches!(kind, Some(Kind::FakeIp(_) | Kind::Tailscale(_))) {
        // The answers come from local state that changes on its own
        // (the address store, the network map); they are never cached.
        cache.enabled = false;
        cache.serve_stale = false;
    }
    match kind {
        Some(kind) if r.errors.is_empty() => Ok(Settings {
            kind,
            timeout,
            client_subnet,
            cache,
        }),
        _ => Err(r.errors),
    }
}

fn tailscale(r: &mut Reader<'_>) -> Option<crate::names::NamesSettings> {
    let endpoint = match r.object.get("endpoint") {
        Some(Value::String(tag)) => match Tag::new(tag) {
            Ok(tag) => Some(tag),
            Err(e) => {
                r.error("/endpoint", e);
                None
            }
        },
        _ => {
            r.error("/endpoint", "expected the tag of a tailscale endpoint");
            None
        }
    };
    let flag = |r: &mut Reader<'_>, key: &str| match r.object.get(key) {
        None => Some(false),
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => {
            r.error(format!("/{key}"), "expected true or false");
            None
        }
    };
    let accept_default_resolvers = flag(r, "accept_default_resolvers");
    let accept_search_domain = flag(r, "accept_search_domain")?;
    Some(crate::names::NamesSettings {
        endpoint: endpoint?,
        accept_default_resolvers: accept_default_resolvers?,
        accept_search_domain,
    })
}

fn fakeip(r: &mut Reader<'_>) -> Option<FakeIpSettings> {
    use crate::fakeip::{DEFAULT_INET4_RANGE, DEFAULT_INET6_RANGE, DEFAULT_TTL, FakeIpRanges};
    // Absent means the default range; `null` turns the family off.
    fn range<N: std::str::FromStr>(
        r: &mut Reader<'_>,
        key: &str,
        default: &str,
        min_size_bits: u8,
        width: u8,
    ) -> Option<N> {
        let text = match r.get(key) {
            None => default.to_owned(),
            Some(Value::Null) => return None,
            Some(Value::String(s)) => s.clone(),
            Some(_) => {
                r.error(
                    format!("/{key}"),
                    "expected a prefix such as 198.18.0.0/15, or null",
                );
                return None;
            }
        };
        let Ok(net) = text.parse::<IpNet>() else {
            r.error(
                format!("/{key}"),
                "expected a prefix such as 198.18.0.0/15, or null",
            );
            return None;
        };
        if net.max_prefix_len() != width {
            r.error(format!("/{key}"), "wrong address family");
            return None;
        }
        if net.prefix_len() > width - min_size_bits {
            r.error(
                format!("/{key}"),
                "the range is too small (at least 8 addresses)",
            );
            return None;
        }
        text.parse().ok()
    }
    let inet4 = range(r, "inet4_range", DEFAULT_INET4_RANGE, 3, 32);
    let inet6 = range(r, "inet6_range", DEFAULT_INET6_RANGE, 3, 128);
    let ttl = match r.get("ttl") {
        None => DEFAULT_TTL,
        Some(v) => match v.as_u64().and_then(|t| u32::try_from(t).ok()) {
            Some(t) if t > 0 => t,
            _ => {
                r.error("/ttl", "expected a positive number of seconds");
                DEFAULT_TTL
            }
        },
    };
    if inet4.is_none() && inet6.is_none() && r.errors.is_empty() {
        r.error("", "at least one of inet4_range and inet6_range is needed");
    }
    Some(FakeIpSettings {
        ranges: FakeIpRanges { inet4, inet6 },
        ttl,
    })
}

fn cache(r: &mut Reader<'_>) -> CachePolicy {
    let mut policy = CachePolicy::default();
    let Some(value) = r.get("cache") else {
        return policy;
    };
    let Some(object) = value.as_object() else {
        r.error("/cache", "expected an object");
        return policy;
    };
    let mut inner = Reader {
        object,
        errors: Vec::new(),
    };
    inner.allow(&["enabled", "min_ttl", "max_ttl", "serve_stale", "max_stale"]);
    policy.enabled = inner.bool("enabled", true);
    policy.serve_stale = inner.bool("serve_stale", true);
    if let Some(s) = inner.string("max_stale") {
        match duration(s) {
            Some(d) => policy.max_stale = d,
            None => inner.error("/max_stale", "expected a duration such as 24h"),
        }
    }
    for (key, slot) in [("min_ttl", 0), ("max_ttl", 1)] {
        let Some(value) = inner.get(key) else {
            continue;
        };
        match value.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(n) if slot == 0 => policy.min_ttl = n,
            Some(n) => policy.max_ttl = Some(n),
            None => inner.error(format!("/{key}"), "expected seconds as an integer"),
        }
    }
    if policy.max_ttl.is_some_and(|max| max < policy.min_ttl) {
        inner.error("/max_ttl", "max_ttl is below min_ttl");
    }
    for mut e in inner.errors {
        e.path = format!("/cache{}", e.path);
        r.errors.push(e);
    }
    policy
}

fn remote(r: &mut Reader<'_>, default_port: u16) -> Option<Remote> {
    let host = match r.string("server") {
        None => {
            if r.get("server").is_none() {
                r.error("/server", "missing server address");
            }
            None
        }
        Some(s) => {
            let host = Host::parse(s);
            if host.is_none() {
                r.error("/server", "expected an IP address or host name");
            }
            host
        }
    };
    let port = match r.get("port") {
        None => default_port,
        Some(v) => match v.as_u64().and_then(|n| u16::try_from(n).ok()) {
            Some(p) if p != 0 => p,
            _ => {
                r.error("/port", "expected a port number");
                default_port
            }
        },
    };
    let bootstrap = match r.get("bootstrap") {
        None => None,
        Some(Value::String(_)) => {
            let value = r.get("bootstrap").unwrap();
            r.tag("/bootstrap".into(), value).map(Bootstrap::Server)
        }
        Some(Value::Array(items)) => {
            let mut ips = Vec::new();
            for (i, item) in items.iter().enumerate() {
                match item.as_str().and_then(|s| s.parse().ok()) {
                    Some(ip) => ips.push(ip),
                    None => r.error(format!("/bootstrap/{i}"), "expected an IP address"),
                }
            }
            if items.is_empty() {
                r.error("/bootstrap", "expected at least one address");
            }
            Some(Bootstrap::Addresses(ips))
        }
        Some(_) => {
            r.error(
                "/bootstrap",
                "expected a server tag or a list of IP addresses",
            );
            None
        }
    };
    if matches!(host, Some(Host::Ip(_))) && bootstrap.is_some() {
        r.error("/bootstrap", "bootstrap is only used with a host name");
    }
    Some(Remote {
        host: host?,
        port,
        bootstrap,
    })
}

fn tls(r: &mut Reader<'_>) -> Tls {
    let Some(value) = r.get("tls") else {
        return Tls::default();
    };
    let Some(object) = value.as_object() else {
        r.error("/tls", "expected an object");
        return Tls::default();
    };
    let mut inner = Reader {
        object,
        errors: Vec::new(),
    };
    inner.allow(&["server_name", "certificate"]);
    let server_name = inner.string("server_name").map(str::to_owned);
    if let Some(name) = &server_name
        && Host::parse(name).is_none()
    {
        inner.error("/server_name", "expected a host name or IP address");
    }
    let certificate = inner.string("certificate").map(str::to_owned);
    if let Some(pem) = &certificate
        && rivulet_tls::ClientConfig::builder(rivulet_tls::ChromeProfile::v154())
            .add_ca_pem(pem.as_bytes())
            .is_err()
    {
        inner.error("/certificate", "expected PEM CA certificates");
    }
    for mut e in inner.errors {
        e.path = format!("/tls{}", e.path);
        r.errors.push(e);
    }
    Tls {
        server_name,
        certificate,
    }
}

fn group(r: &mut Reader<'_>) -> Option<Group> {
    let servers = match r.get("servers") {
        Some(Value::Array(items)) if !items.is_empty() => items
            .iter()
            .enumerate()
            .filter_map(|(i, v)| r.tag(format!("/servers/{i}"), v))
            .collect::<Vec<_>>(),
        _ => {
            r.error("/servers", "expected a nonempty list of server tags");
            Vec::new()
        }
    };
    let otherwise = r
        .get("otherwise")
        .and_then(|v| r.tag("/otherwise".into(), v));
    let mut rule_sets = Vec::new();
    let accept = match r.get("accept") {
        None => None,
        Some(Value::Object(object)) if object.len() == 1 => {
            let (key, value) = object.iter().next().unwrap();
            let mode = match key.as_str() {
                "all_ips" => Some(AcceptMode::AllIps),
                "any_ip" => Some(AcceptMode::AnyIp),
                _ => {
                    r.error(format!("/accept/{key}"), "expected all_ips or any_ip");
                    None
                }
            };
            let condition = ip_condition(r, &format!("/accept/{key}"), value, &mut rule_sets);
            mode.zip(condition)
        }
        Some(_) => {
            r.error("/accept", "expected an object with all_ips or any_ip");
            None
        }
    };
    let speculative = r.bool("speculative", true);
    let fail_on_nxdomain = r.bool("fail_on_nxdomain", false);
    Some(Group {
        servers,
        accept,
        rule_sets,
        otherwise,
        speculative,
        fail_on_nxdomain,
    })
}

// Accepts the same shapes as routing conditions, restricted to address fields.
fn ip_condition(
    r: &mut Reader<'_>,
    path: &str,
    value: &Value,
    rule_sets: &mut Vec<(String, Tag)>,
) -> Option<Condition> {
    let Some(object) = value.as_object().filter(|o| !o.is_empty()) else {
        r.error(path, "expected a nonempty condition object");
        return None;
    };
    let mut parts = Vec::new();
    for (key, value) in object {
        let here = format!("{path}/{key}");
        let strings = |r: &mut Reader<'_>| -> Vec<(String, &str)> {
            match value {
                Value::String(s) => vec![(here.clone(), s.as_str())],
                Value::Array(items) if !items.is_empty() => items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| {
                        let s = v.as_str();
                        if s.is_none() {
                            r.error(format!("{here}/{i}"), "expected a string");
                        }
                        s.map(|s| (format!("{here}/{i}"), s))
                    })
                    .collect(),
                _ => {
                    r.error(here.clone(), "expected a string or a nonempty list");
                    Vec::new()
                }
            }
        };
        let part = match key.as_str() {
            "ip_cidr" => {
                let mut nets = Vec::new();
                for (p, s) in strings(r) {
                    match rivulet_config::rules::prefix(s) {
                        Some(net) => nets.push(net),
                        None => r.error(p, "invalid IP prefix"),
                    }
                }
                Condition::Field(Matcher::IpCidr(nets))
            }
            "ip_is_private" => match value.as_bool() {
                Some(b) => Condition::Field(Matcher::IpIsPrivate(b)),
                None => {
                    r.error(here, "expected a boolean");
                    continue;
                }
            },
            "rule_set" => {
                let mut tags = Vec::new();
                for (p, s) in strings(r) {
                    match Tag::new(s) {
                        Ok(tag) => {
                            rule_sets.push((p, tag.clone()));
                            tags.push(tag);
                        }
                        Err(_) => r.error(p, "expected a rule-set tag"),
                    }
                }
                Condition::Field(Matcher::RuleSet(tags))
            }
            "any" | "all" => {
                let Some(items) = value.as_array().filter(|v| !v.is_empty()) else {
                    r.error(here, "expected a nonempty list of conditions");
                    continue;
                };
                let inner: Vec<_> = items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| ip_condition(r, &format!("{here}/{i}"), v, rule_sets))
                    .collect();
                if key == "any" {
                    Condition::Any(inner)
                } else {
                    Condition::All(inner)
                }
            }
            "not" => match ip_condition(r, &here, value, rule_sets) {
                Some(c) => Condition::Not(Box::new(c)),
                None => continue,
            },
            _ => {
                r.error(
                    here,
                    "accept conditions may only use ip_cidr, ip_is_private, rule_set, any, all and not",
                );
                continue;
            }
        };
        parts.push(part);
    }
    Some(if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        Condition::All(parts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_server_types() {
        let s = parse(
            "doh",
            &json!({"server": "dns.example", "bootstrap": "local", "path": "/q", "timeout": "2s",
                    "client_subnet": "1.2.3.4", "cache": {"min_ttl": 10, "serve_stale": false}}),
        )
        .unwrap();
        let Kind::Doh(remote, _, path) = &s.kind else {
            panic!()
        };
        assert_eq!(remote.port, 443);
        assert_eq!(
            remote.bootstrap,
            Some(Bootstrap::Server(Tag::new("local").unwrap()))
        );
        assert_eq!(path, "/q");
        assert_eq!(s.timeout, Duration::from_secs(2));
        assert_eq!(s.client_subnet.unwrap().prefix_len(), 32);
        assert!(!s.cache.serve_stale && s.cache.min_ttl == 10);
        assert_eq!(s.cache.max_stale, DEFAULT_MAX_STALE);
        let s = parse(
            "udp",
            &json!({"server": "1.1.1.1", "cache": {"max_stale": "2h"}}),
        )
        .unwrap();
        assert_eq!(s.cache.max_stale, Duration::from_secs(7200));
        assert!(
            parse(
                "udp",
                &json!({"server": "1.1.1.1", "cache": {"max_stale": 5}})
            )
            .is_err()
        );
        let s = parse("udp", &json!({"server": "[::1]", "port": 5353})).unwrap();
        assert!(matches!(
            &s.kind,
            Kind::Udp(Remote {
                host: Host::Ip(_),
                port: 5353,
                ..
            })
        ));
    }

    #[test]
    fn reports_errors_with_paths() {
        let errors = parse(
            "udp",
            &json!({"server": "1.1.1.1", "bootstrap": ["8.8.8.8"], "extra": 1, "timeout": "soon"}),
        )
        .unwrap_err();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/extra", "/bootstrap", "/timeout"]);
        let errors = parse(
            "group",
            &json!({"servers": ["a"], "accept": {"all_ips": {"domain": ["x.test"]}}}),
        )
        .unwrap_err();
        assert_eq!(errors[0].path, "/accept/all_ips/domain");
        assert!(parse("group", &json!({"servers": []})).is_err());
    }

    #[test]
    fn group_accept_conditions() {
        let s = parse(
            "group",
            &json!({"servers": ["a", "b"], "otherwise": "c",
                    "accept": {"any_ip": {"any": [{"ip_cidr": "10.0.0.0/8"}, {"rule_set": ["cn"]}],
                                          "not": {"ip_is_private": true}}}}),
        )
        .unwrap();
        let Kind::Group(g) = s.kind else { panic!() };
        assert_eq!(g.servers.len(), 2);
        assert!(g.speculative && !g.fail_on_nxdomain);
        assert!(matches!(
            g.accept,
            Some((AcceptMode::AnyIp, Condition::All(_)))
        ));
    }

    #[test]
    fn durations() {
        assert_eq!(duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(duration("3m"), Some(Duration::from_secs(180)));
        assert_eq!(duration("3"), None);
        assert_eq!(duration("s"), None);
    }
}
