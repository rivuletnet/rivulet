//! Offline conversion of complete third-party configurations.
mod content;
mod dns;
mod first;
mod geo;
mod name;
#[path = "import/names.gen.rs"]
mod names;
mod own;
pub(crate) use content::unreadable;
pub use content::{ContentError, utf8};
pub use first::{
    Clash, FirstProfile, Remote, first_profile, given_name, native, own_parts, parse_download,
};
pub use name::{address_name, free_name, given_interval, hours, served_name, written_name};
pub use own::{Own, Provided, same_routing, stands_for};
mod routing;
mod surge;

use crate::{
    FactoryLookup,
    rules::{HttpUrl, parse_duration},
    subscriptions::{Tags, import as nodes},
};
use aho_corasick::{AhoCorasick, MatchKind};
use rivulet_core::reason::Reason;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    time::Duration,
};

/// Maximum byte size of a configuration before conversion.
pub const MAX_BYTES: usize = 32 << 20;

/// The most members `include-all` gives the groups of a configuration
/// together: each takes every node, so a small file can ask for billions.
const MOST_INCLUDED: usize = 1 << 19;

/// Source of a complete configuration.
#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Input {
    /// Configuration supplied directly.
    Text {
        /// UTF-8 configuration text.
        text: String,
    },
    /// Download the configuration before converting it.
    Url {
        /// HTTP(S) source. It may carry credentials in its path or query.
        url: String,
        /// Optional nonempty ASCII HTTP user agent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_agent: Option<String>,
    },
}

impl JsonSchema for Input {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ConfigImportInput".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        // Describe the mutually exclusive input forms as object constraints so
        // clients can generate one parameters record with named fields.
        Schema::try_from(json!({
            "type": "object",
            "description": "Source of a complete configuration. Provide text or a URL.",
            "properties": {
                "text": {"type": "string", "description": "UTF-8 configuration text."},
                "url": {"type": "string", "description": "HTTP(S) configuration source."},
                "user_agent": {"type": ["string", "null"], "description": "Optional nonempty ASCII HTTP user agent."}
            },
            "additionalProperties": false,
            "if": {"required": ["text"]},
            "then": {"not": {"anyOf": [{"required": ["url"]}, {"required": ["user_agent"]}]}},
            "else": {"required": ["url"]}
        })).expect("configuration import input schema is an object")
    }
}

/// Detected source format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ConfigImportFormat")]
pub enum Format {
    /// Native Rivulet JSONC.
    Rivulet,
    /// Clash or mihomo YAML.
    Clash,
    /// sing-box JSON.
    SingBox,
    /// Surge profile.
    Surge,
}

/// A converted fragment. Each field replaces the corresponding top-level section.
#[derive(Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ConfigImportFragment")]
pub struct Fragment {
    /// Individual proxies and built-in configurations.
    pub nodes: Vec<Value>,
    /// Named groups.
    pub groups: Vec<Value>,
    /// Node sources.
    pub subscriptions: Vec<Value>,
    /// Ordered traffic rules.
    pub rules: Vec<Value>,
    /// Rule-set definitions.
    pub rule_sets: Vec<Value>,
    /// Fallback policy.
    #[serde(rename = "final")]
    #[schemars(with = "String")]
    pub fallback: Value,
    /// DNS servers, ordered rules, final server and fixed hosts.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub dns: Value,
}

/// Result of converting one source item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ConfigImportStatus")]
pub enum Status {
    /// Expressed directly in the target configuration.
    Converted,
    /// Expressed with a changed name, defaults or supported subset.
    Rewritten,
    /// Omitted because it is invalid, unsupported or unavailable.
    Skipped,
    /// A setting of the device or something the kernel does by itself, such
    /// as ports, logging and sniffing: nothing is missing without it.
    Local,
}

/// Location and outcome of one import item.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "ConfigImportItem")]
pub struct Item {
    /// Node, group, subscription, rule, rule set, DNS or other setting.
    pub kind: String,
    /// Source JSON pointer or one-based Surge line number.
    pub location: String,
    /// What the source calls it: a name, or the text of a rule. Without what
    /// may be a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Conversion outcome.
    pub status: Status,
    /// Explanation of the change, or the original comment for a device_comment item.
    pub reason: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Geographic rule requiring the caller to choose a replacement.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "ConfigImportGeoRule")]
pub struct GeoRule {
    /// Source position.
    pub location: String,
    /// Geographic match and original policy, with sensitive text hidden.
    pub rule: String,
    /// Original target policy, with sensitive text hidden.
    pub policy: String,
    /// Reason for skipping the rule.
    pub reason: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Conversion report.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "ConfigImportReport")]
pub struct Report {
    /// Outcomes in conversion order.
    pub items: Vec<Item>,
    /// Rules using an unavailable GeoIP or Geosite database.
    pub geo_rules: Vec<GeoRule>,
}

/// Complete preview. The fragment contains credentials and should be kept private.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[schemars(rename = "ConfigImportPreview")]
pub struct Preview {
    /// Detected input format.
    pub format: Format,
    /// Configuration sections to replace.
    pub fragment: Fragment,
    /// Credential-free report.
    pub report: Report,
    /// What the provider calls it, for one from an address that says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Usage and expiry, for one from an address that says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub userinfo: Option<crate::subscriptions::UserInfo>,
}

impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Input").finish_non_exhaustive()
    }
}

impl Fragment {
    /// The outbound references the converters produce, group members apart
    /// from the rest. DNS rule targets may have identical names in their
    /// own namespace.
    fn outbound_refs(&mut self) -> (Vec<&mut Value>, Vec<&mut Value>) {
        fn items<'a>(object: &'a mut Value, field: &str) -> &'a mut [Value] {
            object
                .get_mut(field)
                .and_then(Value::as_array_mut)
                .map(Vec::as_mut_slice)
                .unwrap_or_default()
        }
        let mut inside = Vec::new();
        let mut rest = vec![&mut self.fallback];
        rest.extend(self.rules.iter_mut().filter_map(|rule| rule.get_mut("to")));
        for outbound in self.nodes.iter_mut().chain(&mut self.groups) {
            let Some(fields) = outbound.as_object_mut() else {
                continue;
            };
            for (key, value) in fields {
                match key.as_str() {
                    "detour" => rest.push(value),
                    "default" => inside.push(value),
                    "members" => inside.extend(value.as_array_mut().into_iter().flatten()),
                    _ => {}
                }
            }
        }
        rest.extend(
            items(&mut self.dns, "servers")
                .iter_mut()
                .filter_map(|server| server.get_mut("detour")),
        );
        rest.extend(
            self.rule_sets
                .iter_mut()
                .chain(&mut self.subscriptions)
                .filter_map(|resource| resource.get_mut("download_detour")),
        );
        (inside, rest)
    }

    pub(crate) fn omit_builtin_declarations(&mut self) {
        self.nodes.retain(|o| {
            !(o.as_object().is_some_and(|fields| fields.len() == 2)
                && o["type"] == o["name"]
                && o["name"]
                    .as_str()
                    .is_some_and(|tag| crate::DEFAULT_OUTBOUND_TAGS.contains(&tag)))
        });
    }
}

impl fmt::Debug for Fragment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fragment").finish_non_exhaustive()
    }
}

impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Preview")
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

type Object = Map<String, Value>;
type Mapped<T> = Result<T, SkipCause>;

/// An import rejection chosen at the source of the error.
struct SkipCause {
    message: Cow<'static, str>,
    details: Details,
}
enum Details {
    /// Made of the item's kind and location.
    Item(fn(String, String) -> Reason),
    Node(Reason),
}
impl SkipCause {
    fn node((reason, example): (crate::subscriptions::SkipReason, String)) -> Self {
        use crate::subscriptions::SkipReason;
        let what = match reason {
            SkipReason::UnsupportedType => "unsupported outbound type",
            SkipReason::UnsupportedField => "unsupported outbound option",
            SkipReason::InvalidField => "invalid outbound settings",
        };
        Self {
            message: format!("{what}: {example}").into(),
            details: Details::Node(reason.details(&example)),
        }
    }
    fn invalid_item(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_invalid_item),
        }
    }
    fn unsupported(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_unsupported),
        }
    }
    fn unavailable(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_unavailable),
        }
    }
    fn duplicate(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_duplicate),
        }
    }
    fn cycle(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_cycle),
        }
    }
    fn unreachable(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_unreachable),
        }
    }
    /// What it is for goes nowhere, instead of on to a rule that is less strict.
    fn blocked(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_blocked),
        }
    }
    fn no_catch_all(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_no_catch_all),
        }
    }
    fn geo_unavailable(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
            details: Details::Item(Reason::import_geo_unavailable),
        }
    }
}

struct Builder<'a> {
    remote: bool,
    factories: &'a dyn FactoryLookup,
    preview: Preview,
    policies: BTreeMap<String, String>,
    sources: BTreeMap<String, String>,
    sets: BTreeMap<String, String>,
    tags: Tags,
    set_tags: Tags,
    dns_tags: Tags,
    secrets: BTreeSet<String>,
    /// The rule sets of GeoIP and Geosite categories, by category.
    geo_sets: BTreeMap<String, String>,
    /// The groups that take every node.
    all: BTreeMap<String, All>,
    /// How many members groups got that way.
    included: usize,
    /// The outbounds of a sing-box profile that stand for its DNS.
    dns_out: BTreeSet<String>,
}

/// How a group takes every node a profile lists.
#[derive(Clone)]
struct All {
    /// How many of its last members it has that way.
    count: usize,
    /// The names it takes.
    include: Option<String>,
    /// The names it does not.
    exclude: Option<String>,
}

impl Builder<'_> {
    fn item(&mut self, kind: &str, location: &str, status: Status, reason: impl Into<String>) {
        self.preview.report.items.push(Item {
            kind: kind.to_owned(),
            location: location.to_owned(),
            name: None,
            status,
            reason: reason.into(),
            details: None,
        });
    }

    fn skip(&mut self, kind: &str, location: &str, cause: SkipCause) {
        self.preview.report.items.push(Item {
            kind: kind.to_owned(),
            location: location.to_owned(),
            name: None,
            status: Status::Skipped,
            reason: cause.message.into(),
            details: Some(match cause.details {
                Details::Item(reason) => reason(kind.into(), location.into()),
                Details::Node(reason) => reason,
            }),
        });
    }

    fn geo(&mut self, location: &str, rule: &str, policy: &str) {
        let reason = "a GeoIP rule set cannot match the source address";
        self.skip("rule", location, SkipCause::geo_unavailable(reason));
        self.preview.report.geo_rules.push(GeoRule {
            location: location.to_owned(),
            rule: rule.to_owned(),
            policy: policy.to_owned(),
            reason: reason.into(),
            details: Some(Reason::import_geo_unavailable(
                "rule".into(),
                location.into(),
            )),
        });
    }

    fn target(&self, name: &str) -> Option<String> {
        if let Some(tag) = self.policies.get(name) {
            return Some(tag.clone());
        }
        match (self.preview.format, name) {
            (Format::Clash | Format::Surge, "DIRECT") => Some("direct".to_owned()),
            (Format::Clash | Format::Surge, "REJECT" | "REJECT-DROP") => Some("block".to_owned()),
            _ => None,
        }
    }

    fn node(&mut self, value: &Value, clash: bool, location: &str, groups: &mut Vec<Group>) {
        let kind = value["type"].as_str().unwrap_or_default();
        let builtin = match kind {
            "direct" | "block" => Some(kind),
            "reject" | "reject-drop" if clash => Some("block"),
            _ => None,
        };
        let mapped = if let Some(kind) = builtin {
            let name_key = if clash { "name" } else { "tag" };
            let via = if clash { "dialer-proxy" } else { "detour" };
            if !self.remote
                && kind == "direct"
                && let Some(hop) = value[via].as_str().filter(|s| !s.trim().is_empty())
                && value.as_object().is_some_and(|fields| {
                    fields.iter().all(|(k, v)| {
                        k == name_key || k == "type" || k == via || nodes::moot(kind, k, v)
                    })
                })
            {
                let group = json!({"type":"select", "name":value[name_key], "proxies":[hop]});
                self.add_group(groups, &group, location.into(), true);
                return;
            }
            let foreign = value.as_object().and_then(|fields| {
                fields.iter().find(|(key, value)| {
                    !(*key == name_key || *key == "type" || nodes::moot(kind, key, value))
                })
            });
            match value[name_key]
                .as_str()
                .filter(|name| !name.trim().is_empty())
            {
                None => Err(SkipCause::invalid_item("missing policy name")),
                Some(_) if foreign.is_some() => Err(SkipCause::unsupported(
                    "unsupported direct or block options",
                )),
                Some(name) => Ok((name.to_owned(), json!({"type": kind}))),
            }
        } else {
            nodes::map_node(value.clone(), clash)
                .and_then(|mapped| nodes::validate_node(mapped, self.factories))
                .map_err(SkipCause::node)
        };
        match mapped {
            Ok((name, outbound)) if !self.policies.contains_key(&name) => {
                let tag = if builtin == Some(name.as_str()) {
                    name.clone()
                } else {
                    self.tags.allocate(&name, None).to_string()
                };
                let outbound = crate::structure::portable_node(outbound, &tag);
                let rewritten = outbound != *value;
                self.policies.insert(name, tag);
                self.preview.fragment.nodes.push(outbound);
                self.item(
                    "node",
                    location,
                    status(rewritten),
                    if rewritten {
                        "mapped outbound settings or tag"
                    } else {
                        "outbound imported"
                    },
                );
            }
            Ok(_) => self.skip(
                "node",
                location,
                SkipCause::duplicate("duplicate policy name"),
            ),
            Err(reason) => self.skip("node", location, reason),
        }
    }

    fn subscription(&mut self, name: &str, entry: &Value, location: &str) -> Option<String> {
        let result =
            (|| {
                if self.sources.contains_key(name) {
                    return Err(SkipCause::duplicate("duplicate node source name"));
                }
                let mut source = resource(entry)?;
                if source["type"] == "remote"
                    && let Some(interval) = entry.get("interval")
                {
                    source["update_interval"] = json!(
                        seconds(interval)
                            .ok_or(SkipCause::invalid_item("invalid update interval"))?
                    );
                }
                if let Some(headers) = entry.get("header") {
                    let headers = headers
                        .as_object()
                        .ok_or(SkipCause::invalid_item("invalid provider headers"))?;
                    let agent = headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"));
                    let value = agent.and_then(|(_, v)| {
                        v.as_str().or_else(|| {
                            let items = v.as_array()?;
                            (items.len() == 1).then(|| items[0].as_str()).flatten()
                        })
                    });
                    if headers.len() != 1
                        || !value.is_some_and(valid_user_agent)
                        || source["type"] != "remote"
                    {
                        return Err(SkipCause::unsupported("unsupported provider headers"));
                    }
                    source["user_agent"] = json!(value);
                }
                let tag = self.tags.allocate(name, None).to_string();
                source["name"] = json!(tag);
                self.preview.fragment.subscriptions.push(source);
                self.sources.insert(name.into(), tag.clone());
                let partial = entry.as_object().unwrap().keys().any(|k| {
                    !matches!(k.as_str(), "type" | "path" | "url" | "interval" | "header")
                        || (k == "interval"
                            && matches!(entry["type"].as_str(), Some("file" | "local")))
                });
                self.item("subscription", location, Status::Rewritten, if partial {
                "mapped node source; provider filters, overrides and health checks are omitted"
            } else {
                "mapped to a node subscription"
            });
                Ok(tag)
            })();
        result
            .map_err(|reason| self.skip("subscription", location, reason))
            .ok()
    }

    fn groups(&mut self, candidates: Vec<Group>) {
        let mut pending = BTreeMap::new();
        let mut dependents = BTreeMap::<String, Vec<usize>>::new();
        let mut counts = vec![0; candidates.len()];
        let mut ready = VecDeque::new();
        for (i, group) in candidates.iter().enumerate() {
            if self.policies.contains_key(&group.name) || pending.contains_key(&group.name) {
                self.skip(
                    "group",
                    &group.at,
                    SkipCause::duplicate("duplicate policy name"),
                );
            } else {
                pending.insert(group.name.clone(), i);
            }
        }
        for &i in pending.values() {
            for member in &candidates[i].members {
                if pending.contains_key(member) {
                    counts[i] += 1;
                    dependents.entry(member.clone()).or_default().push(i);
                }
            }
            if counts[i] == 0 {
                ready.push_back(i);
            }
        }

        let mut outbounds = BTreeMap::new();
        while let Some(i) = ready.pop_front() {
            let group = &candidates[i];
            pending.remove(&group.name);
            if group.original_type == "relay" {
                match self.chain(group) {
                    Ok(()) => self.item(
                        "group",
                        &group.at,
                        Status::Rewritten,
                        "mapped the chain to nodes that connect through each other",
                    ),
                    Err(reason) => self.skip("group", &group.at, reason),
                }
            }
            let members: Vec<_> = group
                .members
                .iter()
                .filter_map(|m| self.target(m))
                .collect();
            let sources: Vec<_> = group
                .sources
                .iter()
                .filter_map(|s| self.sources.get(s).cloned())
                .collect();
            if group.original_type == "relay" {
            } else if members.is_empty() && sources.is_empty() {
                self.skip(
                    "group",
                    &group.at,
                    SkipCause::unavailable("no supported members or subscriptions"),
                );
            } else {
                let mut settings = group.settings.clone();
                let tag = self.tags.allocate(&group.name, None).to_string();
                settings["name"] = json!(tag);
                settings["members"] = json!(members);
                if settings["type"] == "selector" {
                    settings.as_object_mut().unwrap().remove("type");
                }
                let mut reasons = Vec::new();
                if group.settings["type"] != group.original_type || tag != group.name {
                    reasons.push("mapped group type or tag");
                }
                if members.len() != group.members.len() || sources.len() != group.sources.len() {
                    reasons.push("unavailable members or sources omitted");
                } else if group.members.iter().zip(&members).any(|(a, b)| a != b)
                    || group.sources.iter().zip(&sources).any(|(a, b)| a != b)
                {
                    reasons.push("member or source tags rewritten");
                }
                if let Some(default) = &group.default {
                    if let Some(tag) = self.target(default).filter(|t| members.contains(t)) {
                        settings["default"] = json!(tag);
                    } else {
                        reasons.push("unavailable default omitted");
                    }
                }
                if group.options_changed {
                    reasons.push("probe and group options adapted or omitted");
                }
                if group.all > 0 {
                    let pattern = |key: &str| settings[key].as_str().map(str::to_owned);
                    self.all.insert(
                        tag.clone(),
                        All {
                            count: group.all,
                            include: pattern("include"),
                            exclude: pattern("exclude"),
                        },
                    );
                }
                let fields = settings.as_object_mut().expect("group");
                let mut source = json!({});
                for key in ["include", "exclude"] {
                    if let Some(pattern) = fields.remove(key) {
                        source[key] = pattern;
                    }
                }
                let list = settings["members"].as_array_mut().expect("member list");
                for name in sources {
                    source["subscription"] = json!(name);
                    list.push(source.clone());
                }
                let rewritten = !reasons.is_empty();
                self.item(
                    "group",
                    &group.at,
                    status(rewritten),
                    if rewritten {
                        reasons.join("; ")
                    } else {
                        "group imported".into()
                    },
                );
                self.policies.insert(group.name.clone(), tag);
                outbounds.insert(i, settings);
            }
            for i in dependents.remove(&group.name).unwrap_or_default() {
                counts[i] -= 1;
                if counts[i] == 0 {
                    ready.push_back(i);
                }
            }
        }
        for i in pending.into_values() {
            self.skip(
                "group",
                &candidates[i].at,
                SkipCause::cycle("cyclic group dependency"),
            );
        }
        self.preview.fragment.groups.extend(outbounds.into_values());
    }

    /// A copy of each node of a chain, connecting through the one before it.
    /// Traffic leaves by the last, which the chain's name stands for.
    fn chain(&mut self, group: &Group) -> Mapped<()> {
        let unavailable = || SkipCause::unavailable("unavailable member of a chain");
        if !group.sources.is_empty() || group.members.is_empty() {
            return Err(SkipCause::unsupported("unsupported chain members"));
        }
        let members = group.members.iter().map(|name| self.target(name));
        let members = members
            .collect::<Option<Vec<_>>>()
            .ok_or_else(unavailable)?;
        let mut hops = Vec::new();
        for name in &members[1..] {
            let mut nodes = self.preview.fragment.nodes.iter();
            let node = nodes.find(|node| node["name"] == **name);
            // Those over UDP cannot be carried by another.
            let carried = |node: &&Value| {
                node["http_version"] != "h3"
                    && !matches!(
                        node["type"].as_str(),
                        Some("direct" | "block" | "tuic" | "hysteria2" | "tsubasa")
                    )
            };
            let node = node.filter(carried).ok_or_else(|| {
                SkipCause::unsupported("a chain can only go on through TCP nodes")
            })?;
            hops.push(node.clone());
        }
        let mut through = members[0].clone();
        let last = hops.len();
        for (i, mut node) in hops.into_iter().enumerate() {
            let name = if i + 1 == last {
                group.name.clone()
            } else {
                format!("{} {}", group.name, i + 1)
            };
            let tag = self.tags.allocate(&name, None).to_string();
            node["name"] = json!(tag);
            node["detour"] = json!(through);
            self.preview.fragment.nodes.push(node);
            through = tag;
        }
        self.policies.insert(group.name.clone(), through);
        Ok(())
    }

    /// Clash connects directly to what none of its rules match. One that has
    /// a catch-all rule which cannot be read does not mean that.
    fn unmatched_direct(&mut self) {
        self.preview.fragment.fallback = json!("direct");
        self.skip(
            "rule",
            "/rules",
            SkipCause::no_catch_all("no MATCH rule; what no rule matches goes direct"),
        );
        let item = self.preview.report.items.last_mut();
        item.expect("just added").name = Some("rules".into());
    }

    fn finish(&mut self) {
        if self.preview.fragment.fallback.is_null() {
            self.preview.fragment.fallback = json!("block");
            self.skip(
                "rule",
                "/route/final",
                SkipCause::blocked("no final policy; blocked what no rule matches"),
            );
        }
        self.dns_final();
        self.geo_finish();
        self.preview.fragment.omit_builtin_declarations();
        let patterns: BTreeSet<_> = self
            .secrets
            .iter()
            .filter(|s| !s.is_empty())
            .flat_map(|secret| [secret.clone(), secret.replace('~', "~0").replace('/', "~1")])
            .collect();
        let redactor = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(patterns);
        let clean = |value: &str| {
            redactor
                .as_ref()
                .map_or_else(|_| "<redacted>".into(), |redactor| redact(value, redactor))
        };
        for item in &mut self.preview.report.items {
            item.location = clean(&item.location);
            item.name = item
                .name
                .take()
                .map(|name| clean(&name))
                .filter(|name| !name.is_empty() && !name.contains("<redacted>"));
            if let Some(details) = &mut item.details {
                details
                    .params
                    .insert("location".into(), json!(item.location));
            }
        }
        for item in &mut self.preview.report.geo_rules {
            item.location = clean(&item.location);
            if let Some(details) = &mut item.details {
                details
                    .params
                    .insert("location".into(), json!(item.location));
            }
            item.rule = clean(&item.rule);
            item.policy = clean(&item.policy);
            if let Some(details) = &mut item.details {
                details
                    .params
                    .insert("location".into(), json!(item.location));
            }
        }
    }

    /// Notes what the source says that is none of a configuration's business.
    fn local(&mut self, kind: &str, location: &str) {
        self.item(
            kind,
            location,
            Status::Local,
            "left to this device and the kernel",
        );
    }

    fn local_settings(&mut self, path: &str, value: &Value, known: &[&str]) {
        for key in value.as_object().into_iter().flat_map(Map::keys) {
            if !known.contains(&key.as_str()) {
                self.local("setting", &pointer(path, key));
            }
        }
    }

    /// Calls every item what the source calls it.
    fn name_items(&mut self, name: impl Fn(&Item) -> Option<String>) {
        for item in &mut self.preview.report.items {
            item.name = name(item);
        }
    }
}

/// What `source` has at `location` is called: its name, or the text itself.
/// The members of an object are called by their keys.
fn source_name(source: &Value, location: &str) -> Option<String> {
    let (parent, key) = location.rsplit_once('/')?;
    if source.pointer(parent)?.is_object() {
        return Some(key.replace("~1", "/").replace("~0", "~"));
    }
    let value = source.pointer(location)?;
    [value, &value["name"], &value["tag"]]
        .into_iter()
        .find_map(Value::as_str)
        .map(str::to_owned)
}

fn redact(value: &str, redactor: &AhoCorasick) -> String {
    if value.contains("://") || value.contains("~1~1") || value.chars().any(char::is_control) {
        return "<redacted>".into();
    }
    let mut result = String::new();
    let mut end = 0;
    for found in redactor.find_iter(value) {
        result.push_str(&value[end..found.start()]);
        result.push_str("<redacted>");
        end = found.end();
    }
    result.push_str(&value[end..]);
    result
        .split_inclusive(|c: char| !c.is_ascii_hexdigit() && c != '-')
        .map(|part| {
            let candidate = part.trim_end_matches(|c: char| !c.is_ascii_hexdigit() && c != '-');
            if uuid::Uuid::try_parse(candidate).is_ok() {
                format!("<redacted>{}", &part[candidate.len()..])
            } else {
                part.to_owned()
            }
        })
        .collect()
}

fn collect_secrets(value: &Value, output: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "password"
                        | "username"
                        | "uuid"
                        | "psk"
                        | "private_key"
                        | "private-key"
                        | "token"
                        | "auth"
                        | "obfs-password"
                ) && let Some(value) = value.as_str()
                {
                    output.insert(value.into());
                }
                collect_secrets(value, output);
            }
        }
        Value::Array(list) => list.iter().for_each(|v| collect_secrets(v, output)),
        _ => {}
    }
}

fn status(rewritten: bool) -> Status {
    if rewritten {
        Status::Rewritten
    } else {
        Status::Converted
    }
}

fn pointer(path: &str, key: &str) -> String {
    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn strings(value: &Value) -> Mapped<Vec<String>> {
    value
        .as_array()
        .ok_or(SkipCause::invalid_item("expected a list of names"))?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .ok_or(SkipCause::invalid_item("invalid name in list"))
        })
        .collect()
}

fn seconds(value: &Value) -> Option<String> {
    value.as_u64().filter(|&n| n > 0).map(|n| format!("{n}s"))
}

fn duration(value: &Value, minimum: Duration) -> Option<Value> {
    let text = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| seconds(value))?;
    (parse_duration(&text)? >= minimum).then(|| json!(text))
}

/// Validates the optional User-Agent for a configuration download.
pub fn valid_user_agent(agent: &str) -> bool {
    !agent.is_empty() && agent.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
}

fn resource(entry: &Value) -> Mapped<Value> {
    match entry["type"].as_str() {
        Some("http" | "remote") => {
            let url = entry["url"]
                .as_str()
                .ok_or(SkipCause::invalid_item("missing resource URL"))?;
            HttpUrl::parse(url)
                .map_err(|_| SkipCause::invalid_item("invalid HTTP(S) resource URL"))?;
            Ok(json!({"type":"remote","url":url}))
        }
        Some("file" | "local") => {
            let path = entry["path"]
                .as_str()
                .filter(|p| !p.is_empty())
                .ok_or(SkipCause::invalid_item("missing resource path"))?;
            Ok(json!({"type":"local","path":path}))
        }
        _ => Err(SkipCause::unsupported("unsupported resource source type")),
    }
}

struct Group {
    name: String,
    at: String,
    original_type: String,
    members: Vec<String>,
    sources: Vec<String>,
    settings: Value,
    default: Option<String>,
    options_changed: bool,
    /// How many of the last members come from `include-all`.
    all: usize,
}

impl Group {
    fn read(value: &Value, at: String, clash: bool) -> Mapped<Self> {
        let name = value[if clash { "name" } else { "tag" }]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .ok_or(SkipCause::invalid_item("missing group name"))?;
        let original_type = value["type"]
            .as_str()
            .ok_or(SkipCause::invalid_item("missing group type"))?;
        let kind = match original_type {
            "select" | "selector" => "selector",
            // Spreading connections over the members is not offered; using the
            // best of them is as good for who asked for it.
            "url-test" | "urltest" | "load-balance" | "smart" => "urltest",
            "relay" => "relay",
            "fallback" => "fallback",
            _ => return Err(SkipCause::unsupported("unsupported group type")),
        };
        let members_key = if clash { "proxies" } else { "outbounds" };
        let members = value
            .get(members_key)
            .map(strings)
            .transpose()?
            .unwrap_or_default();
        let sources = value
            .get("use")
            .map(strings)
            .transpose()?
            .unwrap_or_default();
        let mut settings = json!({"type":kind});
        let mut options_changed = value.as_object().unwrap().keys().any(|key| {
            !matches!(
                key.as_str(),
                "name"
                    | "tag"
                    | "type"
                    | "proxies"
                    | "outbounds"
                    | "use"
                    | "default"
                    | "interval"
                    | "idle_timeout"
                    | "tolerance"
                    | "filter"
                    | "exclude-filter"
                    | "interrupt_exist_connections"
            )
        });
        for (source, target) in [("filter", "include"), ("exclude-filter", "exclude")] {
            if let Some(pattern) = value.get(source) {
                if !pattern
                    .as_str()
                    .is_some_and(|p| regex::Regex::new(p).is_ok())
                {
                    return Err(SkipCause::invalid_item("invalid group filter"));
                }
                settings[target] = pattern.clone();
                options_changed = true;
            }
        }
        if let Some(interrupt) = value.get("interrupt_exist_connections") {
            settings["connection_policy"] = match interrupt.as_bool() {
                Some(true) => json!("disconnect"),
                Some(false) => json!("preserve"),
                None => return Err(SkipCause::invalid_item("invalid connection switch policy")),
            };
            options_changed = true;
        }
        if kind == "selector"
            && !clash
            && !settings
                .as_object()
                .unwrap()
                .contains_key("connection_policy")
        {
            settings["connection_policy"] = json!("preserve");
            options_changed = true;
        }
        for (key, minimum) in [
            ("interval", Duration::from_secs(30)),
            ("idle_timeout", Duration::from_millis(1)),
        ] {
            if let Some(raw) = value.get(key) {
                if kind != "selector"
                    && let Some(mapped) = duration(raw, minimum)
                {
                    settings[key] = mapped;
                } else {
                    options_changed = true;
                }
                options_changed |= raw.is_number();
            }
        }
        if let Some(value) = value.get("tolerance") {
            if kind == "urltest" && value.is_u64() {
                settings["tolerance"] = json!(format!("{value}ms"));
            } else {
                options_changed = true;
            }
        }
        let default_key = if clash && value.get("default-selected").is_some() {
            options_changed = true;
            "default-selected"
        } else {
            "default"
        };
        let default = value[default_key]
            .as_str()
            .filter(|_| kind == "selector")
            .map(str::to_owned);
        options_changed |= value.get(default_key).is_some() && default.is_none();
        Ok(Self {
            name: name.into(),
            at,
            original_type: original_type.into(),
            members,
            sources,
            settings,
            default,
            options_changed,
            all: 0,
        })
    }
}

/// Converts text without starting an engine, reading files or downloading resources.
/// A list of nodes alone gives those. Errors omit snippets and values that may
/// be credentials.
pub fn parse(text: &str, factories: &dyn FactoryLookup) -> Result<Preview, ContentError> {
    match native(text, factories) {
        Some(native) => native.map_err(ContentError::Invalid),
        None => match parse_source(text, factories) {
            Ok(source) => Ok(source.preview),
            Err(error @ ContentError::NoUsableNodes(_)) => Err(error),
            Err(_) => first::nodes(text, factories),
        },
    }
}

/// Converts the format of another client.
pub(crate) fn parse_foreign(
    text: &str,
    factories: &dyn FactoryLookup,
) -> Result<Preview, ContentError> {
    convert_source(text, factories, true).map(|source| source.preview)
}

/// A converted profile with what the sections no longer tell.
struct Parsed {
    preview: Preview,
    kind: SourceKind,
    /// The groups that take every node.
    all: BTreeMap<String, All>,
}

enum SourceKind {
    NodeList,
    Unrouted,
    Profile,
}

fn parse_source(text: &str, factories: &dyn FactoryLookup) -> Result<Parsed, ContentError> {
    convert_source(text, factories, false)
}

fn convert_source(
    text: &str,
    factories: &dyn FactoryLookup,
    remote: bool,
) -> Result<Parsed, ContentError> {
    if text.len() > MAX_BYTES {
        return Err(ContentError::TooLarge);
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut builder = Builder {
        remote,
        factories,
        preview: Preview {
            format: Format::Clash,
            fragment: Fragment {
                nodes: Vec::new(),
                groups: Vec::new(),
                subscriptions: Vec::new(),
                rules: Vec::new(),
                rule_sets: Vec::new(),
                fallback: Value::Null,
                dns: json!({}),
            },
            report: Report::default(),
            name: None,
            userinfo: None,
        },
        policies: BTreeMap::new(),
        sources: BTreeMap::new(),
        sets: BTreeMap::new(),
        tags: Tags::new(
            crate::DEFAULT_OUTBOUND_TAGS.map(|s| rivulet_core::tag::Tag::new(s).unwrap()),
        ),
        set_tags: Tags::default(),
        dns_tags: Tags::default(),
        secrets: BTreeSet::new(),
        geo_sets: BTreeMap::new(),
        all: BTreeMap::new(),
        included: 0,
        dns_out: BTreeSet::new(),
    };
    let mut node_list = false;
    let mut catch_all = true;
    if surge::is_profile(text) {
        builder.preview.format = Format::Surge;
        surge::convert(&mut builder, text);
        let lines: Vec<_> = text.lines().collect();
        builder.name_items(|item| surge::name(&lines, item));
    } else if let Some(value) = json_document(text)
        && has_keys(
            &value,
            &["outbounds", "route", "inbounds", "endpoints", "dns"],
        )
        && !has_keys(
            &value,
            &[
                "proxies",
                "proxy-groups",
                "proxy-providers",
                "rule-providers",
                "rules",
            ],
        )
    {
        builder.preview.format = Format::SingBox;
        collect_secrets(&value, &mut builder.secrets);
        builder.structured(&value, false);
        node_list = value
            .as_object()
            .is_some_and(|object| object.len() == 1 && object.contains_key("outbounds"))
            && builder.preview.fragment.groups.is_empty()
            && !builder
                .preview
                .report
                .items
                .iter()
                .any(|item| item.kind == "group");
    } else {
        let value: Value = serde_saphyr::from_str(text).map_err(|_| unreadable(text))?;
        if !has_keys(
            &value,
            &[
                "proxies",
                "proxy-groups",
                "proxy-providers",
                "rule-providers",
                "rules",
                "dns",
                "hosts",
                "mixed-port",
                "port",
                "socks-port",
                "listeners",
                "tun",
            ],
        ) {
            return Err(unreadable(text));
        }
        collect_secrets(&value, &mut builder.secrets);
        builder.structured(&value, true);
        node_list = value
            .as_object()
            .is_some_and(|object| object.len() == 1 && object.contains_key("proxies"));
        catch_all = list(&value["rules"])
            .iter()
            .filter_map(Value::as_str)
            .any(|rule| rule.trim_start().starts_with("MATCH"));
    }
    let kind = if node_list {
        SourceKind::NodeList
    } else if builder.preview.fragment.fallback.is_null()
        && builder.preview.fragment.rules.is_empty()
    {
        SourceKind::Unrouted
    } else {
        SourceKind::Profile
    };
    if !catch_all && !node_list {
        builder.unmatched_direct();
    }
    builder.finish();
    let Preview {
        fragment, report, ..
    } = &builder.preview;
    let skipped = report
        .items
        .iter()
        .filter(|item| item.kind == "node" && item.status == Status::Skipped)
        .count();
    let reachable = fragment.nodes.iter().any(|n| !n["server"].is_null());
    if skipped > 0 && !reachable && fragment.subscriptions.is_empty() {
        return Err(ContentError::NoUsableNodes(skipped));
    }
    Ok(Parsed {
        preview: builder.preview,
        kind,
        all: builder.all,
    })
}

/// JSON, which sing-box lets have comments.
fn json_document(text: &str) -> Option<Value> {
    let start = text.trim_start();
    if !start.starts_with(['{', '/']) {
        return None;
    }
    serde_json::from_str(text)
        .ok()
        .or_else(|| crate::structure::document(text).ok())
}

fn has_keys(value: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| value.get(key).is_some())
}

impl Builder<'_> {
    fn array<'a>(&mut self, kind: &str, input: &'a Value, key: &str, path: &str) -> &'a [Value] {
        if let Some(value) = input.get(key)
            && !value.is_array()
            // A key with nothing after it.
            && !value.is_null()
        {
            self.skip(kind, path, SkipCause::invalid_item("expected a list"));
        }
        list(&input[key])
    }
    fn object<'a>(
        &mut self,
        kind: &str,
        input: &'a Value,
        key: &str,
        path: &str,
    ) -> Option<&'a Object> {
        let value = input.get(key).filter(|value| !value.is_null())?;
        if !value.is_object() {
            self.skip(kind, path, SkipCause::invalid_item("expected an object"));
        }
        value.as_object()
    }
    fn structured(&mut self, value: &Value, clash: bool) {
        let mut groups = Vec::new();
        let path = if clash { "/proxies" } else { "/outbounds" };
        for (i, node) in self
            .array("node", value, &path[1..], path)
            .iter()
            .enumerate()
        {
            let at = format!("{path}/{i}");
            if !clash
                && matches!(
                    node["type"].as_str(),
                    Some("selector" | "urltest" | "fallback" | "load-balance" | "relay")
                )
            {
                self.add_group(&mut groups, node, at, clash);
            } else if !clash && node["type"] == "dns" {
                // What older versions send queries to: the kernel answers them.
                self.dns_out.extend(node["tag"].as_str().map(str::to_owned));
                self.local("node", &at);
            } else {
                self.node(node, clash, &at, &mut groups);
            }
        }
        if clash {
            if let Some(providers) =
                self.object("subscription", value, "proxy-providers", "/proxy-providers")
            {
                for (name, provider) in providers {
                    self.subscription(name, provider, &pointer("/proxy-providers", name));
                }
            }
            for (i, group) in self
                .array("group", value, "proxy-groups", "/proxy-groups")
                .iter()
                .enumerate()
            {
                self.add_group(&mut groups, group, format!("/proxy-groups/{i}"), true);
            }
        }
        self.groups(groups);
        if clash {
            self.clash_route(value);
            self.clash_dns(value);
            self.local_settings(
                "",
                value,
                &[
                    "proxies",
                    "proxy-groups",
                    "proxy-providers",
                    "rule-providers",
                    "rules",
                    "dns",
                    "hosts",
                    "geox-url",
                ],
            );
            self.geo_source(value, "geox-url", "/geox-url");
        } else {
            self.sing_route(value);
            self.sing_dns(value);
            for key in ["geoip", "geosite"] {
                self.geo_source(&value["route"], key, &pointer("/route", key));
            }
            for (i, endpoint) in list(&value["endpoints"]).iter().enumerate() {
                let kind = endpoint["type"].as_str().unwrap_or_default();
                let cause = SkipCause::node(nodes::unsupported_type(kind));
                self.skip("node", &format!("/endpoints/{i}"), cause);
            }
            let known = ["outbounds", "endpoints", "route", "dns"];
            self.local_settings("", value, &known);
        }
        self.name_items(|item| source_name(value, &item.location));
    }
    fn too_many_included(&mut self, at: &str) {
        let cause = SkipCause::unsupported("too many groups with every node");
        self.skip("group", at, cause);
    }
    fn add_group(&mut self, groups: &mut Vec<Group>, value: &Value, at: String, clash: bool) {
        match Group::read(value, at.clone(), clash) {
            Ok(mut group) => {
                if clash
                    && has_keys(
                        value,
                        &[
                            "include-all",
                            "include-all-proxies",
                            "include-all-providers",
                        ],
                    )
                {
                    let all = value["include-all"] == true;
                    if all || value["include-all-proxies"] == true {
                        let filter = |key: &str| {
                            group.settings[key]
                                .as_str()
                                .and_then(|v| regex::Regex::new(v).ok())
                        };
                        let include = filter("include");
                        let exclude = filter("exclude");
                        let named: BTreeSet<_> = group.members.iter().cloned().collect();
                        for name in self.policies.keys() {
                            if include.as_ref().is_none_or(|r| r.is_match(name))
                                && exclude.as_ref().is_none_or(|r| !r.is_match(name))
                                && !named.contains(name)
                            {
                                if self.included == MOST_INCLUDED {
                                    return self.too_many_included(&at);
                                }
                                self.included += 1;
                                group.members.push(name.clone());
                                group.all += 1;
                            }
                        }
                    }
                    if all || value["include-all-providers"] == true {
                        self.included += self.sources.len();
                        if self.included > MOST_INCLUDED {
                            self.included = MOST_INCLUDED;
                            return self.too_many_included(&at);
                        }
                        group.sources = self.sources.keys().cloned().collect();
                    }
                }
                groups.push(group);
            }
            Err(reason) => self.skip("group", &at, reason),
        }
    }
}
