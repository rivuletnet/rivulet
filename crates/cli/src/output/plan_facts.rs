//! Text presentation of the effective settings in a configuration preview.
use rivulet_control::{
    Reason,
    types::{ConfigFact, FactBasis, FactDocument, FactLocation, FactSource, FactStatus, FactValue},
};
use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
};

struct ComponentKey<'a> {
    namespace: &'static str,
    plural: &'static str,
    collections: &'static [&'static str],
    tag: &'a str,
    suffix: &'a str,
}

impl<'a> ComponentKey<'a> {
    fn parse(key: &'a str) -> Option<Self> {
        // These namespaces carry a tag. Other dynamic segments, such as rule
        // numbers and WireGuard peer indices, are part of the setting's identity.
        let namespaces: &[(&str, &str, &[&str])] = &[
            ("device.inbounds.", "inbounds", &["/inbounds/"]),
            ("device.endpoints.", "endpoints", &["/endpoints/"]),
            ("nodes.", "nodes", &["/nodes/", "/subscriptions/"]),
            ("groups.", "groups", &["/groups/"]),
            ("endpoints.", "endpoints", &["/endpoints/"]),
            ("dns.servers.", "DNS servers", &["/dns/servers/"]),
            ("dns.tailnet.", "endpoints", &["/endpoints/"]),
            ("route.tailnet.", "endpoints", &["/endpoints/"]),
            ("subscriptions.", "subscriptions", &["/subscriptions/"]),
            ("rule_sets.", "rule sets", &["/rule_sets/"]),
        ];
        for &(namespace, plural, collections) in namespaces {
            if let Some(rest) = key.strip_prefix(namespace) {
                let (tag, suffix) = rest.split_at(rest.find('.').unwrap_or(rest.len()));
                return Some(Self {
                    namespace,
                    plural,
                    collections,
                    tag,
                    suffix,
                });
            }
        }
        None
    }

    fn local_location(&self, loc: &FactLocation) -> bool {
        match loc.document {
            FactDocument::Config | FactDocument::Device => self.collections.iter().any(|prefix| {
                loc.path
                    .strip_prefix(prefix)
                    .and_then(|rest| rest.split('/').next())
                    .is_some_and(|index| index.parse::<usize>().is_ok())
            }),
            FactDocument::RuntimeState => loc.path.strip_prefix("/selectors/").is_some_and(|tag| {
                tag.replace("~1", "/").replace("~0", "~") == display_tag(self.tag)
            }),
        }
    }

    fn wildcard(&self) -> String {
        format!("{}*{}", self.namespace, self.suffix)
    }
}

fn display_tag(tag: &str) -> String {
    tag.replace("%2E", ".").replace("%25", "%")
}

fn reason_text(reason: &Reason) -> String {
    if reason.params.contains_key("first_rules") {
        return super::reason(reason);
    }
    let mut text = reason.code.as_str().to_owned();
    for (k, v) in super::visible_params(reason) {
        let _ = write!(text, " {k}={v}");
    }
    text
}

fn value_text(value: &Option<FactValue>) -> String {
    match value {
        Some(FactValue::Text(s)) => s.clone(),
        Some(FactValue::Flag(b)) => b.to_string(),
        Some(FactValue::Number(n)) => n.to_string(),
        Some(FactValue::List(v)) => serde_json::json!(v).to_string(),
        None => "none".into(),
    }
}

fn signature(fact: &ConfigFact) -> serde_json::Value {
    let (source, reason) = match &fact.source {
        FactSource::Explicit(_) => ("explicit", None),
        FactSource::Derived(i) => ("derived", Some(&i.reason)),
        FactSource::Default(r) => ("default", Some(r)),
    };
    // Compare typed values and all reason parameters, even the empty lists
    // omitted from text. An explicit override must also agree on what it replaced.
    let alternative = fact
        .supersedes
        .as_ref()
        .map(|a| (&a.value, &a.inference.reason));
    serde_json::json!((
        source,
        reason,
        &fact.value,
        &fact.status,
        alternative,
        fact.scope
    ))
}

fn location_text(loc: &FactLocation) -> String {
    match loc.line {
        Some(line) => format!("{} (line {line})", loc.path),
        None => loc.path.clone(),
    }
}

fn basis_text(basis: &FactBasis) -> &str {
    match basis {
        FactBasis::Key(key) | FactBasis::NetworkPrefix(key) => key,
        FactBasis::Location(loc) => &loc.path,
    }
}

fn origin(facts: &[&ConfigFact]) -> String {
    let grouped = facts.len() > 1;
    // A grouped row retains each distinct external input, such as a DNS rule.
    // Member-specific source positions and references to sibling settings add
    // no information to a wildcard key. A singleton keeps its original order.
    let mut inputs = Vec::new();
    let mut seen = BTreeSet::new();
    for &fact in facts {
        let owner = grouped.then(|| ComponentKey::parse(&fact.key)).flatten();
        let mut add = |input: String| {
            if !grouped || seen.insert(input.clone()) {
                inputs.push(input);
            }
        };
        match &fact.source {
            FactSource::Explicit(loc) if !owner.as_ref().is_some_and(|c| c.local_location(loc)) => {
                add(location_text(loc));
            }
            FactSource::Derived(i) => {
                for basis in &i.basis {
                    if i.reason.params.contains_key("first_rules")
                        && matches!(basis, FactBasis::Location(loc) if loc.path.contains("/rules/"))
                    {
                        continue;
                    }
                    let local = owner.as_ref().is_some_and(|c| match basis {
                        FactBasis::NetworkPrefix(_) => false,
                        FactBasis::Location(loc) => c.local_location(loc),
                        FactBasis::Key(key) => ComponentKey::parse(key).is_some_and(|other| {
                            other.namespace == c.namespace && other.tag == c.tag
                        }),
                    });
                    if !local {
                        add(basis_text(basis).to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    match &facts[0].source {
        FactSource::Explicit(_) if inputs.is_empty() => "explicit".into(),
        FactSource::Explicit(_) => format!("explicit {}", inputs.join(", ")),
        FactSource::Default(r) => format!("default {}", reason_text(r)),
        FactSource::Derived(i) => {
            let mut text = format!("derived {}", reason_text(&i.reason));
            if !inputs.is_empty() {
                let _ = write!(text, " from {}", inputs.join(", "));
            }
            text
        }
    }
}

struct Row<'a> {
    key: String,
    plural: &'static str,
    tags: Vec<&'a str>,
    facts: Vec<&'a ConfigFact>,
}

/// Worth showing unasked: worked out rather than written or usual, in place
/// of something worked out, or not in effect.
pub(super) fn notable(fact: &ConfigFact) -> bool {
    let overrides = fact
        .supersedes
        .as_ref()
        .is_some_and(|alt| alt.value != fact.value);
    overrides
        || matches!(fact.source, FactSource::Derived(_))
        || !matches!(fact.status, FactStatus::Active(_))
}

pub(super) fn write<'a>(out: &mut String, facts: impl IntoIterator<Item = &'a ConfigFact>) {
    let mut groups = HashMap::new();
    let mut rows: Vec<Row<'_>> = Vec::new();
    for f in facts {
        if let Some(component) = ComponentKey::parse(&f.key) {
            let wildcard = component.wildcard();
            let index = *groups
                .entry((wildcard.clone(), signature(f)))
                .or_insert_with(|| {
                    rows.push(Row {
                        key: wildcard,
                        plural: component.plural,
                        tags: vec![],
                        facts: vec![],
                    });
                    rows.len() - 1
                });
            rows[index].facts.push(f);
            rows[index].tags.push(component.tag);
        } else {
            rows.push(Row {
                key: f.key.clone(),
                plural: "",
                tags: vec![],
                facts: vec![f],
            });
        }
    }

    let mut section = "";
    for row in rows {
        let f = row.facts[0];
        let part = f.key.split('.').next().unwrap_or_default();
        if part != section {
            let _ = writeln!(out, "{part}");
            section = part;
        }
        let grouped = row.tags.len() > 1;
        let key = if grouped { &row.key } else { &f.key };
        let _ = write!(
            out,
            "  {key} = {}  [{}",
            value_text(&f.value),
            origin(&row.facts)
        );
        match &f.status {
            FactStatus::Active(_) => {}
            FactStatus::Invalid(r) => {
                let _ = write!(out, ", invalid {}", reason_text(r));
            }
            FactStatus::Unavailable(r) => {
                let _ = write!(out, ", unavailable {}", reason_text(r));
            }
        }
        if let Some(alt) = &f.supersedes {
            let _ = write!(
                out,
                ", overrides {} ({})",
                value_text(&alt.value),
                reason_text(&alt.inference.reason)
            );
        }
        out.push(']');
        if grouped {
            let _ = write!(out, " ({} {}", row.tags.len(), row.plural);
            if row.tags.len() <= 3 {
                let names: Vec<_> = row.tags.iter().map(|tag| display_tag(tag)).collect();
                let _ = write!(out, ": {}", names.join(", "));
            }
            out.push(')');
        }
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn derived(key: &str, path: &str) -> ConfigFact {
        serde_json::from_value(json!({
            "key": key, "value": {"text":"node"}, "scope":"shared", "status":{"active":{}},
            "source":{"derived":{"reason":{"code":"config.kernel_node_route","params":{}},
                "basis":[{"location":{"document":"config","path":path,"line":12}}]}}
        }))
        .unwrap()
    }

    fn render(facts: &[ConfigFact], all: bool) -> String {
        let mut text = String::new();
        if all {
            write(&mut text, facts);
        } else {
            write(&mut text, facts.iter().filter(|f| notable(f)));
        }
        text
    }

    #[test]
    fn plan_groups_by_tag_and_keeps_singleton_provenance() {
        let mut facts = Vec::new();
        for i in 0..100 {
            facts.push(derived(
                &format!("nodes.n{i}.transport_route"),
                &format!("/nodes/{i}/type"),
            ));
        }
        for (i, tag) in ["a%2Eb", "b", "z%252E"].iter().enumerate() {
            let mut fact = derived(
                &format!("dns.servers.{tag}.route"),
                &format!("/dns/servers/{i}/type"),
            );
            let FactSource::Derived(inference) = &mut fact.source else {
                unreachable!()
            };
            inference
                .basis
                .push(FactBasis::Key(format!("dns.servers.{tag}.detour")));
            inference.basis.push(FactBasis::Key("dns.strategy".into()));
            facts.push(fact);
        }
        facts.push(derived("endpoints.ts.peer_route", "/endpoints/4/type"));
        let expected = concat!(
            "nodes\n  nodes.*.transport_route = node  [derived config.kernel_node_route] (100 nodes)\n",
            "dns\n  dns.servers.*.route = node  [derived config.kernel_node_route from dns.strategy] (3 DNS servers: a.b, b, z%2E)\n",
            "endpoints\n  endpoints.ts.peer_route = node  [derived config.kernel_node_route from /endpoints/4/type]\n"
        );
        assert_eq!(render(&facts, false), expected);
        assert_eq!(render(&facts, true), expected);
    }

    #[test]
    fn plan_matches_typed_values_full_reasons_status_and_overrides() {
        let seed = derived("endpoints.a.peers.0.route", "/endpoints/0/peers/0");
        let mut facts = vec![seed.clone()];
        for (i, (field, value)) in [
            ("value", json!({"flag":true})),
            ("source", json!({"default":{"code":"config.kernel_node_route","params":{}}})),
            ("source", json!({"derived":{"reason":{"code":"config.kernel_peer_udp","params":{}},"basis":[]}})),
            ("source", json!({"derived":{"reason":{"code":"config.kernel_node_route","params":{"unused":[]}},"basis":[]}})),
            ("status", json!({"invalid":{"code":"config.member_missing","params":{"member":"x"}}})),
            ("status", json!({"invalid":{"code":"config.member_missing","params":{"member":"y"}}})),
            ("status", json!({"unavailable":{"code":"config.member_missing","params":{"member":"x"}}})),
            ("key", json!("endpoints.z.peers.1.route")),
        ].into_iter().enumerate() {
            let mut wire = serde_json::to_value(&seed).unwrap();
            wire["key"] = json!(format!("endpoints.b{i}.peers.0.route"));
            wire[field] = value;
            facts.push(serde_json::from_value(wire).unwrap());
        }
        for (i, tag) in ["a", "b", "c", "d"].iter().enumerate() {
            let mut fact = derived(&format!("nodes.{tag}.resolver"), "");
            fact.source = serde_json::from_value(json!({"explicit":{
                "document":"config", "path":format!("/nodes/{i}/resolver"), "line":i+1
            }}))
            .unwrap();
            if i >= 2 {
                fact.supersedes = Some(
                    serde_json::from_value(json!({
                        "value":{"text":if i == 2 {"upstream"} else {"system"}},
                        "inference":{"basis":[],"reason":{"code":"config.node_domain_resolution","params":{}}}
                    }))
                    .unwrap(),
                );
            }
            facts.push(fact);
        }
        for key in ["rules.0.action", "rules.1.action"] {
            facts.push(derived(key, "/route/final"));
        }
        let default = render(&facts, false);
        let all = render(&facts, true);
        assert!(!default.contains(".*."), "{default}");
        assert!(!default.contains("endpoints.b1."));
        assert!(all.contains("endpoints.b1."));
        assert!(
            all.contains("nodes.*.resolver = node  [explicit] (2 nodes: a, b)"),
            "{all}"
        );
        assert_eq!(all.matches(".*.").count(), 1);
        for key in [
            "nodes.c.resolver",
            "nodes.d.resolver",
            "rules.0.action",
            "rules.1.action",
        ] {
            assert!(default.contains(key), "{default}");
        }
    }
}
