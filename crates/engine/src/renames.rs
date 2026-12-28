//! Names that change while the components behind them stay: what the engine
//! keeps by name follows them.
use crate::{layers::OverlayEntry, subscriptions::Migration};
use rivulet_config::{
    Component, ComponentId, ComponentSection, ComponentSettings, Config, PatchOp,
};
use rivulet_core::{component::ComponentKind, tag::Tag};
use serde_json::Value;
use std::collections::BTreeMap;

/// The names in effect before a change that are others after it, of nodes,
/// groups, endpoints and subscriptions, which share their names. The other
/// sections keep nothing by name that a new one would not find again.
#[derive(Clone, Debug, Default)]
pub(crate) struct Renames(BTreeMap<Tag, Tag>);

/// Renames in `ops`, in their order.
fn pairs(ops: &[PatchOp]) -> impl DoubleEndedIterator<Item = (&Tag, &Tag)> {
    ops.iter().filter_map(|op| match op {
        PatchOp::Rename {
            section:
                ComponentSection::Nodes
                | ComponentSection::Groups
                | ComponentSection::Endpoints
                | ComponentSection::Subscriptions,
            name,
            to,
        } if name != to => Some((name, to)),
        _ => None,
    })
}

impl Renames {
    /// What changes between two states of the layers: `before` is undone
    /// from the top, the file changes by `file`, and `after` is stacked on
    /// it. So a rename that ends with its overlay gives the old name back.
    pub fn between(before: &[OverlayEntry], file: &[PatchOp], after: &[OverlayEntry]) -> Self {
        let steps = || {
            let undone = before.iter().rev().flat_map(|o| pairs(&o.ops).rev());
            let done = pairs(file).chain(after.iter().flat_map(|o| pairs(&o.ops)));
            undone.map(|(name, to)| (to, name)).chain(done)
        };
        let mut names: BTreeMap<Tag, Tag> = steps()
            .flat_map(|(from, to)| [from, to])
            .map(|name| (name.clone(), name.clone()))
            .collect();
        for (from, to) in steps() {
            // What had the name until now is something else, and gone: a
            // node that took the old name of one renamed for a while.
            names.retain(|_, name| name != to);
            for name in names.values_mut().filter(|name| *name == from) {
                *name = to.clone();
            }
        }
        names.retain(|before, after| before != after);
        Self(names)
    }
    /// Only the names of something in both configurations.
    pub fn within(mut self, before: &Config, after: &Config) -> Self {
        self.0
            .retain(|old, new| routable(before, old).is_some() && routable(after, new).is_some());
        self
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&Tag, &Tag)> {
        self.0.iter()
    }
    /// The name now of what was called `old`.
    pub fn new_name<'a>(&'a self, old: &'a Tag) -> &'a Tag {
        self.0.get(old).unwrap_or(old)
    }
    /// The name before of what is called `new`.
    pub fn old_name<'a>(&'a self, new: &'a Tag) -> &'a Tag {
        self.0
            .iter()
            .find_map(|(old, name)| (name == new).then_some(old))
            .unwrap_or(new)
    }
    fn map<'a>(&'a self, id: &'a ComponentId, name: impl Fn(&'a Tag) -> &'a Tag) -> ComponentId {
        let tag = match id.kind {
            ComponentKind::Outbound | ComponentKind::Endpoint => name(&id.tag),
            _ => &id.tag,
        };
        ComponentId {
            kind: id.kind,
            tag: tag.clone(),
        }
    }
    pub fn new_id(&self, old: &ComponentId) -> ComponentId {
        self.map(old, |tag| self.new_name(tag))
    }
    pub fn old_id(&self, new: &ComponentId) -> ComponentId {
        self.map(new, |tag| self.old_name(tag))
    }

    /// `names`, the moves of a switch from `before` to `after`, for what
    /// was measured: it stays only with a node that has nothing but names
    /// changed, its own or of what it goes through. The latter is listed
    /// under its unchanged name.
    pub fn measured(&self, names: &Migration, before: &Config, after: &Config) -> Migration {
        let mut moved = names.clone();
        if self.is_empty() {
            return moved;
        }
        let mut compare = Compare {
            names,
            before,
            after,
            seen: BTreeMap::new(),
        };
        for id in before.components().keys() {
            if !matches!(id.kind, ComponentKind::Outbound | ComponentKind::Endpoint) {
                continue;
            }
            let same = compare.same(&id.tag);
            let renamed = self.0.contains_key(&id.tag);
            if renamed && same == Same::No {
                moved.insert(id.tag.clone(), None);
            } else if !renamed && same == Same::Renamed && !names.contains_key(&id.tag) {
                moved.insert(id.tag.clone(), Some(id.tag.clone()));
            }
        }
        moved
    }
}

/// The component flows sent to `tag` go to.
fn routable<'a>(config: &'a Config, tag: &Tag) -> Option<&'a Component> {
    [ComponentKind::Outbound, ComponentKind::Endpoint]
        .into_iter()
        .find_map(|kind| {
            config.components().get(&ComponentId {
                kind,
                tag: tag.clone(),
            })
        })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Same {
    Yes,
    /// But for a name.
    Renamed,
    No,
}

struct Compare<'a> {
    names: &'a Migration,
    before: &'a Config,
    after: &'a Config,
    seen: BTreeMap<Tag, Same>,
}

impl Compare<'_> {
    fn same(&mut self, tag: &Tag) -> Same {
        if let Some(seen) = self.seen.get(tag) {
            return *seen;
        }
        let same = self.compare(tag);
        self.seen.insert(tag.clone(), same);
        same
    }
    fn compare(&mut self, tag: &Tag) -> Same {
        let Some(name) = crate::subscriptions::translated(self.names, tag) else {
            return Same::No;
        };
        let (Some(old), Some(new)) = (routable(self.before, tag), routable(self.after, name))
        else {
            return Same::No;
        };
        if old.protocol != new.protocol || own(old) != own(new) {
            return Same::No;
        }
        let (old, new) = (uses(old), uses(new));
        if old.len() != new.len() {
            return Same::No;
        }
        let mut same = if name == tag {
            Same::Yes
        } else {
            Same::Renamed
        };
        for (old, new) in old.into_iter().zip(new) {
            if crate::subscriptions::translated(self.names, old) != Some(new) {
                return Same::No;
            }
            same = same.max(self.same(old));
        }
        same
    }
}

/// What a component says besides its name and the outbounds it uses.
fn own(component: &Component) -> Value {
    let mut raw = component.raw().clone();
    if let Some(fields) = raw.as_object_mut() {
        for key in ["tag", "detour", "outbounds", "default"] {
            fields.remove(key);
        }
    }
    raw
}

fn uses(component: &Component) -> Vec<&Tag> {
    let (members, default) = match &component.settings {
        ComponentSettings::Selector { members, default } => (members.as_slice(), default.as_ref()),
        ComponentSettings::AutoGroup { members, .. } => (members.as_slice(), None),
        _ => (&[][..], None),
    };
    component
        .detour
        .iter()
        .chain(members)
        .chain(default)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay(ops: Vec<PatchOp>) -> OverlayEntry {
        OverlayEntry {
            wire: serde_json::from_value(serde_json::json!({
                "id": 1, "ops": [], "requires": [], "created_at_ms": 0,
            }))
            .unwrap(),
            ops,
        }
    }
    fn rename(name: &str, to: &str) -> PatchOp {
        PatchOp::Rename {
            section: ComponentSection::Nodes,
            name: Tag::new(name).unwrap(),
            to: Tag::new(to).unwrap(),
        }
    }
    fn names(renames: &Renames) -> Vec<(&str, &str)> {
        renames
            .iter()
            .map(|(old, new)| (old.as_str(), new.as_str()))
            .collect()
    }

    #[test]
    fn names_follow_every_layer() {
        let temporary = || overlay(vec![rename("a", "b"), rename("b", "c")]);
        // It starts, stays and ends.
        let start = Renames::between(&[], &[], &[temporary()]);
        assert_eq!(names(&start), [("a", "c")]);
        assert!(Renames::between(&[temporary()], &[], &[temporary()]).is_empty());
        let end = Renames::between(&[temporary()], &[], &[]);
        assert_eq!(names(&end), [("c", "a")]);
        // Its end and a change of the file at once.
        let both = Renames::between(&[temporary()], &[rename("a", "z")], &[]);
        assert_eq!(names(&both), [("c", "z")]);
        // Two names exchanged.
        let swap = [rename("a", "t"), rename("b", "a"), rename("t", "b")];
        let swap = Renames::between(&[], &swap, &[]);
        assert_eq!(names(&swap), [("a", "b"), ("b", "a")]);
    }
}
