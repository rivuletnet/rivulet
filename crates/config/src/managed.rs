//! Local source settings and the boundary between device and provider configuration.
use crate::import::ContentError;
use crate::{
    Config, Diagnostic, FactoryLookup,
    import::{Fragment, Item, Preview, Report, Status},
    rules::{self, RemoteRuleSet},
    source::{self, Node},
};
use serde_json::Value;
use std::{fmt, time::Duration};

/// The top-level sections owned by the provider.
pub const SECTIONS: [&str; 7] = [
    "nodes",
    "groups",
    "subscriptions",
    "rules",
    "final",
    "rule_sets",
    "dns",
];

/// Validated settings for fetching the provider's routing configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct Source {
    /// HTTP download settings.
    pub download: RemoteRuleSet,
    /// User agent sent while downloading the profile.
    pub user_agent: String,
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedSource").finish_non_exhaustive()
    }
}

pub(crate) fn read(root: &Node<'_>) -> Option<Source> {
    if !root.has("managed") {
        return None;
    }
    for section in ["outbounds", "subscriptions", "route", "dns"] {
        if root.has(section) {
            root.field(section)
                .error("the provider supplies this section when managed is configured");
        }
    }
    let entry = root.field("managed");
    if !entry.object() {
        return None;
    }
    entry.fields(&["url", "user_agent", "update_interval", "download_detour"]);
    Some(Source {
        download: rules::read_download(&entry, Duration::from_secs(12 * 60 * 60), |field| {
            field.read()
        })?,
        user_agent: crate::subscriptions::read_user_agent(&entry)?,
    })
}

/// Validates the provider sections together with this device's configuration.
pub fn merge(
    text: &str,
    fragment: &Fragment,
    factories: &dyn FactoryLookup,
) -> Result<Config, Vec<Diagnostic>> {
    let text = crate::edit_takeover(text, fragment)?;
    crate::parse_config(&text, factories).map(Config::without_source_lines)
}

/// Validates imported routing sections without letting a retained device
/// endpoint take the place of a foreign direct or reject policy.
pub fn merge_preview(
    text: &str,
    preview: &Preview,
    factories: &dyn FactoryLookup,
) -> Result<Config, Vec<Diagnostic>> {
    let edited = preview.takeover_source(text)?;
    crate::parse_config(&edited, factories).map(Config::without_source_lines)
}

impl Preview {
    /// Writes this provider's effective routing sections into a local configuration.
    pub fn takeover_source(&self, text: &str) -> Result<String, Vec<Diagnostic>> {
        crate::edit_takeover(text, &self.fragment)
    }
}

/// Converts a provider profile with the normal importer. Native JSONC can
/// be used directly when its routing sections validate in the local context.
pub fn convert(
    text: &str,
    local: &str,
    factories: &dyn FactoryLookup,
) -> Result<Preview, ContentError> {
    if text.len() > crate::import::MAX_BYTES {
        return Err(ContentError::TooLarge);
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Ok(doc) = source::parse(text)
        && let Some(object) = doc.value.as_object()
    {
        let clearly_native = object.contains_key("subscriptions")
            || object.contains_key("managed")
            || object
                .get("$schema")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("rivulet"))
            || doc.value.pointer("/route/rule_sets").is_some()
            || (object.contains_key("route")
                && serde_json::from_str::<serde::de::IgnoredAny>(text).is_err());
        let legacy = if object.contains_key("route") || object.contains_key("outbounds") {
            crate::structure::provider_routing(object)
        } else {
            None
        };
        // Check the original keys before extracting routing sections. A
        // future native document must never run with part of it stripped.
        let native = clearly_native
            || object.contains_key("final")
            || object.contains_key("groups")
            || object.contains_key("nodes");
        let unknown: Vec<_> = object
            .keys()
            .filter(|key| {
                !crate::structure::profile::PROFILE_FIELDS.contains(&key.as_str())
                    && !matches!(key.as_str(), "inbounds" | "control")
                    && !(legacy.is_some() && matches!(key.as_str(), "outbounds" | "route"))
            })
            .map(|key| {
                doc.diagnostic(
                    &format!("/{}", key.replace('~', "~0").replace('/', "~1")),
                    "unknown field",
                )
            })
            .collect();
        if !unknown.is_empty() {
            return if native || object.contains_key("format_version") {
                Err(ContentError::Invalid(unknown))
            } else {
                crate::import::parse_foreign(text, factories)
            };
        }
        let candidate = legacy.as_ref().unwrap_or(&doc.value);
        let fragment = fragment(candidate);
        if clearly_native && fragment.is_none() {
            return Err(ContentError::Unfit(Vec::new()));
        }
        if let Some(mut fragment) = fragment {
            if legacy.is_some() {
                crate::structure::prerelease::fragment(&mut fragment);
            }
            let mut skipped = Vec::new();
            if fragment.nodes.iter().any(needs_rewrite) {
                let source = serde_json::to_string(&fragment).expect("routing sections");
                let local = source::parse(local).map_err(|e| ContentError::Invalid(vec![e]))?;
                let (updated, omitted) = provider_nodes(&source, &local.value, factories)
                    .map_err(ContentError::Invalid)?;
                fragment = serde_json::from_str(&updated).expect("routing sections");
                skipped = omitted.into_iter().map(|(_, item)| item).collect();
            }
            if merge(local, &fragment, factories).is_ok() {
                fragment.omit_builtin_declarations();
            } else if !clearly_native {
                return crate::import::parse_foreign(text, factories);
            }
            let items = object
                .keys()
                .map(|key| {
                    let owned = SECTIONS.contains(&key.as_str())
                        || (legacy.is_some() && matches!(key.as_str(), "outbounds" | "route"));
                    let location = format!("/{}", key.replace('~', "~0").replace('/', "~1"));
                    Item {
                        kind: "section".into(),
                        details: (!owned).then(|| {
                            rivulet_core::reason::Reason::import_unsupported(
                                "section".into(),
                                location.clone(),
                            )
                        }),
                        location,
                        name: Some(key.clone()),
                        status: if owned {
                            Status::Converted
                        } else {
                            Status::Skipped
                        },
                        reason: if owned {
                            "native routing section"
                        } else {
                            "only routing sections are imported"
                        }
                        .into(),
                    }
                })
                .chain(skipped)
                .collect();
            return Ok(Preview {
                format: crate::import::Format::Rivulet,
                fragment,
                report: Report {
                    items,
                    geo_rules: Vec::new(),
                },
                name: None,
                userinfo: None,
            });
        }
    }
    crate::import::parse_foreign(text, factories)
}

fn unsupported(node: &Value) -> bool {
    matches!(node["type"].as_str(), Some("direct" | "block")) && node.get("detour").is_some()
}

pub(crate) fn needs_rewrite(node: &Value) -> bool {
    unsupported(node)
        || node["name"]
            .as_str()
            .is_some_and(|n| crate::DEFAULT_OUTBOUND_TAGS.contains(&n) && node["type"] != n)
}

type SkippedNodes = Vec<(usize, Item)>;

/// Change only the provider's own references. A skipped node must not
/// leave its rules pointing to a built-in of the same name.
pub(crate) fn provider_nodes(
    text: &str,
    local: &Value,
    factories: &dyn FactoryLookup,
) -> Result<(String, SkippedNodes), Vec<Diagnostic>> {
    use rivulet_core::tag::Tag;
    let mut doc = source::parse(text).map_err(|e| vec![e])?;
    let Some(nodes) = doc.value["nodes"]
        .as_array()
        .filter(|ns| ns.iter().any(needs_rewrite))
    else {
        return Ok((text.to_owned(), Vec::new()));
    };
    let reserved = ["nodes", "groups", "endpoints", "subscriptions"]
        .into_iter()
        .flat_map(|section| doc.value[section].as_array().into_iter().flatten())
        .chain(local["endpoints"].as_array().into_iter().flatten())
        .filter_map(|item| Tag::new(item["name"].as_str()?).ok());
    let mut tags = crate::subscriptions::Tags::new(reserved);
    // A proxy chain cannot use block as a hop. Drop dependent nodes too,
    // then block any routing references to the unavailable chain.
    let mut dependents = std::collections::BTreeMap::<_, Vec<_>>::new();
    let mut pending = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        if unsupported(node) {
            pending.push(i);
        } else if let Some(via) = node["detour"].as_str() {
            dependents.entry(via).or_default().push(i);
        }
    }
    let mut removed = std::collections::BTreeSet::new();
    while let Some(i) = pending.pop() {
        if removed.insert(i)
            && let Some(name) = nodes[i]["name"].as_str()
            && let Some(chain) = dependents.remove(name)
        {
            pending.extend(chain);
        }
    }
    let mut skipped = Vec::new();
    let mut changes = std::collections::BTreeMap::new();
    for (i, node) in nodes.iter().enumerate() {
        let Some(name) = node["name"].as_str() else {
            continue;
        };
        if removed.contains(&i) {
            let location = format!("/nodes/{i}/detour");
            skipped.push((
                i,
                Item {
                    kind: "node".into(),
                    name: Some(name.into()),
                    status: Status::Skipped,
                    details: Some(rivulet_core::reason::Reason::import_unsupported(
                        "node".into(),
                        location.clone(),
                    )),
                    location,
                    reason:
                        "unsupported or unavailable detour, references to this node are blocked"
                            .into(),
                },
            ));
            changes.insert(name.to_owned(), "block".to_owned());
        } else if needs_rewrite(node) {
            changes.insert(name.to_owned(), tags.allocate(name, None).to_string());
        }
    }
    for (space, tag, path) in crate::validate::uses(&doc, factories).map_err(|e| vec![e])? {
        if space == crate::validate::Space::Route
            && let Some(alias) = changes.get(tag.as_str())
            && let Some(value) = doc.value.pointer_mut(&path)
            && *value == tag.as_str()
        {
            *value = Value::String(alias.clone());
        }
    }
    doc.value["nodes"]
        .as_array_mut()
        .unwrap()
        .retain_mut(|node| {
            if let Some(alias) = node["name"].as_str().and_then(|n| changes.get(n)) {
                if alias == "block" {
                    return false;
                }
                node["name"] = Value::String(alias.clone());
            }
            true
        });
    Ok((doc.value.to_string(), skipped))
}

/// Takes the routing sections from a validated configuration.
pub fn fragment(config: &Value) -> Option<Fragment> {
    let list = |key| match config.get(key) {
        Some(value) => value.as_array().cloned(),
        None => Some(Vec::new()),
    };
    Some(Fragment {
        nodes: list("nodes")?,
        groups: list("groups")?,
        subscriptions: list("subscriptions")?,
        rules: list("rules")?,
        rule_sets: list("rule_sets")?,
        fallback: config.get("final")?.clone(),
        dns: config.get("dns").cloned().unwrap_or_default(),
    })
}
