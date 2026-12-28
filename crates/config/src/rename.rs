//! Renaming a component in place, together with everything that names it.
use crate::{
    ComponentSection, DEFAULT_OUTBOUND_TAGS, Diagnostic, FactoryLookup, PatchOp,
    patch::op_diagnostic,
    source::Document,
    validate::{self, Space},
};
use rivulet_core::tag::Tag;
use serde_json::Value;

/// Sections whose names routes share: none may repeat another's.
const ROUTES: [ComponentSection; 4] = [
    ComponentSection::Nodes,
    ComponentSection::Groups,
    ComponentSection::Endpoints,
    ComponentSection::Subscriptions,
];

/// Why a rename is refused: the operation's field at fault, and where the
/// profile stands in its way.
pub(crate) struct Refusal {
    pub field: &'static str,
    pub path: String,
    pub message: String,
}

fn pointer(section: ComponentSection) -> String {
    format!("/{}", section.key().replace('.', "/"))
}

/// The component's position in its section of `profile`, as a pointer.
fn find(profile: &Value, section: ComponentSection, name: &str) -> Option<String> {
    let list = pointer(section);
    profile
        .pointer(&list)?
        .as_array()?
        .iter()
        .position(|item| item["name"] == name)
        .map(|i| format!("{list}/{i}"))
}

/// Pointers to every string of `profile` that is the name of this component:
/// its own `name` and each reference to it, as validation resolves them, so
/// a field that names components cannot be missed here. Empty when the name
/// stays the same.
pub(crate) fn places(
    profile: &Document,
    section: ComponentSection,
    name: &Tag,
    to: &Tag,
    factories: &dyn FactoryLookup,
) -> Result<Vec<String>, Refusal> {
    let refuse = |field, path: String, message| {
        Err(Refusal {
            field,
            path,
            message,
        })
    };
    let Some(own) = find(&profile.value, section, name.as_str()) else {
        return refuse(
            "name",
            pointer(section),
            format!("there is no '{name}' in {}", section.key()),
        );
    };
    if name == to {
        return Ok(Vec::new());
    }
    let own_section = [section];
    let shared: &[ComponentSection] = if ROUTES.contains(&section) {
        if DEFAULT_OUTBOUND_TAGS.contains(&to.as_str()) {
            return refuse(
                "to",
                format!("{own}/name"),
                format!("'{to}' is a built-in outbound"),
            );
        }
        &ROUTES
    } else {
        &own_section
    };
    if let Some(taken) = shared
        .iter()
        .find_map(|s| find(&profile.value, *s, to.as_str()))
    {
        return refuse(
            "to",
            format!("{taken}/name"),
            format!("the name '{to}' is already used by {taken}"),
        );
    }
    let spaces: &[Space] = match section {
        ComponentSection::Nodes | ComponentSection::Groups | ComponentSection::Endpoints => {
            &[Space::Route]
        }
        // Its group is an outbound, and groups take nodes from it by name.
        ComponentSection::Subscriptions => &[Space::Route, Space::Subscription],
        ComponentSection::RuleSets => &[Space::RuleSet],
        ComponentSection::DnsServers => &[Space::DnsServer],
    };
    let uses = match validate::uses(profile, factories) {
        Ok(uses) => uses,
        Err(issue) => return refuse("name", issue.path, issue.message),
    };
    let mut places = vec![format!("{own}/name")];
    for (space, tag, path) in uses {
        if tag != *name || !spaces.contains(&space) || places.contains(&path) {
            continue;
        }
        if profile.value.pointer(&path).and_then(Value::as_str) != Some(name.as_str()) {
            let message = format!("{path} uses '{name}' in a way a rename cannot follow");
            return refuse("name", path, message);
        }
        places.push(path);
    }
    places.extend(crate::follow::members(
        &profile.value,
        section,
        name.as_str(),
    ));
    Ok(places)
}

/// This machine's settings after `ops`: a renamed endpoint has its identity
/// under the new name. The old name keeps it too, as it does when an
/// endpoint is removed: another profile, an earlier generation or the end of
/// a temporary modification brings that name back.
pub fn patch_device(device: &Value, ops: &[PatchOp]) -> Result<Value, Vec<Diagnostic>> {
    let mut device = device.clone();
    for (i, op) in ops.iter().enumerate() {
        let PatchOp::Rename {
            section: ComponentSection::Endpoints,
            name,
            to,
        } = op
        else {
            continue;
        };
        let identity = |name: &Tag| device["endpoints"].get(name.as_str()).cloned();
        let (own, other) = (identity(name), identity(to));
        if own == other {
            continue;
        }
        if other.is_some() {
            return Err(op_diagnostic(
                ops,
                i,
                "to",
                format!("this device already has other settings for an endpoint named '{to}'"),
            ));
        }
        if let Some(own) = own {
            device["endpoints"][to.as_str()] = own;
        }
    }
    Ok(device)
}
