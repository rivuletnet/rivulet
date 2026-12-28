//! A provider's routing made this device's own, with the nodes still coming
//! from the provider.
use super::{All, Fragment, Preview, list, parse_source};
use crate::{
    Diagnostic, FactoryLookup, KeyOrder, PatchOp, managed, structure,
    subscriptions::{self, NodeDefinition, ProcessStep},
};
use rivulet_core::tag::Tag;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A configuration that has a provider's routing sections as its own.
pub struct Own {
    /// The configuration file.
    pub source: String,
    /// The subscription the provider's nodes come from from now on.
    pub subscription: Option<Tag>,
    /// How many of the provider's nodes are written into the file, where
    /// nothing updates them.
    pub fixed_nodes: usize,
}

impl std::fmt::Debug for Own {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Own")
            .field("fixed_nodes", &self.fixed_nodes)
            .finish_non_exhaustive()
    }
}

/// What a file's `managed` source gave.
#[derive(Clone, Copy)]
pub struct Provided<'a> {
    /// The routing sections in effect.
    pub preview: &'a Preview,
    /// What the provider sent, when at hand. Contains credentials.
    pub text: Option<&'a str>,
    /// What to call a subscription to the same address.
    pub name: &'a str,
}

impl std::fmt::Debug for Provided<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Provided").finish_non_exhaustive()
    }
}

impl Provided<'_> {
    /// Writes the routing sections into `local`, the file with the
    /// `managed` source, in place of that source, and applies `ops` to them.
    ///
    /// Where a node subscription can read the nodes from what the provider
    /// sent, they keep coming from there, under the names they have, and
    /// groups refer to them where they had them. Nodes `ops` changed, and
    /// all of them otherwise, are written into the file.
    pub fn own_source(
        self,
        local: &str,
        ops: &[PatchOp],
        order: &KeyOrder,
        factories: &dyn FactoryLookup,
    ) -> Result<Own, Vec<Diagnostic>> {
        let source = structure::document(local).map_err(|e| vec![e])?["managed"].take();
        let mut text = self.preview.takeover_source(local)?;
        let provided = structure::document(&text).map_err(|e| vec![e])?;
        if !ops.is_empty() {
            text = crate::edit_source_ordered(&text, ops, order, factories)?;
        }
        let document = structure::document(&text).map_err(|e| vec![e])?;
        let mut subscription = None;
        if let Some((fragment, tag)) = self.live(&source, &provided, &document, factories) {
            text = crate::edit::edit_taken(&text, &fragment)?;
            subscription = Some(tag);
        }
        let theirs: Vec<_> = proxies(&provided).collect();
        let document = structure::document(&text).map_err(|e| vec![e])?;
        let fixed_nodes = proxies(&document)
            .filter(|node| {
                theirs
                    .iter()
                    .any(|t| t["name"] == node["name"] || same(t, node))
            })
            .count();
        Ok(Own {
            source: text,
            subscription,
            fixed_nodes,
        })
    }
}

/// Whether the routing sections of the file `text` say what those of `own`
/// do, both made of one provider's by [`Provided::own_source`].
///
/// A group made only so that a rule could have a single node stays behind
/// when that rule goes, and says nothing then.
pub fn same_routing(own: &str, text: &str) -> bool {
    let sections = |text| {
        let mut fragment = managed::fragment(&structure::document(text).ok()?)?;
        let (inside, rest) = fragment.outbound_refs();
        let used: BTreeSet<_> = inside
            .into_iter()
            .chain(rest)
            .filter_map(|place| place.as_str().map(str::to_owned))
            .collect();
        fragment.groups.retain(|group| {
            name(group).is_none_or(|name| used.contains(name)) || stands_for(group).is_none()
        });
        serde_json::to_value(&fragment).ok()
    };
    sections(own).is_some_and(|own| sections(text) == Some(own))
}

/// The node a group stands for: one that [`Provided::own_source`] makes so
/// that a rule can have a single node of a subscription.
pub fn stands_for(group: &Value) -> Option<&str> {
    let [member] = list(&group["members"]) else {
        return None;
    };
    let subscription = member["subscription"].as_str()?;
    name(group)?.strip_prefix(subscription)?.strip_prefix('/')
}

/// The nodes written in a profile.
fn proxies(document: &Value) -> impl Iterator<Item = &Value> {
    list(&document["nodes"]).iter().filter(|node| proxy(node))
}

/// Whether two nodes differ in their names at most.
fn same(a: &Value, b: &Value) -> bool {
    let fields = |v: &Value| {
        let mut v = v.clone();
        v["name"] = Value::Null;
        v
    };
    fields(a) == fields(b)
}

/// The names a profile's `nodes`, `groups` and `subscriptions` and this
/// device's endpoints have, those of `except` left out.
fn reserved(document: &Value, except: &BTreeMap<String, &Value>) -> subscriptions::Tags {
    subscriptions::Tags::new(
        ["nodes", "groups", "subscriptions", "endpoints"]
            .into_iter()
            .flat_map(|section| list(&document[section]))
            .filter_map(name)
            .filter(|name| !except.contains_key(*name))
            .chain(crate::DEFAULT_OUTBOUND_TAGS)
            .filter_map(|name| Tag::new(name).ok()),
    )
}

/// Whether this is a node somewhere, not a name for going direct or for
/// refusing.
fn proxy(node: &Value) -> bool {
    !matches!(node["type"].as_str(), Some("direct" | "block"))
}

fn name(item: &Value) -> Option<&str> {
    item["name"].as_str()
}

/// The provider's nodes as its subscription has them.
struct Nodes<'a> {
    subscription: &'a Tag,
    /// Position and original name by name here.
    by_name: BTreeMap<String, (usize, String)>,
}

impl Nodes<'_> {
    /// A member that stands for exactly these nodes, in this order.
    fn exactly(&self, names: &[&str]) -> Value {
        let patterns: Vec<_> = names
            .iter()
            .map(|name| regex::escape(&self.by_name[*name].1))
            .collect();
        json!({
            "subscription": self.subscription,
            "include": format!("^(?:{})$", patterns.join("|")),
        })
    }

    /// The nodes `last`, which a group has by taking every node `all` says.
    fn all(&self, all: &All, before: &[Value], last: &[Value]) -> Option<Value> {
        let mut member = json!({"subscription": self.subscription, "sort": "name"});
        let mut pattern = |key: &str, value: &Option<String>| {
            let Some(value) = value else {
                return Some(None);
            };
            member[key] = json!(value);
            regex::Regex::new(value).ok().map(Some)
        };
        let include = pattern("include", &all.include)?;
        let exclude = pattern("exclude", &all.exclude)?;
        let mut expected: Vec<_> = self
            .by_name
            .iter()
            .filter(|(name, (_, original))| {
                include.as_ref().is_none_or(|r| r.is_match(original))
                    && exclude.as_ref().is_none_or(|r| !r.is_match(original))
                    && !before.iter().any(|m| m == name.as_str())
            })
            .map(|(name, (_, original))| (original, name))
            .collect();
        expected.sort();
        expected
            .into_iter()
            .map(|(_, name)| name.as_str())
            .eq(last.iter().filter_map(Value::as_str))
            .then_some(member)
    }

    /// Members that refer to these nodes, in runs that follow the
    /// provider's order. The last run of a group that has them all takes
    /// what is not listed yet, so nodes the provider adds as well.
    fn members(&self, members: &[Value]) -> Vec<Value> {
        let position = |member: &Value| {
            let (index, _) = self.by_name.get(member.as_str()?)?;
            Some(*index)
        };
        let order: Vec<_> = members.iter().filter_map(position).collect();
        let every = order.len() == self.by_name.len() && order.is_sorted_by(|a, b| a < b);
        let mut out = Vec::new();
        let mut run: Vec<&str> = Vec::new();
        let mut left = order.len();
        let mut last = None;
        for member in members.iter().map(Some).chain([None]) {
            let at = member.and_then(position);
            if !run.is_empty() && (at.is_none() || at <= last) {
                left -= run.len();
                out.push(if every && left == 0 {
                    json!({"subscription": self.subscription})
                } else {
                    self.exactly(&run)
                });
                run.clear();
            }
            last = at;
            match (member, at) {
                (Some(member), Some(_)) => run.extend(member.as_str()),
                (Some(member), None) => out.push(member.clone()),
                (None, _) => {}
            }
        }
        out
    }
}

impl Provided<'_> {
    /// The routing sections of `document` with the nodes it has unchanged
    /// from `provided` in a subscription to the address of `source`, when
    /// that reads the same nodes and gives them the same names.
    fn live(
        &self,
        source: &Value,
        provided: &Value,
        document: &Value,
        factories: &dyn FactoryLookup,
    ) -> Option<(Fragment, Tag)> {
        let text = self.text?;
        let imported = subscriptions::parse(text, factories).ok()?.nodes;
        let theirs: BTreeMap<_, _> = proxies(provided)
            .filter_map(|node| Some((name(node)?.to_owned(), node)))
            .collect();
        let kept: BTreeMap<_, _> = proxies(document)
            .filter_map(|node| Some((name(node)?.to_owned(), node)))
            .filter(|(name, node)| theirs.get(name) == Some(node))
            .collect();
        if kept.is_empty() {
            return None;
        }
        let mut removed = BTreeSet::new();
        let found = named(&imported, reserved(provided, &theirs), &theirs)?;
        for (name, index) in found {
            if !kept.contains_key(&name) {
                removed.insert(imported[index].name.clone());
            }
        }
        let imported: Vec<_> = imported
            .into_iter()
            .filter(|node| !removed.contains(&node.name))
            .collect();
        let mut tags = reserved(document, &kept);
        let by_name = named(&imported, tags.clone(), &kept)?
            .into_iter()
            .map(|(name, index)| (name, (index, imported[index].name.clone())))
            .collect::<BTreeMap<_, _>>();
        for name in by_name.keys() {
            tags.allocate(name, None);
        }
        let tag = tags.allocate(self.name, None);
        let mut fragment = managed::fragment(document)?;
        fragment
            .nodes
            .retain(|node| !name(node).is_some_and(|name| kept.contains_key(name)));
        let nodes = Nodes {
            subscription: &tag,
            by_name,
        };

        let all = parse_source(text, factories)
            .ok()
            .map(|parsed| parsed.all)
            .unwrap_or_default();
        for group in &mut fragment.groups {
            // One that was changed no longer says which of its members it
            // has by taking every node.
            let taking = name(group).and_then(|name| all.get(name)).filter(|_| {
                list(&provided["groups"]).iter().any(|theirs| {
                    theirs["name"] == group["name"] && theirs["members"] == group["members"]
                })
            });
            let members = list(&group["members"]);
            let split = members
                .len()
                .saturating_sub(taking.map_or(0, |all| all.count));
            let (before, last) = members.split_at(split);
            let members = match taking.and_then(|all| nodes.all(all, before, last)) {
                Some(all) => {
                    let mut members = nodes.members(before);
                    members.push(all);
                    members
                }
                None => nodes.members(members),
            };
            if !members.is_empty() {
                group["members"] = json!(members);
            }
        }

        let mut entry = json!({
            "name": tag,
            "type": "remote",
            "url": source["url"],
            "create_group": false,
            "prefix": false,
        });
        for key in ["user_agent", "update_interval", "download_detour"] {
            if let Some(value) = source.get(key) {
                entry[key] = value.clone();
            }
        }
        if !removed.is_empty() {
            let step = ProcessStep::exclude_exactly(removed.iter().map(String::as_str));
            entry["process"] = json!([step]);
        }
        // Before what the change adds beside it.
        fragment.subscriptions.insert(0, entry);

        // Outside groups a reference is to a component the document holds,
        // which a node of a subscription is not: an update may take it away.
        // So it is to a group of that node, named as the node is where its
        // subscription's name goes before it.
        let mut alone = BTreeMap::new();
        let (_, rest) = fragment.outbound_refs();
        for place in rest {
            let Some(node) = place.as_str().filter(|v| nodes.by_name.contains_key(*v)) else {
                continue;
            };
            let group = alone
                .entry(node.to_owned())
                .or_insert_with(|| tags.allocate(&format!("{tag}/{node}"), None));
            *place = json!(group);
        }
        fragment.groups.extend(
            alone
                .iter()
                .map(|(node, group)| json!({"name": group, "members": [nodes.exactly(&[node])]})),
        );
        Some((fragment, tag))
    }
}

/// The positions in `imported` of the nodes `expected`, when each gets the
/// name it is expected under.
fn named(
    imported: &[NodeDefinition],
    mut tags: subscriptions::Tags,
    expected: &BTreeMap<String, &Value>,
) -> Option<BTreeMap<String, usize>> {
    let mut found = BTreeMap::new();
    for (index, node) in imported.iter().enumerate() {
        let tag = tags.allocate(&node.name, None);
        if let Some(own) = expected.get(tag.as_str()) {
            if structure::portable_node(node.outbound.clone(), tag.as_str()) != **own {
                return None;
            }
            found.insert(tag.to_string(), index);
        }
    }
    (found.len() == expected.len()).then_some(found)
}
