use crate::{
    control::{self, ControlSettings},
    latency::{self, LatencyTestSettings},
    rules::{self, Dns, Route},
    source::{self, Diagnostic, Node},
    subscriptions::{self, Import, Subscription},
};
use rivulet_core::{
    component::{ComponentKind, SettingsFactory, ValidatedSettings},
    tag::Tag,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

/// The engine registry's side-effect-free view.
pub trait FactoryLookup {
    /// Whether the host VPN service supplies a TUN interface for this configuration.
    fn platform_vpn(&self) -> bool {
        false
    }

    /// Returns the validator registered for this kind and protocol.
    fn lookup(&self, kind: ComponentKind, protocol: &str) -> Option<&dyn SettingsFactory>;
}
/// Stable address for diff, dependency and patch operations.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct ComponentId {
    /// Component category (outbounds and endpoints still have distinct identities).
    pub kind: ComponentKind,
    /// Name in the category's namespace.
    #[serde(rename = "name")]
    pub tag: Tag,
}
/// Settings available to the engine after successful validation.
#[derive(Debug)]
pub enum ComponentSettings {
    /// Validated by the registered protocol factory.
    Protocol(ValidatedSettings),
    /// A valid shared endpoint awaiting these device settings.
    Unavailable(Vec<String>),
    /// Built-in system dialer.
    Direct,
    /// Built-in rejecting dialer.
    Block,
    /// Built-in selector with ordered members and optional configured default.
    Selector {
        /// Eligible routing targets.
        members: Vec<Tag>,
        /// Explicit selection at initialization.
        default: Option<Tag>,
    },
    /// A group selected by latency or ordered failover.
    AutoGroup {
        /// Eligible routing targets, in configuration order.
        members: Vec<Tag>,
        /// Probe schedule and choice policy.
        settings: AutoGroupSettings,
    },
}
/// Validated settings of an automatic outbound group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoGroupSettings {
    /// Time between probes while in use, before jitter.
    pub interval: Duration,
    /// Inactivity after which probes stop.
    pub idle_timeout: Duration,
    /// Minimum improvement in milliseconds for urltest; absent for fallback.
    pub tolerance: Option<u64>,
}
/// Outbound names supplied when the routing namespace has no declaration for them.
pub const DEFAULT_OUTBOUND_TAGS: [&str; 2] = ["direct", "block"];

/// One validated component, keyed externally by its stable identity.
#[derive(Debug)]
pub struct Component {
    /// Whether this component fills an undeclared built-in outbound name.
    pub implicit: bool,
    /// The node uses its protocol default because the server has no written port.
    pub defaulted_port: bool,
    /// Protocol type from the configuration.
    pub protocol: String,
    /// Configured lower-layer dialer.
    pub detour: Option<Tag>,
    /// Factory-owned or built-in typed settings.
    pub settings: ComponentSettings,
    data: ComponentData,
    /// Files the protocol factory reports the settings use, in its order.
    pub files: Vec<FileUse>,
    /// The protocol factory's notes on the settings
    /// (`SettingsFactory::notes`), at their document positions.
    pub notes: Vec<Diagnostic>,
}

// A component belongs to one immutable execution tree. Only synthetic
// components and groups with expanded membership need a separate object.
enum ComponentData {
    Declared { root: Arc<Value>, path: String },
    Generated(Value),
}

impl ComponentData {
    fn value(&self) -> &Value {
        match self {
            Self::Declared { root, path } => root.pointer(path).expect("validated component path"),
            Self::Generated(value) => value,
        }
    }
}

impl std::fmt::Debug for ComponentData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.value().fmt(f)
    }
}

impl Component {
    /// Effective component object, including opaque protocol fields.
    pub fn raw(&self) -> &Value {
        self.data.value()
    }
}

/// A file a component reads, as its factory reports it through
/// [`SettingsFactory::files`], with where the document configures it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileUse {
    /// The path as configured. A relative path is resolved against the
    /// configuration's base directory by whoever reads the file.
    pub file: PathBuf,
    /// Settings-relative JSON Pointer of the field, as the factory reported it.
    pub field: String,
    /// Source location of the field.
    location: Diagnostic,
}
impl FileUse {
    /// A file configured at `n`, whose field is `field` relative to the
    /// owning section.
    pub(crate) fn at(n: &Node<'_>, file: PathBuf, field: String) -> Self {
        Self {
            location: n.relative_diagnostic("", ""),
            file,
            field,
        }
    }
    /// The document pointer of the field that names the file.
    pub(crate) fn pointer(&self) -> &str {
        &self.location.path
    }
    /// A diagnostic for this file at its field's document pointer and source
    /// position, such as a file that cannot be read.
    pub fn diagnostic(&self, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            message: message.into(),
            ..self.location.clone()
        }
    }
}
/// An immutable validated snapshot with the original structured JSON and dependency graph.
#[derive(Debug)]
pub struct Config {
    lines: Arc<std::collections::HashMap<String, usize>>,
    pub(crate) raw: Arc<Value>,
    profile: Option<Arc<Value>>,
    device: Arc<Value>,
    pointers: Arc<crate::structure::profile::Pointers>,
    pub(crate) components: BTreeMap<ComponentId, Component>,
    pub(crate) deps: BTreeMap<ComponentId, Vec<Edge>>,
    route: Route,
    managed: Option<crate::managed::Source>,
    follow: Option<crate::follow::Source>,
    dns: Dns,
    control: ControlSettings,
    control_files: Vec<FileUse>,
    latency_test: LatencyTestSettings,
    subscriptions: BTreeMap<Tag, Subscription>,
    subscription_nodes: BTreeMap<Tag, Vec<(Tag, u64)>>,
    ungrouped_subscriptions: BTreeMap<Tag, Vec<Tag>>,
    node_names: BTreeMap<Tag, String>,
    original_names: BTreeMap<Tag, String>,
}
impl Config {
    pub(crate) fn without_source_lines(mut self) -> Self {
        self.lines = Default::default();
        self
    }

    /// One-based line of a field in the parsed document.
    pub fn line(&self, path: &str) -> Option<usize> {
        self.lines.get(path).copied()
    }
    /// Full structured configuration, suitable for rebuilding after patching.
    pub fn value(&self) -> &Value {
        self.profile.as_deref().unwrap_or(&self.raw)
    }
    /// Retain the editable document without keeping the execution graph alive.
    pub fn shared_value(&self) -> Arc<Value> {
        self.profile.as_ref().unwrap_or(&self.raw).clone()
    }
    /// Private factory inputs assembled from this profile and machine settings.
    pub fn execution_value(&self) -> &Value {
        &self.raw
    }
    /// Device settings used when validating this generation.
    pub fn device(&self) -> &Value {
        &self.device
    }
    /// Document pointer for a factory input. Device settings have the prefix `/device`.
    pub fn source_pointer(&self, execution_path: &str) -> String {
        self.pointers.source(execution_path)
    }
    /// Validated components, indexed by kind and tag.
    pub fn components(&self) -> &BTreeMap<ComponentId, Component> {
        &self.components
    }
    /// Source of provider-owned routing sections, if this is a local managed document.
    pub fn managed(&self) -> Option<&crate::managed::Source> {
        self.managed.as_ref()
    }
    /// The other device's profile this local document follows.
    pub fn follow(&self) -> Option<&crate::follow::Source> {
        self.follow.as_ref()
    }
    /// Whether this is only the local part of a configuration whose routing
    /// comes from elsewhere and has not been joined with it.
    pub fn awaits_source(&self) -> bool {
        self.managed.is_some() || self.follow.is_some()
    }
    /// Routing and local rule-set definitions.
    pub fn route(&self) -> &Route {
        &self.route
    }
    /// DNS rules, fallback and address strategy.
    pub fn dns(&self) -> &Dns {
        &self.dns
    }
    /// Whether this configuration names DNS servers. Without one the engine
    /// answers by destination; other `dns` settings apply on top of that.
    pub fn has_dns_servers(&self) -> bool {
        self.components
            .keys()
            .any(|id| id.kind == ComponentKind::DnsServer)
    }
    /// Who may operate the daemon and over which transports.
    pub fn control(&self) -> &ControlSettings {
        &self.control
    }
    /// Files the `control` section reads (the HTTP port's certificate and
    /// key), with fields relative to `/control`.
    pub fn control_files(&self) -> &[FileUse] {
        &self.control_files
    }
    /// Configured node subscriptions.
    pub fn subscriptions(&self) -> &BTreeMap<Tag, Subscription> {
        &self.subscriptions
    }
    /// Runtime node tags and fingerprints, in original source order.
    pub fn subscription_nodes(&self) -> &BTreeMap<Tag, Vec<(Tag, u64)>> {
        &self.subscription_nodes
    }
    /// Members in processed order for sources without an implicit selector.
    pub fn ungrouped_subscriptions(&self) -> &BTreeMap<Tag, Vec<Tag>> {
        &self.ungrouped_subscriptions
    }
    /// Display names of subscription nodes by runtime tag.
    pub fn node_names(&self) -> &BTreeMap<Tag, String> {
        &self.node_names
    }
    /// Names of subscription nodes as the source gave them, before any
    /// `rename` step, by runtime tag: what `process` steps match.
    pub fn original_names(&self) -> &BTreeMap<Tag, String> {
        &self.original_names
    }
    /// Address and deadline of manual latency tests.
    pub fn latency_test(&self) -> &LatencyTestSettings {
        &self.latency_test
    }
}
#[derive(Debug)]
pub(crate) struct Edge {
    pub target: ComponentId,
    pub field: String,
    path: String,
    chain: bool,
}
/// A set of names in which each one means one thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Space {
    /// What flows can go to: nodes, groups, endpoints and subscriptions'
    /// own groups. An endpoint is also named as where they arrive.
    Route,
    /// Subscriptions as sources of nodes.
    Subscription,
    RuleSet,
    DnsServer,
}
/// A reference: what is named, and the pointer to the string naming it.
pub(crate) type Use = (Space, Tag, String);

pub(crate) struct Names {
    /// Every reference validation looked up so far.
    uses: RefCell<Vec<Use>>,
    portable: bool,
    deferred_routes: bool,
    tailnets: BTreeSet<Tag>,
    ids: BTreeSet<ComponentId>,
    routes: BTreeMap<Tag, ComponentKind>,
    subscriptions: BTreeMap<Tag, Vec<(String, Tag)>>,
}
impl Names {
    pub fn used(&self, space: Space, tag: &Tag, n: &Node<'_>) {
        self.uses
            .borrow_mut()
            .push((space, tag.clone(), n.path.clone()));
    }
    fn used_component(&self, target: &ComponentId, path: String) {
        let space = match target.kind {
            ComponentKind::Outbound | ComponentKind::Endpoint => Space::Route,
            ComponentKind::DnsServer => Space::DnsServer,
            ComponentKind::RuleSet => Space::RuleSet,
            // A device setting; profiles only use it as an arrival.
            ComponentKind::Inbound => return,
        };
        self.uses
            .borrow_mut()
            .push((space, target.tag.clone(), path));
    }
    pub fn dns_server(&self, n: &Node<'_>) -> Option<Tag> {
        let kind = ComponentKind::DnsServer;
        let tag: Tag = n.read()?;
        self.used(Space::DnsServer, &tag, n);
        if !self.ids.contains(&ComponentId {
            kind,
            tag: tag.clone(),
        }) {
            n.error(unknown(kind, &tag));
        }
        Some(tag)
    }
    pub fn dns_preference(&self, n: &Node<'_>) -> Option<Tag> {
        let tag: Tag = n.read()?;
        if self.tailnets.contains(&tag) {
            self.used(Space::Route, &tag, n);
            Some(tag)
        } else {
            self.dns_server(n)
        }
    }
    /// A tag flows can arrive through: an inbound's or an endpoint's.
    pub fn arrival(&self, n: &Node<'_>) -> Option<Tag> {
        let tag: Tag = n.read()?;
        let known = [ComponentKind::Inbound, ComponentKind::Endpoint]
            .into_iter()
            .any(|kind| {
                self.ids.contains(&ComponentId {
                    kind,
                    tag: tag.clone(),
                })
            });
        if !known && !self.portable {
            n.error(format!("unknown inbound or endpoint '{tag}'"));
        }
        self.used(Space::Route, &tag, n);
        Some(tag)
    }
    pub fn route(&self, n: &Node<'_>) -> Option<Tag> {
        let tag: Tag = n.read()?;
        if !self.deferred_routes && !self.routes.contains_key(&tag) {
            n.error(format!("unknown outbound or endpoint '{tag}'"));
        }
        self.used(Space::Route, &tag, n);
        Some(tag)
    }
    fn route_edge(&self, n: &Node<'_>, base: &Node<'_>, edges: &mut Vec<Edge>) -> Option<Tag> {
        let tag = self.route(n)?;
        if let Some(&kind) = self.routes.get(&tag) {
            edges.push(Edge {
                target: ComponentId {
                    kind,
                    tag: tag.clone(),
                },
                field: n.path[base.path.len()..].into(),
                path: n.path.clone(),
                chain: true,
            });
        }
        Some(tag)
    }
}
/// Diagnostic for a reference to a name that is not configured.
fn unknown(kind: ComponentKind, tag: &Tag) -> String {
    match kind {
        ComponentKind::RuleSet => format!("unknown rule set '{tag}'"),
        _ => format!("unknown {kind:?} reference '{tag}'"),
    }
}

pub(crate) const GROUPS: [(ComponentKind, &str); 4] = [
    (ComponentKind::Inbound, "inbounds"),
    (ComponentKind::Outbound, "outbounds"),
    (ComponentKind::Endpoint, "endpoints"),
    (ComponentKind::DnsServer, "servers"),
];

/// Parses JSONC and validates all independent settings and cross-component constraints.
/// Syntax errors stop parsing; validation errors are collected across the document.
pub fn parse_config(text: &str, factories: &dyn FactoryLookup) -> Result<Config, Vec<Diagnostic>> {
    parse_config_with_device(text, "{}", factories)
}

/// Validate a portable profile with this machine's separate JSONC settings.
pub fn parse_config_with_device(
    text: &str,
    device: &str,
    factories: &dyn FactoryLookup,
) -> Result<Config, Vec<Diagnostic>> {
    use crate::structure::profile::{Projection, diagnostic};
    let profile = source::parse(text).map_err(|e| vec![e])?;
    let mut local = source::parse(device).map_err(|mut e| {
        e.path = format!("/device{}", e.path);
        vec![e]
    })?;
    crate::structure::prerelease::capture(&mut local.value);
    let projection = Projection::build(&profile, &local, factories.platform_vpn())?;
    let remap = |issue: Diagnostic| {
        diagnostic(
            &profile,
            &local,
            &projection.pointers.source(&issue.path),
            &projection.pointers.message(&issue),
        )
    };
    let mut config = validate(
        Arc::new(Value::Object(projection.root)),
        &source::Locations::default(),
        factories,
        &BTreeMap::new(),
        true,
    )
    .map_err(|errors| errors.into_iter().map(remap).collect::<Vec<_>>())?;
    for node in profile.value["nodes"].as_array().into_iter().flatten() {
        if let Some(server) = node["server"].as_str()
            && let Some(name) = node["name"].as_str().and_then(|s| Tag::new(s).ok())
            && let Some(component) = config.components.get_mut(&ComponentId {
                kind: ComponentKind::Outbound,
                tag: name,
            })
        {
            component.defaulted_port = !crate::structure::has_explicit_port(server);
        }
    }
    for component in config.components.values_mut() {
        for note in &mut component.notes {
            *note = remap(note.clone());
        }
        for file in &mut component.files {
            file.location = remap(file.location.clone());
        }
    }
    for file in &mut config.control_files {
        file.location = remap(file.location.clone());
    }
    config.pointers = projection.pointers.into();
    let mut lines = profile.locations.into_lines();
    lines.extend(
        local
            .locations
            .into_lines()
            .into_iter()
            .map(|(p, l)| (format!("/device{p}"), l)),
    );
    config.lines = lines.into();
    config.profile = Some(profile.value.into());
    config.device = local.value.into();
    Ok(config)
}

pub(crate) fn parse_legacy(
    text: &str,
    factories: &dyn FactoryLookup,
) -> Result<Config, Vec<Diagnostic>> {
    let doc = source::parse(text).map_err(|e| vec![e])?;
    let mut config = validate(
        Arc::new(doc.value),
        &doc.locations,
        factories,
        &BTreeMap::new(),
        false,
    )?;
    config.lines = doc.locations.into_lines().into();
    Ok(config)
}

/// Resolves downloaded nodes and group membership while keeping the source
/// value unchanged. Imports must have passed the same factories' validation.
pub fn resolve_subscriptions(
    config: &Config,
    factories: &dyn FactoryLookup,
    imports: &BTreeMap<Tag, &Import>,
) -> Result<Config, Vec<Diagnostic>> {
    let mut resolved = validate(
        config.raw.clone(),
        &source::Locations::default(),
        factories,
        imports,
        config.profile.is_some(),
    )?;
    resolved.profile.clone_from(&config.profile);
    resolved.device.clone_from(&config.device);
    resolved.pointers.clone_from(&config.pointers);
    resolved.lines.clone_from(&config.lines);
    for (id, component) in &mut resolved.components {
        if let Some(source) = config.components.get(id) {
            // Static fields still point to their positions in the original JSONC.
            component.files.clone_from(&source.files);
            component.notes.clone_from(&source.notes);
            component.defaulted_port = source.defaulted_port;
        }
    }
    Ok(resolved)
}

/// Every reference in `profile`, by pointers into it. Only a document too
/// malformed to look at is an error; other problems are left to validation.
pub(crate) fn uses(
    profile: &source::Document,
    factories: &dyn FactoryLookup,
) -> Result<Vec<Use>, Diagnostic> {
    let device = source::parse("{}").expect("empty settings");
    let projection = crate::structure::profile::Projection::build(profile, &device, false)
        .map_err(|issues| issues.into_iter().next().expect("a problem"))?;
    let (_, mut uses) = inspect(
        Arc::new(Value::Object(projection.root)),
        &source::Locations::default(),
        factories,
        &BTreeMap::new(),
        true,
    );
    for (_, _, path) in &mut uses {
        *path = projection.pointers.source(path);
    }
    Ok(uses)
}

fn validate(
    execution: Arc<Value>,
    doc: &source::Locations,
    factories: &dyn FactoryLookup,
    imports: &BTreeMap<Tag, &Import>,
    portable: bool,
) -> Result<Config, Vec<Diagnostic>> {
    inspect(execution, doc, factories, imports, portable).0
}

fn inspect(
    execution: Arc<Value>,
    doc: &source::Locations,
    factories: &dyn FactoryLookup,
    imports: &BTreeMap<Tag, &Import>,
    portable: bool,
) -> (Result<Config, Vec<Diagnostic>>, Vec<Use>) {
    let errors = RefCell::new(Vec::new());
    let root = doc.root(&execution, &errors);
    root.object();
    // Alone: what a hidden value breaks besides says nothing more.
    crate::secrets::refuse_placeholders(&root);
    if !errors.borrow().is_empty() {
        return (Err(errors.take()), Vec::new());
    }
    // `$schema` names the JSON Schema for editors and is ignored.
    root.fields(&[
        "$schema",
        "inbounds",
        "outbounds",
        "endpoints",
        "route",
        "dns",
        "control",
        "latency_test",
        "subscriptions",
        "managed",
        "follow",
    ]);
    let managed = crate::managed::read(&root);
    let follow = crate::follow::read(&root);
    let (mut names, entries) = inventory(&root);
    names.portable = portable;
    if let Some(source) = &managed
        && let Some(detour) = &source.download.download_detour
    {
        let field = root.field("managed").field("download_detour");
        names.used(Space::Route, detour, &field);
    }
    let entries_sub = root
        .array_field("subscriptions")
        .into_iter()
        .filter(Node::object)
        .collect::<Vec<_>>();
    let mut ungrouped_subscriptions = BTreeMap::new();
    let mut unprefixed = BTreeSet::new();
    for entry in &entries_sub {
        if let Some(tag) = entry.field("tag").read::<Tag>() {
            let grouped = !entry.has("create_group")
                || entry.field("create_group").read::<bool>().unwrap_or(true);
            if grouped && DEFAULT_OUTBOUND_TAGS.contains(&tag.as_str()) {
                reserved_name(entry, &tag);
            }
            // Reserve the source name even when it cannot be used as an outbound.
            if names.routes.contains_key(&tag)
                || names.subscriptions.contains_key(&tag)
                || (!grouped && DEFAULT_OUTBOUND_TAGS.contains(&tag.as_str()))
            {
                entry
                    .field("tag")
                    .error("duplicate tag in component namespace");
            }
            if grouped {
                let kind = ComponentKind::Outbound;
                names.routes.insert(tag.clone(), kind);
                names.ids.insert(ComponentId {
                    kind,
                    tag: tag.clone(),
                });
            } else {
                ungrouped_subscriptions.insert(tag.clone(), Vec::new());
            }
            if entry.has("prefix") && entry.field("prefix").read::<bool>() == Some(false) {
                unprefixed.insert(tag.clone());
            }
            names.subscriptions.insert(tag, Vec::new());
        }
    }
    let mut components = BTreeMap::new();
    for name in DEFAULT_OUTBOUND_TAGS {
        let tag = Tag::new(name).expect("valid built-in tag");
        if names.routes.contains_key(&tag) {
            continue;
        }
        let kind = ComponentKind::Outbound;
        names.routes.insert(tag.clone(), kind);
        let id = ComponentId { kind, tag };
        names.ids.insert(id.clone());
        components.insert(
            id,
            Component {
                implicit: true,
                defaulted_port: false,
                protocol: name.into(),
                detour: None,
                settings: if name == "direct" {
                    ComponentSettings::Direct
                } else {
                    ComponentSettings::Block
                },
                data: ComponentData::Generated(serde_json::json!({"type":name,"tag":name})),
                files: Vec::new(),
                notes: Vec::new(),
            },
        );
    }
    let subscriptions = subscriptions::read(&entries_sub, &names);
    let rule_sets = rules::sets(&root.field("route"), &names);
    names.ids.extend(rule_sets.keys().map(|tag| ComponentId {
        kind: ComponentKind::RuleSet,
        tag: tag.clone(),
    }));
    let mut deps = BTreeMap::new();
    let mut tags = subscriptions::Tags::new(
        names
            .routes
            .keys()
            .chain(ungrouped_subscriptions.keys())
            .cloned(),
    );
    let mut subscription_nodes = BTreeMap::new();
    let mut node_names = BTreeMap::new();
    let mut original_names = BTreeMap::new();
    // Nodes that keep their own names get them before a prefixed name could.
    let mut sources: Vec<_> = names.subscriptions.iter_mut().collect();
    sources.sort_by_key(|(tag, _)| !unprefixed.contains(*tag));
    for (tag, members) in sources {
        let mut fingerprints = Vec::new();
        for node in imports
            .get(tag)
            .into_iter()
            .flat_map(|import| &import.nodes)
        {
            let node_tag = tags.allocate(&node.name, (!unprefixed.contains(tag)).then_some(tag));
            let id = ComponentId {
                kind: ComponentKind::Outbound,
                tag: node_tag.clone(),
            };
            let mut raw = node.outbound.clone();
            let protocol = raw["type"]
                .as_str()
                .expect("validated subscription protocol")
                .to_owned();
            let mut fields = node
                .outbound
                .as_object()
                .expect("validated subscription node")
                .clone();
            fields.remove("type");
            let settings = factories
                .lookup(id.kind, &protocol)
                .and_then(|factory| factory.validate(&Value::Object(fields)).ok());
            let Some(settings) = settings else {
                root.field("subscriptions")
                    .error("subscription node did not pass validation");
                continue;
            };
            raw["tag"] = serde_json::json!(node_tag);
            components.insert(
                id,
                Component {
                    implicit: false,
                    defaulted_port: false,
                    protocol,
                    detour: None,
                    settings: ComponentSettings::Protocol(settings),
                    data: ComponentData::Generated(raw),
                    files: Vec::new(),
                    notes: Vec::new(),
                },
            );
            members.push((node.original_name().to_owned(), node_tag.clone()));
            node_names.insert(node_tag.clone(), node.name.clone());
            original_names.insert(node_tag.clone(), node.original_name().to_owned());
            fingerprints.push((node.source_index(), node_tag, node.fingerprint()));
        }
        let members = members
            .iter()
            .map(|(_, tag)| tag.clone())
            .collect::<Vec<_>>();
        if let Some(source) = ungrouped_subscriptions.get_mut(tag) {
            *source = members;
        } else {
            let id = ComponentId {
                kind: ComponentKind::Outbound,
                tag: tag.clone(),
            };
            let raw = serde_json::json!({"type":"selector","tag":tag,"outbounds":members});
            components.insert(
                id,
                Component {
                    implicit: false,
                    defaulted_port: false,
                    protocol: "selector".into(),
                    detour: None,
                    settings: ComponentSettings::Selector {
                        members,
                        default: None,
                    },
                    data: ComponentData::Generated(raw),
                    files: Vec::new(),
                    notes: Vec::new(),
                },
            );
        }
        fingerprints.sort_unstable_by_key(|(index, _, _)| *index);
        subscription_nodes.insert(
            tag.clone(),
            fingerprints
                .into_iter()
                .map(|(_, tag, fingerprint)| (tag, fingerprint))
                .collect(),
        );
    }
    for (kind, tag, n) in entries {
        let mut edges = Vec::new();
        if kind == ComponentKind::DnsServer && n.has("via") {
            n.field("via").error("use detour for the next hop");
        }
        let Some(protocol) = n.field("type").read::<String>() else {
            continue;
        };
        // Inbounds accept flows, `block` refuses them, a selector hands
        // them to its member, FakeIP answers locally and a DNS group asks
        // its members. QUIC and Tsubasa clients use the physical UDP egress.
        let detour = if !n.has("detour") {
            None
        } else if kind == ComponentKind::Outbound
            && ((matches!(protocol.as_str(), "naive" | "trusttunnel") && n.value["quic"] == true)
                || (protocol == "masque" && n.value["quic"] != false))
        {
            n.field("detour")
                .error("HTTP/3 needs direct UDP access, set http_version to h2 to use detour");
            None
        } else if kind == ComponentKind::Outbound && matches!(protocol.as_str(), "direct" | "block")
        {
            n.field("detour")
                .error("unknown field 'detour' on direct or block. To use another hop, route to the node or group itself");
            None
        } else if kind == ComponentKind::Inbound
            || (kind == ComponentKind::Outbound
                && matches!(
                    protocol.as_str(),
                    "selector" | "urltest" | "fallback" | "hysteria2" | "tuic" | "tsubasa"
                ))
            || (kind == ComponentKind::DnsServer && matches!(protocol.as_str(), "fakeip" | "group"))
        {
            n.field("detour").error("unknown field");
            None
        } else {
            names.route_edge(&n.field("detour"), &n, &mut edges)
        };
        let mut reported = Reported::default();
        let settings = component_settings(
            kind,
            &protocol,
            &n,
            factories,
            &names,
            &mut edges,
            &mut reported,
        );
        let Reported { files, notes } = reported;
        if let Some(tag) = tag {
            let id = ComponentId { kind, tag };
            deps.insert(id.clone(), edges);
            if let Some(settings) = settings {
                let data = if n
                    .array_field("outbounds")
                    .iter()
                    .any(|m| m.value.is_object())
                    && let ComponentSettings::Selector { members, .. }
                    | ComponentSettings::AutoGroup { members, .. } = &settings
                {
                    let mut raw = n.value.clone();
                    raw["outbounds"] = serde_json::json!(members);
                    ComponentData::Generated(raw)
                } else {
                    ComponentData::Declared {
                        root: execution.clone(),
                        path: n.path,
                    }
                };
                components.insert(
                    id,
                    Component {
                        implicit: false,
                        defaulted_port: false,
                        protocol,
                        detour,
                        settings,
                        data,
                        files,
                        notes,
                    },
                );
            }
        }
    }
    let (route, dns) = rules::policies(&root, &names, rule_sets);
    let (control, control_files) = control::settings(&root);
    let latency_test = latency::settings(&root);
    let mut errors = errors.into_inner();
    for (id, edges) in &deps {
        let Some(source) = components.get(id) else {
            continue;
        };
        let node = id.kind == ComponentKind::Outbound
            && matches!(source.settings, ComponentSettings::Protocol(_));
        if node || (id.kind == ComponentKind::Endpoint && source.protocol == "wireguard") {
            for edge in edges.iter().filter(|edge| edge.field == "/detour") {
                if let Some(dest) = components.get(&edge.target) {
                    let allowed = matches!(dest.settings, ComponentSettings::Direct)
                        || (edge.target.kind == ComponentKind::Outbound
                            && matches!(dest.settings, ComponentSettings::Protocol(_)))
                        || (edge.target.kind == ComponentKind::Endpoint
                            && dest.protocol == "wireguard");
                    if !allowed {
                        errors.push(doc.diagnostic(
                            &edge.path,
                            "a proxy chain can only target a node or direct",
                        ));
                    }
                }
            }
        }
    }
    validate_cycles(&deps, doc, &mut errors);
    let result = if errors.is_empty() {
        Ok(Config {
            lines: Default::default(),
            raw: execution,
            profile: None,
            device: serde_json::json!({}).into(),
            pointers: Default::default(),
            components,
            deps,
            route,
            managed,
            follow,
            dns,
            control,
            control_files,
            latency_test,
            subscriptions,
            subscription_nodes,
            ungrouped_subscriptions,
            node_names,
            original_names,
        })
    } else {
        crate::secrets::hide_quoted(&execution, &mut errors);
        Err(errors)
    };
    (result, names.uses.into_inner())
}

fn reserved_name(node: &Node<'_>, tag: &Tag) {
    node.field("tag").error(format!(
        "'{tag}' is reserved for a node of type '{tag}'. Choose another name"
    ));
}

fn inventory<'a>(root: &Node<'a>) -> (Names, Vec<(ComponentKind, Option<Tag>, Node<'a>)>) {
    let mut names = Names {
        uses: Default::default(),
        portable: false,
        deferred_routes: root.has("managed") || root.has("follow"),
        tailnets: Default::default(),
        ids: Default::default(),
        routes: Default::default(),
        subscriptions: Default::default(),
    };
    let mut entries = Vec::new();
    for (kind, key) in GROUPS {
        let parent = if kind == ComponentKind::DnsServer {
            root.field("dns")
        } else {
            root.clone()
        };
        for n in parent.array_field(key) {
            if !n.object() {
                continue;
            }
            let tag = n.field("tag").read::<Tag>();
            if let Some(tag) = &tag {
                if matches!(kind, ComponentKind::Outbound | ComponentKind::Endpoint)
                    && DEFAULT_OUTBOUND_TAGS.contains(&tag.as_str())
                    && (kind != ComponentKind::Outbound || n.value["type"] != tag.as_str())
                {
                    reserved_name(&n, tag);
                }
                if kind == ComponentKind::Endpoint && n.value["type"] == "tailscale" {
                    names.tailnets.insert(tag.clone());
                }
                let unique = names.ids.insert(ComponentId {
                    kind,
                    tag: tag.clone(),
                });
                let route_collision =
                    matches!(kind, ComponentKind::Outbound | ComponentKind::Endpoint)
                        && names.routes.insert(tag.clone(), kind).is_some();
                if !unique || route_collision {
                    n.field("tag").error("duplicate tag in component namespace");
                }
            }
            entries.push((kind, tag, n));
        }
    }
    (names, entries)
}
fn validate_cycles(
    deps: &BTreeMap<ComponentId, Vec<Edge>>,
    doc: &source::Locations,
    errors: &mut Vec<Diagnostic>,
) {
    // Iterative depth-first walk: configuration chains can be longer than the call stack.
    let mut finished = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    for id in deps.keys() {
        if finished.contains(id) {
            continue;
        }
        let mut stack = vec![(id, 0)];
        visiting.insert(id);
        while let Some((id, next)) = stack.last_mut() {
            if let Some(edge) = deps.get(id).and_then(|v| v.get(*next)) {
                *next += 1;
                if !edge.chain || finished.contains(&edge.target) {
                    continue;
                }
                if visiting.insert(&edge.target) {
                    stack.push((&edge.target, 0));
                } else {
                    errors.push(doc.diagnostic(&edge.path, "cyclic selector or detour reference"));
                }
            } else {
                let (done, _) = stack.pop().unwrap();
                visiting.remove(done);
                finished.insert(done);
            }
        }
    }
}

/// What a component's factory reports about valid settings.
#[derive(Default)]
struct Reported {
    files: Vec<FileUse>,
    notes: Vec<Diagnostic>,
}

fn component_settings(
    kind: ComponentKind,
    protocol: &str,
    n: &Node<'_>,
    factories: &dyn FactoryLookup,
    names: &Names,
    edges: &mut Vec<Edge>,
    reported: &mut Reported,
) -> Option<ComponentSettings> {
    match (kind, protocol) {
        (ComponentKind::Outbound, "direct" | "block") => {
            // Report detour only once, with the routing suggestion above.
            n.fields(&["type", "tag", "detour"]);
            Some(if protocol == "direct" {
                ComponentSettings::Direct
            } else {
                ComponentSettings::Block
            })
        }
        (ComponentKind::Outbound, "selector" | "urltest" | "fallback") => {
            group_settings(protocol, n, names, edges)
        }
        _ => {
            let factory = factories.lookup(kind, protocol).or_else(|| {
                n.field("type").error(format!("unknown {kind:?} type"));
                None
            })?;
            protocol_settings(factory, n, names, edges, reported)
        }
    }
}

fn group_settings(
    protocol: &str,
    n: &Node<'_>,
    names: &Names,
    edges: &mut Vec<Edge>,
) -> Option<ComponentSettings> {
    let mut fields = vec!["type", "tag", "outbounds", "connection_policy", "detour"];
    if protocol == "selector" {
        fields.push("default");
    } else {
        fields.extend(["interval", "idle_timeout"]);
        if protocol == "urltest" {
            fields.push("tolerance");
        }
    }
    n.fields(&fields);
    if n.has("connection_policy") {
        n.field("connection_policy")
            .read::<SelectorConnectionPolicy>();
    }
    let mut members: Vec<Tag> = Vec::new();
    // Whether a member stands for nodes of a subscription.
    let mut dynamic = false;
    for member in n.array_field("outbounds") {
        if !member.value.is_object() {
            members.extend(names.route_edge(&member, n, edges));
            continue;
        }
        dynamic = true;
        let nodes = subscription_members(&member, names);
        if nodes.is_empty() {
            // What comes next, `direct` perhaps, must not take the place of
            // nodes that are missing.
            members.push(Tag::new("block").expect("valid built-in tag"));
        }
        members.extend(nodes);
    }
    if dynamic {
        let mut seen = BTreeSet::new();
        members.retain(|tag| seen.insert(tag.clone()));
    }
    if members.is_empty() && !dynamic {
        n.field("outbounds")
            .error(format!("{protocol} needs at least one member"));
    }
    if protocol == "selector" {
        let field = n.field("default");
        let default = if !n.has("default") {
            None
        } else if dynamic
            && let Some(tag) = field.read::<Tag>()
            && !names.routes.contains_key(&tag)
        {
            // A node of the subscription, which it may stop having.
            members.contains(&tag).then_some(tag)
        } else {
            names.route(&field)
        };
        if default.as_ref().is_some_and(|t| !members.contains(t)) {
            field.error("selector default must be a member");
        }
        return Some(ComponentSettings::Selector { members, default });
    }
    let duration = |name, default, minimum, error| {
        if !n.has(name) {
            return Some(default);
        }
        let field = n.field(name);
        let parsed = rules::parse_duration(&field.read::<String>()?).filter(|d| *d >= minimum);
        if parsed.is_none() {
            field.error(error);
        }
        parsed
    };
    let settings = AutoGroupSettings {
        interval: duration(
            "interval",
            Duration::from_secs(180),
            Duration::from_secs(30),
            "expected a duration of at least 30s",
        )?,
        idle_timeout: duration(
            "idle_timeout",
            Duration::from_secs(1800),
            Duration::from_millis(1),
            "expected a positive duration",
        )?,
        tolerance: if protocol != "urltest" {
            None
        } else if n.has("tolerance") {
            let field = n.field("tolerance");
            let millis = rules::parse_duration(&field.read::<String>()?)
                .and_then(|d| u64::try_from(d.as_millis()).ok());
            if millis.is_none() {
                field.error("expected a duration such as 50ms");
            }
            Some(millis?)
        } else {
            Some(50)
        },
    };
    Some(ComponentSettings::AutoGroup { members, settings })
}

/// The `include` and `exclude` patterns over the names nodes have in their
/// subscription.
struct NameFilter {
    include: Option<regex::Regex>,
    exclude: Option<regex::Regex>,
}
impl NameFilter {
    fn read(n: &Node<'_>) -> Self {
        let pattern = |key| {
            if !n.has(key) {
                return None;
            }
            let field = n.field(key);
            regex::Regex::new(&field.read::<String>()?)
                .map_err(|e| field.error(e.to_string()))
                .ok()
        };
        Self {
            include: pattern("include"),
            exclude: pattern("exclude"),
        }
    }
    fn keeps(&self, name: &str) -> bool {
        self.include.as_ref().is_none_or(|re| re.is_match(name))
            && self.exclude.as_ref().is_none_or(|re| !re.is_match(name))
    }
}

/// The nodes a group member such as `{"subscription": "feed", "include":
/// "HK"}` stands for, in its place among the other members.
fn subscription_members(member: &Node<'_>, names: &Names) -> Vec<Tag> {
    member.fields(&["subscription", "include", "exclude", "sort"]);
    let source = member.field("subscription");
    let filter = NameFilter::read(member);
    let sort = member
        .has("sort")
        .then(|| member.field("sort").read::<subscriptions::SortOrder>())
        .flatten();
    let Some(tag) = source.read::<Tag>() else {
        return Vec::new();
    };
    names.used(Space::Subscription, &tag, &source);
    let Some(nodes) = names.subscriptions.get(&tag) else {
        source.error(format!("unknown subscription '{tag}'"));
        return Vec::new();
    };
    let mut nodes: Vec<_> = nodes
        .iter()
        .filter(|(name, _)| filter.keeps(name))
        .collect();
    if sort == Some(subscriptions::SortOrder::Name) {
        nodes.sort_by(|a, b| a.0.cmp(&b.0));
    }
    nodes.into_iter().map(|(_, tag)| tag.clone()).collect()
}

fn protocol_settings(
    factory: &dyn SettingsFactory,
    n: &Node<'_>,
    names: &Names,
    edges: &mut Vec<Edge>,
    reported: &mut Reported,
) -> Option<ComponentSettings> {
    let mut settings = n.value.as_object()?.clone();
    for key in ["type", "tag", "detour"] {
        settings.remove(key);
    }
    let validated = match factory.validate(&Value::Object(settings)) {
        Ok(settings) => settings,
        Err(errors) => {
            let missing: Vec<_> = ["private_key", "address"]
                .into_iter()
                .filter(|field| {
                    names.portable && factory.type_name() == "wireguard" && !n.has(field)
                })
                .map(str::to_owned)
                .collect();
            if !errors.is_empty()
                && errors.iter().all(|e| {
                    missing
                        .iter()
                        .any(|key| e.path.strip_prefix('/') == Some(key.as_str()))
                })
            {
                return Some(ComponentSettings::Unavailable(missing));
            }
            if errors.is_empty() {
                n.error("factory rejected settings");
            }
            for e in errors {
                n.relative_error(&e.path, e.message);
            }
            return None;
        }
    };
    for reference in factory.references(&validated) {
        let target = ComponentId {
            kind: reference.kind,
            tag: reference.tag,
        };
        if !names.ids.contains(&target) {
            n.relative_error(&reference.path, unknown(target.kind, &target.tag));
        }
        names.used_component(&target, format!("{}{}", n.path, reference.path));
        edges.push(Edge {
            target,
            path: format!("{}{}", n.path, reference.path),
            field: reference.path,
            chain: false,
        });
    }
    reported
        .files
        .extend(factory.files(&validated).into_iter().map(|f| FileUse {
            location: n.relative_diagnostic(&f.path, ""),
            file: f.file,
            field: f.path,
        }));
    reported.notes.extend(
        factory
            .notes(&validated)
            .into_iter()
            .map(|note| n.relative_diagnostic(&note.path, note.message)),
    );
    Some(ComponentSettings::Protocol(validated))
}

/// What a selector does with established connections through its previous
/// member when the selection changes. Validated here; the engine reads it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum SelectorConnectionPolicy {
    /// Close them immediately (the default).
    Disconnect,
    /// Let them continue on the previous member.
    Preserve,
    /// Let them finish, closing those still open after the drain timeout.
    Drain,
}
