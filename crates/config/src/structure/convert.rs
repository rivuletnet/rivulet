//! One-time conversion of legacy profiles. This module does not read or write files.
use super::{Fields, GROUP_TYPES, TAILSCALE_DEVICE, WG_DEVICE, rename};
use crate::{
    Diagnostic, FactoryLookup,
    import::{Item, Report, Status},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Portable policy, its JSONC text, machine-local settings and a report of changes.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Conversion {
    /// Profile to store in the configuration file.
    pub config: Value,
    /// Writable JSONC with the author's comments and field order.
    pub config_text: String,
    /// Machine-local settings for the selected profile.
    pub device: Value,
    /// Changes, with positions in the original document.
    // Rewrites never quote credential values. User-authored notes are arbitrary private text.
    pub report: Report,
}

fn note(report: &mut Report, path: String, destination: &str) {
    report.items.push(Item {
        kind: "configuration".into(),
        location: path,
        name: None,
        status: Status::Rewritten,
        reason: format!("moved to {destination}"),
        details: None,
    });
}

fn objects(value: &mut Value) -> impl Iterator<Item = &mut Fields> {
    value
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
}

fn push(fields: &mut Fields, key: &str, item: Fields) {
    fields
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .expect("converted array")
        .push(Value::Object(item));
}

fn local_proxy(item: &Fields) -> bool {
    item.get("type").is_some_and(|v| v == "mixed")
        && item
            .get("listen")
            .and_then(Value::as_str)
            .unwrap_or("127.0.0.1")
            == "127.0.0.1"
        && item.contains_key("listen_port")
        && item
            .keys()
            .all(|k| matches!(k.as_str(), "type" | "tag" | "listen" | "listen_port"))
}

fn inbounds(mut entries: Value, device: &mut Fields, report: &mut Report) {
    let proxy_count = objects(&mut entries)
        .filter(|item| local_proxy(item))
        .count();
    let tun_count = objects(&mut entries)
        .filter(|item| item["type"] == "tun")
        .count();
    if tun_count != 0 {
        device.insert("capture".into(), json!({"tun":true}));
    }
    for (index, item) in objects(&mut entries).enumerate() {
        let proxy = proxy_count == 1 && local_proxy(item);
        rename(item, "tag", "name");
        let (key, fields) = if proxy {
            item.remove("type");
            item.remove("listen");
            rename(item, "listen_port", "port");
            ("proxy", std::mem::take(item))
        } else if tun_count == 1 && item["type"] == "tun" {
            item.remove("type");
            ("tun", std::mem::take(item))
        } else {
            ("inbounds", std::mem::take(item))
        };
        if key == "inbounds" {
            push(device, key, fields);
        } else {
            device.insert(key.into(), Value::Object(fields));
        }
        note(
            report,
            format!("/inbounds/{index}"),
            &format!("device.{key}"),
        );
    }
}

fn endpoint(item: &mut Fields, path: &str, device: &mut Fields, report: &mut Report) {
    rename(item, "tag", "name");
    let keys = match item.get("type").and_then(Value::as_str) {
        Some("tailscale") => TAILSCALE_DEVICE,
        Some("wireguard") => WG_DEVICE,
        _ => return,
    };
    let mut identity = Fields::new();
    for &key in keys {
        if let Some(value) = item.remove(key) {
            identity.insert(key.into(), value);
            note(report, format!("{path}/{key}"), "device.endpoints");
        }
    }
    if item["type"] == "wireguard"
        && let Some(peers) = item.get_mut("peers")
    {
        for (i, peer) in objects(peers).enumerate() {
            if let Some(secret) = peer.remove("pre_shared_key") {
                let public = peer["public_key"].as_str().expect("validated public key");
                identity.entry("peers").or_insert_with(|| json!({}))[public] =
                    json!({"pre_shared_key":secret});
                note(
                    report,
                    format!("{path}/peers/{i}/pre_shared_key"),
                    "device.endpoints",
                );
            }
        }
    }
    if !identity.is_empty() {
        let name = item["name"].as_str().expect("validated endpoint name");
        device.entry("endpoints").or_insert_with(|| json!({}))[name] = Value::Object(identity);
    }
}

/// Convert one validated legacy document. All diagnostics use the input's source locations.
pub fn convert(text: &str, factories: &dyn FactoryLookup) -> Result<Conversion, Vec<Diagnostic>> {
    use super::prerelease;
    let upgraded = prerelease::upgrade(text, prerelease::profile)?;
    let text = upgraded.as_deref().unwrap_or(text);
    let legacy = crate::validate::parse_legacy(text, factories)?;
    let mut fields = legacy
        .value()
        .as_object()
        .expect("validated root object")
        .clone();
    let mut device = Fields::new();
    let mut report = Report::default();
    if let Some(entries) = fields.remove("inbounds") {
        inbounds(entries, &mut device, &mut report);
    }
    if let Some(control) = fields.remove("control") {
        device.insert("control".into(), control);
        note(&mut report, "/control".into(), "device.control");
    }
    if let Some(entries) = fields.get_mut("endpoints") {
        for (i, item) in objects(entries).enumerate() {
            endpoint(item, &format!("/endpoints/{i}"), &mut device, &mut report);
            note(&mut report, format!("/endpoints/{i}/tag"), "endpoints.name");
        }
    }
    routing(&mut fields, &mut report);
    let mut config = Value::Object(fields);
    prerelease::profile(&mut config);
    let config_text = super::source::profile(text, legacy.value(), &config, &mut report)?;
    if super::document(&config_text).map_err(|e| vec![e])? != config {
        return Err(vec![crate::diagnostic_at(
            Some(text),
            "",
            "converted source does not match the portable profile",
        )]);
    }
    let mut device = Value::Object(device);
    prerelease::device(&mut device);
    Ok(Conversion {
        config,
        config_text,
        device,
        report,
    })
}

fn routing(fields: &mut Fields, report: &mut Report) {
    if let Some(mut entries) = fields.remove("outbounds") {
        for (index, node) in objects(&mut entries).enumerate() {
            rename(node, "tag", "name");
            let group = node["type"]
                .as_str()
                .is_some_and(|t| GROUP_TYPES.contains(&t));
            let section = if group { "groups" } else { "nodes" };
            if group {
                rename(node, "outbounds", "members");
                if node["type"] == "selector" {
                    node.remove("type");
                }
            } else {
                super::compact_server(node);
                super::portable_node_options(node);
            }
            push(fields, section, std::mem::take(node));
            note(report, format!("/outbounds/{index}"), section);
        }
    }
    if let Some(Value::Object(route)) = fields.remove("route") {
        for (key, mut value) in route {
            match key.as_str() {
                "rules" => {
                    for rule in objects(&mut value) {
                        rename(rule, "outbound", "to");
                    }
                }
                "rule_sets" => {
                    for set in objects(&mut value) {
                        rename(set, "tag", "name");
                    }
                }
                _ => {}
            }
            note(report, format!("/route/{key}"), &key);
            fields.insert(key, value);
        }
    }
    for (key, path) in [("subscriptions", "/subscriptions"), ("dns", "/dns/servers")] {
        let Some(section) = fields.get_mut(key) else {
            continue;
        };
        let entries = if key == "dns" {
            section.get_mut("servers")
        } else {
            Some(section)
        };
        if let Some(entries) = entries {
            for (index, item) in objects(entries).enumerate() {
                rename(item, "tag", "name");
                note(
                    report,
                    format!("{path}/{index}/tag"),
                    &format!("{path}/{index}/name"),
                );
            }
        }
    }
}

/// Extract provider-owned sections before checking references against the local profile.
pub(crate) fn provider_routing(source: &Fields) -> Option<Value> {
    let mut fields: Fields = source
        .iter()
        .filter(|(key, _)| {
            matches!(
                key.as_str(),
                "outbounds" | "route" | "subscriptions" | "dns"
            )
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if let Some(nodes) = fields.get("outbounds") {
        for entry in nodes.as_array()? {
            let node = entry.as_object()?;
            if !node.contains_key("type")
                || !node.contains_key("tag")
                || node.get("server_port").is_some_and(|port| {
                    port.as_u64()
                        .and_then(|p| u16::try_from(p).ok())
                        .is_none_or(|p| p == 0)
                })
            {
                return None;
            }
        }
    }
    if !fields
        .get("route")?
        .as_object()?
        .keys()
        .all(|key| matches!(key.as_str(), "final" | "rules" | "rule_sets"))
    {
        return None;
    }
    routing(&mut fields, &mut Report::default());
    Some(Value::Object(fields))
}
