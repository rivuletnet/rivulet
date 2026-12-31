mod links;
mod options;
mod sip008;
mod transport;

use crate::{
    FactoryLookup,
    import::{ContentError, unreadable},
};
use base64ct::{Base64, Base64Unpadded, Base64Url, Base64UrlUnpadded, Encoding};
use rivulet_core::{component::ComponentKind, tag::Tag};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    net::IpAddr,
};
use url::Url;

type Object = Map<String, Value>;
type Rejected = (SkipReason, String);

/// A subscription node that passed the protocol's regular settings validator.
#[derive(Clone, PartialEq, Eq)]
pub struct NodeDefinition {
    /// Current display name.
    pub name: String,
    /// Validated outbound object in Rivulet's configuration format.
    pub outbound: Value,
    pub(super) original_name: Option<String>,
    pub(super) index: usize,
}

impl fmt::Debug for NodeDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeDefinition").finish_non_exhaustive()
    }
}

impl NodeDefinition {
    /// Name before any rename steps, used for filter matching.
    pub fn original_name(&self) -> &str {
        self.original_name.as_deref().unwrap_or(&self.name)
    }

    /// One-based position in the source's node list.
    pub fn source_index(&self) -> usize {
        self.index
    }

    /// Identity of a node independently of its display name.
    pub fn fingerprint(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        let (base, extra) = self.identity();
        base.hash(&mut hash);
        if let Some(extra) = extra {
            extra.hash(&mut hash);
        }
        hash.finish()
    }

    pub(super) fn identity(&self) -> ([&Value; 12], Option<[&Value; 6]>) {
        let node = &self.outbound;
        let mut identity = [
            &node["type"],
            &node["server"],
            &node["server_port"],
            &node["server_ports"],
            &node["username"],
            &node["password"],
            // Keep established fingerprints stable. These credentials
            // occur on mutually exclusive node types.
            node.get("security").unwrap_or(&node["method"]),
            node.get("encryption").unwrap_or(&node["psk"]),
            &node["uuid"],
            node.get("path").unwrap_or(&node["obfs"]["password"]),
            node.get("host")
                .unwrap_or(&node["tls"]["reality"]["public_key"]),
            if matches!(node["type"].as_str(), Some("masque" | "trusttunnel")) {
                &node["quic"]
            } else {
                &node["tls"]["reality"]["short_id"]
            },
        ];
        if node["type"] != "tsubasa" {
            return (identity, None);
        }
        identity[3] = &node["also"]; // Tsubasa has no server_ports.
        // A server can issue different client addresses with one password.
        identity[8..].copy_from_slice(&[
            &node["address"],
            &node["obfs"],
            &node["fec"],
            &node["paths"],
        ]);
        // Explicit defaults and omitted settings select the same session. Keep
        // the original fingerprint for nodes with no additional options.
        let extra = [
            if node["pq"] == true {
                &Value::Null
            } else {
                &node["pq"]
            },
            if node["transport"] == "udp" {
                &Value::Null
            } else {
                &node["transport"]
            },
            &node["look"],
            if node["sni"] == "www.example.com" {
                &Value::Null
            } else {
                &node["sni"]
            },
            &node["relay_password"],
            &node["streams"],
        ];
        (
            identity,
            extra.iter().any(|v| !v.is_null()).then_some(extra),
        )
    }
}

/// Allocates ordered, unique tags within the outbound namespace.
#[derive(Clone, Debug, Default)]
pub struct Tags {
    used: BTreeSet<Tag>,
    suffixes: BTreeMap<String, usize>,
}

impl Tags {
    /// Starts with the configured names reserved.
    pub fn new(reserved: impl IntoIterator<Item = Tag>) -> Self {
        Self {
            used: reserved.into_iter().collect(),
            suffixes: BTreeMap::new(),
        }
    }

    /// Allocates a tag for this display name, optionally scoped by subscription.
    pub fn allocate(&mut self, name: &str, prefix: Option<&Tag>) -> Tag {
        let name = name.chars().filter(|c| !c.is_control()).collect::<String>();
        let name = if name.trim().is_empty() {
            "node"
        } else {
            &name
        };
        let stem = match prefix {
            Some(prefix) => {
                let prefix = prefix.as_str();
                format!("{}/{name}", &prefix[..prefix.floor_char_boundary(46)])
            }
            None => name.to_owned(),
        };
        let stem = &stem[..stem.floor_char_boundary(64)];
        let index = self.suffixes.entry(stem.into()).or_insert(1);
        loop {
            let suffix = if *index == 1 {
                String::new()
            } else {
                format!(" ({index})")
            };
            *index += 1;
            let end = stem.floor_char_boundary(64 - suffix.len());
            let tag = Tag::new(&format!("{}{suffix}", &stem[..end])).expect("bounded tag");
            if self.used.insert(tag.clone()) {
                return tag;
            }
        }
    }
}

/// Why one entry could not be imported.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// Protocol unavailable in the kernel.
    UnsupportedType,
    /// A protocol option cannot be represented.
    UnsupportedField,
    /// A malformed entry or invalid settings.
    InvalidField,
}

impl SkipReason {
    /// Stable reason for a skipped node, with what the example names as the
    /// source writes it.
    pub fn details(self, example: &str) -> rivulet_core::reason::Reason {
        use rivulet_core::reason::Reason;
        let word = (!example.contains(' ')).then(|| example.to_owned());
        match self {
            Self::UnsupportedType => Reason::subscription_unsupported_type(word),
            Self::UnsupportedField => Reason::subscription_unsupported_option(word),
            Self::InvalidField => Reason::subscription_invalid_field(word),
        }
    }
}

/// An entry rejected during parsing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Skip {
    /// One-based entry index within the node list.
    pub index: usize,
    /// What the source calls the node, when that can be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Machine-readable reason.
    pub reason: SkipReason,
    /// Credential-free example of the problem.
    pub example: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Result of parsing a node list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Import {
    /// Accepted nodes, in their current order.
    pub nodes: Vec<NodeDefinition>,
    /// Skipped nodes, in source order.
    pub skipped: Vec<Skip>,
    /// Effects of the configured steps, in execution order.
    pub process: Vec<super::ProcessEffect>,
}

impl Import {
    /// Why there is no node in it. Those that the steps left out were there.
    pub fn unusable(&self) -> Option<ContentError> {
        let left_out = self.process.iter().any(|step| {
            matches!(step, super::ProcessEffect::Include(n) | super::ProcessEffect::Exclude(n) if *n > 0)
        });
        if left_out || !self.nodes.is_empty() {
            None
        } else if self.skipped.is_empty() {
            Some(ContentError::NoNodes)
        } else {
            Some(ContentError::NoUsableNodes(self.skipped.len()))
        }
    }
}

/// Detects and maps a Clash document, sing-box JSON, SIP008 or a list of URI
/// links. What is wrong is said without quoting credential values.
pub fn parse(text: &str, factories: &dyn FactoryLookup) -> Result<Import, ContentError> {
    if text.len() > super::MAX_BYTES {
        return Err(ContentError::TooLarge);
    }
    let text = text.trim_start_matches('\u{feff}').trim();
    let mut result = Import::default();
    let mut add = |i, name: Option<String>, node: Result<(String, Object), Rejected>| match node
        .and_then(|mapped| validate_node(mapped, factories))
    {
        Ok((name, outbound)) => result.nodes.push(NodeDefinition {
            name,
            outbound,
            original_name: None,
            index: i + 1,
        }),
        Err((reason, example)) => result.skipped.push(Skip {
            index: i + 1,
            name: name.filter(|name| !name.contains("://")),
            reason,
            details: Some(reason.details(&example)),
            example,
        }),
    };
    let decoded;
    let list = if is_links(text) {
        Some(text)
    } else {
        decoded = decode_base64(&text.split_ascii_whitespace().collect::<String>())
            .and_then(|b| String::from_utf8(b).ok())
            .filter(|s| is_links(s));
        decoded.as_deref()
    };
    if let Some(list) = list {
        for (index, line) in links(list).enumerate() {
            add(index, links::name(line), map_link(line));
        }
        return Ok(result);
    }
    let (nodes, clash) = structured(text)?;
    for (index, node) in nodes.into_iter().enumerate() {
        let name = [&node["name"], &node["tag"]]
            .into_iter()
            .find_map(Value::as_str);
        add(index, name.map(str::to_owned), map_node(node, clash));
    }
    Ok(result)
}

/// The nodes of a document, and whether they are written as Clash does.
fn structured(text: &str) -> Result<(Vec<Value>, bool), ContentError> {
    let value = if text.starts_with(['{', '[', '/']) {
        serde_json::from_str::<Value>(text)
            .ok()
            // With comments, or the flow style of YAML.
            .or_else(|| crate::structure::document(text).ok())
            .or_else(|| serde_saphyr::from_str(text).ok())
    } else {
        serde_saphyr::from_str(text).ok()
    };
    let nodes = |value: Value| match value {
        Value::Array(nodes) => Some(nodes),
        _ => None,
    };
    match value {
        Some(Value::Object(mut object)) => {
            for (key, clash) in [("outbounds", false), ("proxies", true)] {
                if let Some(value) = object.remove(key) {
                    return Ok((nodes(value).ok_or(ContentError::NoNodes)?, clash));
                }
            }
            if let Some(servers) = object
                .remove("servers")
                .or_else(|| object.remove("configs"))
                .and_then(nodes)
                .filter(|servers| servers.iter().all(sip008::is_server))
            {
                return Ok((servers.into_iter().map(sip008::node).collect(), false));
            }
            if object.get("type").is_some_and(Value::is_string) {
                return Ok((vec![Value::Object(object)], false));
            }
            Err(unreadable(text))
        }
        Some(Value::Array(list)) if !list.is_empty() && list.iter().all(sip008::is_server) => {
            Ok((list.into_iter().map(sip008::node).collect(), false))
        }
        Some(Value::Array(list)) if list.iter().any(|node| node["type"].is_string()) => {
            Ok((list, false))
        }
        _ => Err(unreadable(text)),
    }
}

/// Whether an option of a direct or block outbound can go without changing it.
pub(crate) fn moot(kind: &str, key: &str, value: &Value) -> bool {
    options::moot(kind, key, value)
}

/// Whether a text is a list of links. Some have lines about the list before
/// them, such as `STATUS=` and `REMARKS=`.
fn is_links(text: &str) -> bool {
    let link = |line: &str| {
        line.split_once("://")
            .is_some_and(|(scheme, _)| valid_scheme(scheme))
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .find(|line| !about_list(line))
        .is_some_and(link)
}

/// A line that says something of the whole list: `STATUS=`, `REMARKS=`.
fn about_list(line: &str) -> bool {
    line.split_once('=').is_some_and(|(key, _)| {
        !key.is_empty() && key.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
    })
}

pub(crate) fn validate_node(
    (name, mut outbound): (String, Object),
    factories: &dyn FactoryLookup,
) -> Result<(String, Value), Rejected> {
    let kind = outbound["type"].as_str().expect("mapped type");
    let factory = factories
        .lookup(ComponentKind::Outbound, kind)
        .ok_or_else(|| unsupported_type(kind))?;
    let kind = outbound.remove("type").expect("mapped type");
    let settings = Value::Object(outbound);
    let validated = factory.validate(&settings).map_err(|issues| {
        let path = issues.first().map_or("", |e| e.path.as_str());
        invalid(if path.is_empty() {
            "node settings"
        } else {
            path
        })
    })?;
    // Downloaded definitions cannot read local files or refer to local components.
    if !factory.files(&validated).is_empty() || !factory.references(&validated).is_empty() {
        return Err(unsupported("local file or component reference"));
    }
    let Value::Object(mut outbound) = settings else {
        unreachable!()
    };
    outbound.insert("type".into(), kind);
    Ok((name, Value::Object(outbound)))
}

fn links(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !about_list(l))
}

fn valid_scheme(scheme: &str) -> bool {
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    Base64::decode_vec(text)
        .or_else(|_| Base64Unpadded::decode_vec(text))
        .or_else(|_| Base64Url::decode_vec(text))
        .or_else(|_| Base64UrlUnpadded::decode_vec(text))
        .ok()
}

fn invalid(field: &str) -> Rejected {
    (SkipReason::InvalidField, field.to_owned())
}

fn unsupported(field: &str) -> Rejected {
    (SkipReason::UnsupportedField, field.to_owned())
}

pub(crate) fn unsupported_type(kind: &str) -> Rejected {
    let example = word(kind, "unknown node type");
    (SkipReason::UnsupportedType, example.to_owned())
}

fn canonical_type(kind: &str) -> Result<&'static str, Rejected> {
    Ok(match kind {
        "ss" | "shadowsocks" => "shadowsocks",
        "socks" | "socks5" => "socks",
        "http" | "https" => "http",
        "snell" => "snell",
        "anytls" => "anytls",
        "vless" => "vless",
        "trojan" => "trojan",
        "vmess" => "vmess",
        "tuic" => "tuic",
        "tsubasa" => "tsubasa",
        "hysteria2" | "hy2" => "hysteria2",
        "naive" | "naive+https" | "naive+quic" => "naive",
        _ => return Err(unsupported_type(kind)),
    })
}

pub(crate) fn map_node(node: Value, clash: bool) -> Result<(String, Object), Rejected> {
    let Value::Object(mut input) = node else {
        return Err(invalid("node"));
    };
    if input.get("type").is_some_and(|v| v == "tsubasa") && input.values().any(Value::is_null) {
        return Err(invalid("node settings"));
    }
    if clash {
        options::clash_types(&mut input);
    } else {
        input.retain(|_, value| !value.is_null());
    }
    let kind = input
        .remove("type")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| invalid("type"))?;
    // Accept these structured node types only. Share links have their
    // own encodings, and Mihomo MASQUE uses key-based device credentials.
    let protocol = match kind.as_str() {
        "trusttunnel" => "trusttunnel",
        "masque" if !clash => "masque",
        "masque" => return Err(unsupported("private-key")),
        _ => canonical_type(&kind)?,
    };
    let name = input.remove(if clash { "name" } else { "tag" });
    let mut outbound = Object::new();
    let mut tls = Object::new();
    if kind == "naive+quic" {
        outbound.insert("quic".into(), true.into());
    }
    if clash && matches!(protocol, "vless" | "vmess" | "trojan") {
        transport::clash(&mut input, &mut outbound)?;
    }
    if protocol != "tsubasa" {
        input.retain(|key, value| !options::moot(protocol, key, value));
    }
    let clash_reality = if clash && protocol == "vless" {
        let encoding = input.remove("packet-encoding").unwrap_or_else(|| {
            if input
                .get("flow")
                .and_then(Value::as_str)
                .is_some_and(vision_flow)
            {
                "xudp".into()
            } else {
                "".into()
            }
        });
        outbound.insert("packet_encoding".into(), encoding);
        input
            .remove("reality-opts")
            .map(clash_reality_options)
            .transpose()?
    } else {
        None
    };
    if clash
        && protocol == "trusttunnel"
        && let Some(alpn) = input.remove("alpn")
    {
        let expected = if input.get("quic") == Some(&Value::Bool(true)) {
            "h3"
        } else {
            "h2"
        };
        if alpn != json!([expected]) {
            return Err(unsupported("alpn"));
        }
    }
    if clash
        && protocol == "shadowsocks"
        && let Some(on) = input.remove("udp-over-tcp")
    {
        let version = input.remove("udp-over-tcp-version").unwrap_or(json!(1));
        outbound.insert(
            "udp_over_tcp".into(),
            json!({"enabled": on, "version": version}),
        );
    }
    if clash && protocol == "hysteria2" {
        clash_hysteria2(&mut input, &mut outbound)?;
    }
    if kind == "https" {
        tls.insert("enabled".into(), true.into());
    }
    for (key, value) in input {
        let field = match (clash, protocol, key.as_str()) {
            (_, _, "server") => "server",
            (
                _,
                "tsubasa",
                "password" | "address" | "obfs" | "fec" | "paths" | "pq" | "streams" | "transport"
                | "look" | "sni" | "relay_password" | "also",
            ) => key.as_str(),
            (true, "tsubasa", "relay-password") => "relay_password",
            (_, "vless" | "vmess" | "tuic", "uuid") => "uuid",
            (false, "vless" | "vmess", "packet_encoding")
            | (false, "vless" | "vmess" | "trojan", "multiplex") => key.as_str(),
            (false, "vless" | "vmess" | "trojan", "transport") => {
                outbound.insert("transport".into(), transport::checked(value)?);
                continue;
            }
            (_, "vless", "encryption") if value == "none" || clash && value == "" => continue,
            (_, "vless", "encryption") if value.is_string() => "encryption",
            (true, "vmess", "cipher") => "security",
            (true, "vmess", "alterId") if value == "0" => continue,
            (true, "vmess", "alterId") => "alter_id",
            (true, "vmess", "packet-encoding") => "packet_encoding",
            (true, "vmess", "global-padding") => "global_padding",
            (true, "vmess", "authenticated-length") => "authenticated_length",
            (
                false,
                "vmess",
                "security" | "alter_id" | "global_padding" | "authenticated_length",
            ) => key.as_str(),
            (false, "tuic", "congestion_control" | "udp_relay_mode" | "heartbeat") => key.as_str(),
            (true, "tuic", "congestion-controller") => "congestion_control",
            (true, "tuic", "udp-relay-mode") => "udp_relay_mode",
            (true, "tuic", "heartbeat-interval") => {
                let ms = value
                    .as_u64()
                    .ok_or_else(|| invalid("heartbeat-interval"))?;
                outbound.insert("heartbeat".into(), format!("{ms}ms").into());
                continue;
            }
            (_, "masque" | "trusttunnel", "username" | "password" | "quic")
            | (false, "masque", "path" | "mtu" | "host") => key.as_str(),
            (true, "trusttunnel", "health-check") if value == true => continue,
            (_, "naive", "quic") if kind == "naive" => "quic",
            (_, "vless", "flow") if value == "" => continue,
            (_, "vless", "flow") if value.as_str().is_some_and(vision_flow) => "flow",
            (_, "vless", "flow") => return Err(unsupported("flow")),
            (true, _, "port") | (false, _, "server_port") => "server_port",
            (
                _,
                "shadowsocks" | "anytls" | "socks" | "http" | "naive" | "hysteria2" | "trojan"
                | "tuic",
                "password",
            ) => "password",
            (false, "hysteria2", "obfs" | "hop_interval" | "up_mbps" | "down_mbps") => key.as_str(),
            (false, "hysteria2", "server_ports") => {
                let value = if value.is_string() {
                    Value::Array(vec![value])
                } else {
                    value
                };
                outbound.insert("server_ports".into(), value);
                continue;
            }
            (_, "socks" | "http" | "naive", "username") => "username",
            (true, "shadowsocks", "cipher") | (false, "shadowsocks", "method") => "method",
            (_, "shadowsocks", "plugin") => "plugin",
            (true, "shadowsocks", "plugin-opts") => {
                outbound.insert("plugin_opts".into(), clash_plugin(value)?);
                continue;
            }
            (false, "shadowsocks", "plugin_opts" | "multiplex" | "udp_over_tcp")
            | (false, "socks", "udp_over_tcp" | "version")
            | (false, "naive", "udp_over_tcp")
            | (_, "snell", "version" | "psk" | "mode" | "reuse")
            | (
                false,
                "anytls",
                "idle_session_check_interval"
                | "idle_session_timeout"
                | "min_idle_session"
                | "client_metadata",
            ) => key.as_str(),
            (true, "anytls", "idle-session-check-interval" | "idle-session-timeout") => {
                let seconds = value.as_u64().ok_or_else(|| invalid(&key))?;
                outbound.insert(key.replace('-', "_"), format!("{seconds}s").into());
                continue;
            }
            (true, "anytls", "min-idle-session") => "min_idle_session",
            (
                true,
                "http" | "anytls" | "naive" | "vless" | "hysteria2" | "vmess" | "trojan" | "tuic"
                | "trusttunnel",
                "sni" | "servername",
            ) => {
                if value != "" {
                    tls.insert("server_name".into(), value);
                }
                continue;
            }
            (
                true,
                "http" | "anytls" | "naive" | "vless" | "hysteria2" | "trojan" | "vmess" | "tuic",
                "tls",
            ) => {
                tls.insert("enabled".into(), value);
                continue;
            }
            (
                false,
                "http" | "anytls" | "naive" | "vless" | "hysteria2" | "vmess" | "trojan" | "tuic"
                | "trusttunnel" | "masque",
                "tls",
            ) => {
                tls = tls_options(value, protocol)?;
                continue;
            }
            (
                true,
                "http" | "anytls" | "vless" | "hysteria2" | "vmess" | "trojan" | "tuic"
                | "trusttunnel",
                "skip-cert-verify",
            ) if value.is_boolean() => {
                if value == true {
                    tls.insert("insecure".into(), value);
                }
                continue;
            }
            (true, "naive", "skip-cert-verify") if value == false => continue,
            (true, "socks" | "shadowsocks" | "snell", "skip-cert-verify" | "sni") => continue,
            (true, _, "tls") if value == false => continue,
            _ => return Err(unsupported(word(&key, "unrecognized node option"))),
        };
        if outbound.insert(field.into(), value).is_some() && protocol == "tsubasa" {
            return Err(invalid("duplicate node option"));
        }
    }
    if tls.get("enabled").is_some_and(|on| *on == false) && protocol != "trojan" {
        // The rest says how, were it on.
        tls.retain(|key, _| key == "enabled");
    }
    if let Some(reality) = clash_reality {
        // It proves the server's identity itself.
        tls.remove("insecure");
        transport::reality_compatible(&outbound)?;
        tls.insert("enabled".into(), true.into());
        tls.insert("reality".into(), reality);
    }
    if !tls.is_empty() {
        outbound.insert("tls".into(), Value::Object(tls));
    }
    finish(protocol, name, outbound)
}

fn hysteria_port_ranges(text: &str) -> Value {
    Value::Array(
        text.split(',')
            .map(|range| Value::String(range.trim().replace('-', ":")))
            .collect(),
    )
}

fn clash_hysteria2(input: &mut Object, outbound: &mut Object) -> Result<(), Rejected> {
    // Some providers write both.
    let (ports, mport) = (input.remove("ports"), input.remove("mport"));
    if let Some(ports) = ports.or(mport) {
        let ports = ports.as_str().ok_or_else(|| invalid("ports"))?;
        outbound.insert("server_ports".into(), hysteria_port_ranges(ports));
    }
    if let Some(interval) = input.remove("hop-interval") {
        let seconds = interval
            .as_u64()
            .or_else(|| interval.as_str()?.parse().ok())
            .ok_or_else(|| unsupported("hop-interval"))?;
        outbound.insert("hop_interval".into(), format!("{seconds}s").into());
    }
    for (key, field) in [("up", "up_mbps"), ("down", "down_mbps")] {
        if let Some(rate) = input.remove(key) {
            let mbps = rate
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .or_else(|| {
                    let rate = rate.as_str()?.trim();
                    let number = rate.strip_suffix("Mbps").unwrap_or(rate).trim();
                    number.parse::<u32>().ok()
                })
                .ok_or_else(|| unsupported("bandwidth"))?;
            outbound.insert(field.into(), mbps.into());
        }
    }
    let obfs = input.remove("obfs");
    let password = input.remove("obfs-password");
    if let Some(kind) = obfs.filter(|value| value != "") {
        let password = password.ok_or_else(|| invalid("obfs-password"))?;
        outbound.insert("obfs".into(), json!({"type": kind, "password": password}));
    } else if password.is_some_and(|value| value != "") {
        return Err(invalid("obfs"));
    }
    Ok(())
}

fn tls_options(value: Value, protocol: &str) -> Result<Object, Rejected> {
    let Value::Object(mut options) = value else {
        return Err(invalid("tls"));
    };
    options.retain(|key, value| !options::moot_tls(protocol, key, value));
    if options.contains_key("reality") {
        // It proves the server's identity itself.
        options.remove("insecure");
    }
    for key in options.keys() {
        let supported = match key.as_str() {
            "enabled" | "server_name" | "certificate" => true,
            "reality" => protocol == "vless",
            "insecure" => protocol != "naive",
            _ => false,
        };
        if !supported {
            return Err(match word(key, "") {
                "" => unsupported("unrecognized TLS option"),
                key => unsupported(&format!("tls.{key}")),
            });
        }
    }
    Ok(options)
}

fn clash_reality_options(value: Value) -> Result<Value, Rejected> {
    let Value::Object(options) = value else {
        return Err(invalid("reality-opts"));
    };
    let mut reality = Object::new();
    reality.insert("enabled".into(), true.into());
    for (key, value) in options {
        let field = match key.as_str() {
            "public-key" => "public_key",
            "short-id" => "short_id",
            "mldsa65-verify" => "mldsa65_verify",
            _ => return Err(unsupported("reality-opts")),
        };
        reality.insert(field.into(), value);
    }
    Ok(Value::Object(reality))
}

/// What a report may call `text`, which stands where a source names a
/// protocol or an option: its own word when the formats have it. A mangled
/// source can have anything there, a password too.
pub(crate) fn word<'a>(text: &'a str, or: &'a str) -> &'a str {
    if options::KNOWN.contains(&text) {
        text
    } else {
        or
    }
}

fn vision_flow(flow: &str) -> bool {
    matches!(flow, "xtls-rprx-vision" | "xtls-rprx-vision-udp443")
}

fn clash_plugin(value: Value) -> Result<Value, Rejected> {
    let Value::Object(options) = value else {
        return Err(invalid("plugin-opts"));
    };
    let mut opts = Vec::new();
    let websocket = options.get("mode").and_then(Value::as_str) == Some("websocket");
    for (key, value) in options {
        let escaped = |v: &str| v.replace('\\', "\\\\").replace(';', "\\;");
        let text = match (key.as_str(), value) {
            ("mode", Value::String(mode)) if mode == "websocket" => continue,
            ("mode", Value::String(mode)) if matches!(mode.as_str(), "http" | "tls") => {
                format!("obfs={mode}")
            }
            ("host", Value::String(host)) => {
                let field = if websocket { "host" } else { "obfs-host" };
                format!("{field}={}", escaped(&host))
            }
            ("path", Value::String(path)) => format!("path={}", escaped(&path)),
            ("tls", Value::Bool(true)) => "tls".into(),
            ("mux", Value::Bool(false)) => "mux=0".into(),
            ("tls" | "skip-cert-verify", Value::Bool(false)) | ("mux", Value::Bool(true)) => {
                continue;
            }
            _ => return Err(unsupported("plugin-opts")),
        };
        opts.push(text);
    }
    Ok(opts.join(";").into())
}

/// Shared by structured subscriptions and links. Never drop a requested
/// handshake or relay when its options are incompatible.
fn tsubasa_options(outbound: &mut Object) -> Result<(), Rejected> {
    if !outbound.contains_key("server_port") {
        return Err(invalid("port"));
    }
    if let Some(address) = outbound.get("address") {
        let cidr = address.as_str().ok_or_else(|| invalid("address"))?;
        let cidr = if let Some((v4, v6)) = cidr.split_once(',') {
            if v6.contains(',') || !v6.contains(':') {
                return Err(unsupported("address"));
            }
            let net = v6
                .parse::<ipnet::Ipv6Net>()
                .map_err(|_| invalid("address"))?;
            if v6.contains('.') || !v6.ends_with(&format!("/{}", net.prefix_len())) {
                return Err(invalid("address"));
            }
            v4
        } else {
            cidr
        };
        if cidr.contains(':') {
            return Err(unsupported("address"));
        }
        let network = cidr
            .parse::<ipnet::Ipv4Net>()
            .map_err(|_| invalid("address"))?;
        // ipnet accepts leading zeroes in octets. Avoid ambiguous addresses.
        if network.to_string() != cidr {
            return Err(invalid("address"));
        }
    }
    outbound.entry("obfs").or_insert(false.into());
    outbound.entry("fec").or_insert(true.into());
    outbound.entry("paths").or_insert(1.into());
    for key in ["password", "relay_password"] {
        if (key == "password" || outbound.contains_key(key))
            && outbound
                .get(key)
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        {
            return Err(invalid(key));
        }
    }
    for key in ["pq", "streams", "obfs", "fec"] {
        if outbound.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(invalid(key));
        }
    }
    let paths = outbound["paths"]
        .as_u64()
        .filter(|p| (1..=16).contains(p))
        .ok_or_else(|| invalid("paths"))?;
    let look = outbound.get("look");
    if let Some(also) = outbound.get("also") {
        let addresses = also
            .as_array()
            .filter(|a| !a.is_empty() && a.len() + paths as usize <= 16)
            .ok_or_else(|| invalid("also"))?;
        if look.is_some() || outbound.contains_key("relay_password") {
            return Err(invalid("also"));
        }
        // The protocol factory validates ports, unicast addresses and duplicates.
        if addresses
            .iter()
            .any(|v| v.as_str().is_none_or(str::is_empty))
        {
            return Err(invalid("also"));
        }
    }
    if paths > 1 && (look.is_some() || outbound.contains_key("relay_password")) {
        return Err(invalid("paths"));
    }
    if look.is_some()
        && (outbound["obfs"] == true || outbound.get("pq").is_some_and(|v| v == false))
    {
        return Err(invalid("look"));
    }
    if let Some(sni) = outbound.get("sni") {
        let name = sni.as_str().ok_or_else(|| invalid("sni"))?;
        if look.is_none()
            || name.ends_with('.')
            || name.contains('_')
            || rivulet_core::addr::DomainName::new(name).is_err()
            || (name.split('.').count() == 4
                && name.bytes().all(|b| b == b'.' || b.is_ascii_digit()))
        {
            return Err(invalid("sni"));
        }
    }
    let transport = match outbound.get("transport") {
        None => "udp",
        Some(Value::String(t)) if matches!(t.as_str(), "udp" | "faketcp") => t,
        Some(_) => return Err(unsupported("transport")),
    };
    match look {
        Some(v) if v != "tls" && v != "quic" => Err(unsupported("look")),
        Some(v) if v == "tls" && transport == "faketcp" => Ok(()),
        None if transport == "udp" => Ok(()),
        Some(v) if v == "quic" && transport == "udp" => Ok(()),
        _ => Err(invalid("transport")),
    }
}

fn finish(
    protocol: &str,
    name: Option<Value>,
    mut outbound: Object,
) -> Result<(String, Object), Rejected> {
    if protocol == "tsubasa" {
        tsubasa_options(&mut outbound)?;
    }
    if protocol == "shadowsocks" {
        match outbound.get("plugin").and_then(Value::as_str) {
            Some("obfs") => {
                outbound.insert("plugin".into(), "obfs-local".into());
            }
            Some("obfs-local" | "simple-obfs" | "v2ray-plugin") | None => {}
            Some(_) => return Err(unsupported("plugin")),
        }
        if let Some(opts) = outbound.get("plugin_opts").and_then(Value::as_str)
            && opts
                .split(';')
                .any(|opt| opt.trim_start().starts_with("cert="))
        {
            return Err(unsupported("plugin-opts.cert"));
        }
    }
    if let Some(encoding) = outbound.get("packet_encoding")
        && encoding != ""
        && encoding != "xudp"
    {
        return Err(unsupported("packet-encoding"));
    }
    if matches!(protocol, "vless" | "vmess" | "tuic") {
        let uuid = outbound
            .get("uuid")
            .and_then(Value::as_str)
            .and_then(|s| uuid::Uuid::try_parse(s).ok())
            .ok_or_else(|| invalid("uuid"))?;
        outbound.insert("uuid".into(), uuid.hyphenated().to_string().into());
    }
    let server = outbound
        .get("server")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("server"))?;
    let server = server
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(server);
    let server = server
        .parse::<IpAddr>()
        .map_or_else(|_| server.to_ascii_lowercase(), |ip| ip.to_string());
    let name = match name {
        Some(Value::String(name)) if !name.is_empty() => name,
        Some(Value::String(_)) | None => server.clone(),
        _ => return Err(invalid("name")),
    };
    outbound.insert("server".into(), server.into());
    outbound.insert("type".into(), protocol.into());
    if outbound.get("server_port").is_some_and(|port| {
        !port
            .as_u64()
            .is_some_and(|port| (1..=65535).contains(&port))
    }) {
        return Err(invalid("port"));
    }
    if let Some(port) = crate::structure::default_port(&outbound) {
        outbound.entry("server_port").or_insert_with(|| json!(port));
    }
    Ok((name, outbound))
}

fn decoded(s: &str) -> Result<String, Rejected> {
    percent_encoding::percent_decode_str(s)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| invalid("link"))
}

/// Text that was encoded, rather than a word that only looks like it.
fn encoded_text(text: &str) -> Option<String> {
    let text = String::from_utf8(decode_base64(text)?).ok()?;
    (!text.contains(char::is_control)).then_some(text)
}

/// A SOCKS link of older clients, encoded as a whole but for its name:
/// without a colon it is no address with a port either.
fn encoded_link(protocol: &str, rest: &str) -> Option<String> {
    let (body, name) = rest.split_once('#').unwrap_or((rest, ""));
    if protocol != "socks" || body.contains([':', '@']) {
        return None;
    }
    let plain = encoded_text(body)?;
    let (login, server) = plain.rsplit_once('@')?;
    let (username, password) = login.split_once(':')?;
    let encode =
        |text| percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC);
    Some(format!(
        "{}:{}@{server}#{name}",
        encode(username),
        encode(password)
    ))
}

/// The user name and password of a SOCKS link where they are encoded as one,
/// as v2rayN and others write them. One user name alone is taken as it is
/// unless it decodes to such a pair.
fn encoded_login(protocol: &str, url: &Url) -> Result<Option<(String, String)>, Rejected> {
    if protocol != "socks" || url.password().is_some() {
        return Ok(None);
    }
    let login = encoded_text(&decoded(url.username())?);
    Ok(login.and_then(|login| {
        let (username, password) = login.split_once(':')?;
        Some((username.to_owned(), password.to_owned()))
    }))
}

fn map_link(line: &str) -> Result<(String, Object), Rejected> {
    let (scheme, rest) = line.split_once("://").ok_or_else(|| invalid("link"))?;
    let scheme = scheme.to_ascii_lowercase();
    let protocol = canonical_type(&scheme)?;
    if protocol == "hysteria2" {
        return hysteria2_link(rest);
    }
    if protocol == "vmess"
        && !rest
            .split(['#', '?'])
            .next()
            .unwrap_or_default()
            .contains('@')
    {
        return links::vmess_json(rest);
    }
    let whole;
    let rest = match encoded_link(protocol, rest) {
        Some(plain) => {
            whole = plain;
            &whole
        }
        None => rest,
    };
    let mut outbound = Object::new();
    if scheme == "naive+quic" {
        outbound.insert("quic".into(), true.into());
    }
    let (authority, ss_credentials) = if protocol == "shadowsocks" {
        let plain;
        let (body, fragment) = rest.split_once('#').unwrap_or((rest, ""));
        let (credentials, server) = if let Some(pair) = body.rsplit_once('@') {
            pair
        } else {
            plain = decode_base64(body)
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| invalid("link"))?;
            plain.rsplit_once('@').ok_or_else(|| invalid("link"))?
        };
        let credentials = decoded(credentials)?;
        let credentials = if credentials.contains(':') {
            credentials
        } else {
            decode_base64(&credentials)
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or_else(|| invalid("password"))?
        };
        (format!("{server}#{fragment}"), Some(credentials))
    } else {
        (rest.to_owned(), None)
    };
    let url = Url::parse(&format!("http://{authority}")).map_err(|_| invalid("link"))?;
    if !matches!(url.path(), "" | "/") || url.host_str().is_none() {
        return Err(invalid("link"));
    }
    // The temporary HTTP scheme elides its default port.
    let port = url.port().or_else(|| {
        let host = authority
            .split(['/', '?', '#'])
            .next()?
            .rsplit('@')
            .next()?;
        host.rsplit_once(':')
            .and_then(|(_, port)| port.parse::<u16>().ok())
    });
    let name = url.fragment().map(decoded).transpose()?.map(Value::String);
    outbound.insert("server".into(), json!(url.host_str()));
    if let Some(port) = port {
        outbound.insert("server_port".into(), json!(port));
    }
    if let Some(credentials) = ss_credentials {
        let (method, password) = credentials
            .split_once(':')
            .ok_or_else(|| invalid("password"))?;
        outbound.insert("method".into(), method.into());
        outbound.insert("password".into(), password.into());
    } else if protocol == "tuic" {
        return links::tuic(&url, name, outbound);
    } else if protocol == "tsubasa" {
        return links::tsubasa(rest, &url, name, outbound);
    } else if matches!(protocol, "vless" | "vmess") {
        if protocol == "vless" && url.password().is_some() {
            return Err(invalid("uuid"));
        }
        outbound.insert("uuid".into(), decoded(url.username())?.into());
    } else if matches!(protocol, "anytls" | "snell" | "trojan") {
        let mut secret = decoded(url.username())?;
        if let Some(password) = url.password() {
            secret.push(':');
            secret.push_str(&decoded(password)?);
        }
        outbound.insert(
            if protocol == "snell" {
                "psk"
            } else {
                "password"
            }
            .into(),
            secret.into(),
        );
    } else if let Some((username, password)) = encoded_login(protocol, &url)? {
        // v2rayN writes ":" where there is none.
        if !username.is_empty() || !password.is_empty() {
            outbound.insert("username".into(), username.into());
            outbound.insert("password".into(), password.into());
        }
    } else if !url.username().is_empty() || url.password().is_some() {
        outbound.insert("username".into(), decoded(url.username())?.into());
        if let Some(password) = url.password() {
            outbound.insert("password".into(), decoded(password)?.into());
        }
    }
    let mut tls = Object::new();
    if scheme == "https" {
        tls.insert("enabled".into(), true.into());
    }
    if matches!(protocol, "vless" | "trojan" | "vmess") {
        return links::carrier(protocol, &url, name, outbound);
    }
    let mut fields = links::query(&url)?;
    options::link(protocol, &mut fields);
    if matches!(protocol, "http" | "naive" | "anytls") {
        options::link_tls(&mut fields, &mut tls)?;
    }
    if protocol == "naive" && tls.contains_key("insecure") {
        return Err(unsupported("insecure"));
    }
    for (key, value) in fields {
        let value = value.as_str().unwrap_or_default();
        match (protocol, key.as_str()) {
            ("shadowsocks", "plugin") => {
                let (plugin, options) = value.split_once(';').unwrap_or((value, ""));
                outbound.insert("plugin".into(), plugin.into());
                if !options.is_empty() {
                    outbound.insert("plugin_opts".into(), options.into());
                }
            }
            ("anytls", "security") if value == "tls" => {}
            ("anytls", "type") if value == "tcp" => {}
            ("naive", "padding") if value == "true" || value == "1" => {}
            ("snell", "version") => {
                outbound.insert(
                    "version".into(),
                    json!(value.parse::<u8>().map_err(|_| invalid("Snell version"))?),
                );
            }
            _ => return Err(unsupported(word(&key, "link option"))),
        }
    }
    if !tls.is_empty() {
        outbound.insert("tls".into(), Value::Object(tls));
    }
    finish(protocol, name, outbound)
}

fn hysteria2_link(rest: &str) -> Result<(String, Object), Rejected> {
    // Parse the multi-port authority separately; the URL parser only
    // accepts one numeric port.
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let (credentials, server) = authority
        .rsplit_once('@')
        .ok_or_else(|| invalid("Hysteria2 password"))?;
    let (host, port) = if server.starts_with('[') {
        let end = server.find(']').ok_or_else(|| invalid("server"))? + 1;
        let (host, suffix) = server.split_at(end);
        (
            host,
            if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':').ok_or_else(|| invalid("server"))?)
            },
        )
    } else {
        server
            .rsplit_once(':')
            .map_or((server, None), |(host, ports)| (host, Some(ports)))
    };
    let url = Url::parse(&format!("http://{host}{tail}")).map_err(|_| invalid("link"))?;
    if url.host_str().is_none() || !matches!(url.path(), "" | "/") {
        return Err(invalid("link"));
    }
    let mut outbound = Object::new();
    outbound.insert("server".into(), json!(url.host_str()));
    outbound.insert("password".into(), decoded(credentials)?.into());
    match port {
        Some(text) if text.contains([',', '-']) => {
            outbound.insert("server_ports".into(), hysteria_port_ranges(text));
        }
        Some(text) => {
            outbound.insert(
                "server_port".into(),
                text.parse::<u16>()
                    .map_err(|_| invalid("server_port"))?
                    .into(),
            );
        }
        None => {
            outbound.insert("server_port".into(), 443.into());
        }
    }
    let mut tls = Object::new();
    let mut obfs = Object::new();
    let mut fields = links::query(&url)?;
    options::link("hysteria2", &mut fields);
    options::link_tls(&mut fields, &mut tls)?;
    for (key, value) in fields {
        let text = value.as_str().unwrap_or_default();
        match key.as_str() {
            "obfs" if text == "none" => {}
            "obfs" => {
                obfs.insert("type".into(), value);
            }
            "obfs-password" => {
                obfs.insert("password".into(), value);
            }
            "mport" => {
                outbound.remove("server_port");
                outbound.insert("server_ports".into(), hysteria_port_ranges(text));
            }
            "security" if text == "tls" => {}
            _ => return Err(unsupported(word(&key, "link option"))),
        }
    }
    if !obfs.is_empty() {
        outbound.insert("obfs".into(), Value::Object(obfs));
    }
    if !tls.is_empty() {
        outbound.insert("tls".into(), Value::Object(tls));
    }
    let name = url.fragment().map(decoded).transpose()?.map(Value::String);
    finish("hysteria2", name, outbound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::component::SettingsFactory;

    struct EmptyRegistry;
    impl FactoryLookup for EmptyRegistry {
        fn lookup(&self, _: ComponentKind, _: &str) -> Option<&dyn SettingsFactory> {
            None
        }
    }

    #[test]
    fn detects_standard_and_url_safe_wrapped_links_with_or_without_padding() {
        let raw = "trojan://ignored@node.example:443#ÿ¿x";
        assert_ne!(
            Base64::encode_string(raw.as_bytes()),
            Base64Url::encode_string(raw.as_bytes())
        );
        for text in [
            Base64::encode_string(raw.as_bytes()),
            Base64Unpadded::encode_string(raw.as_bytes()),
            Base64Url::encode_string(raw.as_bytes()),
            Base64UrlUnpadded::encode_string(raw.as_bytes()),
        ] {
            let wrapped = format!("{}\n{}", &text[..12], &text[12..]);
            let import = parse(&wrapped, &EmptyRegistry).unwrap();
            assert_eq!(import.skipped[0].reason, SkipReason::UnsupportedType);
            assert_eq!(import.skipped[0].example, "trojan");
        }
    }

    #[test]
    fn assigns_unique_utf8_bounded_tags_in_order_and_respects_reserved_names() {
        let source = Tag::new("airport").unwrap();
        let reserved = Tag::new("airport/HK").unwrap();
        let mut tags = Tags::new([reserved]);
        assert_eq!(
            tags.allocate("HK", Some(&source)).as_str(),
            "airport/HK (2)"
        );
        assert_eq!(
            tags.allocate("HK", Some(&source)).as_str(),
            "airport/HK (3)"
        );
        let source = Tag::new(&"长".repeat(21)).unwrap();
        for _ in 0..99 {
            let tag = tags.allocate(&"香港\n".repeat(30), Some(&source));
            assert!(tag.as_str().len() <= 64 && !tag.as_str().contains('\n'));
        }
    }

    #[test]
    fn socks_logins_are_read_plain_or_encoded() {
        let pair = Base64::encode_string(b"me:p@ss:1");
        let bare = Base64UrlUnpadded::encode_string("我:密码".as_bytes());
        let whole = Base64::encode_string(b"me:p@ss@192.0.2.1:1080");
        for (link, login) in [
            (
                "me:pass@192.0.2.1:1080#a".to_owned(),
                Some(("me", Some("pass"))),
            ),
            (
                "me:cGE6c3M=@192.0.2.1:1080#a".into(),
                Some(("me", Some("cGE6c3M="))),
            ),
            (
                format!("{pair}@192.0.2.1:1080#a"),
                Some(("me", Some("p@ss:1"))),
            ),
            (
                format!("{bare}@192.0.2.1:1080#a"),
                Some(("我", Some("密码"))),
            ),
            (format!("{whole}#a"), Some(("me", Some("p@ss")))),
            // v2rayN's ":", which is no login.
            ("Og==@192.0.2.1:1080#a".into(), None),
            // User names that decode, but to nothing of the kind.
            ("user@192.0.2.1:1080#a".into(), Some(("user", None))),
            ("cGFzcw==@192.0.2.1:1080#a".into(), Some(("cGFzcw==", None))),
        ] {
            for scheme in ["socks", "socks5"] {
                let (name, node) = map_link(&format!("{scheme}://{link}")).unwrap();
                assert_eq!(
                    (name.as_str(), &node["server"]),
                    ("a", &json!("192.0.2.1")),
                    "{link}"
                );
                assert_eq!(node["server_port"], 1080, "{link}");
                let field = |key: &str| node.get(key).and_then(Value::as_str);
                assert_eq!(field("username"), login.map(|l| l.0), "{link}");
                assert_eq!(field("password"), login.and_then(|l| l.1), "{link}");
            }
        }
        // Only SOCKS links are written so.
        let (_, node) = map_link(&format!("http://{pair}@192.0.2.1:8080#a")).unwrap();
        assert_eq!(node["username"], pair);
    }
}
