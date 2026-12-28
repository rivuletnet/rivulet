//! Project the two user documents onto the inputs accepted by protocol factories.
use super::{Fields, GROUP_TYPES, TAILSCALE_DEVICE, WG_DEVICE, default_port, rename};
use crate::{Diagnostic, source::Document};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const PROFILE_FIELDS: &[&str] = &[
    "$schema",
    "nodes",
    "groups",
    "subscriptions",
    "endpoints",
    "rules",
    "rule_sets",
    "final",
    "dns",
    "managed",
    "follow",
    "latency_test",
];

/// What to write in place of a section other clients, and Rivulet's own
/// earlier format, keep at the top of the file.
fn foreign_section(key: &str) -> Option<&'static str> {
    Some(match key {
        "outbounds" => "unknown field; write nodes in `nodes` and groups in `groups`",
        "route" => {
            "unknown field; write its rules in `rules`, its final in `final` and its rule sets in `rule_sets`"
        }
        "inbounds" | "control" => {
            "unknown field; this is a device setting, changed with rivulet device set"
        }
        _ => return None,
    })
}
/// For a whole file in another format, once per file.
const CONVERT: &str = "; to convert a whole file run rivulet config import on a Clash, sing-box or Surge configuration, rivulet config convert on an earlier Rivulet one";

/// An execution pointer can originate in either input document. A mapping for a
/// container also covers all descendants unless a more specific mapping exists.
#[derive(Debug, Clone, Default)]
pub(crate) struct Pointers {
    paths: BTreeMap<String, String>,
    // Accepted by import factories only. Do not suggest these in native diagnostics.
    hidden: std::collections::BTreeSet<String>,
}

impl Pointers {
    fn bind(&mut self, internal: &str, source: &str) {
        self.paths.insert(internal.into(), source.into());
    }

    pub(crate) fn source(&self, path: &str) -> String {
        let mut ancestor = path;
        loop {
            if let Some(source) = self.paths.get(ancestor) {
                return format!("{}{}", source, &path[ancestor.len()..]);
            }
            let Some((parent, _)) = ancestor.rsplit_once('/') else {
                return path.into();
            };
            ancestor = parent;
        }
    }
    /// Translate the allowed keys in a factory's unknown-field diagnostic to
    /// those writable at the same object in the source document.
    pub(crate) fn message(&self, issue: &Diagnostic) -> String {
        let Some((unknown, expected)) = issue.message.split_once(", expected ") else {
            return issue.message.clone();
        };
        if !unknown.contains("unknown field") || !expected.contains('`') {
            return issue.message.clone();
        }
        let object = issue
            .path
            .rsplit_once('/')
            .filter(|(_, field)| unknown.contains(&format!("`{field}`")))
            .map_or(issue.path.as_str(), |(p, _)| p);
        let source = self.source(object);
        let mut names = std::collections::BTreeSet::new();
        for field in expected.split('`').skip(1).step_by(2) {
            let internal = format!("{object}/{field}");
            if self.hidden.contains(&internal) {
                continue;
            }
            let path = self.source(&internal);
            if let Some((parent, key)) = path.rsplit_once('/')
                && parent == source
            {
                names.insert(format!("`{key}`"));
            }
        }
        if names.is_empty() {
            unknown.into()
        } else {
            format!(
                "{unknown}, expected one of {}",
                names.into_iter().collect::<Vec<_>>().join(", ")
            )
        }
    }
}

pub(crate) fn diagnostic(
    profile: &Document,
    device: &Document,
    path: &str,
    message: &str,
) -> Diagnostic {
    if let Some(local) = path.strip_prefix("/device/") {
        let mut diagnostic = device.diagnostic(&format!("/{local}"), message);
        diagnostic.path = path.into();
        diagnostic
    } else {
        profile.diagnostic(path, message)
    }
}

/// Separate a node's authority; protocols without a standard port need an explicit one.
fn authority(server: &str, default: Option<u16>) -> Result<(&str, u16), &'static str> {
    let (host, port) = if let Some(address) = server.strip_prefix('[') {
        let (host, rest) = address
            .split_once(']')
            .ok_or("expected a bracketed IPv6 address")?;
        host.parse::<std::net::Ipv6Addr>()
            .map_err(|_| "invalid IPv6 address")?;
        let port = if rest.is_empty() {
            None
        } else {
            Some(
                rest.strip_prefix(':')
                    .ok_or("expected :port after IPv6 address")?,
            )
        };
        (host, port)
    } else {
        let (host, port) = server
            .split_once(':')
            .map_or((server, None), |(h, p)| (h, Some(p)));
        if port.is_some_and(|p| p.contains(':')) {
            return Err("use [IPv6 address]:port");
        }
        if host.is_empty()
            || host
                .chars()
                .any(|c| c.is_whitespace() || "/@?#[]".contains(c))
        {
            return Err("expected a host name or IP address");
        }
        (host, port)
    };
    let port = match port {
        Some(value) => value
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0 && value.bytes().all(|b| b.is_ascii_digit()))
            .ok_or("expected a port from 1 to 65535")?,
        None => default.ok_or("this protocol has no standard port; specify host:port")?,
    };
    Ok((host, port))
}

pub(crate) struct Projection<'a> {
    profile: &'a Document,
    local: &'a Document,
    pub pointers: Pointers,
    pub root: Fields,
    errors: Vec<Diagnostic>,
}

type Entries = Vec<(String, Fields)>;

impl<'a> Projection<'a> {
    pub fn build(
        profile: &'a Document,
        local: &'a Document,
        platform_vpn: bool,
    ) -> Result<Self, Vec<Diagnostic>> {
        let mut this = Self {
            profile,
            local,
            pointers: Default::default(),
            root: Fields::new(),
            errors: vec![],
        };
        let Some(mut shared) = profile.value.as_object().cloned() else {
            return Err(vec![
                profile.diagnostic("", "expected a configuration object"),
            ]);
        };
        let Some(settings) = local.value.as_object() else {
            return Err(vec![
                local.diagnostic("", "expected a device settings object"),
            ]);
        };
        let mut convert = CONVERT;
        for key in shared
            .keys()
            .filter(|k| !PROFILE_FIELDS.contains(&k.as_str()))
        {
            let message = match foreign_section(key) {
                Some(message) => format!("{message}{}", std::mem::take(&mut convert)),
                None => "unknown field".into(),
            };
            this.error(&format!("/{key}"), &message);
        }
        for key in settings.keys().filter(|k| {
            !matches!(
                k.as_str(),
                "$schema"
                    | "capture"
                    | "standby"
                    | "proxy"
                    | "tun"
                    | "control"
                    | "inbounds"
                    | "endpoints"
            )
        }) {
            this.error(&format!("/device/{key}"), "unknown device setting");
        }
        if shared.contains_key("managed") {
            for key in crate::managed::SECTIONS {
                if shared.contains_key(key) {
                    this.error(
                        &format!("/{key}"),
                        "the provider supplies this section when managed is configured",
                    );
                }
            }
        }
        if shared.contains_key("follow") {
            for (path, message) in crate::follow::take_groups(&mut shared) {
                this.error(&path, &message);
            }
            if !this.errors.is_empty() {
                return Err(this.errors);
            }
        }
        let mut outbounds = Vec::new();
        for section in ["nodes", "groups"] {
            let Some(list) = shared.remove(section) else {
                continue;
            };
            for (path, mut item) in this.entries(list, &format!("/{section}")) {
                let dest = format!("/outbounds/{}", outbounds.len());
                this.component(&mut item, &dest, &path);
                if section == "groups" {
                    this.reject(&item, &path, "outbounds", "`members`");
                    item.entry("type").or_insert_with(|| json!("selector"));
                    if !item
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|t| GROUP_TYPES.contains(&t))
                    {
                        this.error(
                            &format!("{path}/type"),
                            "expected selector, urltest or fallback",
                        );
                    }
                    rename(&mut item, "members", "outbounds");
                    this.pointers
                        .bind(&format!("{dest}/outbounds"), &format!("{path}/members"));
                } else {
                    if item
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|t| GROUP_TYPES.contains(&t))
                    {
                        this.error(
                            &format!("{path}/type"),
                            "declare groups in the groups section",
                        );
                    }
                    this.reject(
                        &item,
                        &path,
                        "server_port",
                        "the port in `server`, as host:port",
                    );
                    for key in ["reality", "server_name"] {
                        this.reject(&item, &path, key, "it inside `tls`");
                    }
                    if matches!(
                        item.get("type").and_then(Value::as_str),
                        Some("masque" | "trusttunnel" | "naive")
                    ) {
                        this.reject(&item, &path, "quic", "`http_version`");
                        let from = format!("{path}/http_version");
                        this.pointers.bind(&format!("{dest}/quic"), &from);
                        if let Some(version) = item.remove("http_version") {
                            match version.as_str() {
                                Some("h2" | "h3") => {
                                    item.insert("quic".into(), json!(version == "h3"));
                                }
                                _ => this.error(&from, "expected h2 or h3"),
                            }
                        }
                    }
                    let obsolete: &[&str] = match item.get("type").and_then(Value::as_str) {
                        Some("vmess") => &["alter_id", "authenticated_length"],
                        Some("socks") => &["version"],
                        _ => &[],
                    };
                    for &key in obsolete {
                        this.pointers.hidden.insert(format!("{dest}/{key}"));
                        if item.contains_key(key) {
                            this.error(&format!("{path}/{key}"), "unknown field");
                        }
                    }
                    if let Some(server) = item.get("server").and_then(Value::as_str) {
                        match authority(server, default_port(&item)) {
                            Ok((host, port)) => {
                                item.insert("server".into(), json!(host));
                                item.insert("server_port".into(), json!(port));
                            }
                            Err(msg) => this.error(&format!("{path}/server"), msg),
                        }
                    }
                    this.pointers
                        .bind(&format!("{dest}/server_port"), &format!("{path}/server"));
                }
                outbounds.push(Value::Object(item));
            }
        }
        if !outbounds.is_empty() {
            this.root
                .insert("outbounds".into(), Value::Array(outbounds));
        }
        if let Some(list) = shared.remove("endpoints") {
            let mut endpoints = vec![];
            for (path, mut item) in this.entries(list, "/endpoints") {
                this.component(&mut item, &path, &path);
                this.endpoint(&path, &mut item, settings);
                endpoints.push(Value::Object(item));
            }
            this.root
                .insert("endpoints".into(), Value::Array(endpoints));
        }
        this.device(settings, platform_vpn);
        for (field, parent) in [
            ("subscriptions", ""),
            ("servers", "/dns"),
            ("rule_sets", "/route"),
        ] {
            let list = if field == "servers" {
                shared.get_mut("dns").and_then(|v| v.get_mut(field))
            } else {
                shared.get_mut(field)
            };
            if let Some(entries) = list.and_then(Value::as_array_mut) {
                for (i, value) in entries.iter_mut().enumerate() {
                    if let Some(item) = value.as_object_mut() {
                        let dest = format!("{parent}/{field}/{i}");
                        let path = if parent == "/route" {
                            format!("/{field}/{i}")
                        } else {
                            dest.clone()
                        };
                        this.component(item, &dest, &path);
                    }
                }
            }
        }
        let mut route = Fields::new();
        this.pointers.bind("/route", "");
        for field in ["rules", "rule_sets", "final"] {
            if let Some(mut value) = shared.remove(field) {
                if field == "rules"
                    && let Some(entries) = value.as_array_mut()
                {
                    for (i, entry) in entries.iter_mut().enumerate() {
                        if let Some(rule) = entry.as_object_mut() {
                            this.reject(rule, &format!("/rules/{i}"), "outbound", "`to`");
                            rename(rule, "to", "outbound");
                            this.pointers.bind(
                                &format!("/route/rules/{i}/outbound"),
                                &format!("/rules/{i}/to"),
                            );
                        }
                    }
                }
                route.insert(field.into(), value);
            }
        }
        if !route.is_empty() {
            this.root.insert("route".into(), Value::Object(route));
        }
        this.root.extend(shared);
        if this.errors.is_empty() {
            Ok(this)
        } else {
            Err(this.errors)
        }
    }

    fn error(&mut self, path: &str, msg: &str) {
        self.errors
            .push(diagnostic(self.profile, self.local, path, msg));
    }

    /// Refuse a field other clients use, saying what to write instead.
    fn reject(&mut self, fields: &Fields, path: &str, key: &str, instead: &str) {
        if fields.contains_key(key) {
            self.error(
                &format!("{path}/{key}"),
                &format!("unknown field; write {instead}"),
            );
        }
    }

    fn entries(&mut self, value: Value, path: &str) -> Entries {
        let Value::Array(array) = value else {
            self.error(path, "expected an array");
            return vec![];
        };
        array
            .into_iter()
            .enumerate()
            .filter_map(|(index, value)| {
                let path = format!("{path}/{index}");
                if let Value::Object(fields) = value {
                    Some((path, fields))
                } else {
                    self.error(&path, "expected an object");
                    None
                }
            })
            .collect()
    }

    fn component(&mut self, item: &mut Fields, dest: &str, path: &str) {
        self.reject(item, path, "tag", "`name`");
        rename(item, "name", "tag");
        self.pointers.bind(dest, path);
        self.pointers
            .bind(&format!("{dest}/tag"), &format!("{path}/name"));
    }

    fn endpoint(&mut self, path: &str, item: &mut Fields, device: &Fields) {
        let keys = match item.get("type").and_then(Value::as_str) {
            Some("wireguard") => WG_DEVICE,
            Some("tailscale") => TAILSCALE_DEVICE,
            _ => return,
        };
        for key in [
            "workers",
            "system",
            "on_demand",
            "relay_server_port",
            "relay_server_static_endpoints",
            "system_interface",
            "system_interface_name",
            "system_interface_mtu",
            "ssh_server",
        ] {
            self.pointers.hidden.insert(format!("{path}/{key}"));
            if item.contains_key(key) {
                self.error(&format!("{path}/{key}"), "unknown field");
            }
        }
        let name = item.get("tag").and_then(Value::as_str).unwrap_or("");
        let identity = device
            .get("endpoints")
            .and_then(|endpoints| endpoints.get(name));
        let name = name.to_owned();
        let local = format!(
            "/device/endpoints/{}",
            name.replace('~', "~0").replace('/', "~1")
        );
        if let Some(identity) = identity.and_then(Value::as_object) {
            for field in identity.keys() {
                if !(keys.contains(&field.as_str())
                    || item["type"] == "wireguard" && field == "peers")
                {
                    self.error(
                        &format!("{local}/{field}"),
                        "invalid device setting for this endpoint type",
                    );
                }
            }
        }
        for &key in keys {
            if item.contains_key(key) {
                self.error(
                    &format!("{path}/{key}"),
                    &format!(
                        "`{key}` belongs to this device, not to a shared configuration: write \
                         {{\"endpoints\": {{\"{name}\": {{\"{key}\": …}}}}}} in the device settings \
                         (`rivulet device set`)"
                    ),
                );
            }
            self.pointers
                .bind(&format!("{path}/{key}"), &format!("{local}/{key}"));
            if let Some(v) = identity.and_then(|id| id.get(key)) {
                item.insert(key.into(), v.clone());
            }
        }
        if item["type"] == "wireguard"
            && let Some(peers) = item.get_mut("peers").and_then(Value::as_array_mut)
        {
            for (i, peer) in peers.iter_mut().enumerate() {
                if let Some(value) = peer.get_mut("persistent_keepalive_interval") {
                    if let Some(d) = value
                        .as_str()
                        .and_then(crate::rules::parse_duration)
                        .filter(|d| d.subsec_nanos() == 0)
                    {
                        *value = json!(d.as_secs());
                    } else {
                        self.error(
                            &format!("{path}/peers/{i}/persistent_keepalive_interval"),
                            "expected a duration in whole seconds",
                        );
                    }
                }
                let at = format!("{path}/peers/{i}/pre_shared_key");
                if peer.get("pre_shared_key").is_some() {
                    self.error(&at, "unknown field in a portable peer; pre_shared_key belongs in device.endpoints");
                }
                if let Some(key) = peer["public_key"].as_str() {
                    self.pointers.bind(
                        &at,
                        &format!(
                            "{local}/peers/{}/pre_shared_key",
                            key.replace('~', "~0").replace('/', "~1")
                        ),
                    );
                    if let Some(secret) =
                        identity.and_then(|id| id["peers"][key].get("pre_shared_key"))
                    {
                        peer["pre_shared_key"] = secret.clone();
                    }
                }
            }
        }
    }

    fn identities(&mut self, value: &Value) {
        let Some(identities) = value.as_object() else {
            self.error(
                "/device/endpoints",
                "expected endpoint identities keyed by name",
            );
            return;
        };
        for (name, identity) in identities {
            let path = format!(
                "/device/endpoints/{}",
                name.replace('~', "~0").replace('/', "~1")
            );
            if rivulet_core::tag::Tag::new(name).is_err() {
                self.error(&path, "invalid endpoint name");
            }
            let Some(fields) = identity.as_object() else {
                self.error(&path, "expected an endpoint identity object");
                continue;
            };
            for (field, value) in fields {
                let valid = match field.as_str() {
                    "hostname" | "state_directory" | "auth_key" | "exit_node"
                    | "taildrop_directory" | "private_key" => value.is_string(),
                    "listen_port" => value.as_u64().is_some_and(|n| u16::try_from(n).is_ok()),
                    "ephemeral" | "advertise_exit_node" => value.is_boolean(),
                    "address" | "advertise_routes" | "advertise_tags" => value
                        .as_array()
                        .is_some_and(|items| items.iter().all(Value::is_string)),
                    "peers" => value.as_object().is_some_and(|peers| {
                        peers.iter().all(|(key, peer)| {
                            !key.is_empty()
                                && peer.as_object().is_some_and(|fields| {
                                    fields
                                        .iter()
                                        .all(|(k, v)| k == "pre_shared_key" && v.is_string())
                                })
                        })
                    }),
                    _ => false,
                };
                if !valid {
                    self.error(
                        &format!("{path}/{field}"),
                        "invalid endpoint identity setting",
                    );
                }
            }
        }
    }

    fn device(&mut self, settings: &Fields, platform_vpn: bool) {
        if let Some(value) = settings.get("endpoints") {
            self.identities(value);
        }
        if let Some(control) = settings.get("control") {
            self.root.insert("control".into(), control.clone());
            self.pointers.bind("/control", "/device/control");
        }
        if settings.get("standby").is_some_and(|v| !v.is_boolean()) {
            self.error("/device/standby", "expected true or false");
        }
        let capture_tun = platform_vpn || settings.get("capture").is_some_and(|c| c["tun"] == true);
        if let Some(capture) = settings.get("capture") {
            if let Some(fields) = capture.as_object() {
                for key in fields
                    .keys()
                    .filter(|k| !matches!(k.as_str(), "system_proxy" | "tun" | "inbound"))
                {
                    self.error(&format!("/device/capture/{key}"), "unknown capture setting");
                }
                for key in ["system_proxy", "tun"] {
                    if fields.get(key).is_some_and(|v| !v.is_boolean()) {
                        self.error(&format!("/device/capture/{key}"), "expected true or false");
                    }
                }
                if fields.contains_key("inbound")
                    && (capture["system_proxy"] != true || !capture["inbound"].is_string())
                {
                    self.error(
                        "/device/capture/inbound",
                        "expected a system proxy inbound name",
                    );
                }
            } else {
                self.error("/device/capture", "expected an object");
            }
        }
        let default_tun = (capture_tun
            && !settings
                .get("inbounds")
                .and_then(Value::as_array)
                .is_some_and(|entries| entries.iter().any(|entry| entry["type"] == "tun")))
        .then(|| json!({}));
        let mut entries = Vec::new();
        for key in ["proxy", "tun"] {
            let path = format!("/device/{key}");
            let Some(value) = settings.get(key).or_else(|| {
                if key == "tun" {
                    default_tun.as_ref()
                } else {
                    None
                }
            }) else {
                continue;
            };
            let Some(mut item) = value.as_object().cloned() else {
                self.error(&path, "expected an object");
                continue;
            };
            let dest = format!("/inbounds/{}", entries.len());
            if key == "proxy" {
                let enabled = match item.remove("enabled") {
                    Some(Value::Bool(on)) => on,
                    None => true,
                    Some(_) => {
                        self.error("/device/proxy/enabled", "expected true or false");
                        continue;
                    }
                };
                for field in item
                    .keys()
                    .filter(|k| !matches!(k.as_str(), "name" | "port"))
                {
                    self.error(&format!("{path}/{field}"), "unknown proxy setting");
                }
                if !enabled {
                    // No mixed inbound factory will validate these saved fields.
                    if !item
                        .get("port")
                        .and_then(Value::as_u64)
                        .is_some_and(|n| u16::try_from(n).is_ok())
                    {
                        self.error("/device/proxy/port", "expected a port from 0 to 65535");
                    }
                    if let Some(name) = item.get("name")
                        && !name
                            .as_str()
                            .is_some_and(|s| rivulet_core::tag::Tag::new(s).is_ok())
                    {
                        self.error("/device/proxy/name", "invalid listener name");
                    }
                    continue;
                }
                rename(&mut item, "port", "listen_port");
                item.insert("listen".into(), json!("127.0.0.1"));
                self.pointers
                    .bind(&format!("{dest}/listen_port"), &format!("{path}/port"));
            }
            item.entry("name").or_insert_with(|| json!(key));
            self.component(&mut item, &dest, &path);
            item.insert(
                "type".into(),
                json!(if key == "proxy" { "mixed" } else { "tun" }),
            );
            entries.push(item);
        }
        if let Some(value) = settings.get("inbounds") {
            for (path, mut item) in self.entries(value.clone(), "/device/inbounds") {
                let dest = format!("/inbounds/{}", entries.len());
                self.component(&mut item, &dest, &path);
                self.reject(&item, &path, "handshake_timeout_ms", "`handshake_timeout`");
                let from = format!("{path}/handshake_timeout");
                self.pointers
                    .bind(&format!("{dest}/handshake_timeout_ms"), &from);
                if let Some(value) = item.remove("handshake_timeout") {
                    if let Some(ms) = value
                        .as_str()
                        .and_then(crate::rules::parse_duration)
                        .and_then(|d| u64::try_from(d.as_millis()).ok())
                        .filter(|ms| *ms > 0)
                    {
                        item.insert("handshake_timeout_ms".into(), json!(ms));
                    } else {
                        self.error(&from, "expected a positive duration such as 10s");
                    }
                }
                entries.push(item);
            }
        }
        if !entries.is_empty() {
            self.root.insert(
                "inbounds".into(),
                Value::Array(entries.into_iter().map(Value::Object).collect()),
            );
        }
    }
}
