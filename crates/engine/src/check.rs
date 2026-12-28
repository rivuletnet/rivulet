//! Static checks of a configuration, shared by startup, `config.plan`,
//! `config.apply` and `rivulet config check`.
use crate::{
    dns,
    engine::EngineError,
    files::{self, ComponentFiles},
    registry::Registry,
    rulesets::{self, Compiled},
    subscriptions,
};
use rivulet_config::{
    ComponentSettings, Config, Diagnostic, diagnostic_at, parse_config_with_device,
};
use rivulet_control::types::FindingLevel;
use rivulet_core::component::ComponentKind;
use rivulet_route::Level;
use serde::Serialize;
use serde_json::Value;
use std::{path::Path, sync::Arc};

/// Checks which effective settings need the current network resolver. Called by
/// an embedder that already knows this capability is unavailable.
pub async fn system_dns_dependencies(
    registry: &Registry,
    text: &str,
    device: &str,
    base: Option<&Path>,
) -> Result<Vec<String>, EngineError> {
    let config =
        Arc::new(parse_config_with_device(text, device, registry).map_err(EngineError::Invalid)?);
    let subscriptions = subscriptions::load(&config, registry, base, None, None, None).await?;
    let config = subscriptions::effective(&config, registry, &subscriptions)?;
    let rules = rulesets::compile(&config, place(base))
        .await
        .map_err(|e| EngineError::Policy(e.message))?;
    Ok(crate::facts::system_dns_keys(&config, registry, &rules.dns)
        .into_iter()
        .collect())
}

/// What [`check`] found in a valid configuration.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct CheckReport {
    /// Configured inbounds.
    pub inbounds: usize,
    /// Configured outbounds, including selectors.
    pub outbounds: usize,
    /// Configured endpoints.
    pub endpoints: usize,
    /// Configured DNS servers, including groups.
    pub dns_servers: usize,
    /// Route rules.
    pub route_rules: usize,
    /// DNS rules.
    pub dns_rules: usize,
    /// Rule sets. Every local one was read and parsed; remote ones are not
    /// downloaded, only their fields are checked.
    pub rule_sets: usize,
    /// Non-fatal findings of compiling the route and DNS policies, such as
    /// rules that can never match.
    pub findings: Vec<Finding>,
    /// The components' notes on their settings (`SettingsFactory::notes`),
    /// such as fields that are ignored, in component order.
    pub notes: Vec<Diagnostic>,
    /// Partially loaded rule providers and their skipped entry counts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rule_set_warnings: Vec<Diagnostic>,
    /// The DNS dependency graph, leak report and hints, the same record
    /// `config.plan` returns under `dns`.
    pub dns: Value,
    /// System hosts file diagnostics, when enabled and supported.
    pub system_hosts: Option<SystemHostsCheck>,
}

/// Result of reading the system hosts file for `rivulet config check`.
#[derive(Clone, Debug, Serialize)]
pub struct SystemHostsCheck {
    /// Number of malformed lines skipped.
    pub skipped_lines: usize,
    /// If the file could not be read, the read error.
    pub read_error: Option<String>,
}

/// A non-fatal finding about one rule, as `config.plan` also reports it.
pub type Finding = rivulet_control::types::RuleFinding;

/// What a shadowed rule's finding says.
pub(crate) const SHADOWED: &str =
    "an earlier rule always matches first, so this rule never matches";

/// Checks a configuration document without building or starting anything:
/// validation (with line numbers and field paths), reading every file the
/// components report (see `SettingsFactory::files`) and reading and
/// compiling every local rule set (remote ones are not downloaded and
/// count as empty), both relative to `base_dir` (the process
/// working directory when `None`), compiling both policies and the DNS
/// dependency graph.
///
/// Fails with [`EngineError::Invalid`] for validation errors and files that
/// cannot be read (at the field that names them), and
/// [`EngineError::Policy`] for a rule set that cannot be loaded, a policy
/// that does not compile or a DNS dependency cycle — exactly what would
/// stop [`Engine::start`](crate::Engine::start) before it binds anything.
pub async fn check(
    registry: &Registry,
    config: &str,
    base_dir: Option<&Path>,
) -> Result<CheckReport, EngineError> {
    check_with_device(registry, config, "{}", base_dir).await
}

/// What it takes on this platform to learn the Wi-Fi name.
const WIFI_NAME_NEEDS: Option<&str> = if cfg!(target_os = "macos") {
    Some("macOS gives it to the Rivulet app after location access is allowed")
} else if cfg!(target_os = "android") {
    Some("Android gives it to the app after location access is allowed")
} else if cfg!(target_os = "ios") {
    Some("iOS needs the Access Wi-Fi Information entitlement")
} else if cfg!(windows) {
    Some("on Windows an app has to report it, the kernel does not read it")
} else {
    None
};

/// Run the same static checks with the local settings that will be used at startup.
pub async fn check_with_device(
    registry: &Registry,
    text: &str,
    device: &str,
    base_dir: Option<&Path>,
) -> Result<CheckReport, EngineError> {
    let config =
        Arc::new(parse_config_with_device(text, device, registry).map_err(EngineError::Invalid)?);
    let subscriptions = subscriptions::load(&config, registry, base_dir, None, None, None).await?;
    let effective = subscriptions::effective(&config, registry, &subscriptions)?;
    let Checked {
        rules: compiled,
        dns: mut record,
        ..
    } = compile(&effective, registry, place(base_dir)).await?;
    let count = |kind| {
        config
            .components()
            .keys()
            .filter(|id| id.kind == kind)
            .count()
    };
    crate::fake_ranges::add_conflicts(&effective, &mut record, || {
        rivulet_tun::occupied_prefixes(None)
    });
    let found = findings(&config, &compiled);
    let mut notes: Vec<_> = config
        .components()
        .values()
        .flat_map(|c| c.notes.iter().cloned())
        .collect();
    if let Some(tun) =
        crate::tun::address::select(&effective, || rivulet_tun::occupied_prefixes(None), None)?
        && !tun.conflicts.is_empty()
        && let Some(index) = config.execution_value()["inbounds"]
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .position(|item| item["tag"] == tun.id.tag.as_str())
            })
    {
        let path = config.source_pointer(&format!("/inbounds/{index}/address"));
        let mut diagnostic = diagnostic_at(
            Some(device),
            path.strip_prefix("/device").unwrap_or(&path),
            format!(
                "TUN address overlaps existing prefixes: {}",
                tun.conflicts.join(", ")
            ),
        );
        diagnostic.path = path;
        notes.push(diagnostic);
    }
    // A check has no running selection. Track every possible exit of nested groups.
    #[derive(Clone, Copy, Default)]
    struct Paths {
        direct: bool,
        other_udp: bool,
        other_tcp: bool,
    }
    let mut paths = std::collections::BTreeMap::new();
    for id in crate::apply::build_order(registry, &effective)? {
        if !matches!(id.kind, ComponentKind::Outbound | ComponentKind::Endpoint) {
            continue;
        }
        let component = &effective.components()[&id];
        let members = match &component.settings {
            ComponentSettings::Selector { members, .. }
            | ComponentSettings::AutoGroup { members, .. } => members,
            _ => {
                use crate::selector::Exit;
                let path = crate::selector::node_exits(registry, id.kind, component);
                paths.insert(
                    id.tag,
                    Paths {
                        direct: path.udp == Exit::Direct,
                        other_udp: path.udp == Exit::Other,
                        other_tcp: path.tcp == Exit::Other,
                    },
                );
                continue;
            }
        };
        let available =
            members
                .iter()
                .filter_map(|t| paths.get(t))
                .fold(Paths::default(), |paths, p| Paths {
                    direct: paths.direct || p.direct,
                    other_udp: paths.other_udp || p.other_udp,
                    other_tcp: paths.other_tcp || p.other_tcp,
                });
        paths.insert(id.tag.clone(), available);
        let message = if members.is_empty() {
            format!("group '{}' currently has no members", id.tag)
        } else if available.direct && !available.other_udp && available.other_tcp {
            format!(
                "only direct members of group '{}' carry UDP. UDP will not switch to direct automatically",
                id.tag
            )
        } else {
            continue;
        };
        for list in ["outbounds", "subscriptions"] {
            if let Some(index) = config.execution_value()[list]
                .as_array()
                .and_then(|items| items.iter().position(|item| item["tag"] == id.tag.as_str()))
            {
                notes.push(diagnostic_at(
                    Some(text),
                    &config.source_pointer(&format!("/{list}/{index}")),
                    message,
                ));
                break;
            }
        }
    }
    if cfg!(target_os = "ios") && compiled.route.has_process() {
        notes.push(diagnostic_at(
            Some(text),
            "/rules",
            "process_name, process_path and package_name are unavailable on iOS",
        ));
    }
    if let Some(needs) = WIFI_NAME_NEEDS {
        for (path, table) in [("/rules", &compiled.route), ("/dns/rules", &compiled.dns)] {
            if table.has_wifi_ssid() {
                notes.push(diagnostic_at(
                    Some(text),
                    path,
                    format!("wifi_ssid matches only while the Wi-Fi name is known: {needs}"),
                ));
            }
        }
    }
    let mut rule_set_warnings = Vec::new();
    if let Some(sets) = config.execution_value()["route"]["rule_sets"].as_array() {
        for (index, descriptor) in sets.iter().enumerate() {
            let Some(tag) = descriptor["tag"]
                .as_str()
                .and_then(|tag| rivulet_core::tag::Tag::new(tag).ok())
            else {
                continue;
            };
            let Some(set) = compiled.sets.get(&tag) else {
                continue;
            };
            if let Some(report) = set.import_report()
                && let Some(message) = report.message(set.rules())
            {
                let diagnostic = diagnostic_at(Some(text), &format!("/rule_sets/{index}"), message);
                if report.skipped.is_empty() {
                    notes.push(diagnostic);
                } else {
                    rule_set_warnings.push(diagnostic);
                }
            }
        }
    }
    notes.extend(subscriptions::check_notes(text, &config, &subscriptions));
    let system_hosts =
        if let Some(path) = dns::system_hosts_path().filter(|_| config.dns().system_hosts) {
            Some(match tokio::fs::read(path).await {
                Ok(bytes) => SystemHostsCheck {
                    skipped_lines: rivulet_dns::SystemHosts::parse(&bytes).skipped(),
                    read_error: None,
                },
                Err(error) => SystemHostsCheck {
                    skipped_lines: 0,
                    read_error: Some(error.to_string()),
                },
            })
        } else {
            None
        };
    Ok(CheckReport {
        inbounds: count(ComponentKind::Inbound),
        outbounds: count(ComponentKind::Outbound),
        endpoints: count(ComponentKind::Endpoint),
        dns_servers: count(ComponentKind::DnsServer),
        route_rules: config.route().policy.rules.len(),
        dns_rules: config.dns().policy.rules.len(),
        rule_sets: config.route().rule_sets.len(),
        findings: found,
        notes,
        rule_set_warnings,
        dns: record,
        system_hosts,
    })
}

/// The compilers' findings and the shadowed rules of both policies, in
/// policy and rule order.
pub(crate) fn findings(config: &Config, compiled: &Compiled) -> Vec<Finding> {
    let mut found = Vec::new();
    for (policy, rules, table) in [
        ("route", &config.route().policy, &compiled.route),
        ("dns", &config.dns().policy, &compiled.dns),
    ] {
        let name = |i: usize| rules.rules.get(i).and_then(|r| r.name.clone());
        let mut list: Vec<Finding> = table
            .diagnostics()
            .iter()
            .map(|d| Finding {
                policy: policy.into(),
                rule: d.rule as u64,
                name: name(d.rule),
                level: level(d.level),
                message: d.message.into(),
                shadowed_by: None,
                shadowed_by_name: None,
            })
            .collect();
        list.extend(table.shadowed(rules).into_iter().map(|s| Finding {
            policy: policy.into(),
            rule: s.rule as u64,
            name: name(s.rule),
            level: FindingLevel::Warning,
            message: SHADOWED.into(),
            shadowed_by: Some(s.by as u64),
            shadowed_by_name: name(s.by),
        }));
        list.sort_by_key(|f| f.rule);
        found.extend(list);
    }
    found
}

fn level(level: Level) -> FindingLevel {
    match level {
        Level::Hint => FindingLevel::Hint,
        Level::Warning => FindingLevel::Warning,
    }
}

/// What [`compile`] read and built for a valid configuration.
pub(crate) struct Checked {
    /// Both policies and the rule sets.
    pub rules: Compiled,
    /// The files the components read.
    pub files: ComponentFiles,
    /// The DNS check record.
    pub dns: Value,
}

/// Without a running engine, its downloads and a memory limit.
fn place(base: Option<&Path>) -> rulesets::Place<'_> {
    rulesets::Place {
        base,
        cache: None,
        memory: rulesets::allowance(None),
        known: None,
    }
}

/// Reads the files components use, loads the rule sets, compiles both policies
/// and rejects DNS dependency cycles.
pub(crate) async fn compile(
    config: &Config,
    registry: &Registry,
    place: rulesets::Place<'_>,
) -> Result<Checked, EngineError> {
    let loaded = rulesets::Loaded::read(config, place)
        .await
        .map_err(|e| EngineError::Policy(e.message))?;
    compile_loaded(config, registry, place.base, loaded).await
}

pub(crate) async fn compile_loaded(
    config: &Config,
    registry: &Registry,
    base_dir: Option<&Path>,
    loaded: rulesets::Loaded,
) -> Result<Checked, EngineError> {
    let files = files::read(config, registry, base_dir)
        .await
        .map_err(EngineError::Invalid)?;
    let compiled = loaded
        .compile(config)
        .map_err(|e| EngineError::Policy(e.message))?;
    let record = checked_dns(config, registry, &compiled.dns, &compiled.sets)?;
    Ok(Checked {
        rules: compiled,
        files,
        dns: record,
    })
}

pub(crate) fn checked_dns(
    config: &Config,
    registry: &Registry,
    table: &rivulet_route::Table,
    sets: &std::collections::BTreeMap<rivulet_core::tag::Tag, rivulet_route::RuleSet>,
) -> Result<Value, EngineError> {
    let checks = dns::checks(config, registry, table, sets);
    if !checks.cycles.is_empty() {
        return Err(EngineError::Policy(format!(
            "DNS dependency cycle: {}",
            checks.cycles.join("; ")
        )));
    }
    Ok(checks.record)
}
