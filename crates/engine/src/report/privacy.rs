//! What of a value a diagnostic report keeps.
//!
//! Every record goes through [`Privacy::record`] as JSON. A string is
//! kept only when one of these says so, in order:
//!
//! 1. Its field is never reported (credentials, accounts, device names,
//!    paths, URLs): it is removed.
//! 2. It is a domain, service or address: its category applies even
//!    when the value coincides with a protocol word or configured name.
//! 3. It is one of the protocol's fixed strings ([`SCHEMA_WORDS`]), such
//!    as `tcp` or a reason code: it is kept.
//! 4. Its field holds a category (`outbound`, `app`, …), or it is a name
//!    the report knows the category of (outbounds, subscriptions,
//!    networks): it is kept when its category is, otherwise replaced by
//!    the category's code for it.
//! 5. Its field holds names of the configuration that are not private
//!    (inbounds, rules, rule sets, protocols): it is kept.
//!
//! A number in a field named `port` or `…_port` is an address too.
//!
//! Anything else, free text included, is removed and counted, so a
//! string the rules do not know never reaches a report. A key of an
//! object made of lowercase letters, digits and `_` is a field name;
//! other keys are treated like strings of no field. Records keep names
//! in values, not as keys.
//! The header is written by the report itself and not filtered.
use rivulet_control::{SCHEMA_WORDS, types::ReportCategory};
use serde_json::{Map, Value};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::LazyLock,
};

/// Fields that never go into a report.
const NEVER: &[&str] = &[
    "account",
    "activity",
    "actor",
    "app_path",
    "base_dir",
    "device_name",
    "hardware_address",
    "host_name",
    "hostname",
    "labels",
    "login_name",
    "login_url",
    "mac",
    "magic_dns_suffix",
    "password",
    "path",
    "private_key",
    "public_key",
    "secret",
    "site_name",
    "tailnet",
    "token",
    "url",
    "user",
    "username",
];

/// How a field's strings are read.
#[derive(Clone, Copy)]
enum Field {
    /// Values of a category.
    Of(ReportCategory),
    /// Addresses, `host:port` or prefixes; a host name in them is a
    /// domain.
    Address,
    /// Names of the configuration that are not private.
    Config,
    /// A key of `config.facts`: words and names, by dots, each name
    /// read like a string of no field.
    Fact,
    /// Anything else.
    Other,
}

fn field(key: &str) -> Field {
    use ReportCategory::*;
    match key {
        "hosts" | "icon_domain" | "domain" | "registrable_domain" | "sni" | "server_name"
        | "host" | "public_suffix" => Field::Of(Domains),
        "source" | "destination" | "address" | "addresses" | "direct_address"
        | "external_address" | "previous_addresses" | "local_address" | "remote_address" => {
            Field::Address
        }
        // A node's server is an address even when it is a name.
        "server" | "servers" | "gateway" | "subnets" | "client_subnet" | "answer_server"
        | "node_ip" | "advertised_routes" | "approved_routes" | "routes_present"
        | "routes_missing" | "dns_servers" => Field::Of(Addresses),
        "network_id" | "wifi_name" | "ssid" => Field::Of(Networks),
        "outbound" | "outbounds" | "node" | "nodes" | "group" | "groups" | "member" | "members"
        | "selector" | "selectors" | "chain" | "detour" | "download_detour" | "subscription"
        | "subscriptions" | "tcp" | "udp" | "selected" => Field::Of(Nodes),
        "service" | "services" => Field::Of(Services),
        "app" | "apps" | "process" => Field::Of(Apps),
        "inbound" | "rule_name" | "rule_set" | "rule_sets" | "protocol" | "protocols" | "type" => {
            Field::Config
        }
        "fact" => Field::Fact,
        _ => Field::Other,
    }
}

static WORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| SCHEMA_WORDS.lines().collect());

/// What a known name is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Known {
    /// A value of a category.
    Of(ReportCategory),
    /// A name of the configuration that is not private.
    Config,
}

/// Prefix of a category's codes.
fn prefix(category: ReportCategory) -> &'static str {
    match category {
        ReportCategory::Addresses => "host",
        ReportCategory::Domains => "domain",
        ReportCategory::Networks => "net",
        ReportCategory::Nodes => "node",
        ReportCategory::Services => "service",
        ReportCategory::Apps => "app",
    }
}

fn index(category: ReportCategory) -> usize {
    ReportCategory::ALL
        .iter()
        .position(|c| *c == category)
        .expect("every category is in ALL")
}

/// Whether `ip` is not reachable from the internet: private, loopback,
/// link-local, unique local, or shared (CGNAT, Tailscale) addresses.
fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [a0, a1, ..] = a.octets();
            a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_unspecified()
                || (a0 == 100 && (64..128).contains(&a1))
        }
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            a.is_loopback()
                || a.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || a.to_ipv4_mapped().is_some_and(|v4| private(IpAddr::V4(v4)))
        }
    }
}

/// What the filter removed and saw, for the report's header.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    /// Distinct values seen of each category, as in [`ReportCategory::ALL`].
    pub seen: [HashSet<u64>; 6],
    /// Strings removed as not reportable at all.
    pub never: u64,
    /// Strings removed as of no known kind, free text included.
    pub text: u64,
}

/// The filter of one report.
pub(crate) struct Privacy<'a> {
    key: [u8; 32],
    keep: [bool; 6],
    known: &'a HashMap<String, Known>,
    pub tally: Tally,
}

impl<'a> Privacy<'a> {
    pub fn new(key: [u8; 32], keep: &[ReportCategory], known: &'a HashMap<String, Known>) -> Self {
        let mut kept = [false; 6];
        for c in keep {
            kept[index(*c)] = true;
        }
        Self {
            key,
            keep: kept,
            known,
            tally: Tally::default(),
        }
    }

    /// `record` with what it may keep.
    pub fn record(&mut self, record: Value) -> Value {
        self.value(Field::Other, record).unwrap_or(Value::Null)
    }

    fn value(&mut self, field: Field, value: Value) -> Option<Value> {
        match value {
            Value::String(s) => self.string(field, s).map(Value::String),
            Value::Array(items) => Some(Value::Array(
                items
                    .into_iter()
                    .filter_map(|v| self.value(field, v))
                    .collect(),
            )),
            Value::Object(map) => Some(Value::Object(self.object(map))),
            other => Some(other),
        }
    }

    fn object(&mut self, map: Map<String, Value>) -> Map<String, Value> {
        let mut out = Map::with_capacity(map.len());
        // InsightKey names the subject of a finding's evidence, a
        // conclusion's object what it is about. Other objects' names keep
        // their own classification.
        let name = match map.get("kind").and_then(Value::as_str) {
            Some("domain" | "site") => Field::Of(ReportCategory::Domains),
            Some("service") => Field::Of(ReportCategory::Services),
            Some("node" | "group" | "subscription") if map.contains_key("name") => {
                Field::Of(ReportCategory::Nodes)
            }
            Some("app") if map.contains_key("name") => Field::Of(ReportCategory::Apps),
            _ => Field::Other,
        };
        for (key, value) in map {
            let (key, field) = if plain(&key) {
                if NEVER.contains(&key.as_str()) {
                    self.tally.never += 1;
                    continue;
                }
                // Ports are addresses.
                if (key == "port" || key.ends_with("_port"))
                    && let Value::Number(port) = &value
                {
                    self.code(ReportCategory::Addresses, &format!(":{port}"));
                    if self.keep[index(ReportCategory::Addresses)] {
                        out.insert(key, value);
                    }
                    continue;
                }
                // Attention keys repeat the raw subject. Leave the composite
                // out even if a configuration name happens to match it.
                // A conclusion's key is its kind, its object's kind and its
                // object.
                if key == "key"
                    && value.as_str().is_some_and(|s| {
                        s.starts_with("service_down:")
                            || s.starts_with("managed_failed:")
                            || s.matches(':').count() >= 2
                    })
                {
                    self.tally.text += 1;
                    continue;
                }
                let field = if key == "name" { name } else { field(&key) };
                (key, field)
            } else {
                match self.string(Field::Other, key) {
                    Some(key) => (key, Field::Other),
                    None => continue,
                }
            };
            if let Some(value) = self.value(field, value) {
                out.insert(key, value);
            }
        }
        out
    }

    fn string(&mut self, field: Field, s: String) -> Option<String> {
        match field {
            Field::Of(ReportCategory::Services) => self.service(s),
            Field::Of(ReportCategory::Addresses) => {
                Some(self.address(&s, ReportCategory::Addresses))
            }
            Field::Of(ReportCategory::Domains) => Some(self.address(&s, ReportCategory::Domains)),
            // `source` can also be a protocol enum, e.g. a flow's path source.
            Field::Address if !s.contains('.') && WORDS.contains(s.as_str()) => Some(s),
            Field::Address => Some(self.address(&s, ReportCategory::Domains)),
            _ if WORDS.contains(s.as_str()) => Some(s),
            _ if looks_like_address(&s) => Some(self.address(&s, ReportCategory::Addresses)),
            Field::Of(ReportCategory::Apps) if s.contains('/') || s.contains('\\') => {
                self.tally.never += 1;
                None
            }
            Field::Of(category) => Some(self.of(category, s)),
            Field::Config => Some(s),
            Field::Fact => Some(self.fact(&s)),
            Field::Other => match self.known.get(&s) {
                Some(Known::Of(category)) => Some(self.of(*category, s)),
                Some(Known::Config) => Some(s),
                None => {
                    self.tally.text += 1;
                    None
                }
            },
        }
    }

    /// Causes and alerts share `service` between registrable domains and
    /// old service IDs. Only an unambiguous ID uses the service opt-in.
    fn service(&mut self, s: String) -> Option<String> {
        let id = s
            .strip_prefix("legacy:")
            .or_else(|| s.strip_prefix("atlas:"))
            .unwrap_or(&s);
        if !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Some(self.of(ReportCategory::Services, s));
        }
        if looks_like_address(id) || rivulet_core::addr::DomainName::new(host_port(id).0).is_ok() {
            return Some(self.address(id, ReportCategory::Domains));
        }
        self.tally.text += 1;
        None
    }

    /// A fact's key with its names kept, coded or, when of no known
    /// kind, `*`.
    fn fact(&mut self, key: &str) -> String {
        key.split('.')
            .map(|segment| {
                let name = segment.replace("%2E", ".").replace("%25", "%");
                if !self.known.contains_key(&name) && plain(segment) {
                    return segment.to_owned();
                }
                match self.string(Field::Other, name) {
                    Some(s) => s.replace('%', "%25").replace('.', "%2E"),
                    None => "*".to_owned(),
                }
            })
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The report's code of `value` of `category`, counting it.
    fn code(&mut self, category: ReportCategory, value: &str) -> [u8; 32] {
        let mut input = Vec::with_capacity(value.len() + 1);
        input.push(index(category) as u8);
        input.extend_from_slice(value.as_bytes());
        let mac = rivulet_tls::crypto::hmac_sha256(&self.key, &input);
        let id = u64::from_le_bytes(mac[..8].try_into().expect("8 bytes"));
        self.tally.seen[index(category)].insert(id);
        mac
    }

    fn hex(mac: &[u8; 32]) -> String {
        mac[..3].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `value` of `category`, kept or as its code.
    fn of(&mut self, category: ReportCategory, value: String) -> String {
        let mac = self.code(category, &value);
        if self.keep[index(category)] {
            value
        } else {
            format!("{}-{}", prefix(category), Self::hex(&mac))
        }
    }

    fn ip(&mut self, ip: IpAddr) -> String {
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            v4 => v4,
        };
        let mac = self.code(ReportCategory::Addresses, &ip.to_string());
        if self.keep[index(ReportCategory::Addresses)] {
            return ip.to_string();
        }
        let family = if ip.is_ipv4() { "ip4" } else { "ip6" };
        let scope = if private(ip) { "private" } else { "public" };
        format!("{family}-{scope}-{}", Self::hex(&mac))
    }

    /// An address, `host:port`, `[v6]:port` or prefix; a host name in it
    /// counts in `names`. The port stays only with the addresses.
    fn address(&mut self, s: &str, names: ReportCategory) -> String {
        let ports = self.keep[index(ReportCategory::Addresses)];
        if let Some(ip) = ip_literal(s) {
            return self.ip(ip);
        }
        if let Ok(socket) = s.parse::<std::net::SocketAddr>() {
            let ip = self.ip(socket.ip());
            return match (ports, socket.ip()) {
                (true, IpAddr::V6(_)) => format!("[{ip}]:{}", socket.port()),
                (true, IpAddr::V4(_)) => format!("{ip}:{}", socket.port()),
                (false, _) => ip,
            };
        }
        if let Some((ip, len)) = s.split_once('/')
            && let Ok(ip) = ip.parse::<IpAddr>()
            && len.parse::<u8>().is_ok()
        {
            return format!("{}/{len}", self.ip(ip));
        }
        let (host, port) = host_port(s);
        let host = self.of(names, host.to_owned());
        match port {
            Some(port) if ports => format!("{host}:{port}"),
            _ => host,
        }
    }
}

fn host_port(s: &str) -> (&str, Option<&str>) {
    match s.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => {
            (host, Some(port))
        }
        _ => (s, None),
    }
}

fn ip_literal(s: &str) -> Option<IpAddr> {
    s.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(s)
        .parse()
        .ok()
}

/// Whether `s` is made of lowercase letters, digits and `_`, starting
/// with a letter, as field names are.
fn plain(s: &str) -> bool {
    s.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `s` is an address, a socket address or a prefix.
fn looks_like_address(s: &str) -> bool {
    ip_literal(s).is_some()
        || s.parse::<std::net::SocketAddr>().is_ok()
        || s.split_once('/')
            .is_some_and(|(ip, len)| ip.parse::<IpAddr>().is_ok() && len.parse::<u8>().is_ok())
}

/// A fresh key for a report's codes.
pub(crate) fn new_key() -> [u8; 32] {
    let mut key = [0; 32];
    rivulet_tls::crypto::random(&mut key);
    key
}

/// `key` as the cursor carries it.
pub(crate) fn key_hex(key: &[u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

/// A key the cursor carried.
pub(crate) fn key_of(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}
