use super::*;

pub(super) fn is_profile(text: &str) -> bool {
    text.lines()
        .find_map(|line| {
            let line = source_line(line);
            (!line.is_empty()).then_some(line)
        })
        .is_some_and(|line| {
            matches!(
                section(line),
                Some("general" | "proxy" | "proxy group" | "rule" | "host")
            )
        })
}

fn source_line(line: &str) -> &str {
    let line = line.trim();
    if line.starts_with([';', '#']) || line.starts_with("//") {
        return "";
    }
    // Comment markers embedded in URLs and unquoted values are literal.
    line.char_indices()
        .find_map(|(i, c)| {
            if (matches!(c, '#' | ';') || line[i..].starts_with("//"))
                && line[..i].ends_with(char::is_whitespace)
            {
                Some(line[..i].trim_end())
            } else {
                None
            }
        })
        .unwrap_or(line)
}

fn section(line: &str) -> Option<&'static str> {
    let name = line.strip_prefix('[')?.strip_suffix(']')?.trim();
    Some(match name.to_ascii_lowercase().as_str() {
        "general" => "general",
        "proxy" => "proxy",
        "proxy group" => "proxy group",
        "rule" => "rule",
        "host" => "host",
        _ => "other",
    })
}

pub(super) fn convert(builder: &mut Builder<'_>, text: &str) {
    let mut current = "other";
    let mut groups = Vec::new();
    let mut rules = Vec::new();
    let mut dns = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = source_line(line);
        if line.is_empty() {
            continue;
        }
        if let Some(name) = section(line) {
            current = name;
            continue;
        }
        let at = format!("line {}", i + 1);
        if current == "rule" {
            rules.push((at, line));
            continue;
        }
        if current == "other" {
            // Rewriting, scripts and what the app itself does.
            builder.local("setting", &at);
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            let kind = match current {
                "proxy" => "node",
                "proxy group" => "group",
                _ => "dns",
            };
            builder.skip(
                kind,
                &at,
                SkipCause::invalid_item("expected a name and '='"),
            );
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match current {
            "proxy" => {
                let mapped = proxy(builder, key, value);
                match mapped {
                    Ok(value) => builder.node(&value, true, &at, &mut groups),
                    Err(reason) => builder.skip("node", &at, reason),
                }
            }
            "proxy group" => match group(builder, key, value, &at) {
                Ok(value) => builder.add_group(&mut groups, &value, at, true),
                Err(reason) => builder.skip("group", &at, reason),
            },
            _ => dns.push((current, at, key, value)),
        }
    }
    builder.groups(groups);
    for (at, line) in rules {
        builder.csv_rule(line, &at, true);
    }
    let mut plain = Vec::new();
    let mut secure = Vec::new();
    for (section, at, key, value) in dns {
        if section == "host" {
            if let Some(servers) = value.strip_prefix("server:") {
                let condition = if let Some(suffix) = key.strip_prefix("*.") {
                    rivulet_core::addr::DomainName::new(suffix)
                        .map(|_| json!({"domain_suffix":format!(".{suffix}")}))
                        .map_err(|_| SkipCause::invalid_item("invalid DNS name"))
                } else {
                    rivulet_core::addr::DomainName::new(key)
                        .map(|_| json!({"domain":key}))
                        .map_err(|_| SkipCause::unsupported("unsupported DNS domain selector"))
                };
                builder.dns_policy(condition, &json!(fields(servers)), &at, None);
            } else {
                builder.dns_host(key, &json!(fields(value)), &at);
            }
            continue;
        }
        match key {
            "dns-server" => {
                plain.extend(builder.dns_addresses(&json!(fields(value)), &at, None, "dns"))
            }
            "encrypted-dns-server" => secure.extend(builder.dns_addresses(
                &json!(fields(value)),
                &at,
                None,
                "encrypted-dns",
            )),
            "ipv6" if matches!(value, "true" | "false") => {
                builder.preview.fragment.dns["strategy"] = json!(if value == "true" {
                    "prefer_ipv4"
                } else {
                    "ipv4_only"
                });
                builder.item(
                    "dns",
                    &at,
                    Status::Rewritten,
                    "mapped address family strategy",
                );
            }
            "ipv6" => builder.skip("dns", &at, SkipCause::invalid_item("invalid IPv6 setting")),
            _ => builder.local("setting", &at),
        }
    }
    let plain = builder.dns_group(&plain, "dns-default");
    let encrypted = builder.dns_group(&secure, "encrypted-dns-default");
    if let Some(tag) = encrypted.or(plain) {
        builder.preview.fragment.dns["final"] = json!(tag);
    }
}

fn fields(value: &str) -> Vec<&str> {
    let mut quoted = false;
    value
        .split(|c| {
            quoted ^= c == '"';
            c == ',' && !quoted
        })
        .map(str::trim)
        .collect()
}

/// A value without the quotes that let it have commas.
fn unquoted(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
}

/// What the item of one of `lines` is called: a rule by its text, others by their name.
pub(super) fn name(lines: &[&str], item: &Item) -> Option<String> {
    let line = item.location.strip_prefix("line ")?.parse::<usize>().ok()?;
    let line = source_line(lines.get(line.checked_sub(1)?)?);
    let name = match item.kind.as_str() {
        "rule" | "rule_set" => line,
        _ => line
            .split_once('=')
            .map_or(line, |(name, _)| name.trim_end()),
    };
    Some(name.to_owned())
}

fn proxy(builder: &mut Builder<'_>, name: &str, value: &str) -> Mapped<Value> {
    let fields = fields(value);
    for &field in &fields {
        if let Some((key, value)) = field.split_once('=')
            && matches!(
                key.trim(),
                "username"
                    | "password"
                    | "psk"
                    | "uuid"
                    | "obfs-password"
                    | "token"
                    | "private-key"
            )
        {
            builder.secrets.insert(unquoted(value).into());
        }
    }
    let [kind, rest @ ..] = fields.as_slice() else {
        return Err(SkipCause::invalid_item("missing proxy type"));
    };
    if name.is_empty() {
        return Err(SkipCause::invalid_item("missing proxy name"));
    }
    if matches!(*kind, "direct" | "reject") {
        let mut node = json!({"name":name,"type":kind});
        for option in rest {
            let Some((_, value)) = option
                .split_once('=')
                .filter(|(key, _)| key.trim() == "underlying-proxy")
            else {
                return Err(SkipCause::unsupported(
                    "unsupported direct or reject option",
                ));
            };
            node["dialer-proxy"] = json!(unquoted(value.trim()));
        }
        return Ok(node);
    }
    let clash = match *kind {
        "socks5-tls" => return Err(SkipCause::node(nodes::unsupported_type(kind))),
        "tuic-v5" => "tuic",
        kind => kind,
    };
    // What the importer of nodes does not know is refused there.
    let [server, port, options @ ..] = rest else {
        return Err(SkipCause::node(nodes::unsupported_type(kind)));
    };
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or(SkipCause::invalid_item("invalid proxy port"))?;
    let unsupported = |key: &str| {
        let what = nodes::word(key, "unrecognized node option");
        SkipCause::node((
            crate::subscriptions::SkipReason::UnsupportedField,
            what.to_owned(),
        ))
    };
    let mut node = json!({"name":name,"type":clash,"server":server,"port":port});
    let mut plugin = Object::new();
    let mut websocket = Object::new();
    let mut positional = ["username", "password"].into_iter();
    for option in options {
        let Some((key, value)) = option.split_once('=') else {
            // Older profiles give the login of a proxy by place.
            let key = positional
                .next()
                .filter(|_| matches!(*kind, "http" | "https" | "socks5"))
                .ok_or(SkipCause::invalid_item("invalid proxy parameter"))?;
            builder.secrets.insert(unquoted(option).into());
            node[key] = json!(unquoted(option));
            continue;
        };
        let key = key.trim();
        let value = unquoted(value);
        let flag = match value {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        match key {
            "username" if *kind == "vmess" => node["uuid"] = json!(value),
            "username" | "password" | "psk" | "uuid" | "sni" => {
                // `off` sends no name, which only an address does by itself.
                if key == "sni" && value == "off" {
                    return Err(unsupported("sni"));
                }
                node[key] = json!(value);
            }
            "token" if *kind == "tuic" => return Err(unsupported("token")),
            "encrypt-method" => node["cipher"] = json!(value),
            "version" if *kind == "snell" => {
                node[key] = json!(
                    value
                        .parse::<u8>()
                        .map_err(|_| SkipCause::invalid_item("invalid Snell version"))?
                )
            }
            "udp-relay" if flag.is_some() => node["udp"] = json!(flag),
            "skip-cert-verify" if flag.is_some() => node[key] = json!(flag),
            "tls" if *kind == "vmess" && flag.is_some() => node[key] = json!(flag),
            "vmess-aead" if flag == Some(true) => {}
            "vmess-aead" => return Err(unsupported("vmess-aead")),
            "reuse" if *kind == "snell" && flag.is_some() => node[key] = json!(flag),
            "ws" if flag == Some(true) => node["network"] = json!("ws"),
            "ws" if flag == Some(false) => {}
            "ws-path" => {
                websocket.insert("path".into(), json!(value));
            }
            "ws-headers" => {
                let headers: Option<Object> = value
                    .split('|')
                    .map(|header| {
                        let (name, value) = header.split_once(':')?;
                        Some((name.trim().to_owned(), json!(unquoted(value))))
                    })
                    .collect();
                let headers = headers.ok_or(SkipCause::invalid_item("invalid ws-headers"))?;
                websocket.insert("headers".into(), headers.into());
            }
            "obfs" if *kind == "ss" && matches!(value, "http" | "tls") => {
                node["plugin"] = json!("obfs");
                plugin.insert("mode".into(), json!(value));
            }
            "obfs-host" if *kind == "ss" => {
                plugin.insert("host".into(), json!(value));
            }
            "download-bandwidth" if *kind == "hysteria2" => node["down"] = json!(value),
            "port-hopping" if *kind == "hysteria2" => {
                node["ports"] = json!(value.replace(';', ","))
            }
            "port-hopping-interval" if *kind == "hysteria2" => node["hop-interval"] = json!(value),
            "server-cert-fingerprint-sha256" => return Err(unsupported(key)),
            // The kernel's own ways of connecting and measuring.
            "tfo"
            | "mptcp"
            | "ecn"
            | "alpn"
            | "tos"
            | "ip-version"
            | "test-url"
            | "test-udp"
            | "test-timeout"
            | "no-error-alert"
            | "block-quic"
            | "hybrid"
            | "always-use-connect"
            | "reuse"
            | "tls13"
            | "interface"
            | "allow-other-interface" => {}
            _ => return Err(unsupported(key)),
        }
    }
    if !websocket.is_empty() && node["network"] == "ws" {
        node["ws-opts"] = websocket.into();
    }
    if !plugin.is_empty() {
        if node.get("plugin").is_none() {
            return Err(SkipCause::invalid_item(
                "missing Shadowsocks obfuscation mode",
            ));
        }
        node["plugin-opts"] = plugin.into();
    }
    Ok(node)
}

fn group(builder: &mut Builder<'_>, name: &str, value: &str, at: &str) -> Mapped<Value> {
    let fields = fields(value);
    let [kind, rest @ ..] = fields.as_slice() else {
        return Err(SkipCause::invalid_item("missing group type"));
    };
    if !matches!(
        *kind,
        "select" | "url-test" | "fallback" | "load-balance" | "smart"
    ) {
        return Err(SkipCause::unsupported("unsupported group type"));
    }
    let mut node = json!({"name":name, "type":kind});
    let mut members = Vec::new();
    let mut sources = Vec::new();
    let mut interval = None;
    let mut policy_path = None;
    for field in rest {
        if let Some((key, value)) = field.split_once('=') {
            let key = key.trim();
            let value = unquoted(value);
            match key {
                "policy-path" => policy_path = Some(value),
                "update-interval" => interval = Some(value),
                "interval" | "tolerance" => {
                    node[key] = json!(
                        value
                            .parse::<u64>()
                            .map_err(|_| SkipCause::invalid_item("invalid group timing"))?
                    );
                }
                "policy-regex-filter" => node["filter"] = json!(value),
                _ => {
                    node["unsupported_options"] = json!(true);
                }
            }
        } else if !field.is_empty() {
            members.push(unquoted(field));
        }
    }
    if let Some(path) = policy_path {
        let source_name = format!("{name} source");
        let mut provider = if path.contains("://") {
            json!({"type":"http","url":path})
        } else {
            json!({"type":"file","path":path})
        };
        if let Some(interval) = interval {
            provider["interval"] = json!(interval.parse::<u64>().ok());
        }
        if builder.subscription(&source_name, &provider, at).is_some() {
            sources.push(source_name);
        }
    } else if interval.is_some() {
        node["unsupported_options"] = json!(true);
    }
    node["proxies"] = json!(members);
    node["use"] = json!(sources);
    Ok(node)
}
