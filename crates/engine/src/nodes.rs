//! The nodes subscriptions brought, as the control interface lists them: each
//! once, however many groups have it.
use rivulet_config::{ComponentId, ComponentSettings, Config};
use rivulet_control::types::{GroupStatus, SubscriptionNode, WholeSubscription};
use rivulet_core::{component::ComponentKind, tag::Tag};
use std::collections::{BTreeMap, HashMap, HashSet};

type Nodes = BTreeMap<String, Vec<SubscriptionNode>>;

/// The nodes each subscription has in `effective`, in processed order.
pub(crate) fn of(effective: &Config) -> Nodes {
    let component = |tag: &Tag| {
        let kind = ComponentKind::Outbound;
        let tag = tag.clone();
        effective.components().get(&ComponentId { kind, tag })
    };
    let node = |source: &Tag, tag: &Tag| {
        let component = component(tag)?;
        let label = effective.node_names().get(tag).filter(|label| {
            let name = tag.as_str();
            let rest = name.strip_prefix(source.as_str());
            *label != name && rest.and_then(|rest| rest.strip_prefix('/')) != Some(label)
        });
        Some(SubscriptionNode {
            name: tag.to_string(),
            label: label.cloned(),
            protocol: component.protocol.clone(),
            insecure: component.raw()["tls"]["insecure"] == true,
        })
    };
    let list = |source: &Tag| {
        let tags = match effective.ungrouped_subscriptions().get(source) {
            Some(tags) => tags.as_slice(),
            None => match &component(source)?.settings {
                ComponentSettings::Selector { members, .. } => members,
                _ => return None,
            },
        };
        Some(tags.iter().filter_map(|tag| node(source, tag)).collect())
    };
    let sources = effective.subscription_nodes().keys();
    sources
        .map(|source| (source.to_string(), list(source).unwrap_or_default()))
        .collect()
}

/// Finds subscriptions among the members of groups.
pub(crate) struct Whole<'a> {
    nodes: &'a Nodes,
    all: HashSet<&'a str>,
    /// The subscriptions with more than a node, by their first.
    first: HashMap<&'a str, &'a str>,
}
impl<'a> Whole<'a> {
    pub fn of(nodes: &'a Nodes) -> Self {
        let first = nodes.iter().filter(|(_, nodes)| nodes.len() > 1);
        Self {
            nodes,
            all: nodes.values().flatten().map(|n| n.name.as_str()).collect(),
            first: first
                .map(|(s, n)| (n[0].name.as_str(), s.as_str()))
                .collect(),
        }
    }

    /// Whether a subscription brought it.
    pub fn has(&self, name: &str) -> bool {
        self.all.contains(name)
    }

    /// Names the subscriptions a group has all nodes of, in place of those.
    pub fn fold(&self, group: &mut GroupStatus) {
        let members = std::mem::take(&mut group.members);
        let mut rest = members.as_slice();
        while let Some(member) = rest.first() {
            let source = self.first.get(member.as_str()).filter(|source| {
                let nodes = &self.nodes[**source];
                nodes.len() <= rest.len() && nodes.iter().zip(rest).all(|(n, m)| n.name == *m)
            });
            if let Some(source) = source {
                group.subscriptions.push(WholeSubscription {
                    name: (*source).to_owned(),
                    at: group.members.len() as u64,
                });
                rest = &rest[self.nodes[*source].len()..];
            } else {
                group.members.push(member.clone());
                rest = &rest[1..];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_control::types::RuntimeState;
    use serde_json::json;

    #[test]
    fn groups_name_whole_subscriptions_and_expand_to_what_they_were() {
        let node = |name: &str| json!({"name": name, "protocol": "http"});
        let subscriptions = json!({
            "a": [node("a/1"), node("a/2"), node("a/3")], "b": [node("b/1")], "c": [],
            "d": [node("d/1"), node("d/2")],
        });
        let all = ["a/1", "a/2", "a/3", "d/1", "d/2"];
        for (members, own, whole) in [
            (all.to_vec(), vec![], vec![("a", 0), ("d", 0)]),
            (
                vec!["x", "a/1", "a/2", "a/3", "y", "d/1", "d/2", "z"],
                vec!["x", "y", "z"],
                vec![("a", 1), ("d", 2)],
            ),
            // Not all of it, or in another order.
            (vec!["a/1", "a/2"], vec!["a/1", "a/2"], vec![]),
            (vec!["a/1", "a/3", "a/2"], vec!["a/1", "a/3", "a/2"], vec![]),
            (vec!["b/1", "x"], vec!["b/1", "x"], vec![]),
            (vec![], vec![], vec![]),
        ] {
            let mut state: RuntimeState = serde_json::from_value(json!({
                "mode": "rule", "selectors": {}, "components": [],
                "subscriptions": subscriptions,
                "groups": {"g": {"kind": "selector", "manual": true, "members": members,
                    "in_use": false}},
            }))
            .unwrap();
            Whole::of(&state.subscriptions).fold(state.groups.get_mut("g").unwrap());
            let group = &state.groups["g"];
            assert_eq!(group.members, own);
            let told = group.subscriptions.iter().map(|s| (s.name.as_str(), s.at));
            assert_eq!(told.collect::<Vec<_>>(), whole);
            state.expand();
            assert_eq!(state.groups["g"].members, members);
            assert!(state.groups["g"].subscriptions.is_empty());
        }
    }
}
