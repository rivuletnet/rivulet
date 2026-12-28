//! Bounded summaries of the defaults and the rules considered before them.
use super::*;
use crate::{compile::LanRule, lan::Scope};

/// A local or endpoint default in a configuration report.
#[derive(Debug)]
pub struct InferenceFact {
    /// Description of the default and the relevant rules in declaration order.
    pub reason: Reason,
    /// Reason an endpoint cannot handle a matching destination.
    pub invalid: Option<Reason>,
    /// Source locations to include in the report.
    pub rules: Vec<usize>,
}

impl Table {
    /// Reports local and endpoint defaults without enumerating individual destinations.
    pub fn inference_facts(
        &self,
        policy: &Policy,
        maps: &BTreeMap<Tag, Arc<TailnetMap>>,
    ) -> (Option<InferenceFact>, Vec<InferenceFact>) {
        let Some(kind) = &self.0.lan_rule else {
            return (None, Vec::new());
        };
        let traffic = matches!(kind, LanRule::Route(_));
        let summary = |scope: Scope<'_>| {
            const LIMIT: usize = 5;
            let mut rules = Vec::new();
            let mut labels = Vec::new();
            let mut more = 0;
            for (i, rule) in policy.rules.iter().enumerate() {
                if rule.disabled || !scope.mentions(rule, traffic, &self.0.sets) {
                    continue;
                }
                if labels.len() == LIMIT {
                    more += 1;
                    continue;
                }
                rules.push(i);
                let mut label = format!("#{}", i + 1);
                if let Some(name) = &rule.name {
                    label.push(' ');
                    label.push_str(name);
                }
                labels.push(label);
            }
            if more > 0 {
                labels.push(format!("… (+{more})"));
            }
            (rules, labels)
        };
        let (rules, labels) = summary(Scope::Lan);
        let local = InferenceFact {
            rules,
            reason: if traffic {
                Reason::config_lan_direct(labels)
            } else {
                Reason::config_lan_resolver(labels)
            },
            invalid: None,
        };
        let endpoints = self
            .tailnets()
            .iter()
            .map(|rule| {
                let map = maps.get(&rule.endpoint);
                let origin = match map {
                    None => "none",
                    Some(m) if m.live => "live",
                    Some(_) => "last_known",
                };
                let (rules, labels) =
                    summary(Scope::Endpoint(&rule.preferred, map.map(AsRef::as_ref)));
                let reason = if traffic {
                    Reason::config_tailnet_route(rule.endpoint.to_string(), origin.into(), labels)
                } else {
                    Reason::config_tailnet_dns(rule.endpoint.to_string(), origin.into(), labels)
                };
                InferenceFact {
                    rules,
                    reason,
                    invalid: map.is_none_or(|m| !m.usable).then(|| {
                        Reason::config_tailnet_unavailable(rule.endpoint.to_string(), origin.into())
                    }),
                }
            })
            .collect();
        (Some(local), endpoints)
    }
}
