use super::{geo::Geo, *};
use crate::rules::{Classical, Matcher, NetworkType, classical, mihomo::parenthesized};
use rivulet_core::addr::DomainName;

/// Surge rule parameters that change when or on what a rule is evaluated, not
/// where its traffic goes: matching SNI and Host as well, taking the policy
/// when DNS fails, and deciding before the connection is set up.
const SURGE_REFINEMENTS: [&str; 3] = ["extended-matching", "dns-failed", "pre-matching"];

impl Builder<'_> {
    pub(super) fn clash_route(&mut self, root: &Value) {
        if let Some(providers) = self.object("rule_set", root, "rule-providers", "/rule-providers")
        {
            for (name, entry) in providers {
                let at = pointer("/rule-providers", name);
                let mapped = (|| {
                    let mut set = resource(entry)?;
                    let (format, behavior) = match (
                        entry
                            .get("format")
                            .and_then(Value::as_str)
                            .unwrap_or("yaml"),
                        entry["behavior"].as_str(),
                    ) {
                        ("yaml", Some(b @ ("domain" | "ipcidr" | "classical"))) => {
                            ("mihomo-yaml", b)
                        }
                        ("text", Some(b @ ("domain" | "ipcidr" | "classical"))) => {
                            ("mihomo-text", b)
                        }
                        ("mrs", Some(b @ ("domain" | "ipcidr"))) => ("mihomo-mrs", b),
                        _ => {
                            return Err(SkipCause::unsupported(
                                "unsupported rule provider format or behavior",
                            ));
                        }
                    };
                    set["format"] = json!(format);
                    set["behavior"] = json!(behavior);
                    if set["type"] == "remote"
                        && let Some(interval) = entry.get("interval")
                    {
                        set["update_interval"] = json!(
                            seconds(interval)
                                .ok_or(SkipCause::invalid_item("invalid update interval"))?
                        );
                    }
                    if set["type"] == "remote"
                        && let Some(detour) = entry.get("proxy")
                    {
                        set["download_detour"] = json!(
                            self.target(
                                detour
                                    .as_str()
                                    .ok_or(SkipCause::invalid_item("invalid download policy"))?
                            )
                            .ok_or(SkipCause::unavailable("unavailable download policy"))?
                        );
                    }
                    Ok(set)
                })();
                self.add_set(
                    name,
                    &at,
                    mapped,
                    "mapped mihomo provider; cache path and download limits use Rivulet settings",
                );
            }
        }
        for (index, value) in self
            .array("rule", root, "rules", "/rules")
            .iter()
            .enumerate()
        {
            let at = format!("/rules/{index}");
            match value.as_str() {
                Some(line) => self.csv_rule(line, &at, false),
                None => self.skip(
                    "rule",
                    &at,
                    SkipCause::invalid_item("expected a rule string"),
                ),
            }
        }
    }

    pub(super) fn sing_route(&mut self, root: &Value) {
        if self.object("setting", root, "route", "/route").is_some() {
            let route = &root["route"];
            for (i, entry) in self
                .array("rule_set", route, "rule_set", "/route/rule_set")
                .iter()
                .enumerate()
            {
                let at = format!("/route/rule_set/{i}");
                let name = entry["tag"].as_str().unwrap_or_default();
                let mapped = (|| {
                    let mut set = resource(entry)?;
                    set["format"] = match entry["format"].as_str() {
                        Some("source") => json!("source"),
                        Some("binary") => json!("binary"),
                        None if entry.get("format").is_none() => {
                            let field = if set["type"] == "remote" {
                                "url"
                            } else {
                                "path"
                            };
                            let path = set[field]
                                .as_str()
                                .unwrap_or_default()
                                .split(['?', '#'])
                                .next()
                                .unwrap_or_default();
                            if path.ends_with(".json") {
                                json!("source")
                            } else if path.ends_with(".srs") {
                                json!("binary")
                            } else {
                                return Err(SkipCause::invalid_item(
                                    "cannot infer rule-set format",
                                ));
                            }
                        }
                        _ => return Err(SkipCause::unsupported("unsupported rule-set format")),
                    };
                    if set["type"] == "remote" {
                        if let Some(value) = entry.get("update_interval") {
                            set["update_interval"] = duration(value, Duration::from_millis(1))
                                .ok_or(SkipCause::invalid_item("invalid update interval"))?;
                        }
                        if let Some(value) = entry.get("download_detour") {
                            set["download_detour"] =
                                json!(
                                    self.target(value.as_str().ok_or(SkipCause::invalid_item(
                                        "invalid download policy"
                                    ))?)
                                    .ok_or(SkipCause::unavailable("unavailable download policy"))?
                                );
                        }
                    }
                    Ok(set)
                })();
                self.add_set(name, &at, mapped, "mapped rule-set descriptor");
                self.local_settings(
                    &at,
                    entry,
                    &[
                        "type",
                        "tag",
                        "format",
                        "url",
                        "path",
                        "update_interval",
                        "download_detour",
                    ],
                );
            }
            // Rules after a `resolve` see the addresses of names, too.
            let mut resolves = false;
            for (i, rule) in self
                .array("rule", route, "rules", "/route/rules")
                .iter()
                .enumerate()
            {
                let at = format!("/route/rules/{i}");
                let only = |action: &str| {
                    let fields = rule.as_object().map_or(0, Map::len);
                    rule["action"] == action && fields == 1
                };
                resolves |= only("resolve");
                let to = rule["outbound"].as_str();
                if only("resolve")
                    || matches!(rule["action"].as_str(), Some("sniff" | "hijack-dns"))
                    || to.is_some_and(|tag| self.dns_out.contains(tag))
                {
                    self.local("rule", &at);
                    continue;
                }
                if self.sing_geo(rule, &at, "outbound") {
                    continue;
                }
                let mapped = (|| {
                    let mut result = self.sing_condition(rule, false, true)?;
                    if resolves && sees_address(&result) {
                        result["resolve"] = json!(true);
                    }
                    match rule["action"].as_str() {
                        Some("reject") => {
                            if rule.get("outbound").is_some() || rule.get("no_drop").is_some() {
                                return Err(SkipCause::unsupported("unsupported reject option"));
                            }
                            let method = match rule["method"].as_str() {
                                None if rule.get("method").is_none() => "default",
                                Some("default") => "default",
                                Some("drop") => "drop",
                                _ => {
                                    return Err(SkipCause::unsupported(
                                        "unsupported reject method",
                                    ));
                                }
                            };
                            result["action"] = json!("reject");
                            result["method"] = json!(method);
                        }
                        None if rule.get("action").is_some() => {
                            return Err(SkipCause::invalid_item("invalid route action"));
                        }
                        None | Some("route") => {
                            let policy = rule["outbound"]
                                .as_str()
                                .ok_or(SkipCause::invalid_item("missing route policy"))?;
                            return Ok(self.with_policy(result, policy));
                        }
                        _ => return Err(SkipCause::unsupported("unsupported route action")),
                    }
                    Ok(if result == *rule {
                        (result, Status::Converted, "rule imported")
                    } else {
                        (result, Status::Rewritten, "mapped rule syntax or policy")
                    })
                })();
                self.route_item(&at, mapped);
            }
            if let Some(value) = route.get("final") {
                self.final_rule(value.as_str().unwrap_or_default(), "/route/final", false);
            }
            self.local_settings(
                "/route",
                &root["route"],
                &["rules", "final", "rule_set", "geoip", "geosite"],
            );
        }
        if root["route"].get("final").is_none()
            && let Some(name) = list(&root["outbounds"])
                .first()
                .and_then(|entry| entry["tag"].as_str())
            && let Some(tag) = self.target(name)
        {
            self.preview.fragment.fallback = json!(tag);
            self.item(
                "rule",
                "/route/final",
                Status::Rewritten,
                "used the first outbound as in sing-box",
            );
        }
    }

    fn add_set(&mut self, name: &str, at: &str, mapped: Mapped<Value>, reason: &'static str) {
        if name.trim().is_empty() || self.sets.contains_key(name) {
            self.skip(
                "rule_set",
                at,
                SkipCause::duplicate("missing or duplicate rule-set name"),
            );
            return;
        }
        match mapped {
            Ok(mut value) => {
                let tag = self.set_tags.allocate(name, None).to_string();
                self.sets.insert(name.into(), tag.clone());
                value["name"] = json!(tag);
                self.preview.fragment.rule_sets.push(value);
                self.item("rule_set", at, Status::Rewritten, reason);
            }
            Err(reason) => self.skip("rule_set", at, reason),
        }
    }

    // Keep a representable condition in its original position. Losing its
    // target must not let traffic fall through to a less restrictive rule.
    fn with_policy(&mut self, mut condition: Value, policy: &str) -> (Value, Status, &'static str) {
        let (target, status, reason) = if let Some(tag) = self.target(policy) {
            (tag, Status::Rewritten, "mapped rule syntax or policy")
        } else {
            (
                "block".to_owned(),
                Status::Skipped,
                "unavailable route policy; blocked matching traffic",
            )
        };
        condition["to"] = json!(target);
        (condition, status, reason)
    }

    fn route_item(&mut self, at: &str, mapped: Mapped<(Value, Status, &'static str)>) {
        match mapped {
            Ok((value, status, reason)) => {
                self.preview.fragment.rules.push(value);
                if status == Status::Skipped {
                    self.skip("rule", at, SkipCause::blocked(reason));
                } else {
                    self.item("rule", at, status, reason);
                }
            }
            Err(reason) => self.skip("rule", at, reason),
        }
    }

    fn final_rule(&mut self, policy: &str, at: &str, rewritten: bool) {
        if let Some(tag) = self.target(policy) {
            self.item(
                "rule",
                at,
                status(rewritten || tag != policy),
                if rewritten {
                    "mapped catch-all to route.final"
                } else {
                    "mapped final policy"
                },
            );
            self.preview.fragment.fallback = json!(tag);
        } else {
            self.preview.fragment.fallback = json!("block");
            self.skip(
                "rule",
                at,
                SkipCause::blocked("unavailable final policy; blocked what no rule matches"),
            );
        }
    }

    pub(super) fn csv_rule(&mut self, line: &str, at: &str, surge: bool) {
        let Some((kind, rest)) = line.split_once(',') else {
            self.skip("rule", at, SkipCause::invalid_item("malformed rule"));
            return;
        };
        let kind = kind.trim();
        let mut rest = rest.trim();
        // Dropping the rule for one of these would send what it matches to
        // the rules after it, often a direct connection.
        let mut dropped = false;
        while surge
            && let Some((left, last)) = rest.rsplit_once(',')
            && SURGE_REFINEMENTS.contains(&last.trim())
        {
            rest = left.trim_end();
            dropped = true;
        }
        if matches!(kind, "MATCH" | "FINAL") {
            if !self.preview.fragment.fallback.is_null() {
                self.skip(
                    "rule",
                    at,
                    SkipCause::unreachable("unreachable after a catch-all rule"),
                );
            } else if rest.contains(',') {
                self.skip(
                    "rule",
                    at,
                    SkipCause::unsupported("unsupported catch-all rule parameter"),
                );
            } else {
                self.final_rule(rest, at, true);
            }
            return;
        }
        if kind == "SRC-GEOIP"
            && let Some((_, tail)) = rest.split_once(',')
        {
            self.geo(at, line, tail.split(',').next().unwrap_or_default().trim());
            return;
        }
        let mut tail = rest;
        let mut no_resolve = false;
        let mut interval = None;
        while let Some((left, last)) = tail.rsplit_once(',') {
            let last = last.trim();
            if last == "no-resolve" {
                no_resolve = true;
            } else if surge && SURGE_REFINEMENTS.contains(&last) {
                dropped = true;
            } else if surge && let Some(value) = last.strip_prefix("update-interval=") {
                interval = value.trim().parse::<u64>().ok().filter(|&n| n > 0);
                if interval.is_none() {
                    self.skip(
                        "rule",
                        at,
                        SkipCause::invalid_item("invalid rule-set update interval"),
                    );
                    return;
                }
            } else {
                break;
            }
            tail = left.trim_end();
        }
        let Some((operand, policy)) = tail.rsplit_once(',') else {
            self.skip(
                "rule",
                at,
                SkipCause::invalid_item("missing rule match or policy"),
            );
            return;
        };
        let operand = operand.trim();
        let policy = policy.trim();
        if !self.preview.fragment.fallback.is_null() {
            self.skip(
                "rule",
                at,
                SkipCause::unreachable("unreachable after a catch-all rule"),
            );
            return;
        }
        let mapped = (|| {
            if interval.is_some() && !matches!(kind, "RULE-SET" | "DOMAIN-SET") {
                return Err(SkipCause::unsupported("unsupported rule parameter"));
            }
            let (mut value, resolve) = match kind {
                // Built into Surge: private addresses and `.local`.
                "RULE-SET" if surge && operand == "LAN" => (
                    json!({"any": [{"ip_is_private": true}, {"domain_suffix": "local"}]}),
                    !no_resolve,
                ),
                "RULE-SET" | "DOMAIN-SET" if surge => {
                    let set = self.surge_set(kind, operand, interval, at)?;
                    (json!({"rule_set":set}), !no_resolve && kind == "RULE-SET")
                }
                "RULE-SET" => {
                    let set = self
                        .sets
                        .get(operand)
                        .ok_or(SkipCause::unavailable("unavailable rule provider"))?;
                    (json!({"rule_set":set}), !no_resolve)
                }
                _ => {
                    let (value, addresses, marked) = self.csv_condition(kind, operand, surge, 0)?;
                    if !no_resolve && marked > 0 && marked != addresses {
                        return Err(SkipCause::unsupported(
                            "mixed IP resolution flags cannot be represented",
                        ));
                    }
                    (value, addresses > 0 && !no_resolve && marked == 0)
                }
            };
            if resolve {
                value["resolve"] = json!(true);
            }
            let (value, status, reason) = self.with_policy(value, policy);
            let reason = if status != Status::Skipped && dropped {
                "kept the rule without a parameter that only refines matching"
            } else {
                reason
            };
            Ok((value, status, reason))
        })();
        self.route_item(at, mapped);
    }

    fn surge_set(
        &mut self,
        kind: &str,
        url: &str,
        interval: Option<u64>,
        at: &str,
    ) -> Mapped<String> {
        let name = format!("{kind}:{url}");
        if let Some(tag) = self.sets.get(&name) {
            return Ok(tag.clone());
        }
        let mut value = if HttpUrl::parse(url).is_ok() {
            let mut value = json!({"type":"remote","url":url});
            if let Some(interval) = interval {
                value["update_interval"] = json!(format!("{interval}s"));
            }
            value
        } else if !url.contains("://") && url.contains(['/', '.']) && interval.is_none() {
            json!({"type":"local","path":url})
        } else {
            return Err(SkipCause::unsupported(
                "unsupported Surge rule-set source or update interval",
            ));
        };
        let reason = if kind == "DOMAIN-SET" {
            value["format"] = json!("surge-domain");
            "mapped Surge domain list"
        } else {
            value["format"] = json!("mihomo-text");
            value["behavior"] = json!("classical");
            "mapped Surge rule list; entries outside the supported provider syntax are skipped at load"
        };
        let id = format!("surge-rule-set-{}", self.sets.len() + 1);
        self.add_set(&id, at, Ok(value), reason);
        let tag = self.sets.remove(&id).unwrap();
        self.sets.insert(name, tag.clone());
        Ok(tag)
    }

    /// The match of a CSV rule, how many of its parts look at the
    /// destination's address, and how many of those are marked `no-resolve`.
    fn csv_condition(
        &mut self,
        kind: &str,
        operand: &str,
        surge: bool,
        depth: u8,
    ) -> Mapped<(Value, u64, u64)> {
        if depth >= 32 {
            return Err(SkipCause::invalid_item("rule nesting limit exceeded"));
        }
        if let Some(geo) = Geo::of(kind) {
            let (category, marked) = match operand.split_once(',') {
                Some((category, "no-resolve")) => (category, 1),
                Some(_) => return Err(SkipCause::unsupported("unsupported rule parameter")),
                None => (operand, 0),
            };
            let value = self.geo_condition(geo, category)?;
            return Ok((value, u64::from(geo == Geo::Ip), marked));
        }
        if !matches!(kind, "AND" | "OR" | "NOT") {
            let (rule, marked) = csv_leaf(kind, operand, surge)?;
            let (value, addresses) = classical_value(rule);
            return Ok((value, addresses, marked));
        }
        let malformed = || SkipCause::invalid_item("malformed logical rule");
        let (mut children, trailing) = parenthesized(operand).ok_or_else(malformed)?;
        if !trailing.trim().is_empty() {
            return Err(SkipCause::unsupported("unsupported logical rule parameter"));
        }
        let (mut values, mut addresses, mut marked) = (Vec::new(), 0, 0);
        loop {
            let (child, more) = parenthesized(children.trim()).ok_or_else(malformed)?;
            let (kind, operand) = child.split_once(',').ok_or_else(malformed)?;
            let child = self.csv_condition(kind.trim(), operand.trim(), surge, depth + 1)?;
            values.push(child.0);
            addresses += child.1;
            marked += child.2;
            if more.trim().is_empty() {
                break;
            }
            children = more.trim().strip_prefix(',').ok_or_else(malformed)?;
        }
        let value = match kind {
            "AND" => json!({"all": values}),
            "OR" => json!({"any": values}),
            _ => match <[Value; 1]>::try_from(values) {
                Ok([value]) => json!({"not": value}),
                Err(_) => return Err(SkipCause::invalid_item("NOT requires one logical child")),
            },
        };
        Ok((value, addresses, marked))
    }

    pub(super) fn sing_geo(&mut self, rule: &Value, at: &str, target: &str) -> bool {
        if !contains_geo(rule) {
            return false;
        }
        let policy = [&rule[target], &rule["action"]]
            .into_iter()
            .find_map(Value::as_str)
            .unwrap_or("(no policy)");
        let mut excerpt = geo_excerpt(rule);
        if let Some(object) = excerpt.as_object_mut() {
            object.insert(target.into(), json!(policy));
        }
        self.geo(at, &excerpt.to_string(), policy);
        true
    }
}

/// Whether a condition looks at the destination's address, or may.
fn sees_address(condition: &Value) -> bool {
    match condition {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            matches!(key.as_str(), "ip_cidr" | "ip_is_private" | "rule_set") || sees_address(value)
        }),
        Value::Array(parts) => parts.iter().any(sees_address),
        _ => false,
    }
}

fn contains_geo(value: &Value) -> bool {
    value.get("source_geoip").is_some() || list(&value["rules"]).iter().any(contains_geo)
}

fn geo_excerpt(rule: &Value) -> Value {
    let mut out = Object::new();
    if let Some(object) = rule.as_object() {
        for (key, value) in object {
            if key == "source_geoip" {
                out.insert(key.clone(), value.clone());
            }
        }
        if let Some(parts) = rule["rules"].as_array() {
            out.insert(
                "rules".into(),
                json!(
                    parts
                        .iter()
                        .filter(|v| contains_geo(v))
                        .map(geo_excerpt)
                        .collect::<Vec<_>>()
                ),
            );
        }
    }
    out.into()
}

fn import_classical(kind: &str, operand: &str) -> Mapped<(Classical, u64)> {
    classical(&format!("{kind},{operand}")).map_err(|error| match error {
        "malformed" => SkipCause::invalid_item("malformed rule match"),
        "unsupported_regex" => SkipCause::unsupported("unsupported regular expression"),
        "nesting_limit" => SkipCause::invalid_item("rule nesting limit exceeded"),
        "unsupported_parameter" => SkipCause::unsupported("unsupported rule parameter"),
        _ => SkipCause::unsupported("unsupported rule type"),
    })
}

/// A match of a CSV rule that is not made of others.
fn csv_leaf(kind: &str, operand: &str, surge: bool) -> Mapped<(Classical, u64)> {
    if !surge {
        return import_classical(kind, operand);
    }
    match kind {
        "SRC-IP" => {
            let ip = crate::rules::prefix(operand)
                .ok_or(SkipCause::invalid_item("invalid source IP range"))?;
            Ok((Classical::Field(Matcher::SourceIpCidr(vec![ip])), 0))
        }
        "DEST-PORT" | "SRC-PORT" => {
            let key = if kind == "DEST-PORT" {
                "DST-PORT"
            } else {
                kind
            };
            if operand.starts_with(['>', '<']) {
                let (op, port) = operand.split_at(if operand.as_bytes().get(1) == Some(&b'=') {
                    2
                } else {
                    1
                });
                let port: u16 = port
                    .trim()
                    .parse()
                    .map_err(|_| SkipCause::invalid_item("invalid port comparison"))?;
                let (start, end) = match op {
                    ">=" => (port, u16::MAX),
                    "<=" => (0, port),
                    ">" => (
                        port.checked_add(1)
                            .ok_or(SkipCause::invalid_item("empty port range"))?,
                        u16::MAX,
                    ),
                    _ => (
                        0,
                        port.checked_sub(1)
                            .ok_or(SkipCause::invalid_item("empty port range"))?,
                    ),
                };
                import_classical(key, &format!("{start}-{end}"))
            } else {
                import_classical(key, operand)
            }
        }
        "PROCESS-NAME"
            if !operand.is_empty()
                && !operand.contains(['*', '?', ','])
                && !operand.ends_with('/') =>
        {
            let matcher = if operand.starts_with('/') {
                Matcher::ProcessPath(crate::rules::ProcessMatch {
                    values: vec![operand.into()],
                    path: None,
                })
            } else {
                Matcher::ProcessName(crate::rules::ProcessMatch {
                    values: vec![operand.into()],
                    path: None,
                })
            };
            Ok((Classical::Field(matcher), 0))
        }
        "PROCESS-NAME" => Err(SkipCause::unsupported(
            "unsupported process pattern or parameter",
        )),
        "PROTOCOL" => {
            use crate::rules::{Network, Protocol};
            let matcher = match operand.to_ascii_uppercase().as_str() {
                "TCP" => Matcher::Network(vec![Network::Tcp]),
                "UDP" => Matcher::Network(vec![Network::Udp]),
                "HTTP" => Matcher::Protocol(vec![Protocol::Http]),
                "HTTPS" => Matcher::Protocol(vec![Protocol::Tls]),
                "QUIC" => Matcher::Protocol(vec![Protocol::Quic]),
                "STUN" => Matcher::Protocol(vec![Protocol::Stun]),
                _ => return Err(SkipCause::unsupported("unsupported protocol match")),
            };
            Ok((Classical::Field(matcher), 0))
        }
        "SUBNET" => surge_subnet(operand).map(|matcher| (Classical::Field(matcher), 0)),
        "DOMAIN-WILDCARD" if operand.contains('[') => Err(SkipCause::unsupported(
            "unsupported wildcard character class",
        )),
        _ => import_classical(kind, operand),
    }
}

/// The subnet expressions that name a kind of network or one Wi-Fi network.
fn surge_subnet(operand: &str) -> Mapped<Matcher> {
    let unsupported = || SkipCause::unsupported("unsupported subnet expression");
    let (prefix, value) = operand.split_once(':').ok_or_else(unsupported)?;
    match prefix {
        "SSID" if value.is_empty() => Err(SkipCause::invalid_item("empty Wi-Fi name")),
        "SSID" if !value.contains(['*', '?', ',']) => Ok(Matcher::WifiSsid(vec![value.into()])),
        "TYPE" => [NetworkType::Wifi, NetworkType::Wired, NetworkType::Cellular]
            .into_iter()
            .find(|kind| kind.as_str().eq_ignore_ascii_case(value))
            .map(|kind| Matcher::NetworkType(vec![kind]))
            .ok_or_else(|| SkipCause::invalid_item("unknown network type")),
        _ => Err(unsupported()),
    }
}

fn classical_value(rule: Classical) -> (Value, u64) {
    match rule {
        Classical::Host { name, suffix } => {
            (json!({(if suffix {"domain_suffix"}else{"domain"}):name}), 0)
        }
        Classical::Field(matcher) => match matcher {
            Matcher::IpCidr(v) => (
                json!({"ip_cidr":v.iter().map(ToString::to_string).collect::<Vec<_>>()}),
                1,
            ),
            Matcher::SourceIpCidr(v) => (
                json!({"source_ip_cidr":v.iter().map(ToString::to_string).collect::<Vec<_>>()}),
                0,
            ),
            Matcher::DomainRegex(v) => (json!({"domain_regex":v}), 0),
            Matcher::DomainWildcard(v) => (json!({"domain_wildcard":v}), 0),
            Matcher::DomainKeyword(v) => (json!({"domain_keyword":v}), 0),
            Matcher::ProcessName(v) => (json!({"process_name":v.values}), 0),
            Matcher::ProcessPath(v) => (json!({"process_path":v.values}), 0),
            Matcher::PackageName(v) => (json!({"package_name":v.values}), 0),
            Matcher::Protocol(v) => (json!({"protocol":v}), 0),
            Matcher::AuthUser(v) => (json!({"auth_user":v}), 0),
            Matcher::NetworkType(v) => (json!({"network_type":v}), 0),
            Matcher::WifiSsid(v) => (json!({"wifi_ssid":v}), 0),
            Matcher::Network(v) => (
                json!({"network":match v[0] { crate::rules::Network::Tcp=>"tcp", _=>"udp" }}),
                0,
            ),
            matcher @ (Matcher::PortRange(_) | Matcher::SourcePortRange(_)) => {
                let (key, v) = match matcher {
                    Matcher::PortRange(v) => ("port_range", v),
                    Matcher::SourcePortRange(v) => ("source_port_range", v),
                    _ => unreachable!(),
                };
                let ranges: Vec<_> = v
                    .into_iter()
                    .map(|r| format!("{}:{}", r.start(), r.end()))
                    .collect();
                (json!({key:ranges}), 0)
            }
            _ => unreachable!("classical parser matcher"),
        },
        Classical::All(_) | Classical::Any(_) => {
            let key = if matches!(rule, Classical::All(_)) {
                "all"
            } else {
                "any"
            };
            let parts = match rule {
                Classical::All(parts) | Classical::Any(parts) => parts,
                _ => unreachable!(),
            };
            let (values, counts): (Vec<_>, Vec<_>) = parts.into_iter().map(classical_value).unzip();
            (json!({key:values}), counts.into_iter().sum())
        }
        Classical::Not(part) => {
            let (value, count) = classical_value(*part);
            (json!({"not":value}), count)
        }
    }
}

const DOMAINS: &[&str] = &[
    "domain",
    "domain_suffix",
    "domain_keyword",
    "domain_regex",
    "ip_cidr",
    "ip_is_private",
];
const PORTS: &[&str] = &["port", "port_range"];
const SOURCE_IPS: &[&str] = &["source_ip_cidr", "source_ip_is_private"];
const SOURCE_PORTS: &[&str] = &["source_port", "source_port_range"];

impl Builder<'_> {
    /// The match of a sing-box rule: a whole one, or one of a logical rule's.
    pub(super) fn sing_condition(&mut self, rule: &Value, dns: bool, top: bool) -> Mapped<Value> {
        let map = rule
            .as_object()
            .ok_or(SkipCause::invalid_item("expected rule object"))?;
        let mut output = Object::new();
        // Any of these is enough, along with the other fields on the destination.
        let mut geo = Vec::new();
        let mut versions = Vec::new();
        let logical = rule["type"] == "logical";
        for (key, value) in map {
            let key = key.as_str();
            match key {
                "type" if matches!(value.as_str(), Some("logical" | "default")) => continue,
                "invert" if value.is_boolean() => continue,
                "action" | "outbound" | "server" | "method" | "no_drop" if top => continue,
                "mode" | "rules" if logical => continue,
                _ if logical => {
                    return Err(SkipCause::unsupported("unsupported logical rule field"));
                }
                "rule_set" => {
                    let tags = choices(value)?;
                    let mapped = tags
                        .iter()
                        .map(|tag| {
                            self.sets
                                .get(
                                    tag.as_str()
                                        .ok_or(SkipCause::invalid_item("invalid rule-set name"))?,
                                )
                                .ok_or(SkipCause::unavailable("unavailable rule set"))
                        })
                        .collect::<Mapped<Vec<_>>>()?;
                    output.insert(key.into(), json!(mapped));
                }
                "clash_mode" => {
                    if !value.is_string() {
                        return Err(SkipCause::invalid_item("invalid mode"));
                    }
                    output.insert("mode".into(), value.clone());
                }
                "geosite" | "geoip" if key == "geosite" || !dns => {
                    let database = Geo::of(key).expect("a database");
                    for category in choices(value)? {
                        let category = category
                            .as_str()
                            .ok_or(SkipCause::invalid_item("invalid rule match value"))?;
                        geo.push(self.geo_condition(database, category)?);
                    }
                }
                "ip_cidr" | "ip_is_private" | "geoip" if dns => {
                    return Err(SkipCause::unsupported(
                        "DNS response matching is unsupported",
                    ));
                }
                "domain" | "domain_suffix" | "domain_keyword" | "domain_regex" | "ip_cidr"
                | "source_ip_cidr" | "port" | "port_range" | "source_port"
                | "source_port_range" | "network" | "auth_user" => {
                    output.insert(key.into(), validated_choices(key, value)?);
                }
                "ip_version" => {
                    let all = match value.as_u64() {
                        Some(4) if !dns => "0.0.0.0/0",
                        Some(6) if !dns => "::/0",
                        _ => return Err(SkipCause::unsupported("unsupported IP version match")),
                    };
                    versions.push(json!({"ip_cidr": all}));
                }
                "rule_set_ip_cidr_match_source" | "rule_set_ipcidr_match_source"
                    if value == false => {}
                "ip_is_private" | "source_ip_is_private" if value.is_boolean() => {
                    if *value == true {
                        output.insert(key.into(), value.clone());
                    }
                }
                "protocol" | "process_name" | "process_path" | "package_name" if !dns => {
                    output.insert(key.into(), validated_choices(key, value)?);
                }
                "network_type" => {
                    // Rivulet calls Ethernet `wired`.
                    let renamed: Vec<_> = choices(value)?
                        .iter()
                        .map(|v| {
                            if v == "ethernet" {
                                json!("wired")
                            } else {
                                v.clone()
                            }
                        })
                        .collect();
                    output.insert(key.into(), validated_choices(key, &json!(renamed))?);
                }
                "wifi_ssid" => {
                    output.insert(key.into(), validated_choices(key, value)?);
                }
                "query_type" if dns => {
                    output.insert(key.into(), validated_choices(key, value)?);
                }
                _ => {
                    return Err(SkipCause::unsupported(
                        "unsupported rule condition or option",
                    ));
                }
            }
        }
        if logical {
            let key = match rule["mode"].as_str() {
                Some("and") => "all",
                Some("or") => "any",
                _ => return Err(SkipCause::invalid_item("invalid logical rule mode")),
            };
            let children = rule["rules"]
                .as_array()
                .filter(|v| !v.is_empty())
                .ok_or(SkipCause::invalid_item("empty logical rule"))?;
            let values = children
                .iter()
                .map(|child| self.sing_condition(child, dns, false))
                .collect::<Mapped<Vec<_>>>()?;
            output.insert(key.into(), json!(values));
        } else {
            let mut alternatives = versions;
            for keys in [DOMAINS, PORTS, SOURCE_IPS, SOURCE_PORTS] {
                let present: Vec<_> = keys
                    .iter()
                    .filter(|&&key| output.contains_key(key))
                    .collect();
                let geo = if keys == DOMAINS {
                    std::mem::take(&mut geo)
                } else {
                    Vec::new()
                };
                if present.len() + geo.len() > 1 {
                    let any: Vec<_> = present
                        .into_iter()
                        .map(|&key| json!({(key):output.remove(key).unwrap()}))
                        .chain(geo)
                        .collect();
                    alternatives.push(json!({"any":any}));
                } else {
                    alternatives.extend(geo);
                }
            }
            if !alternatives.is_empty() {
                output.insert("all".into(), json!(alternatives));
            }
        }
        if rule["invert"] == true {
            Ok(json!({"not":output}))
        } else {
            Ok(output.into())
        }
    }
}

fn choices(value: &Value) -> Mapped<&[Value]> {
    let list = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    if list.is_empty() {
        Err(SkipCause::invalid_item("empty rule alternatives"))
    } else {
        Ok(list)
    }
}

fn validated_choices(key: &str, value: &Value) -> Mapped<Value> {
    let list = choices(value)?;
    let valid = list.iter().all(|v| {
        let text = v.as_str().unwrap_or_default();
        match key {
            "domain" => DomainName::new(text).is_ok(),
            "domain_suffix" => DomainName::new(text.strip_prefix('.').unwrap_or(text)).is_ok(),
            "domain_regex" => {
                crate::rules::validate_domain_regex(&[text.to_owned()]).is_ok()
                    && v.is_string()
                    && regex::bytes::RegexBuilder::new(text)
                        .unicode(false)
                        .build()
                        .is_ok()
            }
            "ip_cidr" | "source_ip_cidr" => crate::rules::prefix(text).is_some(),
            "port_range" | "source_port_range" => crate::rules::port_range(text).is_some(),
            "port" | "source_port" => v.as_u64().is_some_and(|n| u16::try_from(n).is_ok()),
            "network" => matches!(text, "tcp" | "udp" | "icmp"),
            "network_type" => serde_json::from_value::<NetworkType>(v.clone()).is_ok(),
            "wifi_ssid" => !text.is_empty(),
            "protocol" => serde_json::from_value::<crate::rules::Protocol>(v.clone()).is_ok(),
            "query_type" => {
                crate::rules::query_type(text).is_some()
                    || v.as_u64().is_some_and(|n| u16::try_from(n).is_ok())
            }
            _ => v.is_string(),
        }
    });
    if valid {
        Ok(json!(list))
    } else {
        Err(SkipCause::invalid_item("invalid rule match value"))
    }
}
