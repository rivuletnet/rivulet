//! Links with query options use the same validated outbound representation
//! as structured nodes. No query value or secret is included in diagnostics.
use super::{
    Object, Rejected, decode_base64, decoded, finish, invalid, options, transport, unsupported,
    vision_flow, word,
};
use serde_json::{Value, json};
use url::Url;

pub(super) fn query(url: &Url) -> Result<Object, Rejected> {
    let mut result = Object::new();
    for (key, value) in url.query_pairs() {
        if result
            .insert(key.into_owned(), value.into_owned().into())
            .is_some()
        {
            return Err(invalid("duplicate link option"));
        }
    }
    Ok(result)
}

/// What a link calls its node: what follows `#`, or `ps` in VMess's JSON.
pub(super) fn name(line: &str) -> Option<String> {
    let (scheme, rest) = line.split_once("://")?;
    if let Some((_, name)) = rest.rsplit_once('#') {
        // An unescaped '#' in a broken password is not a display name.
        if scheme.eq_ignore_ascii_case("tsubasa") {
            tsubasa_password(rest).ok()?;
        }
        return decoded(name).ok().filter(|name| !name.is_empty());
    }
    if scheme.eq_ignore_ascii_case("ssr") {
        // Encoded as a whole, and its name in it once more.
        let link = String::from_utf8(decode_base64(rest)?).ok()?;
        let (_, name) = link.split_once("remarks=")?;
        let name = decode_base64(name.split('&').next()?)?;
        return String::from_utf8(name).ok().filter(|name| !name.is_empty());
    }
    if !scheme.eq_ignore_ascii_case("vmess") {
        return None;
    }
    let node = serde_json::from_slice::<Object>(&decode_base64(rest)?).ok()?;
    Some(node.get("ps")?.as_str()?.to_owned())
}

fn tsubasa_password(rest: &str) -> Result<&str, Rejected> {
    let authority = rest.split(['?', '#']).next().unwrap_or_default();
    let (password, server) = authority
        .strip_suffix('/')
        .unwrap_or(authority)
        .split_once('@')
        .ok_or_else(|| invalid("password"))?;
    if password.is_empty()
        || password.contains([':', '/', '\\'])
        || password.contains(char::is_whitespace)
    {
        return Err(invalid("password"));
    }
    if server.contains(['@', '/', '\\']) || rest.contains(char::is_control) {
        return Err(invalid("link"));
    }
    // URL parsers accept stray percent signs literally.
    if rest.split('%').skip(1).any(|s| {
        !s.as_bytes()
            .get(..2)
            .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
    }) {
        return Err(invalid("link"));
    }
    Ok(password)
}

/// yamabiko's share link. The server can supply a client network or a
/// specific client address. Keep the CIDR as supplied in both cases.
pub(super) fn tsubasa(
    rest: &str,
    url: &Url,
    name: Option<Value>,
    mut outbound: Object,
) -> Result<(String, Object), Rejected> {
    outbound.insert("password".into(), decoded(tsubasa_password(rest)?)?.into());
    // query_pairs replaces bad UTF-8 with U+FFFD. A relay password must be exact.
    decoded(url.query().unwrap_or_default())?;
    let mut options = query(url)?;
    if let Some(hello) = options.remove("hello") {
        if hello != "browser" {
            return Err(unsupported("hello"));
        }
        if !options.contains_key("look") {
            return Err(invalid("hello"));
        }
    }
    for (key, value) in options {
        let text = value.as_str().unwrap_or_default();
        match key.as_str() {
            "transport" | "look" | "sni" => {
                outbound.insert(key, value);
            }
            "also" => {
                let addresses = text.split(',').take(16).collect::<Vec<_>>();
                outbound.insert(key, json!(addresses));
            }
            "via" => {
                outbound.insert("relay_password".into(), value);
            }
            "obfs" if text == "tls" => {
                outbound.insert("obfs".into(), true.into());
            }
            "ip" => {
                outbound.insert("address".into(), value);
            }
            "fec" | "pq" | "streams" => {
                let enabled = match text {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => return Err(invalid(&key)),
                };
                outbound.insert(key, enabled.into());
            }
            "paths" => {
                let paths = text
                    .parse::<u8>()
                    .ok()
                    .filter(|n| (1..=16).contains(n) && !text.starts_with('+'))
                    .ok_or_else(|| invalid("paths"))?;
                outbound.insert("paths".into(), paths.into());
            }
            _ => return Err(unsupported(word(&key, "link option"))),
        }
    }
    finish("tsubasa", name, outbound)
}

pub(super) fn tuic(
    url: &Url,
    name: Option<Value>,
    mut outbound: Object,
) -> Result<(String, Object), Rejected> {
    let mut tls = Object::new();
    outbound.insert("uuid".into(), decoded(url.username())?.into());
    outbound.insert(
        "password".into(),
        decoded(url.password().unwrap_or_default())?.into(),
    );
    let mut fields = query(url)?;
    options::link("tuic", &mut fields);
    options::link_tls(&mut fields, &mut tls)?;
    for (key, value) in fields {
        let field = match key.as_str() {
            "congestion_control" | "congestion-controller" => "congestion_control",
            "udp_relay_mode" | "udp-relay-mode" => "udp_relay_mode",
            "heartbeat" => "heartbeat",
            "version" if value == "5" => continue,
            _ => return Err(unsupported(word(&key, "link option"))),
        };
        if outbound.insert(field.into(), value).is_some() {
            return Err(invalid("duplicate TUIC link option"));
        }
    }
    if !tls.is_empty() {
        outbound.insert("tls".into(), tls.into());
    }
    finish("tuic", name, outbound)
}

pub(super) fn carrier(
    protocol: &str,
    url: &Url,
    name: Option<Value>,
    mut outbound: Object,
) -> Result<(String, Object), Rejected> {
    if protocol == "vmess"
        && let Some(uuid) = url.password()
    {
        outbound.insert("security".into(), decoded(url.username())?.into());
        outbound.insert("uuid".into(), decoded(uuid)?.into());
    }
    let mut fields = query(url)?;
    let reality = protocol == "vless" && fields.get("security").is_some_and(|v| v == "reality");
    options::link(protocol, &mut fields);
    let mut tls_options = Object::new();
    options::link_tls(&mut fields, &mut tls_options)?;
    if protocol == "vless" {
        if let Some(flow) = fields.remove("flow").filter(|v| v != "") {
            if !flow.as_str().is_some_and(vision_flow) {
                return Err(unsupported("flow"));
            }
            outbound.insert("flow".into(), flow);
        }
        if let Some(enc) = fields
            .remove("encryption")
            .filter(|v| v != "" && v != "none")
        {
            outbound.insert("encryption".into(), enc);
        }
    } else if protocol == "vmess" {
        if let Some(cipher) = fields.remove("encryption").filter(|v| v != "")
            && outbound.insert("security".into(), cipher).is_some()
        {
            return Err(invalid("duplicate VMess cipher"));
        }
        if let Some(aid) = fields.remove("alterId")
            && aid != "0"
        {
            return Err(unsupported("alterId"));
        }
    }
    if fields.contains_key("headerType") {
        return Err(unsupported("headerType"));
    }
    let security = fields.remove("security").unwrap_or_else(|| "".into());
    let tls = match security.as_str() {
        Some("") => protocol == "trojan",
        Some("none") if protocol != "trojan" => false,
        Some("tls") => true,
        _ if reality => true,
        _ => return Err(unsupported("security")),
    };
    transport::link(&mut fields, &mut outbound)?;
    if tls {
        let mut options = json!(tls_options);
        options["enabled"] = true.into();
        if reality {
            transport::reality_compatible(&outbound)?;
            // It proves the server's identity itself.
            options
                .as_object_mut()
                .expect("TLS options")
                .remove("insecure");
            options["reality"] = json!({
                "enabled":true,
                "public_key":fields.remove("pbk").unwrap_or_default(),
                "short_id":fields.remove("sid").unwrap_or_else(|| "".into()),
            });
            if let Some(verify) = fields.remove("pqv") {
                options["reality"]["mldsa65_verify"] = verify;
            }
        }
        outbound.insert("tls".into(), options);
    }
    if let Some(key) = fields.keys().next() {
        return Err(unsupported(word(key, "link option")));
    }
    finish(protocol, name, outbound)
}

// v2rayN's VMess v2 format encodes the node as one base64 JSON object.
// String and integer spellings of port, version and alter ID are common.
fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(super) fn vmess_json(rest: &str) -> Result<(String, Object), Rejected> {
    let (blob, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let mut link = decode_base64(blob)
        .and_then(|b| serde_json::from_slice::<Object>(&b).ok())
        .ok_or_else(|| invalid("link"))?;
    if let Some(v) = link.remove("v")
        && number(&v) != Some(2)
    {
        return Err(unsupported("v"));
    }
    if let Some(v) = link.remove("aid")
        && number(&v) != Some(0)
    {
        return Err(unsupported("alterId"));
    }
    let mut node = Object::new();
    node.insert(
        "server".into(),
        link.remove("add").ok_or_else(|| invalid("server"))?,
    );
    let port = link
        .remove("port")
        .as_ref()
        .and_then(number)
        .ok_or_else(|| invalid("port"))?;
    node.insert("server_port".into(), port.into());
    node.insert(
        "uuid".into(),
        link.remove("id").ok_or_else(|| invalid("uuid"))?,
    );
    if let Some(cipher) = link.remove("scy").filter(|v| v != "") {
        node.insert("security".into(), cipher);
    }
    let name = link.remove("ps");
    let name = if fragment.is_empty() {
        name
    } else {
        Some(decoded(fragment)?.into())
    };
    let mut fields = Object::new();
    let network = link.remove("net").unwrap_or_else(|| "tcp".into());
    let kind = link.remove("type").unwrap_or_else(|| "none".into());
    if network == "grpc" {
        if kind != "" && kind != "none" {
            fields.insert("mode".into(), kind);
        }
        if let Some(service) = link.remove("path") {
            fields.insert("serviceName".into(), service);
        }
    } else {
        if kind != "" && kind != "none" {
            return Err(unsupported("headerType"));
        }
        if let Some(path) = link.remove("path").filter(|v| v != "") {
            fields.insert("path".into(), path);
        }
    }
    if let Some(host) = link.remove("host").filter(|v| v != "") {
        fields.insert("host".into(), host);
    }
    fields.insert("type".into(), network);
    transport::link(&mut fields, &mut node)?;
    let tls = link.remove("tls").unwrap_or_default();
    options::link("vmess", &mut link);
    let mut options = Object::new();
    options::link_tls(&mut link, &mut options)?;
    if link.remove("verify_cert").is_some_and(|v| v == false) {
        options.insert("insecure".into(), true.into());
    }
    link.remove("alpn");
    if tls == "tls" {
        options.insert("enabled".into(), true.into());
        node.insert("tls".into(), options.into());
    } else if !matches!(tls, Value::Null) && tls != "" && tls != "none" {
        return Err(unsupported("tls"));
    }
    if !link.is_empty() || !fields.is_empty() {
        return Err(unsupported("VMess link option"));
    }
    finish("vmess", name, node)
}
