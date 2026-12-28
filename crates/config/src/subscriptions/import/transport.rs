//! Convert transport options once for every protocol using a carrier.
//! Leave semantic checks to the registered factory.
use super::{Object, Rejected, invalid, unsupported};
use serde_json::{Value, json};

pub(super) fn checked(value: Value) -> Result<Value, Rejected> {
    let options = value.as_object().ok_or_else(|| invalid("transport"))?;
    let kind = options
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("transport"))?;
    let allowed: &[_] = match kind {
        "ws" => &[
            "path",
            "headers",
            "max_early_data",
            "early_data_header_name",
        ],
        "httpupgrade" => &["host", "path", "headers", "websocket_key"],
        "grpc" => &[
            "service_name",
            "idle_timeout",
            "ping_timeout",
            "permit_without_stream",
            "multi_mode",
            "user_agent",
        ],
        "http" => &[
            "host",
            "path",
            "method",
            "headers",
            "idle_timeout",
            "ping_timeout",
        ],
        "xhttp" => &["host", "path", "headers", "mode", "no_grpc_header"],
        _ => return Err(unsupported("transport")),
    };
    if options
        .keys()
        .any(|key| key != "type" && !allowed.contains(&key.as_str()))
    {
        return Err(unsupported("transport"));
    }
    Ok(value)
}

pub(super) fn clash(input: &mut Object, outbound: &mut Object) -> Result<(), Rejected> {
    if let Some(smux) = input.remove("smux") {
        let Value::Object(smux) = smux else {
            return Err(invalid("smux"));
        };
        let mut settings = Object::new();
        for (key, value) in smux {
            if !matches!(
                key.as_str(),
                "enabled"
                    | "protocol"
                    | "padding"
                    | "max-connections"
                    | "min-streams"
                    | "max-streams"
            ) {
                return Err(unsupported("smux"));
            }
            settings.insert(key.replace('-', "_"), value);
        }
        outbound.insert("multiplex".into(), Value::Object(settings));
    }
    let network = input
        .remove("network")
        .filter(|network| network != "")
        .unwrap_or_else(|| "tcp".into());
    // Before `ws-opts` its two fields stood on the node.
    for (old, field) in [("ws-path", "path"), ("ws-headers", "headers")] {
        if let Some(value) = input.remove(old)
            && network == "ws"
            && let Some(options) = input
                .entry("ws-opts")
                .or_insert_with(|| json!({}))
                .as_object_mut()
        {
            options.entry(field).or_insert(value);
        }
    }
    // What is for another network has no effect.
    for other in ["ws", "h2", "http", "grpc", "xhttp", "httpupgrade"] {
        if network != other {
            input.remove(&format!("{other}-opts"));
        }
    }
    let kind = match network.as_str() {
        Some("tcp") => return Ok(()),
        Some("h2") => "http",
        Some(k @ ("ws" | "httpupgrade" | "grpc" | "xhttp")) => k,
        // Mihomo 'http' is a different, HTTP/1.1 based transport.
        Some(_) => return Err(unsupported("network")),
        None => return Err(invalid("network")),
    };
    let mut settings = Object::new();
    settings.insert("type".into(), kind.into());
    let key = format!("{}-opts", network.as_str().expect("checked network"));
    if let Some(options) = input.remove(&key) {
        let Value::Object(options) = options else {
            return Err(invalid("transport"));
        };
        for (key, value) in options {
            let field = match (kind, key.as_str()) {
                ("ws", "v2ray-http-upgrade") if value.is_boolean() => {
                    if value == true {
                        settings.insert("type".into(), "httpupgrade".into());
                    }
                    continue;
                }
                ("ws", "v2ray-http-upgrade-fast-open") if value == false => continue,
                ("grpc", "grpc-service-name") => "service_name".to_owned(),
                ("grpc", "grpc-user-agent") => "user_agent".to_owned(),
                ("grpc", "ping-interval") if value == 0 => continue,
                _ => key.replace('-', "_"),
            };
            if settings.insert(field, value).is_some() {
                return Err(invalid("duplicate transport option"));
            }
        }
    }
    outbound.insert("transport".into(), checked(Value::Object(settings))?);
    Ok(())
}

pub(super) fn reality_compatible(outbound: &Object) -> Result<(), Rejected> {
    if let Some(t) = outbound.get("transport")
        && !matches!(t["type"].as_str(), Some("grpc" | "xhttp"))
    {
        return Err(unsupported("transport"));
    }
    Ok(())
}

/// Normalize share-link fields common to the V2Ray family before applying
/// the same allowlist as structured imports. Consume every supported key.
pub(super) fn link(fields: &mut Object, outbound: &mut Object) -> Result<(), Rejected> {
    let network = fields.remove("type").unwrap_or_else(|| "tcp".into());
    let kind = match network.as_str() {
        Some("" | "tcp" | "raw") => {
            // They are for the header `headerType` asks for, or for nothing.
            for key in ["host", "path", "mode", "serviceName", "authority"] {
                fields.remove(key);
            }
            return Ok(());
        }
        Some("h2" | "http") => "http",
        Some(k @ ("ws" | "grpc" | "httpupgrade" | "xhttp")) => k,
        _ => return Err(unsupported("type")),
    };
    let mut t = json!({"type":kind});
    if kind == "grpc" {
        if let Some(service) = fields.remove("serviceName") {
            t["service_name"] = service;
        }
        fields.remove("path");
        if let Some(mode) = fields.remove("mode") {
            match mode.as_str() {
                Some("" | "gun") => {}
                Some("multi") => t["multi_mode"] = true.into(),
                Some(_) => return Err(unsupported("mode")),
                None => return Err(invalid("mode")),
            }
        }
    } else {
        if let Some(path) = fields.remove("path").filter(|v| v != "") {
            t["path"] = path;
        }
        if let Some(host) = fields.remove("host").filter(|v| v != "") {
            if kind == "ws" {
                t["headers"] = json!({"Host":host});
            } else if kind == "http" {
                let host = host.as_str().ok_or_else(|| invalid("host"))?;
                t["host"] = json!(host.split(',').collect::<Vec<_>>());
            } else {
                t["host"] = host;
            }
        }
        if kind == "xhttp" {
            if let Some(mode) = fields.remove("mode").filter(|v| v != "") {
                t["mode"] = mode;
            }
            if let Some(extra) = fields.remove("extra") {
                let extra = extra.as_str().ok_or_else(|| invalid("extra"))?;
                let options: Object = serde_json::from_str(extra).map_err(|_| invalid("extra"))?;
                for (key, value) in options {
                    let field = match key.as_str() {
                        "noGRPCHeader" => "no_grpc_header",
                        "headers" => "headers",
                        _ => return Err(unsupported("extra")),
                    };
                    t[field] = value;
                }
            }
        }
    }
    outbound.insert("transport".into(), checked(t)?);
    Ok(())
}
