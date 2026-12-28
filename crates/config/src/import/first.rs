use super::{
    ContentError, Format, Item, Parsed, Preview, Report, SourceKind, Status, has_keys, names,
    parse_source,
};
use crate::{Diagnostic, FactoryLookup, managed, structure, subscriptions};
use rivulet_core::tag::Tag;
use serde_json::{Map, Value, json};

/// A complete, validated profile and its private preview, before installation.
#[derive(serde::Serialize)]
pub struct FirstProfile {
    /// Source to save verbatim, including native JSONC comments.
    pub config_text: String,
    /// Includes the available nodes even when the profile retains a remote subscription.
    pub preview: Preview,
    /// The source had no routing policy, so a selectable default was supplied.
    pub nodes_only: bool,
    /// What to call it, for one from an address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The text is the source's own, which says all it wants to.
    #[serde(skip)]
    whole: bool,
}

/// What of a configuration in use a new one from an address takes over: all
/// that says nothing about routing, such as the endpoints. Of one that
/// follows another device these are the ones added here.
pub fn own_parts(config: &Value) -> Map<String, Value> {
    let routing = |key: &str| {
        managed::SECTIONS.contains(&key) || matches!(key, "managed" | "follow" | "$schema")
    };
    let all = config.as_object().into_iter().flatten();
    all.filter(|(key, _)| !routing(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Why a new configuration cannot take over an endpoint.
#[derive(Debug)]
pub enum Clash {
    /// Something in it has the same name.
    Name(String),
    /// What the endpoint needs is not in it.
    Invalid(Vec<Diagnostic>),
}

fn named<'a>(items: impl IntoIterator<Item = &'a Value>) -> impl Iterator<Item = &'a str> {
    let items = items.into_iter();
    items.filter_map(|item| item["name"].as_str())
}

impl FirstProfile {
    /// Adds `own`, the [`own_parts`] of the configuration in use, to what came
    /// from an address, unless that is a whole configuration with endpoints of
    /// its own.
    pub fn with_own(
        mut self,
        own: Map<String, Value>,
        factories: &dyn FactoryLookup,
    ) -> Result<Self, Clash> {
        if self.whole || own.is_empty() {
            return Ok(self);
        }
        let mut config =
            structure::document(&self.config_text).map_err(|error| Clash::Invalid(vec![error]))?;
        let endpoints = own.get("endpoints").and_then(Value::as_array);
        let taken: Vec<_> = named(endpoints.into_iter().flatten()).collect();
        if self.nodes_only {
            // The names in it are ours to choose.
            config = subscribed(config["subscriptions"][0].take(), &taken);
            let nodes = std::mem::take(&mut self.preview.fragment.nodes);
            self.preview.fragment = managed::fragment(&config).expect("generated sections");
            self.preview.fragment.nodes = nodes;
        } else {
            let theirs = &self.preview.fragment;
            let theirs = theirs.nodes.iter().chain(&theirs.groups);
            let theirs = theirs.chain(&self.preview.fragment.subscriptions);
            if let Some(name) = named(theirs).find(|name| taken.contains(name)) {
                return Err(Clash::Name(name.to_owned()));
            }
        }
        let fields = config.as_object_mut().expect("a configuration");
        fields.extend(own);
        self.config_text = serde_json::to_string_pretty(&config).expect("profile JSON") + "\n";
        let checked = if self.nodes_only {
            crate::parse_config(&self.config_text, factories)
        } else {
            managed::merge_preview(&self.config_text, &self.preview, factories)
        };
        checked.map_err(Clash::Invalid)?;
        Ok(self)
    }
}

/// Where a configuration was downloaded from.
#[derive(Clone, Copy)]
pub struct Remote<'a> {
    /// The address. It may carry credentials.
    pub url: &'a str,
    /// The user agent asked for, when not the default.
    pub user_agent: Option<&'a str>,
    /// What the answer's headers call it.
    pub name: Option<&'a str>,
}

impl std::fmt::Debug for Remote<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote").finish_non_exhaustive()
    }
}

/// What a provider calls what it gave: in the answer's headers, or in the text.
pub fn given_name(header: Option<&str>, text: &str) -> Option<String> {
    header
        .map(str::to_owned)
        .or_else(|| super::written_name(text))
}

impl Remote<'_> {
    /// The provider's name for it, or the host.
    fn name(&self, text: &str) -> String {
        given_name(self.name, text)
            .or_else(|| super::address_name(self.url))
            .unwrap_or_else(|| "Subscription".into())
    }

    /// `value` with the address and how to ask it.
    fn source(&self, mut value: serde_json::Value) -> serde_json::Value {
        value["url"] = json!(self.url);
        if let Some(agent) = self.user_agent {
            value["user_agent"] = json!(agent);
        }
        value
    }
}

impl std::fmt::Debug for FirstProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirstProfile")
            .field("nodes_only", &self.nodes_only)
            .finish_non_exhaustive()
    }
}

/// `message` without what it quotes, which may be a credential; its place
/// says where that is.
fn unquoted(message: &str) -> String {
    let Some(start) = message.find(['\'', '"']) else {
        return message.to_owned();
    };
    let quote = &message[start..=start];
    let end = message.rfind(quote).filter(|end| *end > start);
    let rest = end.map_or(quote, |end| &message[end..]);
    format!("{}…{rest}", &message[..=start])
}

/// Reads a complete configuration in Rivulet's own format; `None` when the
/// text is something else. The text itself is what to keep: the preview has
/// neither its comments nor its endpoints.
pub fn native(
    text: &str,
    factories: &dyn FactoryLookup,
) -> Option<Result<Preview, Vec<Diagnostic>>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut document = structure::document(text).ok()?;
    let ours = has_keys(&document, &["managed", "nodes", "groups", "rule_sets"])
        || (has_keys(&document, &["final", "subscriptions"])
            && !has_keys(
                &document,
                &[
                    "outbounds",
                    "route",
                    "proxies",
                    "proxy-groups",
                    "proxy-providers",
                ],
            ))
        || document["$schema"]
            .as_str()
            .is_some_and(|schema| schema.contains("rivulet"));
    if !ours {
        return None;
    }
    if let Err(mut errors) = crate::parse_config(text, factories) {
        for error in &mut errors {
            error.message = unquoted(&error.message);
        }
        return Some(Err(errors));
    }
    // A managed profile's final policy is unknown until the provider is loaded.
    if document.get("final").is_none() {
        document["final"] = json!("");
    }
    Some(Ok(Preview {
        format: Format::Rivulet,
        fragment: managed::fragment(&document).expect("sections of a valid configuration"),
        report: Report::default(),
        name: None,
        userinfo: None,
    }))
}

/// Prepares an initial configuration. What was downloaded keeps following
/// its address: all of it when it has routing, and the nodes, through a
/// subscription in an ordinary configuration, when it only has those. A
/// configuration that says more than routing, such as endpoints, is kept as
/// it is.
pub fn first_profile(
    text: String,
    remote: Option<Remote<'_>>,
    factories: &dyn FactoryLookup,
) -> Result<FirstProfile, ContentError> {
    if text.len() > super::MAX_BYTES {
        return Err(ContentError::TooLarge);
    }
    let mut first = match remote {
        Some(remote) => match followed(&text, remote, factories)? {
            Some(first) => first,
            None => written(text.clone(), Some(remote), factories)?,
        },
        None => written(text.clone(), None, factories)?,
    };
    if let Some(remote) = remote {
        first.name = Some(remote.name(&text));
        first.preview.name = given_name(remote.name, &text);
    }
    Ok(first)
}

/// A configuration that follows all of what `remote` gave.
fn followed(
    text: &str,
    remote: Remote<'_>,
    factories: &dyn FactoryLookup,
) -> Result<Option<FirstProfile>, ContentError> {
    if let Some(native) = native(text, factories) {
        let document = structure::document(text).expect("native document");
        if has_keys(&document, &["managed", "follow", "endpoints"]) {
            return Ok(None);
        }
        if let Err(errors) = native
            && !document["nodes"]
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(managed::needs_rewrite))
        {
            return Err(ContentError::Invalid(errors));
        }
    } else if !matches!(
        parse_source(text, factories),
        Ok(Parsed {
            kind: SourceKind::Profile,
            ..
        })
    ) {
        return Ok(None);
    }
    let local = json!({"managed": remote.source(json!({}))});
    let config_text = serde_json::to_string_pretty(&local).expect("profile JSON") + "\n";
    let preview = managed::convert(text, &config_text, factories)?;
    managed::merge_preview(&config_text, &preview, factories).map_err(ContentError::Unfit)?;
    crate::parse_config(&config_text, factories).map_err(ContentError::Unfit)?;
    Ok(Some(FirstProfile {
        config_text,
        preview,
        nodes_only: false,
        name: None,
        whole: false,
    }))
}

/// A configuration with what the text has written in it.
fn written(
    text: String,
    remote: Option<Remote<'_>>,
    factories: &dyn FactoryLookup,
) -> Result<FirstProfile, ContentError> {
    if let Some(native) = native(&text, factories) {
        return Ok(FirstProfile {
            preview: native.map_err(ContentError::Invalid)?,
            config_text: text,
            nodes_only: false,
            name: None,
            whole: true,
        });
    }
    let (config_text, preview, nodes_only) = match parse_source(&text, factories) {
        Ok(Parsed {
            preview,
            kind: SourceKind::Profile,
            ..
        }) => {
            let source = preview.takeover_source("{}").map_err(ContentError::Unfit)?;
            (source, preview, false)
        }
        Err(error @ ContentError::NoUsableNodes(_)) => return Err(error),
        // Its nodes at least can be had.
        _ => {
            let (source, preview) = node_profile(&text, remote, factories)?;
            (source, preview, true)
        }
    };
    crate::parse_config(&config_text, factories).map_err(ContentError::Unfit)?;
    Ok(FirstProfile {
        config_text,
        preview,
        nodes_only,
        name: None,
        whole: false,
    })
}

/// How often the group that picks by itself measures all its nodes while in
/// use. A node that stops working has them measured at once, whatever this
/// is, and there may be hundreds of them, on a connection paid by volume.
const MEASURE_EVERY: &str = "10m";

/// The routing for nodes that came with none: everything goes to a group with
/// each node to choose, where the first choice is the one with the lowest
/// latency. `nodes` is what the groups have under `members`, and `free` makes a
/// name one of its own.
fn grouped(nodes: Vec<Value>, mut free: impl FnMut(&str) -> String) -> Value {
    let pick = free(names::PICK);
    // One node needs no measuring, unless more can come.
    if nodes.len() == 1 && nodes[0].is_string() {
        return json!({"groups": [{"name": pick, "members": nodes}], "final": pick});
    }
    let auto = free(names::AUTO);
    let mut all = json!({"name": pick, "members": [auto]});
    let mut fastest = json!({"name": auto, "type": "urltest", "interval": MEASURE_EVERY});
    for group in [&mut all, &mut fastest] {
        match &mut group["members"] {
            Value::Array(first) => first.extend(nodes.iter().cloned()),
            none => *none = json!(nodes),
        }
    }
    json!({"groups": [all, fastest], "final": pick})
}

/// A configuration with the nodes of `source`, whose name and those of its
/// groups get a number when they are `taken`.
fn subscribed(mut source: Value, taken: &[&str]) -> Value {
    let mut used: Vec<String> = Vec::new();
    let mut free = |name: &str| {
        let name = super::free_name(name, |name| {
            taken.contains(&name)
                || crate::DEFAULT_OUTBOUND_TAGS.contains(&name)
                || used.iter().any(|used| used == name)
        });
        used.push(name.clone());
        name
    };
    let name = json!(free(source["name"].as_str().unwrap_or_default()));
    source["name"] = name.clone();
    source["create_group"] = json!(false);
    let mut profile = grouped(vec![json!({"subscription":name})], free);
    profile["subscriptions"] = json!([source]);
    profile
}

fn node_profile(
    text: &str,
    remote: Option<Remote<'_>>,
    factories: &dyn FactoryLookup,
) -> Result<(String, Preview), ContentError> {
    let (mut preview, mut tags) = node_preview(text, factories)?;
    let mut profile = if let Some(remote) = remote {
        let name = subscriptions::Tags::new(None).allocate(&remote.name(text), None);
        let source = remote.source(json!({"type": "remote", "name": name}));
        subscribed(source, &[])
    } else {
        let nodes = preview.fragment.nodes.iter();
        let nodes = nodes.map(|n| n["name"].clone()).collect();
        grouped(nodes, |name| tags.allocate(name, None).to_string())
    };
    let mut fragment = managed::fragment(&profile).expect("generated routing sections");
    fragment.nodes = preview.fragment.nodes;
    preview.fragment = fragment;
    if remote.is_none() {
        profile["nodes"] = json!(preview.fragment.nodes);
    }
    Ok((
        serde_json::to_string_pretty(&profile).expect("profile JSON") + "\n",
        preview,
    ))
}

/// A running client's URL may point to either a policy or a node list.
/// Only the latter may be refreshed by the subscription parser.
pub fn parse_download(text: &str, factories: &dyn FactoryLookup) -> Result<Preview, ContentError> {
    if let Some(native) = native(text, factories) {
        return native.map_err(ContentError::Invalid);
    }
    match parse_source(text, factories) {
        Ok(Parsed {
            preview,
            kind: SourceKind::Profile,
            ..
        }) => Ok(preview),
        Err(error @ ContentError::NoUsableNodes(_)) => Err(error),
        _ => nodes(text, factories),
    }
}

/// The nodes of a text that decides nothing about routing.
pub(super) fn nodes(text: &str, factories: &dyn FactoryLookup) -> Result<Preview, ContentError> {
    node_preview(text, factories).map(|(preview, _)| preview)
}

fn node_preview(
    text: &str,
    factories: &dyn FactoryLookup,
) -> Result<(Preview, subscriptions::Tags), ContentError> {
    // Use the refresh parser for preview, too. Never accept a URL as evidence of valid nodes.
    let imported = subscriptions::parse(text, factories)?;
    if let Some(error) = imported.unusable() {
        return Err(error);
    }
    let mut tags =
        subscriptions::Tags::new(crate::DEFAULT_OUTBOUND_TAGS.map(|s| Tag::new(s).unwrap()));
    let mut nodes = Vec::new();
    for node in imported.nodes {
        let name = tags.allocate(&node.name, None);
        nodes.push(structure::portable_node(node.outbound, name.as_str()));
    }
    // Match the converter's safe fallback until the user chooses a group.
    let mut fragment = managed::fragment(&json!({"final":"block"})).expect("empty fragment");
    fragment.nodes = nodes;
    let items = imported
        .skipped
        .into_iter()
        .map(|skip| Item {
            kind: "node".into(),
            location: format!("/nodes/{}", skip.index - 1),
            name: skip.name,
            status: Status::Skipped,
            reason: skip.example,
            details: skip.details,
        })
        .collect();
    let preview = Preview {
        format: Format::Rivulet,
        fragment,
        report: Report {
            items,
            geo_rules: Vec::new(),
        },
        name: None,
        userinfo: None,
    };
    Ok((preview, tags))
}
