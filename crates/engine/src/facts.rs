//! Explain settings from the validated candidate, including its resolved subscription members.
use crate::{
    Snapshot,
    auto_group::{Sample, choose_member},
    engine::Env,
    selector::{Exit, Exits, fallback, udp_choice},
    subscriptions,
};
use rivulet_config::{Component, ComponentId, ComponentSettings, Config, FactoryLookup};
use rivulet_control::{Reason, types::*};
use rivulet_core::{component::ComponentKind, tag::Tag};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(crate) fn segment(tag: &str) -> String {
    tag.replace('%', "%25").replace('.', "%2E")
}

pub(crate) fn group_fact_key(config: &Config, name: &Tag, field: &str) -> String {
    let section = if config.subscriptions().contains_key(name) {
        "subscriptions"
    } else {
        "groups"
    };
    format!("{section}.{}.{field}", segment(name.as_str()))
}

pub(crate) fn resolver_key(id: &ComponentId, field: &str) -> String {
    let section = if id.kind == ComponentKind::Endpoint {
        "endpoints"
    } else {
        "nodes"
    };
    let prefix = format!("{section}.{}", segment(id.tag.as_str()));
    match field.rsplit_once('/') {
        Some((peer, _)) => format!("{prefix}.{}.resolver", peer.replace('/', ".")),
        None => format!("{prefix}.resolver"),
    }
}
pub(crate) fn system_dns_keys(
    config: &Config,
    registry: &crate::Registry,
    table: &rivulet_route::Table,
) -> BTreeSet<String> {
    use rivulet_core::component::ResolveStrategy;
    use rivulet_dns::{Destination, hickory_proto::rr::RecordType};
    let mut keys = BTreeSet::new();
    if !config.has_dns_servers() {
        keys.extend([
            Destination::Direct.key().into(),
            Destination::IpRule.key().into(),
        ]);
    }
    if table.has_lan_default() {
        keys.insert(rivulet_route::LAN_RESOLVER.into());
    }
    let families: &[RecordType] = match Env::strategy(config) {
        ResolveStrategy::Ipv4Only => &[RecordType::A],
        ResolveStrategy::Ipv6Only => &[RecordType::AAAA],
        _ => &[RecordType::A, RecordType::AAAA],
    };
    for (id, component) in config.components() {
        if id.kind == ComponentKind::DnsServer && component.protocol == "system" {
            keys.insert(format!("dns.servers.{}.type", segment(id.tag.as_str())));
        }
        if crate::dns::resolution_detour(config, component).is_some() {
            continue;
        }
        for (field, name) in crate::dns::node_domains(registry, id, component) {
            if families.iter().any(
                |ty| match rivulet_dns::graph::node_rule(table, &name, *ty) {
                    None => true,
                    Some((_, rivulet_config::rules::Action::Server(tag))) => config
                        .components()
                        .get(&ComponentId {
                            kind: ComponentKind::DnsServer,
                            tag,
                        })
                        .is_some_and(|s| s.protocol == "system"),
                    Some(_) => false,
                },
            ) {
                keys.insert(resolver_key(id, &field));
            }
        }
    }
    keys
}

fn public_value(v: &Value) -> Option<FactValue> {
    match v {
        Value::Bool(b) => Some(FactValue::Flag(*b)),
        Value::String(s) => Some(FactValue::Text(s.clone())),
        Value::Array(a) => a
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .map(FactValue::List),
        _ => v.as_u64().map(FactValue::Number),
    }
}

impl crate::engine::Inner {
    /// Use the candidate's sources for a plan, even when a tag already exists.
    pub(crate) fn missing_downloads(
        &self,
        config: &Config,
        subscriptions: &subscriptions::Entries,
    ) -> BTreeMap<String, Reason> {
        use crate::remote::{Outcome, data_path, remote_sets};
        let mut failed: BTreeMap<_, _> = subscriptions
            .iter()
            .filter_map(|(tag, entry)| {
                Some((
                    format!("subscriptions.{}", segment(tag.as_str())),
                    entry.missing_download_failure()?.clone(),
                ))
            })
            .collect();
        let remotes = self.remotes.lock().unwrap();
        for (tag, remote, format) in remote_sets(config) {
            let error = if let Some(entry) = remotes
                .entries
                .get(tag)
                .filter(|e| e.remote.url == remote.url && e.format == format)
            {
                match &entry.outcome {
                    Some(Outcome::Failed(e)) if entry.updated_ms.is_none() => {
                        Some(e.reason.clone())
                    }
                    _ => None,
                }
            } else {
                let path = data_path(&self.env.options.cache_dir, remote, format);
                if path.is_file() {
                    None
                } else {
                    crate::download::Retry::load(&path).map(|r| r.failure.reason)
                }
            };
            if let Some(error) = error {
                failed.insert(format!("rule_sets.{}", segment(tag.as_str())), error);
            }
        }
        failed
    }
}

struct Section<'a> {
    config: &'a Config,
    key: String,
    path: String,
    scope: FactScope,
    facts: &'a mut Vec<ConfigFact>,
}

impl Section<'_> {
    fn location(&self, field: &str) -> FactLocation {
        let path = self
            .config
            .source_pointer(&format!("{}/{field}", self.path));
        let line = self.config.line(&path);
        match path.strip_prefix("/device/") {
            Some(local) => FactLocation {
                document: FactDocument::Device,
                path: format!("/{local}"),
                line,
            },
            None => FactLocation {
                document: FactDocument::Config,
                path,
                line,
            },
        }
    }

    fn written(&self, loc: &FactLocation, field: &str) -> Option<&Value> {
        let document = match loc.document {
            FactDocument::Device => self.config.device(),
            FactDocument::Config => self.config.value(),
            FactDocument::RuntimeState => return None,
        };
        let value = document.pointer(&loc.path)?;
        if field == "server_port" && loc.path.ends_with("/server") {
            let authority = value.as_str()?;
            if !rivulet_config::structure::has_explicit_port(authority) {
                return None;
            }
        }
        Some(value)
    }

    fn record(&mut self, field: &str, value: Option<FactValue>) -> &mut ConfigFact {
        let loc = self.location(field);
        let local = matches!(loc.document, FactDocument::Device);
        let mut key = self.key.clone();
        if local && key.starts_with("endpoints.") {
            key.insert_str(0, "device.");
        }
        let suffix = match field {
            "server_port" if key.starts_with("nodes.") => "server.port".into(),
            "listen_port" if key == "device.proxy" => "port".into(),
            _ => field.replace('/', "."),
        };
        let source = if self.written(&loc, field).is_some() {
            FactSource::Explicit(loc)
        } else {
            FactSource::Default(Reason::config_default())
        };
        self.facts.push(ConfigFact {
            key: if key.is_empty() {
                suffix
            } else {
                format!("{key}.{suffix}")
            },
            value,
            source,
            scope: if local { FactScope::Device } else { self.scope },
            supersedes: None,
            status: FactStatus::Active(Empty {}),
        });
        self.facts.last_mut().unwrap()
    }

    fn setting(&mut self, field: &str, default: Option<FactValue>) -> &mut ConfigFact {
        let value = self
            .config
            .execution_value()
            .pointer(&format!("{}/{field}", self.path))
            .map(public_value)
            .unwrap_or(default);
        self.record(field, value)
    }

    fn inferred(
        &mut self,
        field: &str,
        effective: Option<FactValue>,
        alternative: Option<FactValue>,
        basis: &[&str],
        operation: &str,
    ) {
        let inference = FactInference {
            basis: basis
                .iter()
                .map(|f| FactBasis::Key(format!("{}.{f}", self.key)))
                .collect(),
            reason: Reason::config_from_inputs(operation.into()),
        };
        let fact = self.record(field, effective);
        if matches!(fact.source, FactSource::Explicit(_)) {
            fact.supersedes = Some(FactAlternative {
                value: alternative,
                inference,
            });
        } else {
            fact.source = FactSource::Derived(inference);
        }
    }

    fn rule(&mut self, rule: &Value, package: bool, desktop: bool) {
        for (field, supported) in [
            ("process_name", desktop),
            ("process_path", desktop),
            ("package_name", package),
        ] {
            if let Some(v) = rule.get(field) {
                let fact = self.record(field, public_value(v));
                if !supported {
                    fact.status = unavailable_on(std::env::consts::OS);
                }
            }
        }
        for op in ["any", "all", "not"] {
            if let Some(children) = rule.get(op) {
                let visit = |suffix: String, pointer: String, child: &Value, facts: &mut Vec<_>| {
                    Section {
                        config: self.config,
                        key: format!("{}.{suffix}", self.key),
                        path: format!("{}/{pointer}", self.path),
                        scope: self.scope,
                        facts,
                    }
                    .rule(child, package, desktop);
                };
                if let Some(array) = children.as_array() {
                    for (i, child) in array.iter().enumerate() {
                        visit(format!("{op}.{i}"), format!("{op}/{i}"), child, self.facts);
                    }
                } else {
                    visit(op.into(), op.into(), children, self.facts);
                }
            }
        }
    }
}

fn unavailable_on(platform: &str) -> FactStatus {
    FactStatus::Unavailable(Reason::config_device_unsupported(platform.into()))
}

fn text(value: impl ToString) -> Option<FactValue> {
    Some(FactValue::Text(value.to_string()))
}
fn number(value: u64) -> Option<FactValue> {
    Some(FactValue::Number(value))
}
fn flag(value: bool) -> Option<FactValue> {
    Some(FactValue::Flag(value))
}
fn list<T: ToString>(values: &[T]) -> Option<FactValue> {
    Some(FactValue::List(
        values.iter().map(ToString::to_string).collect(),
    ))
}

fn dns_inference(
    config: &Config,
    alternative: Option<FactValue>,
    inference: FactInference,
) -> (Option<FactValue>, FactSource, Option<FactAlternative>) {
    if config.has_dns_servers() {
        (
            text("dns_policy"),
            FactSource::Explicit(FactLocation {
                path: "/dns".into(),
                line: config.line("/dns"),
                document: FactDocument::Config,
            }),
            Some(FactAlternative {
                value: alternative,
                inference,
            }),
        )
    } else {
        (alternative, FactSource::Derived(inference), None)
    }
}

type GroupChoices = BTreeMap<Tag, (Option<Tag>, Option<Tag>)>;

pub(crate) fn initial_groups(
    registry: &crate::Registry,
    config: &Config,
    picks: &crate::state::RuntimeStore,
) -> GroupChoices {
    project_groups(
        registry,
        config,
        |tag, members| picks.choice(tag, |t| members.contains(t)),
        |_, _, _, _| Default::default(),
    )
}

/// Evaluate the same per-network choices for offline state and a proposed
/// configuration. Dependencies precede their parent, including nested groups.
fn project_groups(
    registry: &crate::Registry,
    config: &Config,
    pick: impl Fn(&Tag, &[Tag]) -> Option<Tag>,
    probes: impl Fn(
        &Tag,
        &[Tag],
        &rivulet_config::AutoGroupSettings,
        &BTreeMap<Tag, Tag>,
    ) -> ([Option<Tag>; 2], BTreeMap<Tag, Sample>, bool),
) -> GroupChoices {
    let mut paths = BTreeMap::<Tag, Exits>::new();
    let mut leaves = BTreeMap::<Tag, Tag>::new();
    let mut groups = BTreeMap::new();
    for id in crate::apply::build_order(registry, config).expect("validated component graph") {
        if !matches!(id.kind, ComponentKind::Endpoint | ComponentKind::Outbound) {
            continue;
        }
        let c = &config.components()[&id];
        let path = |tag: &Tag| paths.get(tag).copied().unwrap_or_default();
        let (selected, udp) = match &c.settings {
            ComponentSettings::Selector { members, default } => {
                let saved = pick(&id.tag, members);
                let selected = saved
                    .as_ref()
                    .filter(|m| members.contains(m))
                    .or_else(|| fallback(members, default.as_ref(), saved.is_some(), path));
                (
                    selected.cloned(),
                    udp_choice(members, selected, path).cloned(),
                )
            }
            ComponentSettings::AutoGroup { members, settings } => {
                let (current, samples, retain) = probes(&id.tag, members, settings, &leaves);
                let tcp = if retain {
                    current[0].as_ref()
                } else {
                    choose_member(
                        members.iter(),
                        &samples,
                        current[0].as_ref(),
                        settings.tolerance,
                    )
                };
                let direct = tcp.is_some_and(|t| path(t).tcp == Exit::Direct);
                let udp = choose_member(
                    members.iter().filter(|t| path(t).udp.eligible(direct)),
                    &samples,
                    current[1].as_ref(),
                    settings.tolerance,
                );
                (tcp.cloned(), udp.cloned())
            }
            _ => {
                paths.insert(id.tag, crate::selector::node_exits(registry, id.kind, c));
                continue;
            }
        };
        if let Some(member) = &selected {
            leaves.insert(id.tag.clone(), leaves.get(member).unwrap_or(member).clone());
        }
        paths.insert(
            id.tag.clone(),
            Exits {
                tcp: selected.as_ref().map(|t| path(t).tcp).unwrap_or_default(),
                udp: udp.as_ref().map(|t| path(t).udp).unwrap_or_default(),
            },
        );
        groups.insert(id.tag, (selected, udp));
    }
    groups
}

impl Env {
    /// Project a candidate in dependency order, without constructing dialers or starting probes.
    fn group_choices(
        &self,
        config: &Config,
        snapshot: &Snapshot,
        saved: &BTreeMap<Tag, Tag>,
        migration: &subscriptions::Migration,
        replaced: &BTreeSet<u64>,
    ) -> BTreeMap<Tag, (Option<Tag>, Option<Tag>)> {
        let reusable = |tag: &Tag| {
            snapshot
                .routable(tag)
                .is_some_and(|i| !replaced.contains(&i.id))
        };
        let stable_nodes =
            crate::latency::unchanged_subscription_nodes(Some(&snapshot.effective), config);
        let results: BTreeMap<_, _> = self
            .engine
            .get()
            .and_then(|e| e.upgrade())
            .map(|e| e.latency.results())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(name, result)| {
                let tag = Tag::new(&name).ok()?;
                let moved = subscriptions::translated(migration, &tag)?;
                (moved != &tag || reusable(&tag) || stable_nodes.contains(&tag))
                    .then(|| (moved.clone(), result))
            })
            .collect();
        project_groups(
            &self.registry,
            config,
            |tag, _| saved.get(tag).cloned(),
            |tag, members, settings, leaves| {
                let origin = subscriptions::origin(migration, tag);
                let previous = snapshot.routable(origin).and_then(|i| match &i.role {
                    crate::snapshot::Role::AutoGroup(group) => Some(group),
                    _ => None,
                });
                let retain = previous.is_some_and(|old| {
                    old.retains_choices(members.iter(), settings, migration)
                        && members
                            .iter()
                            .all(|tag| reusable(tag) || stable_nodes.contains(tag))
                });
                let (mut current, mut samples) = previous
                    .map(|group| group.preview_state())
                    .unwrap_or_default();
                if !retain {
                    current = current.each_ref().map(|tag| {
                        let tag = tag.as_ref()?;
                        let moved = subscriptions::translated(migration, tag)?;
                        (moved != tag || reusable(tag) || stable_nodes.contains(tag))
                            .then(|| moved.clone())
                    });
                    samples = samples
                        .into_iter()
                        .filter_map(|(tag, sample)| {
                            let next = subscriptions::translated(migration, &tag)?;
                            (members.contains(next)
                                && (next != &tag || reusable(&tag) || stable_nodes.contains(&tag)))
                            .then(|| (next.clone(), sample))
                        })
                        .collect();
                    for member in members {
                        if let Some(result) = results
                            .get(member)
                            .into_iter()
                            .chain(leaves.get(member).and_then(|tag| results.get(tag)))
                            .max_by_key(|r| r.tested_at_ms)
                        {
                            samples
                                .entry(member.clone())
                                .or_insert_with(|| Sample::from(result));
                        }
                    }
                }

                (current, samples, retain)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn facts(
        &self,
        config: &Config,
        local: &Config,
        route_table: &rivulet_route::Table,
        dns_table: &rivulet_route::Table,
        snapshot: &Snapshot,
        replaced: Option<(&BTreeSet<u64>, &crate::renames::Renames)>,
        tun: Option<&crate::tun::address::Selected>,
        mut missing_downloads: BTreeMap<String, Reason>,
    ) -> Vec<ConfigFact> {
        let mut facts = Vec::new();
        let policy = RequestPolicy {
            table: route_table,
            config,
            mode: self.state.mode(),
            current_network: self.network.joined.load_full(),
        };
        let (mut saved, mut invalid) = self.state.selection_facts();
        let preview = replaced.is_some();
        let group_choices = if let Some((replaced, renames)) = replaced {
            let previous = snapshot;
            let migration = subscriptions::migration(&previous.effective, config, renames);
            for picks in [&mut saved, &mut invalid] {
                crate::state::follow(picks, &migration);
            }
            for (id, instance) in &previous.components {
                if let crate::snapshot::Role::Selector(group) = &instance.role
                    && let id = renames.new_id(id)
                    && !saved.contains_key(&id.tag)
                    && !migration.is_empty()
                    && let Some((chosen, _)) = group.current()
                    && let Some(Some(new)) = migration.get(&chosen)
                    && let Some(ComponentSettings::Selector { members, default }) =
                        config.components().get(&id).map(|c| &c.settings)
                    && members.contains(new)
                    && (renames.is_empty() || default.as_ref().or(members.first()) != Some(new))
                {
                    saved.insert(id.tag, new.clone());
                }
            }
            // Picks whose member this configuration brings back.
            for (id, component) in config.components() {
                if let ComponentSettings::Selector { members, .. } = &component.settings
                    && let Some(pick) = invalid.get(&id.tag).filter(|t| members.contains(t))
                {
                    saved.insert(id.tag.clone(), pick.clone());
                }
            }
            let mut picks = invalid.clone();
            picks.extend(saved.clone());
            self.group_choices(config, snapshot, &picks, &migration, replaced)
        } else {
            snapshot
                .components
                .values()
                .filter_map(|instance| {
                    let (selected, member) = match &instance.role {
                        crate::snapshot::Role::Selector(group) => {
                            let selected = group.current();
                            let member = group.udp_member(selected.as_ref());
                            (selected.map(|(tag, _)| tag), member)
                        }
                        crate::snapshot::Role::AutoGroup(group) => group.route_member(true, false),
                        _ => return None,
                    };
                    Some((
                        instance.component.tag.clone(),
                        (selected, member.map(|(tag, _)| tag)),
                    ))
                })
                .collect()
        };
        let package = self
            .options
            .platform
            .as_ref()
            .is_some_and(|p| p.find_package.is_some());
        let desktop = !package && cfg!(any(target_os = "linux", target_os = "macos", windows));
        let root = config.execution_value();
        if !config.has_dns_servers() {
            facts.push(self.range_fact(snapshot, preview));
        }
        let (value, source, supersedes) = dns_inference(
            config,
            list(rivulet_dns::APPLICATION_SIGNAL_NAMES),
            FactInference {
                basis: Vec::new(),
                reason: Reason::config_dns_application_signals(),
            },
        );
        facts.push(ConfigFact {
            key: rivulet_dns::APPLICATION_SIGNALS_KEY.into(),
            value,
            source,
            supersedes,
            scope: FactScope::Shared,
            status: FactStatus::Active(Empty {}),
        });
        let (value, source, supersedes) = dns_inference(
            config,
            text("triggering_outbound"),
            FactInference {
                basis: vec![
                    FactBasis::Key("dns.answer.proxy".into()),
                    FactBasis::Key("dns.answer.ip_rule".into()),
                ],
                reason: Reason::config_dns_negative_confirmation(),
            },
        );
        facts.push(ConfigFact {
            key: rivulet_dns::CONFIRMATION_KEY.into(),
            value,
            source,
            supersedes,
            scope: FactScope::Shared,
            status: FactStatus::Active(Empty {}),
        });
        for destination in rivulet_dns::Destination::ALL {
            let alternative = text(destination.answer());
            let inference = FactInference {
                basis: if config.value().get("rules").is_some() {
                    vec![FactBasis::Location(FactLocation {
                        path: "/rules".into(),
                        line: config.line("/rules"),
                        document: FactDocument::Config,
                    })]
                } else {
                    vec![FactBasis::Key("final".into())]
                },
                reason: destination.reason(),
            };
            let (value, source, supersedes) = dns_inference(config, alternative, inference);
            let needs_network = matches!(
                destination,
                rivulet_dns::Destination::Direct | rivulet_dns::Destination::IpRule
            );
            facts.push(ConfigFact {
                key: destination.key().into(),
                value,
                source,
                supersedes,
                scope: if needs_network {
                    FactScope::Device
                } else {
                    FactScope::Shared
                },
                status: FactStatus::Active(Empty {}),
            });
        }
        let maps = snapshot.tailnet_maps(dns_table, preview.then_some(config));
        for (name, policy, table) in [
            ("route", &config.route().policy, route_table),
            ("dns", &config.dns().policy, dns_table),
        ] {
            let mut section = Section {
                config,
                key: if name == "route" {
                    String::new()
                } else {
                    name.into()
                },
                path: format!("/{name}"),
                scope: FactScope::Shared,
                facts: &mut facts,
            };
            let (local, tailnets) = table.inference_facts(policy, &maps);
            if let Some(local) = local {
                let (key, value) = if name == "dns" {
                    (rivulet_route::LAN_RESOLVER, "system")
                } else {
                    (rivulet_route::LAN_DIRECT, "direct")
                };
                let reason = local.reason;
                let basis = local
                    .rules
                    .iter()
                    .map(|i| FactBasis::Location(section.location(&format!("rules/{i}"))))
                    .collect();
                section.facts.push(ConfigFact {
                    key: key.into(),
                    value: text(value),
                    source: FactSource::Derived(FactInference { basis, reason }),
                    scope: FactScope::Shared,
                    supersedes: None,
                    status: FactStatus::Active(Empty {}),
                });
            }
            for (rule, report) in table.tailnets().iter().zip(tailnets) {
                let mut basis: Vec<_> = report
                    .rules
                    .into_iter()
                    .map(|i| FactBasis::Location(section.location(&format!("rules/{i}"))))
                    .collect();
                if let Some(i) = root["endpoints"]
                    .as_array()
                    .and_then(|a| a.iter().position(|e| e["tag"] == rule.endpoint.as_str()))
                {
                    let path = format!("/endpoints/{i}");
                    basis.insert(
                        0,
                        FactBasis::Location(FactLocation {
                            line: config.line(&path),
                            path,
                            document: FactDocument::Config,
                        }),
                    );
                }
                section.facts.push(ConfigFact {
                    key: rule.key.clone(),
                    value: text(&rule.target),
                    source: FactSource::Derived(FactInference {
                        basis,
                        reason: report.reason,
                    }),
                    scope: FactScope::Shared,
                    supersedes: None,
                    status: report
                        .invalid
                        .map_or(FactStatus::Active(Empty {}), FactStatus::Invalid),
                });
            }
            section.record(
                "final",
                policy
                    .fallback
                    .as_ref()
                    .and_then(text)
                    .or_else(|| (name == "route").then(|| FactValue::Text("reject".into()))),
            );
            if name == "dns" {
                section.record(
                    "strategy",
                    public_value(&serde_json::json!(Self::strategy(config))),
                );
                section.record(
                    "suppress_https_records",
                    flag(config.dns().suppress_https_records.unwrap_or(true)),
                );
                if let Some(hosts) = root["dns"]["hosts"].as_object() {
                    for (name, addresses) in hosts {
                        let location = section.location(&format!(
                            "hosts/{}",
                            name.replace('~', "~0").replace('/', "~1")
                        ));
                        let f = section.record("hosts", public_value(addresses));
                        f.key = format!(
                            "dns.hosts.{}",
                            segment(name.trim_end_matches('.').to_ascii_lowercase().as_str())
                        );
                        f.source = FactSource::Explicit(location);
                    }
                }
                let fact = section.record(
                    "system_hosts",
                    flag(config.dns().system_hosts && self.system_hosts_path.is_some()),
                );
                if config.dns().system_hosts && self.system_hosts_path.is_none() {
                    fact.status = unavailable_on(std::env::consts::OS);
                }
            }
            for (i, rule) in root[name]["rules"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                let mut section = Section {
                    config,
                    key: if name == "route" {
                        format!("rules.{i}")
                    } else {
                        format!("{name}.rules.{i}")
                    },
                    path: format!("/{name}/rules/{i}"),
                    scope: FactScope::Shared,
                    facts: &mut facts,
                };
                section.setting("action", text("route"));
                if rule["action"] == "reject" {
                    section.setting(
                        "method",
                        text(if name == "dns" { "refused" } else { "default" }),
                    );
                }
                section.rule(rule, package || cfg!(target_os = "macos"), desktop);
            }
        }
        let mut section = Section {
            config,
            key: "latency_test".into(),
            path: "/latency_test".into(),
            scope: FactScope::Shared,
            facts: &mut facts,
        };
        section.record("url", text(&config.latency_test().url));
        let timeout = config.latency_test().timeout;
        section.record("timeout", text(format!("{}ms", timeout.as_millis())));
        for (i, account) in config.control().accounts.iter().enumerate() {
            let mut section = Section {
                config,
                key: format!("device.control.accounts.{i}"),
                path: format!("/control/accounts/{i}"),
                scope: FactScope::Device,
                facts: &mut facts,
            };
            section.record("username", text(&account.username));
            section.record("password_hash", flag(true));
            section.setting("level", None);
        }
        if let Some(http) = &config.control().http {
            let mut section = Section {
                config,
                key: "device.control.http".into(),
                path: "/control/http".into(),
                scope: FactScope::Device,
                facts: &mut facts,
            };
            section.record("listen", text(http.listen.ip()));
            section.record("listen_port", number(http.listen.port().into()));
            section.record("session_ttl_s", number(http.session_ttl.as_secs()));
        }
        for (id, _) in config.components().iter().filter(|(_, c)| c.implicit) {
            facts.push(ConfigFact {
                key: format!("nodes.{}.type", id.tag),
                value: text(&id.tag),
                source: FactSource::Default(Reason::config_builtin_outbound()),
                scope: FactScope::Shared,
                supersedes: None,
                status: FactStatus::Active(Empty {}),
            });
        }
        for (kind, key, path) in [
            (ComponentKind::Inbound, "device.inbounds", "/inbounds"),
            (ComponentKind::Outbound, "nodes", "/outbounds"),
            (ComponentKind::Endpoint, "endpoints", "/endpoints"),
            (ComponentKind::DnsServer, "dns.servers", "/dns/servers"),
            (ComponentKind::Outbound, "subscriptions", "/subscriptions"),
        ] {
            for (index, raw) in root
                .pointer(path)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(tag) = raw["tag"].as_str().and_then(|s| Tag::new(s).ok()) else {
                    continue;
                };
                let id = ComponentId { kind, tag };
                let Some(component) = config.components().get(&id) else {
                    continue;
                };
                let path_at = format!("{path}/{index}");
                let source = config.source_pointer(&path_at);
                let key = match source.as_str() {
                    "/device/proxy" => "device.proxy".into(),
                    "/device/tun" => "device.tun".into(),
                    _ if source.starts_with("/groups/") => {
                        format!("groups.{}", segment(id.tag.as_str()))
                    }
                    _ => format!("{key}.{}", segment(id.tag.as_str())),
                };
                let mut section = Section {
                    config,
                    key,
                    path: path_at,
                    scope: if kind == ComponentKind::Inbound {
                        FactScope::Device
                    } else {
                        FactScope::Shared
                    },
                    facts: &mut facts,
                };
                section.component(
                    &id,
                    component,
                    raw,
                    self.registry.lookup(id.kind, &component.protocol),
                );
                if let Some(selected) = tun.filter(|tun| tun.id == id) {
                    section.tun(selected, raw, snapshot, preview, self);
                }
                section.node_resolution(&id, component, &self.registry, dns_table, &policy, false);
                if path == "/subscriptions" {
                    let basis = FactBasis::Location(section.location("tag"));
                    if let Some(fact) = section
                        .facts
                        .iter_mut()
                        .rev()
                        .find(|f| f.key == format!("{}.type", section.key))
                    {
                        fact.source = FactSource::Derived(FactInference {
                            basis: vec![basis.clone()],
                            reason: Reason::config_from_inputs("subscription_import".into()),
                        });
                    }
                    for (node, _) in config
                        .subscription_nodes()
                        .get(&id.tag)
                        .into_iter()
                        .flatten()
                    {
                        let node_id = ComponentId {
                            kind,
                            tag: node.clone(),
                        };
                        let node = &config.components()[&node_id];
                        let begin = section.facts.len();
                        let mut child = Section {
                            config,
                            key: format!("nodes.{}", segment(node_id.tag.as_str())),
                            path: section.path.clone(),
                            scope: FactScope::Shared,
                            facts: section.facts,
                        };
                        child.component(
                            &node_id,
                            node,
                            node.raw(),
                            self.registry.lookup(kind, &node.protocol),
                        );
                        child.node_resolution(
                            &node_id,
                            node,
                            &self.registry,
                            dns_table,
                            &policy,
                            true,
                        );
                        for f in &mut child.facts[begin..] {
                            let field = f
                                .key
                                .strip_prefix(&format!("{}.", child.key))
                                .unwrap()
                                .replace('.', "/");
                            let field = if field == "server/port" {
                                "server_port"
                            } else {
                                &field
                            };
                            if node.raw().pointer(&format!("/{field}")).is_some() {
                                f.source = FactSource::Derived(FactInference {
                                    basis: vec![basis.clone()],
                                    reason: Reason::config_from_inputs(
                                        "subscription_import".into(),
                                    ),
                                });
                                f.supersedes = None;
                            }
                        }
                    }
                }
                if let Some((selected, udp)) = group_choices.get(&id.tag)
                    && matches!(
                        component.settings,
                        ComponentSettings::Selector { .. } | ComponentSettings::AutoGroup { .. }
                    )
                {
                    let mut basis = Vec::new();
                    for field in ["outbounds", "subscriptions"] {
                        if raw.get(field).is_some() {
                            basis.push(FactBasis::Location(section.location(field)));
                        }
                    }
                    if path == "/subscriptions" {
                        basis.push(FactBasis::Location(section.location("tag")));
                    }
                    if matches!(component.settings, ComponentSettings::Selector { .. }) {
                        basis.push(FactBasis::Key(format!("{}.selected", section.key)));
                    }
                    let selected = selected.as_ref().map(ToString::to_string);
                    let reason = if let Some(member) = udp {
                        Reason::config_group_udp_member(
                            id.tag.to_string(),
                            selected,
                            Some(member.to_string()),
                        )
                    } else if selected.is_none()
                        && let Some(missing) = invalid.get(&id.tag).or_else(|| saved.get(&id.tag))
                    {
                        Reason::config_member_missing(missing.to_string())
                    } else {
                        Reason::group_no_udp_member(id.tag.to_string(), selected)
                    };
                    section.facts.push(ConfigFact {
                        key: group_fact_key(config, &id.tag, "udp"),
                        value: udp.as_ref().and_then(text),
                        source: FactSource::Derived(FactInference {
                            basis,
                            reason: reason.clone(),
                        }),
                        scope: FactScope::Shared,
                        supersedes: None,
                        status: if udp.is_some() {
                            FactStatus::Active(Empty {})
                        } else {
                            FactStatus::Invalid(reason)
                        },
                    });
                }
                if let ComponentSettings::Selector { members, default } = &component.settings {
                    let chosen = group_choices.get(&id.tag).and_then(|(tcp, _)| tcp.as_ref());
                    section.selection(&id.tag, members, default.as_ref(), &saved, &invalid, chosen);
                }
            }
        }
        for (section, path) in [
            ("subscriptions", "/subscriptions"),
            ("rule_sets", "/route/rule_sets"),
        ] {
            for (i, raw) in root
                .pointer(path)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                if let Some(tag) = raw["tag"].as_str()
                    && raw.get("url").is_some()
                {
                    let mut resource = Section {
                        config,
                        key: format!("{section}.{}", segment(tag)),
                        path: format!("{path}/{i}"),
                        scope: FactScope::Shared,
                        facts: &mut facts,
                    };
                    if let Some(reason) = missing_downloads.remove(&resource.key) {
                        let source = FactSource::Explicit(resource.location("url"));
                        resource.facts.push(ConfigFact {
                            key: format!("{}.download", resource.key),
                            value: Some(FactValue::Text("failed".into())),
                            source,
                            scope: resource.scope,
                            supersedes: None,
                            status: FactStatus::Unavailable(reason),
                        });
                    }
                    resource.traffic("download_route", "request", "download_detour", raw, false);
                }
            }
        }
        if let Some(raw) = local.value().get("managed") {
            Section {
                config: local,
                key: "managed".into(),
                path: "/managed".into(),
                scope: FactScope::Shared,
                facts: &mut facts,
            }
            .traffic("download_route", "request", "download_detour", raw, false);
        }
        if let Some(cause) = self.registry.system_source.unavailable() {
            let keys = system_dns_keys(config, &self.registry, dns_table);
            for fact in &mut facts {
                if keys.contains(&fact.key) {
                    fact.status = FactStatus::Unavailable(cause.reason());
                }
            }
        }
        facts.sort_by(|a, b| a.key.cmp(&b.key));
        facts
    }
}

/// The routing policy as kernel requests meet it, evaluated offline.
pub(crate) struct RequestPolicy<'a> {
    pub(crate) table: &'a rivulet_route::Table,
    pub(crate) config: &'a Config,
    pub(crate) mode: String,
    pub(crate) current_network: Option<std::sync::Arc<rivulet_route::CurrentNetwork>>,
}

impl RequestPolicy<'_> {
    /// The rule, or `final`, that refuses a TCP request to `target`.
    fn refusal(&self, target: rivulet_core::addr::Target) -> Option<String> {
        let mut facts = rivulet_route::Facts::new(target);
        facts.ip_protocol = Some(6);
        facts.network = Some(rivulet_config::rules::Network::Tcp);
        facts.mode = Some(self.mode.clone());
        facts.current_network = self.current_network.clone();
        let outcome = crate::preview::offline(self.table, &facts);
        let block = outcome.outbound.as_deref().is_some_and(|tag| {
            Tag::new(tag).is_ok_and(|tag| {
                self.config
                    .components()
                    .get(&ComponentId {
                        kind: ComponentKind::Outbound,
                        tag,
                    })
                    .is_some_and(|c| matches!(c.settings, ComponentSettings::Block))
            })
        });
        if !block && outcome.reject.is_none() {
            return None;
        }
        // Worded as connection reasons are (rules counted from 1).
        Some(match (outcome.rule, outcome.name, outcome.inferred) {
            (Some(i), Some(name), _) => format!("rule {} ({name})", i + 1),
            (Some(i), None, _) => format!("rule {}", i + 1),
            (None, _, Some(key)) => format!("inferred {key}"),
            (None, _, None) => "final".into(),
        })
    }
}

impl Section<'_> {
    fn traffic(&mut self, field: &str, class: &str, detour: &str, raw: &Value, chain: bool) {
        let inference = FactInference {
            basis: vec![FactBasis::Location(self.location(
                if raw.get("type").is_some() {
                    "type"
                } else {
                    "url"
                },
            ))],
            reason: match class {
                "node" => Reason::config_kernel_node_route(),
                "peer_udp" => Reason::config_kernel_peer_udp(),
                _ => Reason::config_kernel_request_route(),
            },
        };
        let explicit = raw.get(detour).and_then(Value::as_str);
        let location = self.location(detour);
        let fact = self.record(field, text(explicit.unwrap_or(class)));
        if explicit.is_some() {
            fact.source = FactSource::Explicit(location);
            if !chain || explicit == Some("direct") {
                fact.supersedes = Some(FactAlternative {
                    value: text(class),
                    inference,
                });
            }
        } else {
            fact.source = FactSource::Derived(inference);
        }
    }
    fn node_resolution(
        &mut self,
        id: &ComponentId,
        component: &Component,
        registry: &crate::Registry,
        table: &rivulet_route::Table,
        policy: &RequestPolicy,
        imported: bool,
    ) {
        use rivulet_config::rules::{Action, RejectMethod};
        use rivulet_core::component::ResolveStrategy;
        use rivulet_dns::hickory_proto::rr::RecordType;
        match (id.kind, component.protocol.as_str()) {
            (ComponentKind::Outbound, _)
                if matches!(component.settings, ComponentSettings::Protocol(_)) =>
            {
                self.traffic("transport_route", "node", "detour", component.raw(), true)
            }
            (ComponentKind::Endpoint, "wireguard") => {
                self.traffic("peer_route", "peer_udp", "detour", component.raw(), true)
            }
            (ComponentKind::Endpoint, "tailscale") => {
                self.traffic("control_route", "request", "detour", component.raw(), false);
                self.traffic("peer_route", "peer_udp", "direct", component.raw(), false);
            }
            (ComponentKind::DnsServer, "udp" | "tcp" | "dot" | "doh") => {
                self.traffic("route", "request", "detour", component.raw(), false);
                self.traffic("node_route", "node", "detour", component.raw(), false);
            }
            _ => {}
        }
        let refusal = component
            .detour
            .is_none()
            .then_some(&component.settings)
            .and_then(|settings| match settings {
                ComponentSettings::Protocol(s) => registry
                    .lookup(id.kind, &component.protocol)?
                    .request_target(s),
                _ => None,
            })
            .and_then(|target| policy.refusal(target));
        // The fact `traffic` recorded for the requests, under the device
        // section when the endpoint is there.
        let field = if id.kind == ComponentKind::Endpoint {
            "control_route"
        } else {
            "route"
        };
        let key = format!("{}.{field}", self.key);
        if let Some(rule) = refusal
            && let Some(fact) = self.facts.iter_mut().rev().find(|f| f.key.ends_with(&key))
        {
            fact.status = FactStatus::Invalid(Reason::config_kernel_request_blocked(rule));
        }
        for (field, name) in crate::dns::node_domains(registry, id, component) {
            let basis = if imported {
                vec![FactBasis::Location(self.location("tag"))]
            } else {
                let mut basis = vec![FactBasis::Location(self.location(&field))];
                if component.detour.is_some() {
                    basis.push(FactBasis::Location(self.location("detour")));
                } else {
                    basis.push(FactBasis::Key(format!("{}.detour", self.key)));
                }
                basis
            };
            let inference = FactInference {
                basis,
                reason: Reason::config_node_domain_resolution(),
            };
            let detour = crate::dns::resolution_detour(self.config, component);
            let default = detour.map_or_else(|| "system".into(), |tag| format!("detour:{tag}"));
            let mut fact = ConfigFact {
                key: resolver_key(id, &field),
                value: text(&default),
                source: FactSource::Derived(inference.clone()),
                scope: self.scope,
                supersedes: None,
                status: FactStatus::Active(Empty {}),
            };
            if detour.is_none() {
                let families: &[RecordType] = match Env::strategy(self.config) {
                    ResolveStrategy::Ipv4Only => &[RecordType::A],
                    ResolveStrategy::Ipv6Only => &[RecordType::AAAA],
                    _ => &[RecordType::A, RecordType::AAAA],
                };
                let mut sources = Vec::new();
                let mut values = Vec::new();
                for &ty in families {
                    let value = match rivulet_dns::graph::node_rule(table, &name, ty) {
                        Some((index, action)) => {
                            let (field, value) = match action {
                                Action::Server(tag) => ("server", tag.to_string()),
                                Action::Reject(method) => (
                                    "action",
                                    if method == RejectMethod::Drop {
                                        "drop"
                                    } else {
                                        "refused"
                                    }
                                    .into(),
                                ),
                                _ => unreachable!("DNS rule action"),
                            };
                            sources.push(format!("/dns/rules/{index}/{field}"));
                            value
                        }
                        None => default.clone(),
                    };
                    values.push(value);
                }
                if let Some(path) = sources.first() {
                    let path = if sources.iter().all(|p| p == path) {
                        path.clone()
                    } else {
                        "/dns/rules".into()
                    };
                    fact.source = FactSource::Explicit(FactLocation {
                        line: self.config.line(&path),
                        path,
                        document: FactDocument::Config,
                    });
                    fact.supersedes = Some(FactAlternative {
                        value: text(default),
                        inference,
                    });
                    fact.value = if values.iter().all(|v| v == &values[0]) {
                        text(&values[0])
                    } else {
                        Some(FactValue::List(
                            families
                                .iter()
                                .zip(values)
                                .map(|(ty, v)| format!("{ty}: {v}"))
                                .collect(),
                        ))
                    };
                }
            }
            self.facts.push(fact);
        }
    }
    fn selection(
        &mut self,
        tag: &Tag,
        members: &[Tag],
        default: Option<&Tag>,
        saved: &BTreeMap<Tag, Tag>,
        invalid: &BTreeMap<Tag, Tag>,
        chosen: Option<&Tag>,
    ) {
        let stored = saved.get(tag);
        let valid = stored.filter(|t| members.contains(t));
        let first = members.first();
        let missing = stored
            .or_else(|| invalid.get(tag))
            .filter(|_| valid.is_none());
        let basis = if self
            .config
            .value()
            .pointer(&self.location("outbounds").path)
            .is_some()
        {
            "outbounds"
        } else if self
            .config
            .value()
            .pointer(&self.location("subscriptions").path)
            .is_some()
        {
            "subscriptions"
        } else {
            "tag"
        };
        let inference = FactInference {
            basis: vec![FactBasis::Location(self.location(basis))],
            reason: missing
                .filter(|_| default.is_none())
                .map_or_else(Reason::config_first_member, |m| {
                    Reason::config_member_missing(m.to_string())
                }),
        };
        let loc = self.location("default");
        let default_location = FactBasis::Location(loc.clone());
        let fact = self.record("selected", chosen.and_then(text));
        if valid.is_some() {
            fact.source = FactSource::Explicit(FactLocation {
                document: FactDocument::RuntimeState,
                path: format!(
                    "/selectors/{}",
                    tag.as_str().replace('~', "~0").replace('/', "~1")
                ),
                line: None,
            });
            fact.supersedes = Some(FactAlternative {
                value: default.or(first).and_then(text),
                inference: if default.is_some() {
                    FactInference {
                        basis: vec![default_location],
                        reason: Reason::config_from_inputs("configured_group_default".into()),
                    }
                } else {
                    inference
                },
            });
        } else if default.is_some() {
            fact.source = FactSource::Explicit(loc);
            fact.supersedes = Some(FactAlternative {
                value: first.and_then(text),
                inference,
            });
        } else {
            fact.source = FactSource::Derived(inference);
        }
        if let Some(missing) = missing {
            fact.status = FactStatus::Invalid(Reason::config_member_missing(missing.to_string()));
        }
    }

    fn tun(
        &mut self,
        tun: &crate::tun::address::Selected,
        raw: &Value,
        snapshot: &Snapshot,
        preview: bool,
        env: &Env,
    ) {
        let plan = crate::tun::plan(&tun.id.tag, &tun.settings);
        self.record(
            "interface_name",
            plan.interface_name.as_ref().and_then(text),
        );
        let inference = FactInference {
            basis: tun
                .avoided
                .iter()
                .map(|net| FactBasis::NetworkPrefix(net.to_string()))
                .collect(),
            reason: tun.reason(),
        };
        let address = self.record("address", list(&plan.addresses));
        if matches!(address.source, FactSource::Explicit(_)) {
            address.supersedes = Some(FactAlternative {
                value: tun.suggested.as_deref().and_then(list),
                inference,
            });
        } else {
            address.source = FactSource::Derived(inference);
        }
        let conflicts = if preview {
            Ok(tun.conflicts.clone())
        } else {
            tun.live_conflicts(snapshot, env)
        };
        match conflicts {
            Ok(overlap) if !overlap.is_empty() => {
                address.status = FactStatus::Invalid(Reason::config_tun_address_conflict(overlap))
            }
            Err(error) => {
                address.status =
                    FactStatus::Invalid(Reason::config_tun_inventory_failed(error.to_string()))
            }
            _ => {}
        }
        let restart = preview.then(|| tun.restart_required(snapshot)).flatten();
        let address_changed = tun.addresses_changed(snapshot.tun.as_ref());
        if address_changed
            && let Some(name) = &restart
            && matches!(address.status, FactStatus::Active(_))
        {
            address.status = FactStatus::Invalid(Reason::config_tun_restart_required(name.clone()));
        }
        let loc = self.location("mtu");
        let mtu = self.record("mtu", number(plan.mtu.into()));
        if !address_changed && let Some(name) = restart {
            mtu.status = FactStatus::Invalid(Reason::config_tun_restart_required(name));
        }
        if plan.mtu_lowered_from.is_some() {
            mtu.source = FactSource::Derived(FactInference {
                basis: vec![FactBasis::Location(loc)],
                reason: Reason::config_from_inputs("platform_mtu_limit".into()),
            });
        }
        self.setting("auto_route", flag(true));
        self.setting("dns_hijack", flag(true));
        let auto = raw["auto_route"].as_bool().unwrap_or(true);
        self.inferred(
            "system_dns",
            flag(raw["system_dns"].as_bool().unwrap_or(auto)),
            flag(auto),
            &["auto_route"],
            "follow_auto_route",
        );
        self.setting("strict_route", flag(false));
        self.setting("block_when_down", flag(false));
        self.setting("route_address", list::<String>(&[]));
        self.setting("route_exclude_address", list::<String>(&[]));
        self.inferred(
            "routes",
            list(&plan.routes),
            None,
            &[
                "auto_route",
                "address",
                "route_address",
                "route_exclude_address",
            ],
            "subtract_excluded_prefixes",
        );
        self.inferred(
            "dns_servers",
            list(&plan.dns_servers),
            None,
            &["address", "system_dns"],
            "next_subnet_address",
        );
    }

    fn component(
        &mut self,
        id: &ComponentId,
        component: &Component,
        raw: &Value,
        factory: Option<&dyn rivulet_core::component::SettingsFactory>,
    ) {
        let proto = component.protocol.as_str();
        if raw.get("type").is_some() {
            let fact = self.record("type", text(proto));
            if let ComponentSettings::Unavailable(fields) = &component.settings {
                fact.status =
                    FactStatus::Unavailable(Reason::config_device_identity_missing(fields.clone()));
            }
            if id.kind == ComponentKind::Outbound
                && rivulet_config::DEFAULT_OUTBOUND_TAGS.contains(&id.tag.as_str())
            {
                fact.supersedes = Some(FactAlternative {
                    value: text(&id.tag),
                    inference: FactInference {
                        basis: Vec::new(),
                        reason: Reason::config_builtin_outbound(),
                    },
                });
            }
        }
        if (id.kind == ComponentKind::Outbound
            && matches!(&component.settings, ComponentSettings::Protocol(_))
            && raw.get("server").is_some())
            || (id.kind == ComponentKind::Endpoint && proto == "wireguard")
        {
            let detour = self.record(
                "detour",
                component
                    .detour
                    .as_ref()
                    .and_then(text)
                    .or_else(|| text("direct")),
            );
            if component.detour.is_none() {
                detour.source = FactSource::Default(if proto == "wireguard" {
                    Reason::config_kernel_peer_udp()
                } else {
                    Reason::config_kernel_node_route()
                });
            }
        }
        if let Some(ip) = raw.get("listen") {
            self.record("listen", public_value(ip));
        }
        match &component.settings {
            ComponentSettings::AutoGroup { settings, .. } => {
                self.record(
                    "interval",
                    text(format!("{}ms", settings.interval.as_millis())),
                );
                self.record(
                    "idle_timeout",
                    text(format!("{}ms", settings.idle_timeout.as_millis())),
                );
                if let Some(tolerance) = settings.tolerance {
                    self.record("tolerance", number(tolerance));
                }
                self.setting("connection_policy", text("preserve"));
            }
            ComponentSettings::Selector { .. } => {
                self.setting("connection_policy", text("disconnect"));
            }
            ComponentSettings::Protocol(settings) => {
                if let Some(factory) = factory {
                    let fields = factory.effective_fields(settings);
                    for (field, value) in &fields {
                        if proto == "http" && *field == "server_port" {
                            let tls = fields
                                .iter()
                                .any(|(k, v)| *k == "tls/enabled" && *v == FactValue::Flag(true));
                            self.inferred(
                                field,
                                Some(value.clone()),
                                number(if tls { 443 } else { 80 }),
                                &["tls.enabled"],
                                "http_scheme_port",
                            );
                        } else if proto == "tailscale" && *field == "hostname" {
                            // Ask the same factory for the OS-derived fallback even when the
                            // configured hostname makes it unnecessary during construction.
                            let alternative = if raw.get("hostname").is_some() {
                                factory
                                    .validate(&serde_json::json!({}))
                                    .ok()
                                    .and_then(|defaults| {
                                        factory
                                            .effective_fields(&defaults)
                                            .into_iter()
                                            .find(|(key, _)| *key == "hostname")
                                            .map(|(_, value)| value)
                                    })
                            } else {
                                None
                            };
                            self.inferred(
                                field,
                                Some(value.clone()),
                                alternative,
                                &["type"],
                                "system_hostname",
                            );
                        } else {
                            self.record(field, Some(value.clone()));
                        }
                    }
                    for field in [
                        "server_port",
                        "server_ports",
                        "listen_port",
                        "port",
                        "inet4_range",
                        "inet6_range",
                    ] {
                        if raw.get(field).is_some() && !fields.iter().any(|(f, _)| *f == field) {
                            self.setting(field, None);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Keeps the facts that differ from the `running` ones and returns how many do
/// not. A setting is the same one wherever it is written, so putting a rule
/// before the others changes only that rule.
pub(crate) fn retain_changed(facts: &mut Vec<ConfigFact>, running: &[ConfigFact]) -> u64 {
    let mut before: HashMap<String, usize> = HashMap::new();
    for fact in running {
        *before.entry(identity(fact)).or_default() += 1;
    }
    let all = facts.len();
    facts.retain(|fact| match before.get_mut(&identity(fact)) {
        Some(left) if *left > 0 => {
            *left -= 1;
            false
        }
        _ => true,
    });
    (all - facts.len()) as u64
}

/// A setting without the places it comes from, and without the position of a
/// rule or a peer in its key.
fn identity(fact: &ConfigFact) -> String {
    // What follows these is a name, whatever it looks like.
    const NAMED: [&str; 8] = [
        "nodes",
        "groups",
        "endpoints",
        "subscriptions",
        "rule_sets",
        "inbounds",
        "servers",
        "tailnet",
    ];
    let mut previous = "";
    let key: Vec<_> = fact
        .key
        .split('.')
        .map(|part| {
            let position = !NAMED.contains(&previous) && part.parse::<usize>().is_ok();
            previous = part;
            if position { "#" } else { part }
        })
        .collect();
    let (source, reason) = match &fact.source {
        FactSource::Explicit(_) => ("explicit", None),
        FactSource::Derived(inference) => ("derived", Some(&inference.reason)),
        FactSource::Default(reason) => ("default", Some(reason)),
    };
    let overridden = fact
        .supersedes
        .as_ref()
        .map(|a| (&a.value, &a.inference.reason));
    serde_json::json!((
        key.join("."),
        source,
        reason,
        &fact.value,
        &fact.status,
        overridden,
        fact.scope
    ))
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_setting_that_only_moved_did_not_change() {
        let route = |key: &str, path: &str, to: &str| -> ConfigFact {
            serde_json::from_value(json!({
                "key": key, "value": {"text": to}, "scope": "shared", "status": {"active": {}},
                "source": {"derived": {"reason": {"code": "config.kernel_node_route", "params": {}},
                    "basis": [{"location": {"document": "config", "path": path, "line": 12}}]}}
            }))
            .unwrap()
        };
        let running = [
            route("rules.0.action", "/rules/0", "a"),
            route("rules.1.action", "/rules/1", "b"),
            route("nodes.x.transport_route", "/rules/1", "node"),
            route("nodes.1.transport_route", "/rules/1", "node"),
        ];
        // A rule put before the others moves them and changes one node.
        let mut planned = vec![
            route("rules.0.action", "/rules/0", "new"),
            route("rules.1.action", "/rules/1", "a"),
            route("rules.2.action", "/rules/2", "b"),
            route("nodes.x.transport_route", "/rules/0", "direct"),
            route("nodes.2.transport_route", "/rules/2", "node"),
        ];
        assert_eq!(retain_changed(&mut planned, &running), 2);
        let changed: Vec<_> = planned.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            changed,
            [
                "rules.0.action",
                "nodes.x.transport_route",
                "nodes.2.transport_route"
            ]
        );
    }

    #[test]
    fn unavailable_system_dns_marks_only_dependent_answers() {
        let registry = crate::Registry::new();
        let cfg = rivulet_config::parse_config(
            r#"{"nodes":[{"type":"direct","name":"a"}],"final":"a"}"#,
            &registry,
        )
        .unwrap();
        let keys = system_dns_keys(
            &cfg,
            &registry,
            &rivulet_route::Table::dns(&cfg.dns().policy, &BTreeMap::new()).unwrap(),
        );
        assert!(keys.contains("dns.answer.direct"));
        assert!(!keys.contains("dns.answer.proxy"));
    }
}
