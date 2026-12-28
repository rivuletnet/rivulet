use super::{geo::Geo, *};
use rivulet_core::{addr::DomainName, component::ComponentKind};
use std::net::IpAddr;
use url::Url;

impl Builder<'_> {
    pub(super) fn clash_dns(&mut self, root: &Value) {
        let dns = &root["dns"];
        self.object("dns", root, "dns", "/dns");
        let enabled = dns.get("enable").and_then(Value::as_bool);
        if dns.get("enable").is_some() {
            if enabled.is_some() {
                self.item(
                    "dns",
                    "/dns/enable",
                    Status::Rewritten,
                    "DNS listener settings remain with the caller",
                );
            } else {
                self.skip(
                    "dns",
                    "/dns/enable",
                    SkipCause::invalid_item("invalid DNS enable setting"),
                );
            }
        }
        if dns["use-hosts"] != false {
            if let Some(hosts) = self.object("dns", root, "hosts", "/hosts") {
                for (name, value) in hosts {
                    self.dns_host(name, value, &pointer("/hosts", name));
                }
            }
        } else if root.get("hosts").is_some() {
            self.skip(
                "dns",
                "/hosts",
                SkipCause::unsupported("source configuration disables fixed hosts"),
            );
        }
        if let Some(setting) = dns.get("use-system-hosts") {
            self.dns_flag("/dns/use-system-hosts", "system_hosts", setting);
        }
        if let Some(setting) = dns.get("ipv6") {
            if let Some(value) = setting.as_bool() {
                self.preview.fragment.dns["strategy"] =
                    json!(if value { "prefer_ipv4" } else { "ipv4_only" });
                self.item(
                    "dns",
                    "/dns/ipv6",
                    Status::Rewritten,
                    "mapped address family strategy",
                );
            } else {
                self.skip(
                    "dns",
                    "/dns/ipv6",
                    SkipCause::invalid_item("invalid IPv6 setting"),
                );
            }
        }
        if let Some(setting) = dns.get("use-hosts") {
            if setting.is_boolean() {
                self.item(
                    "dns",
                    "/dns/use-hosts",
                    Status::Rewritten,
                    "applied fixed-hosts toggle",
                );
            } else {
                self.skip(
                    "dns",
                    "/dns/use-hosts",
                    SkipCause::invalid_item("invalid hosts setting"),
                );
            }
        }
        let bootstrap = if enabled != Some(false) {
            self.dns_addresses(
                &dns["default-nameserver"],
                "/dns/default-nameserver",
                None,
                "bootstrap",
            )
        } else {
            Vec::new()
        };
        let bootstrap = self.dns_group(&bootstrap, "bootstrap");
        if enabled != Some(false) {
            let primary = self.dns_addresses(
                &dns["nameserver"],
                "/dns/nameserver",
                bootstrap.as_deref(),
                "dns",
            );
            if let Some(target) = self.dns_group(&primary, "dns-default") {
                self.preview.fragment.dns["final"] = json!(target);
            }
            if let Some(policies) =
                self.object("dns", dns, "nameserver-policy", "/dns/nameserver-policy")
            {
                for (pattern, addresses) in policies {
                    let at = pointer("/dns/nameserver-policy", pattern);
                    let mapped = self.clash_names(pattern);
                    self.dns_policy(mapped, addresses, &at, bootstrap.as_deref());
                }
            }
            if let Some(addresses) = dns.get("proxy-server-nameserver") {
                let at = "/dns/proxy-server-nameserver";
                if self.dns_policy(
                    Ok(json!({"origin":"outbound"})),
                    addresses,
                    at,
                    bootstrap.as_deref(),
                ) && let Some(items) = self.preview.fragment.dns["rules"].as_array_mut()
                {
                    items.rotate_right(1);
                }
            }
        } else {
            for key in [
                "default-nameserver",
                "nameserver",
                "nameserver-policy",
                "proxy-server-nameserver",
            ] {
                if dns.get(key).is_some() {
                    self.skip(
                        "dns",
                        &pointer("/dns", key),
                        SkipCause::invalid_item("source DNS service is disabled"),
                    );
                }
            }
        }
        self.dns_rest(
            dns,
            &[
                "enable",
                "ipv6",
                "use-hosts",
                "use-system-hosts",
                "default-nameserver",
                "nameserver",
                "nameserver-policy",
                "proxy-server-nameserver",
            ],
            // How this device listens and answers.
            &[
                "listen",
                "enhanced-mode",
                "fake-ip-range",
                "fake-ip-range6",
                "fake-ip-filter",
                "fake-ip-filter-mode",
                "fake-ip-ttl",
                "cache-algorithm",
                "prefer-h3",
                "respect-rules",
                "ipv6-timeout",
            ],
        );
    }

    /// What is left of a DNS section: the names in `local` are this device's
    /// affair, others say something that does not come along.
    fn dns_rest(&mut self, dns: &Value, known: &[&str], local: &[&str]) {
        for key in dns.as_object().into_iter().flat_map(Map::keys) {
            let at = pointer("/dns", key);
            if local.contains(&key.as_str()) {
                self.local("dns", &at);
            } else if !known.contains(&key.as_str()) {
                self.skip(
                    "dns",
                    &at,
                    SkipCause::unsupported("unsupported DNS setting"),
                );
            }
        }
    }

    pub(super) fn sing_dns(&mut self, root: &Value) {
        if self.object("dns", root, "dns", "/dns").is_none() {
            return;
        }
        let dns = &root["dns"];
        if let Some(value) = dns.get("strategy") {
            if matches!(
                value.as_str(),
                Some("prefer_ipv4" | "prefer_ipv6" | "ipv4_only" | "ipv6_only")
            ) {
                self.preview.fragment.dns["strategy"] = value.clone();
                self.item(
                    "dns",
                    "/dns/strategy",
                    Status::Converted,
                    "DNS setting imported",
                );
            } else {
                self.skip(
                    "dns",
                    "/dns/strategy",
                    SkipCause::unsupported("unsupported DNS strategy"),
                );
            }
        }
        let mut named = BTreeMap::<String, String>::new();
        let mut pending = Vec::new();
        for (i, entry) in self
            .array("dns_server", dns, "servers", "/dns/servers")
            .iter()
            .enumerate()
        {
            let at = format!("/dns/servers/{i}");
            let Some(name) = entry["tag"].as_str().filter(|s| !s.trim().is_empty()) else {
                self.skip(
                    "dns_server",
                    &at,
                    SkipCause::invalid_item("missing DNS server tag"),
                );
                continue;
            };
            let mapped = (|| {
                let legacy = entry.get("type").is_none();
                let mut server = match entry["type"].as_str() {
                    Some("local") => json!({"type":"system"}),
                    Some("udp" | "tcp" | "tls" | "https") => {
                        let kind = match entry["type"].as_str().unwrap() {
                            "tls" => "dot",
                            "https" => "doh",
                            kind => kind,
                        };
                        let mut server = json!({"type":kind,"server":entry["server"]});
                        for (source, target) in [("server_port", "port"), ("path", "path")] {
                            if let Some(value) = entry.get(source) {
                                server[target] = value.clone();
                            }
                        }
                        if let Some(tls) = entry.get("tls") {
                            let tls = tls
                                .as_object()
                                .ok_or(SkipCause::invalid_item("malformed DNS TLS settings"))?;
                            if tls.keys().any(|key| {
                                !matches!(
                                    key.as_str(),
                                    "enabled"
                                        | "server_name"
                                        | "certificate"
                                        | "insecure"
                                        | "alpn"
                                        | "utls"
                                        | "min_version"
                                        | "max_version"
                                )
                            }) || tls.get("enabled").is_some_and(|v| *v != true)
                                || tls.get("insecure").is_some_and(|v| *v != false)
                            {
                                return Err(SkipCause::unsupported("unsupported DNS TLS settings"));
                            }
                            for key in ["server_name", "certificate"] {
                                if let Some(value) = tls.get(key) {
                                    if server.get("tls").is_none() {
                                        server["tls"] = json!({});
                                    }
                                    server["tls"][key] = value.clone();
                                }
                            }
                        }
                        server
                    }
                    Some("fakeip") => fakeip(entry),
                    None if entry.get("type").is_none() => {
                        let address = entry["address"]
                            .as_str()
                            .ok_or(SkipCause::invalid_item("missing DNS server address"))?;
                        if address == "fakeip" && dns["fakeip"]["enabled"] == true {
                            fakeip(&dns["fakeip"])
                        } else {
                            dns_address(address)?
                        }
                    }
                    _ => return Err(SkipCause::unsupported("unsupported DNS server type")),
                };
                if let Some(subnet) = entry.get("client_subnet") {
                    server["client_subnet"] = subnet.clone();
                }
                let detour = if let Some(detour) = entry.get("detour") {
                    Some(
                        self.target(
                            detour
                                .as_str()
                                .ok_or(SkipCause::invalid_item("invalid DNS detour"))?,
                        )
                        .ok_or(SkipCause::unavailable("unavailable DNS detour"))?,
                    )
                } else if legacy && server.get("server").is_some() {
                    Some(
                        self.preview
                            .fragment
                            .fallback
                            .as_str()
                            .ok_or(SkipCause::unavailable("unavailable default DNS detour"))?
                            .to_owned(),
                    )
                } else {
                    None
                };
                if let Some(tag) = detour {
                    if server["type"] == "fakeip" {
                        return Err(SkipCause::unsupported("unsupported DNS server detour"));
                    }
                    let direct = tag == "direct"
                        || self
                            .preview
                            .fragment
                            .nodes
                            .iter()
                            .any(|v| v["name"] == tag && v["type"] == "direct");
                    if !direct {
                        server["detour"] = json!(tag);
                    }
                }
                let bootstrap = entry
                    .get("domain_resolver")
                    .or_else(|| entry.get("address_resolver"))
                    .map(|value| {
                        value
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .ok_or(SkipCause::unsupported("unsupported DNS bootstrap settings"))
                    })
                    .transpose()?;
                let changed = entry.as_object().unwrap().keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "type"
                            | "tag"
                            | "server"
                            | "server_port"
                            | "path"
                            | "tls"
                            | "client_subnet"
                            | "detour"
                            | "domain_resolver"
                            | "address"
                            | "address_resolver"
                            | "inet4_range"
                            | "inet6_range"
                    )
                });
                Ok((server, bootstrap, changed))
            })();
            match mapped {
                Ok((server, bootstrap, changed)) => {
                    pending.push((i, name, at, server, bootstrap, changed))
                }
                Err(reason) => self.skip("dns_server", &at, reason),
            }
        }
        // Bootstrap tags must name a usable server. Resolve acyclic dependencies
        // even when the resolver follows its caller in the source list.
        let mut first = None;
        let mut used = BTreeSet::new();
        pending.retain(|(_, name, at, _, _, _)| {
            if used.insert(*name) {
                true
            } else {
                self.skip(
                    "dns_server",
                    at,
                    SkipCause::duplicate("duplicate DNS server tag"),
                );
                false
            }
        });
        let mut dependents = BTreeMap::<&str, Vec<usize>>::new();
        let mut queue = VecDeque::new();
        let mut handled = BTreeSet::new();
        for (index, (_, _, _, _, bootstrap, _)) in pending.iter().enumerate() {
            if let Some(tag) = bootstrap {
                dependents.entry(tag).or_default().push(index);
            } else {
                queue.push_back(index);
            }
        }
        let mut saved = Vec::new();
        while let Some(index) = queue.pop_front() {
            let (i, name, at, server, bootstrap, changed) = &pending[index];
            handled.insert(index);
            let mapped_bootstrap = bootstrap.and_then(|tag| named.get(tag)).cloned();
            if bootstrap.is_some() && mapped_bootstrap.is_none() {
                self.skip(
                    "dns_server",
                    at,
                    SkipCause::unavailable("unavailable DNS bootstrap"),
                );
            } else if let Some(tag) = self.dns_server(
                server.clone(),
                name,
                mapped_bootstrap.as_deref(),
                at,
                *changed,
            ) {
                named.insert((*name).into(), tag.clone());
                saved.push((*i, tag));
            }
            queue.extend(dependents.remove(name).unwrap_or_default());
        }
        for (index, (_, _, at, _, _, _)) in pending.iter().enumerate() {
            if !handled.contains(&index) {
                self.skip(
                    "dns_server",
                    at,
                    SkipCause::cycle("unavailable or cyclic DNS bootstrap"),
                );
            }
        }
        if let Some((0, tag)) = saved.into_iter().min() {
            first = Some(tag);
        }
        if let Some(value) = dns.get("final") {
            if let Some(tag) = value.as_str().and_then(|s| named.get(s)) {
                self.preview.fragment.dns["final"] = json!(tag);
                self.item(
                    "dns",
                    "/dns/final",
                    status(value != tag),
                    "mapped final DNS server",
                );
            } else {
                self.skip(
                    "dns",
                    "/dns/final",
                    SkipCause::unavailable("unavailable final DNS server"),
                );
            }
        } else if let Some(tag) = first {
            self.preview.fragment.dns["final"] = json!(tag);
            self.item(
                "dns",
                "/dns/final",
                Status::Rewritten,
                "used the first DNS server as in sing-box",
            );
        }
        for (i, rule) in self
            .array("dns_rule", dns, "rules", "/dns/rules")
            .iter()
            .enumerate()
        {
            let at = format!("/dns/rules/{i}");
            // Names of nodes: the kernel asks for those on its own.
            if (rule["outbound"] == "any" || rule["outbound"] == json!(["any"]))
                && rule.as_object().is_some_and(|rule| rule.len() == 2)
                && let Some(server) = rule["server"].as_str().and_then(|tag| named.get(tag))
            {
                self.push_dns_rule(json!({"origin": "outbound", "server": server}), &at);
                continue;
            }
            if self.sing_geo(rule, &at, "server") {
                continue;
            }
            let mapped = (|| {
                let mut value = self.sing_condition(rule, true, true)?;
                match rule["action"].as_str() {
                    None if rule.get("action").is_some() => {
                        return Err(SkipCause::invalid_item("invalid DNS rule action"));
                    }
                    None | Some("route") => {
                        let tag = rule["server"]
                            .as_str()
                            .and_then(|tag| named.get(tag))
                            .ok_or(SkipCause::unavailable("unavailable DNS rule server"))?;
                        value["server"] = json!(tag);
                    }
                    Some("reject") => {
                        if rule.get("server").is_some() || rule.get("no_drop").is_some() {
                            return Err(SkipCause::unsupported("unsupported DNS reject option"));
                        }
                        let method = match rule["method"].as_str() {
                            None if rule.get("method").is_none() => "refused",
                            Some("default") => "refused",
                            Some("drop") => "drop",
                            _ => {
                                return Err(SkipCause::unsupported(
                                    "unsupported DNS reject method",
                                ));
                            }
                        };
                        value["action"] = json!("reject");
                        value["method"] = json!(method);
                    }
                    _ => return Err(SkipCause::unsupported("unsupported DNS rule action")),
                }
                Ok(value)
            })();
            match mapped {
                Ok(value) => self.push_dns_rule(value, &at),
                Err(reason) => self.skip("dns_rule", &at, reason),
            }
        }
        self.dns_rest(
            dns,
            &["servers", "rules", "final", "strategy", "fakeip"],
            &[
                "disable_cache",
                "disable_expire",
                "independent_cache",
                "cache_capacity",
                "reverse_mapping",
                "optimistic",
            ],
        );
    }

    pub(super) fn dns_host(&mut self, name: &str, value: &Value, at: &str) {
        let Ok(name) = DomainName::new(name) else {
            self.skip(
                "dns_host",
                at,
                SkipCause::unsupported("only exact host names are supported"),
            );
            return;
        };
        let values = value
            .as_array()
            .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
        let addresses: Option<Vec<IpAddr>> =
            values.iter().map(|v| v.as_str()?.parse().ok()).collect();
        let Some(addresses) = addresses.filter(|v| !v.is_empty()) else {
            self.skip(
                "dns_host",
                at,
                SkipCause::invalid_item("expected fixed IP addresses"),
            );
            return;
        };
        if self.preview.fragment.dns.get("hosts").is_none() {
            self.preview.fragment.dns["hosts"] = json!({});
        }
        let hosts = self.preview.fragment.dns["hosts"].as_object_mut().unwrap();
        if hosts.contains_key(name.as_str()) {
            self.skip(
                "dns_host",
                at,
                SkipCause::duplicate("duplicate normalized host name"),
            );
        } else {
            hosts.insert(name.as_str().into(), json!(addresses));
            self.item(
                "dns_host",
                at,
                Status::Rewritten,
                "mapped fixed DNS answers",
            );
        }
    }

    fn dns_flag(&mut self, at: &str, key: &str, value: &Value) {
        if value.is_boolean() {
            self.preview.fragment.dns[key] = value.clone();
            self.item("dns", at, Status::Rewritten, "mapped DNS setting");
        } else {
            self.skip("dns", at, SkipCause::invalid_item("invalid DNS setting"));
        }
    }

    fn dns_server(
        &mut self,
        mut server: Value,
        name: &str,
        bootstrap: Option<&str>,
        at: &str,
        changed: bool,
    ) -> Option<String> {
        if server
            .get("server")
            .is_some_and(|v| v.as_str().is_some_and(|s| s.parse::<IpAddr>().is_err()))
            && server.get("detour").is_none()
        {
            let bootstrap = bootstrap
                .map(str::to_owned)
                .unwrap_or_else(|| self.system_dns());
            server["bootstrap"] = json!(bootstrap);
        }
        let valid = server["type"]
            .as_str()
            .and_then(|kind| self.factories.lookup(ComponentKind::DnsServer, kind))
            .is_some_and(|factory| {
                let mut settings = server.clone();
                let settings = settings.as_object_mut().unwrap();
                for key in ["type", "detour"] {
                    settings.remove(key);
                }
                factory
                    .validate(&Value::Object(std::mem::take(settings)))
                    .is_ok()
            });
        if !valid {
            self.skip(
                "dns_server",
                at,
                SkipCause::unavailable("invalid or unavailable DNS server settings"),
            );
            return None;
        }
        let tag = self.dns_tags.allocate(name, None).to_string();
        server["name"] = json!(tag);
        self.push_dns_server(server);
        self.item(
            "dns_server",
            at,
            Status::Rewritten,
            if changed {
                "mapped DNS server with unsupported options omitted"
            } else {
                "mapped DNS server and bootstrap settings"
            },
        );
        Some(tag)
    }

    fn push_dns_server(&mut self, server: Value) {
        ensure_array(&mut self.preview.fragment.dns, "servers").push(server);
    }

    fn push_dns_rule(&mut self, rule: Value, at: &str) {
        ensure_array(&mut self.preview.fragment.dns, "rules").push(rule);
        self.item(
            "dns_rule",
            at,
            Status::Rewritten,
            "mapped DNS rule and server",
        );
    }

    fn system_dns(&mut self) -> String {
        if let Some(tag) = list(&self.preview.fragment.dns["servers"])
            .iter()
            .find(|s| s["type"] == "system" && s.get("detour").is_none())
            .and_then(|s| s["name"].as_str())
        {
            return tag.to_owned();
        }
        let tag = self.dns_tags.allocate("system-dns", None).to_string();
        self.push_dns_server(json!({"type":"system","name":tag}));
        tag
    }

    pub(super) fn dns_addresses(
        &mut self,
        addresses: &Value,
        at: &str,
        bootstrap: Option<&str>,
        prefix: &str,
    ) -> Vec<String> {
        let mut tags = Vec::new();
        if addresses.is_null() {
            return tags;
        }
        let values = addresses
            .as_array()
            .map_or_else(|| std::slice::from_ref(addresses), Vec::as_slice);
        if values.is_empty() {
            self.skip("dns", at, SkipCause::invalid_item("empty DNS server list"));
        }
        for (i, value) in values.iter().enumerate() {
            let location = if addresses.is_array() && !at.starts_with("line ") {
                format!("{at}/{i}")
            } else {
                at.to_owned()
            };
            let result = value
                .as_str()
                .ok_or(SkipCause::invalid_item("expected a DNS server address"))
                .and_then(|address| self.dns_address(address));
            match result {
                Ok(value) => {
                    let name = format!("{prefix}-{}", i + 1);
                    if let Some(tag) = self.dns_server(value, &name, bootstrap, &location, false) {
                        tags.push(tag);
                    }
                }
                Err(reason) => self.skip("dns_server", &location, reason),
            }
        }
        tags
    }

    fn dns_address(&mut self, address: &str) -> Mapped<Value> {
        let (address, detour) = address
            .split_once('#')
            .map_or((address, None), |(a, d)| (a, Some(d)));
        let mut server = dns_address(address)?;
        if let Some(detour) = detour {
            let tag = self.target(detour).ok_or(SkipCause::unsupported(
                "DNS server uses unsupported connection options",
            ))?;
            server["detour"] = json!(tag);
        }
        Ok(server)
    }

    pub(super) fn dns_group(&mut self, tags: &[String], name: &str) -> Option<String> {
        match tags {
            [] => None,
            [tag] => Some(tag.clone()),
            _ => {
                let tag = self.dns_tags.allocate(name, None).to_string();
                self.push_dns_server(json!({"type":"group","name":tag,"servers":tags}));
                Some(tag)
            }
        }
    }

    pub(super) fn dns_policy(
        &mut self,
        condition: Mapped<Value>,
        addresses: &Value,
        at: &str,
        bootstrap: Option<&str>,
    ) -> bool {
        let mut condition = match condition {
            Ok(cond) => cond,
            Err(reason) => {
                self.skip("dns_rule", at, reason);
                return false;
            }
        };
        let servers = self.dns_addresses(addresses, at, bootstrap, "dns-policy");
        if let Some(tag) = self.dns_group(&servers, "dns-policy") {
            condition["server"] = json!(tag);
            self.push_dns_rule(condition, at);
            true
        } else {
            self.skip(
                "dns_rule",
                at,
                SkipCause::unavailable("no supported DNS server"),
            );
            false
        }
    }

    /// The names one entry of `nameserver-policy` is for.
    fn clash_names(&mut self, pattern: &str) -> Mapped<Value> {
        let any = |mut any: Vec<Value>| {
            if any.len() == 1 {
                any.remove(0)
            } else {
                json!({"any": any})
            }
        };
        let Some((kind, names)) = pattern
            .split_once(':')
            .filter(|(kind, _)| matches!(*kind, "rule-set" | "geosite"))
        else {
            let names = pattern.split(',').map(|name| clash_pattern(name.trim()));
            return names.collect::<Mapped<_>>().map(any);
        };
        let mut parts = Vec::new();
        for name in names.split(',').map(str::trim) {
            parts.push(if kind == "geosite" {
                self.geo_condition(Geo::Site, name)?
            } else {
                let tag = self.sets.get(name);
                json!({"rule_set": tag.ok_or(SkipCause::unavailable("unavailable DNS rule set"))?})
            });
        }
        Ok(any(parts))
    }

    /// Without servers the kernel answers by destination, so only a source's
    /// own servers need a final one.
    pub(super) fn dns_final(&mut self) {
        if self.preview.fragment.dns == json!({}) {
            self.preview.fragment.dns = Value::Null;
        } else if self.preview.fragment.dns.get("servers").is_some()
            && self.preview.fragment.dns.get("final").is_none()
        {
            self.preview.fragment.dns["final"] = json!(self.system_dns());
            self.item(
                "dns",
                "/dns/final",
                Status::Rewritten,
                "no usable final DNS server; inserted system fallback",
            );
        }
    }
}

fn ensure_array<'a>(value: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    value
        .as_object_mut()
        .unwrap()
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap()
}

fn dns_address(address: &str) -> Mapped<Value> {
    if matches!(address, "system" | "system://" | "local" | "local://") {
        return Ok(json!({"type":"system"}));
    }
    if let Ok(ip) = address.parse::<IpAddr>() {
        return Ok(json!({"type":"udp","server":ip.to_string()}));
    }
    let default = (!address.contains("://")).then(|| format!("udp://{address}"));
    let url = Url::parse(default.as_deref().unwrap_or(address))
        .map_err(|_| SkipCause::invalid_item("invalid DNS server address"))?;
    let kind = match url.scheme() {
        "udp" => "udp",
        "tcp" => "tcp",
        "tls" => "dot",
        "https" => "doh",
        _ => return Err(SkipCause::unsupported("unsupported DNS transport")),
    };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(SkipCause::unsupported("unsupported DNS server URL options"));
    }
    let host = match url
        .host()
        .ok_or(SkipCause::invalid_item("missing DNS server host"))?
    {
        url::Host::Ipv4(ip) => ip.to_string(),
        url::Host::Ipv6(ip) => ip.to_string(),
        url::Host::Domain(name) => name.to_owned(),
    };
    let mut server = json!({"type":kind,"server":host});
    if let Some(port) = url.port() {
        server["port"] = json!(port);
    }
    if !matches!(url.path(), "" | "/") || (kind == "doh" && address.ends_with('/')) {
        if kind != "doh" {
            return Err(SkipCause::unsupported("unsupported DNS server path"));
        }
        server["path"] = json!(url.path());
    }
    Ok(server)
}

fn fakeip(entry: &Value) -> Value {
    let mut server = json!({"type":"fakeip"});
    for key in ["inet4_range", "inet6_range"] {
        if let Some(value) = entry.get(key) {
            server[key] = value.clone();
        }
    }
    server
}

fn clash_pattern(pattern: &str) -> Mapped<Value> {
    if pattern.contains([',', ':']) {
        return Err(SkipCause::unsupported(
            "DNS policy uses an unsupported selector",
        ));
    }
    if let Some(suffix) = pattern.strip_prefix("+.") {
        DomainName::new(suffix)
            .map_err(|_| SkipCause::invalid_item("invalid DNS domain suffix"))?;
        return Ok(json!({"domain_suffix":suffix}));
    }
    if let Some(suffix) = pattern.strip_prefix('.') {
        DomainName::new(suffix)
            .map_err(|_| SkipCause::invalid_item("invalid DNS domain suffix"))?;
        return Ok(json!({"domain_suffix":pattern}));
    }
    if pattern.contains('*') {
        DomainName::new(&pattern.replace('*', "x"))
            .map_err(|_| SkipCause::invalid_item("invalid DNS wildcard"))?;
        let mut regex = Vec::new();
        for label in pattern.trim_end_matches('.').split('.') {
            regex.push(if label == "*" {
                "[^.]+".into()
            } else if label.contains('*') {
                return Err(SkipCause::unsupported("unsupported DNS wildcard"));
            } else {
                regex::escape(&label.to_ascii_lowercase())
            });
        }
        return Ok(json!({"domain_regex":format!("^{}$",regex.join(r"\."))}));
    }
    DomainName::new(pattern).map_err(|_| SkipCause::invalid_item("invalid DNS policy name"))?;
    Ok(json!({"domain":pattern}))
}
