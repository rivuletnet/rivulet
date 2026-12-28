//! Portable profiles and the device-local settings that accompany them.
mod convert;
pub(crate) mod profile;
mod source;
pub use source::prerelease;

pub(crate) use convert::provider_routing;
pub use convert::{Conversion, convert};

/// Portable profile format for following, nearby offers and the version
/// byte of sealed shares. Bump together for incompatible profile changes.
/// Independent of the local state directory and of a profile's content hash.
pub const PROFILE_FORMAT: u8 = 2;

/// Peers predating format negotiation exchange the original profile syntax.
pub const fn initial_format() -> u8 {
    1
}

/// Report item containing a user-authored note attached to device settings.
pub const DEVICE_COMMENT: &str = "device_comment";

/// Input for converting a supplied legacy document without applying it.
#[derive(Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConvertRequest {
    /// Complete legacy JSONC source.
    pub config: String,
}

use serde_json::{Map, Value};

pub(crate) type Fields = Map<String, Value>;

pub(crate) const GROUP_TYPES: [&str; 3] = ["selector", "urltest", "fallback"];
pub(crate) const TAILSCALE_DEVICE: &[&str] = &[
    "hostname",
    "state_directory",
    "auth_key",
    "ephemeral",
    "advertise_routes",
    "advertise_exit_node",
    "exit_node",
    "advertise_tags",
    "taildrop_directory",
    "listen_port",
];
pub(crate) const WG_DEVICE: &[&str] = &["private_key", "address", "listen_port"];

pub(crate) fn rename(fields: &mut Fields, from: &str, to: &str) {
    if let Some(value) = fields.remove(from) {
        fields.insert(to.into(), value);
    }
}

pub(crate) fn default_port(node: &Fields) -> Option<u16> {
    let tls = node.get("tls").is_some_and(|tls| tls["enabled"] == true);
    match node.get("type")?.as_str()? {
        "http" => Some(if tls { 443 } else { 80 }),
        "socks" => Some(1080),
        "naive" | "anytls" | "hysteria2" | "trojan" | "tuic" | "masque" | "trusttunnel" => {
            Some(443)
        }
        "vless" | "vmess" if tls => Some(443),
        _ => None,
    }
}

/// Whether a validated node authority spells out a port.
pub fn has_explicit_port(server: &str) -> bool {
    server
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_ok())
}

pub(crate) fn server_address(host: &str, port: Option<u16>) -> String {
    let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    }
}

impl std::fmt::Debug for ConvertRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConvertRequest").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Conversion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conversion")
            .field("report_items", &self.report.items.len())
            .finish_non_exhaustive()
    }
}

/// Spell a validated factory node as a portable node for profiles and subscription previews.
pub fn portable_node(mut node: Value, name: &str) -> Value {
    if let Some(fields) = node.as_object_mut() {
        fields.remove("tag");
        fields.insert("name".into(), Value::String(name.into()));
        compact_server(fields);
        portable_node_options(fields);
    }
    node
}

fn portable_node_options(node: &mut Fields) {
    match node.get("type").and_then(Value::as_str) {
        Some("socks") if node.get("version").is_some_and(|v| v == "5") => {
            node.remove("version");
        }
        Some("vmess") => {
            if node.get("alter_id").is_some_and(|v| v == 0) {
                node.remove("alter_id");
            }
            if node.get("authenticated_length").is_some_and(|v| v == false) {
                node.remove("authenticated_length");
            }
        }
        _ => {}
    }

    if matches!(
        node.get("type").and_then(Value::as_str),
        Some("masque" | "trusttunnel" | "naive")
    ) && !node.contains_key("http_version")
        && let Some(quic) = node.get("quic").and_then(Value::as_bool)
    {
        node.remove("quic");
        node.insert(
            "http_version".into(),
            Value::from(if quic { "h3" } else { "h2" }),
        );
    }
}

fn compact_server(node: &mut Fields) {
    let Some(host) = node
        .get("server")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return;
    };
    let port = node
        .remove("server_port")
        .and_then(|p| u16::try_from(p.as_u64()?).ok());
    let port = port.filter(|p| Some(*p) != default_port(node));
    node.insert("server".into(), Value::String(server_address(&host, port)));
}

/// Read a JSONC document with duplicate-key checks and its original positions.
pub fn document(text: &str) -> Result<Value, crate::Diagnostic> {
    crate::source::parse(text).map(|doc| doc.value)
}

/// Whether a document uses the old root layout or an old component identity.
pub fn legacy(value: &Value) -> bool {
    ["inbounds", "outbounds", "route", "control"]
        .iter()
        .any(|key| value.get(key).is_some())
        || ["/endpoints", "/subscriptions", "/dns/servers"]
            .iter()
            .any(|path| {
                value
                    .pointer(path)
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(|item| item.get("tag").is_some()))
            })
}

/// Hide local authentication material from account-scoped device inspections.
pub fn hide_device_secrets(device: &mut Value) {
    crate::control::redact(device);
    let Some(endpoints) = device.get_mut("endpoints").and_then(Value::as_object_mut) else {
        return;
    };
    for id in endpoints.values_mut() {
        for key in ["auth_key", "private_key"] {
            if let Some(secret) = id.get_mut(key) {
                *secret = Value::String(crate::control::REDACTED.into());
            }
        }
        if let Some(peers) = id.get_mut("peers").and_then(Value::as_object_mut) {
            for peer in peers.values_mut() {
                if let Some(secret) = peer.get_mut("pre_shared_key") {
                    *secret = Value::String(crate::control::REDACTED.into());
                }
            }
        }
    }
}

/// Apply item replacements to a device document, preserving identities for other profiles.
pub fn update_device(current: &Value, changes: &Fields) -> Result<Value, crate::Diagnostic> {
    let issue =
        |path: &str, message: &str| crate::diagnostic_at(None, &format!("/device{path}"), message);
    let mut next = current.clone();
    let obj = next
        .as_object_mut()
        .ok_or_else(|| issue("", "expected device object"))?;
    for (key, value) in changes {
        if value.is_null() {
            obj.remove(key);
        } else if key == "endpoints" {
            let updates = value
                .as_object()
                .ok_or_else(|| issue("/endpoints", "expected named endpoint identities"))?;
            let endpoints = obj
                .entry(key)
                .or_insert_with(|| Value::Object(Fields::new()))
                .as_object_mut()
                .ok_or_else(|| issue("/endpoints", "expected endpoint identities object"))?;
            for (name, id) in updates {
                if id.is_null() {
                    endpoints.remove(name);
                } else {
                    endpoints.insert(name.clone(), id.clone());
                }
            }
        } else if key == "capture" && value.get("mode").is_some() {
            // The single mode is only read from older state directories.
            return Err(issue(
                "/capture/mode",
                "expected the system_proxy and tun switches",
            ));
        } else {
            obj.insert(key.clone(), value.clone());
        }
    }
    let mut hidden = current.clone();
    hide_device_secrets(&mut hidden);
    fn unmask(
        value: &mut Value,
        hidden: &Value,
        original: &Value,
        path: &str,
    ) -> Result<(), crate::Diagnostic> {
        if value == crate::control::REDACTED {
            if hidden == crate::control::REDACTED && original.is_string() {
                *value = original.clone();
                return Ok(());
            }
            return Err(crate::diagnostic_at(
                None,
                path,
                "no matching hidden device secret",
            ));
        }
        if let Some(map) = value.as_object_mut() {
            for (k, v) in map {
                let segment = k.replace('~', "~0").replace('/', "~1");
                unmask(v, &hidden[k], &original[k], &format!("{path}/{segment}"))?;
            }
        }
        Ok(())
    }
    if let Some(ids) = next.get_mut("endpoints") {
        unmask(
            ids,
            &hidden["endpoints"],
            &current["endpoints"],
            "/device/endpoints",
        )?;
    }
    crate::control::restore_value(&mut next, &[current]);
    Ok(next)
}
