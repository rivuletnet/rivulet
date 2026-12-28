//! Remove this module and the calls to `prerelease::` once all private
//! installations (including their retained versions) have been upgraded.
//! Never run on ordinary config validation or edits.
use super::{List, Piece, property, text};
use crate::Diagnostic;
use jsonc_parser::cst::CstNode;
use serde_json::{Value, json};

fn entries<'a>(profile: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
    profile
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

fn duration(value: &mut Value, key: &str, unit: &str) {
    if let Some(n) = value.get(key).and_then(Value::as_u64) {
        value[key] = json!(format!("{n}{unit}"));
    }
}

fn rename(value: &mut Value, from: &str, to: &str) {
    if let Some(fields) = value.as_object_mut()
        && !fields.contains_key(to)
        && let Some(v) = fields.remove(from)
    {
        fields.insert(to.into(), v);
    }
}

fn identity(value: &mut Value) {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|k, v| match k.as_str() {
            "system_interface_name" => v != "",
            "system_interface_mtu" => v != 0,
            _ => true,
        });
    }
}

fn endpoint(value: &mut Value) {
    if value["type"] == "wireguard" {
        for peer in entries(value, "peers") {
            duration(peer, "persistent_keepalive_interval", "s");
        }
        value
            .as_object_mut()
            .unwrap()
            .retain(|k, v| match k.as_str() {
                "workers" => !v.as_u64().is_some_and(|n| u32::try_from(n).is_ok()),
                "system" | "on_demand" => v != false,
                _ => true,
            });
    } else if value["type"] == "tailscale" {
        identity(value);
        value
            .as_object_mut()
            .unwrap()
            .retain(|k, v| match k.as_str() {
                "relay_server_port" => v != 0,
                "relay_server_static_endpoints" => !v.as_array().is_some_and(Vec::is_empty),
                "ssh_server" => v != false && !v.is_null(),
                "on_demand" | "system_interface" => v != false,
                _ => true,
            });
    }
}

fn node(value: &mut Value) {
    if let Some(fields) = value.as_object_mut() {
        crate::structure::portable_node_options(fields);
    }
}

fn session(value: &mut Value) {
    if let Some(http) = value.pointer_mut("/control/http") {
        duration(http, "session_ttl_s", "s");
        rename(http, "session_ttl_s", "session_ttl");
    }
}

/// Upgrade previously persisted device settings, including inactive identities.
pub fn device(value: &mut Value) {
    for inbound in entries(value, "inbounds") {
        duration(inbound, "handshake_timeout_ms", "ms");
        rename(inbound, "handshake_timeout_ms", "handshake_timeout");
    }
    capture(value);
    session(value);
    if let Some(ids) = value.get_mut("endpoints").and_then(Value::as_object_mut) {
        for id in ids.values_mut() {
            identity(id);
        }
    }
}

fn group(value: &mut Value, members: &str) {
    duration(value, "tolerance", "ms");
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    if fields.get("subscriptions").is_some_and(|v| !v.is_array())
        || fields.get(members).is_some_and(|v| !v.is_array())
    {
        return;
    }
    let mut template = json!({});
    for key in ["include", "exclude"] {
        if let Some(pattern) = fields.remove(key) {
            template[key] = pattern;
        }
    }
    if let Some(Value::Array(sources)) = fields.remove("subscriptions") {
        let list = fields
            .entry(members)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        for name in sources {
            template["subscription"] = name;
            list.push(template.clone());
        }
    }
}

/// Upgrade the stored profile or effective snapshot in place.
pub fn profile(value: &mut Value) {
    session(value);
    if let Some(dns) = value.get_mut("dns") {
        rename(dns, "reject_https", "suppress_https_records");
    }
    for item in entries(value, "nodes") {
        node(item);
    }
    // Legacy factories still read seconds; convert those peers after splitting.
    if !crate::structure::legacy(value) {
        for item in entries(value, "endpoints") {
            endpoint(item);
        }
    }
    for item in entries(value, "groups") {
        group(item, "members");
    }
    for item in entries(value, "outbounds") {
        if item["type"]
            .as_str()
            .is_some_and(|t| crate::structure::GROUP_TYPES.contains(&t))
        {
            group(item, "outbounds");
        }
    }
}

/// Cached provider sections use the same member representation as profiles.
pub fn fragment(fragment: &mut crate::import::Fragment) {
    for item in &mut fragment.nodes {
        node(item);
    }
    rename(&mut fragment.dns, "reject_https", "suppress_https_records");
    for item in &mut fragment.groups {
        group(item, "members");
    }
}

/// Apply the same conversion to stored patch values.
pub fn ops(value: &mut Value) {
    for op in value.as_array_mut().into_iter().flatten() {
        if op["op"] == "upsert" {
            match op["section"].as_str() {
                Some("groups") => group(&mut op["value"], "members"),
                Some("nodes") => node(&mut op["value"]),
                Some("endpoints") => endpoint(&mut op["value"]),
                _ => {}
            }
        }
    }
}

/// The former three-way capture setting. Unknown modes remain for validation
/// to reject, rather than silently switching both forms of capture off.
pub(crate) fn capture(value: &mut Value) {
    if let Some(fields) = value.get_mut("capture").and_then(Value::as_object_mut)
        && matches!(
            fields.get("mode").and_then(Value::as_str),
            Some("off" | "tun" | "system_proxy")
        )
    {
        let mode = fields.remove("mode").unwrap();
        fields.insert("system_proxy".into(), json!(mode == "system_proxy"));
        fields.insert("tun".into(), json!(mode == "tun"));
    }
}

// Retain each unchanged subtree byte for byte. Keep comments of folded
// properties inside the same object, including those inside removed arrays.
fn render(node: &CstNode, old: &Value, new: &Value) -> String {
    if old == new {
        return node.to_string();
    }
    if node.as_array().is_some()
        && let Some(values) = new.as_array()
    {
        let list = List::read(node);
        let pieces = values
            .iter()
            .enumerate()
            .map(|(i, value)| match list.entries.get(i) {
                Some(e) => e.piece(render(&e.node, &old[i], value)),
                None => Piece {
                    body: value.to_string(),
                    ..Default::default()
                },
            })
            .collect();
        return list.render('[', pieces, &text(&list.end), ']');
    }
    if node.as_object().is_none() || !new.is_object() {
        return new.to_string();
    }
    let list = List::read(node);
    let mut pieces = Vec::new();
    let mut notes = String::new();
    for entry in &list.entries {
        let prop = entry.node.as_object_prop().unwrap();
        let key = prop.decoded_name().unwrap();
        if let Some(value) = new.get(&key) {
            let body = render(&prop.value().unwrap(), &old[&key], value);
            pieces.push(entry.piece(property(&prop, &key, &body)));
        } else {
            for comment in entry.comments() {
                notes.push_str(&comment);
                notes.push('\n');
            }
        }
    }
    for (key, value) in new.as_object().unwrap() {
        if old.get(key).is_none() {
            pieces.push(Piece {
                body: format!("{}: {}", json!(key), value),
                ..Default::default()
            });
        }
    }
    list.render('{', pieces, &(notes + &text(&list.end)), '}')
}

/// Old shares contain profile source. Leave other import formats and
/// unreadable input to the ordinary import diagnostics.
pub fn received(text: String, format: u8) -> String {
    if format == 1
        && let Ok(Some(upgraded)) = upgrade(&text, |value| {
            if value.is_object() && !crate::structure::legacy(value) {
                profile(value);
            }
        })
    {
        return upgraded;
    }
    text
}

/// Upgrade a JSONC document only if it still contains private spellings.
pub fn upgrade(input: &str, change: fn(&mut Value)) -> Result<Option<String>, Vec<Diagnostic>> {
    let old = crate::structure::document(input).map_err(|e| vec![e])?;
    let mut new = old.clone();
    change(&mut new);
    if new == old {
        return Ok(None);
    }
    let root = crate::edit::syntax_tree(input)?;
    let object = root.object_value().expect("changed object");
    let body = render(&object.clone().into(), &old, &new);
    let result: String = root
        .children()
        .iter()
        .map(|n| {
            if n.child_index() == object.child_index() {
                body.clone()
            } else {
                n.to_string()
            }
        })
        .collect();
    if crate::structure::document(&result).map_err(|e| vec![e])? != new {
        return Err(vec![crate::diagnostic_at(
            Some(input),
            "",
            "conversion did not preserve the profile",
        )]);
    }
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_units_and_names_change_once_without_losing_comments_or_meaning() {
        let old = r#"// profile
        {
            "dns": {"reject_https": false /* allow */},
            "nodes": [{"type":"masque","quic": false}, {"type":"naive","quic":true}],
            "groups": [{"name":"auto","type":"urltest","tolerance":0,"subscriptions":["s"]}],
            "endpoints": [
                {"type":"wireguard", /* workers note */ "workers":3, "system":false,
                 "peers":[{"persistent_keepalive_interval":25}]},
                {"type":"tailscale","ssh_server":null,"relay_server_static_endpoints":[],"system_interface":false}
            ]
        }"#;
        let upgraded = upgrade(old, profile).unwrap().unwrap();
        for comment in ["// profile", "/* allow */", "/* workers note */"] {
            assert_eq!(upgraded.matches(comment).count(), 1);
        }
        let v = crate::structure::document(&upgraded).unwrap();
        assert_eq!(
            v["nodes"],
            json!([{"type":"masque","http_version":"h2"},{"type":"naive","http_version":"h3"}])
        );
        assert_eq!(v["dns"], json!({"suppress_https_records":false}));
        assert_eq!(v["groups"][0]["tolerance"], "0ms");
        assert_eq!(
            v["endpoints"],
            json!([{"type":"wireguard","peers":[{"persistent_keepalive_interval":"25s"}]},{"type":"tailscale"}])
        );
        assert!(upgrade(&upgraded, profile).unwrap().is_none());
    }
}
