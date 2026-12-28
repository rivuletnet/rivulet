//! Configuration layers: the configuration file at the bottom and the
//! temporary modifications (overlays) stacked on it, their persistence and
//! the writes back to the configuration file.
use crate::{
    engine::{EngineError, FlowPolicy},
    hand_back::Back as HandBack,
    managed,
    registry::Registry,
    renames::Renames,
    state::write_atomic,
};
use rivulet_config::{
    ComponentId, Config, Diagnostic, FactoryLookup, PatchOp, apply_patch, edit_source_ordered,
    parse_config_with_device, parse_patch, patch_device, patch_key_order,
};
use rivulet_control::{
    StateProblem, StateStore,
    types::{
        ConfigView, ConnectionPolicy, FileLayer as WireFileLayer, Overlay, OverlayTarget,
        RuleBlock, RuleComment, TakeoverNodes,
    },
};
use rivulet_core::component::ComponentKind;
use rivulet_core::reason::Reason;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const OVERLAYS_FILE: &str = "overlays.json";
/// Actor recorded in the history when overlays expire.
pub(crate) const EXPIRY_ACTOR: &str = "overlay expired";

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Content hash of configuration file text, to notice changes made by
/// others between a read and a write.
pub(crate) fn text_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The configuration file layer.
#[derive(Clone, Debug)]
pub(crate) struct FileLayer {
    pub config: Arc<Config>,
    pub managed: Option<managed::Entry>,
    pub follow: Option<crate::link::follow::Entry>,
    /// Hash of the file text this layer is, when it is the content last
    /// read from or written to the configuration file.
    pub hash: Option<u64>,
    /// That file text, when `hash` is set.
    pub text: Option<Arc<str>>,
    /// Content for a subscription the change adds, until it is committed.
    pub seed: Option<crate::subscriptions::Seed>,
}
impl FileLayer {
    /// The layer read from or written to the configuration file as `text`.
    pub fn from_text(config: Arc<Config>, text: &str) -> Self {
        Self {
            config,
            managed: None,
            follow: None,
            hash: Some(text_hash(text)),
            text: Some(text.into()),
            seed: None,
        }
    }
    /// A layer changed in memory, which is not the file's content.
    pub fn in_memory(config: Arc<Config>) -> Self {
        Self {
            config,
            managed: None,
            follow: None,
            hash: None,
            text: None,
            seed: None,
        }
    }

    pub async fn load_managed(
        self,
        old: Option<&managed::Entry>,
        cache: &Path,
        factories: &Registry,
        revision: Option<Accepted>,
    ) -> Result<Self, EngineError> {
        if self.config.managed().is_none() {
            return Ok(self);
        }
        let mut entry = managed::Entry::load(self.config.clone(), old, cache).await;
        if let Some(accepted) = revision {
            entry.restore(accepted)?;
        }
        Self::with_managed(self, entry, factories)
    }

    pub fn with_managed(
        mut self,
        entry: managed::Entry,
        factories: &Registry,
    ) -> Result<Self, EngineError> {
        self.config = match entry.preview() {
            Some(preview) => {
                let local = entry.local.value().to_string();
                let text = self.text.as_deref().unwrap_or(&local);
                let config = rivulet_config::parse_config_with_device(
                    &preview
                        .takeover_source(text)
                        .map_err(EngineError::Invalid)?,
                    &entry.local.device().to_string(),
                    factories,
                )
                .map_err(EngineError::Invalid)?;
                if let Some(detour) = entry
                    .local
                    .managed()
                    .and_then(|source| source.download.download_detour.as_ref())
                    && ![ComponentKind::Outbound, ComponentKind::Endpoint]
                        .into_iter()
                        .any(|kind| {
                            config.components().contains_key(&ComponentId {
                                kind,
                                tag: detour.clone(),
                            })
                        })
                {
                    return Err(EngineError::Invalid(vec![rivulet_config::diagnostic_at(
                        Some(text),
                        "/managed/download_detour",
                        format!("unknown outbound or endpoint '{detour}'"),
                    )]));
                }
                Arc::new(config)
            }
            None => entry.local.clone(),
        };
        self.managed = Some(entry);
        Ok(self)
    }

    /// The layer with what its profile follows, if it does.
    pub fn load_follow(
        self,
        old: Option<&crate::link::follow::Entry>,
        state_dir: &Path,
        factories: &Registry,
    ) -> Result<Self, EngineError> {
        if self.config.follow().is_none() {
            return Ok(self);
        }
        let entry = crate::link::follow::Entry::load(self.config.clone(), old, state_dir);
        self.with_follow(entry, factories)
    }

    pub fn local(&self) -> &Arc<Config> {
        match (&self.managed, &self.follow) {
            (Some(entry), _) => &entry.local,
            (_, Some(entry)) => &entry.local,
            _ => &self.config,
        }
    }

    /// Whether the routing comes from elsewhere and has not arrived yet.
    pub fn provider_pending(&self) -> bool {
        self.managed
            .as_ref()
            .is_some_and(|entry| entry.preview().is_none())
            || self.follow.as_ref().is_some_and(|entry| entry.pending())
    }

    pub fn stack(
        &self,
        overlays: Vec<OverlayEntry>,
        factories: &Registry,
    ) -> (
        Arc<Config>,
        Vec<OverlayEntry>,
        Vec<rivulet_control::OverlayInvalidation>,
    ) {
        if self.provider_pending() {
            // Rules and selectors the overlays reference may arrive with
            // the first accepted profile. Keep the overlays for that update.
            return (self.config.clone(), overlays, Vec::new());
        }
        stack(&self.config, overlays, factories)
    }
}

/// One overlay with its parsed operations.
#[derive(Clone, Debug)]
pub(crate) struct OverlayEntry {
    pub wire: Overlay,
    pub ops: Vec<PatchOp>,
}
impl OverlayEntry {
    fn from_wire(wire: Overlay) -> Result<Self, String> {
        let ops: Vec<PatchOp> =
            serde_json::from_value(wire.ops.clone()).map_err(|e| e.to_string())?;
        validate_overlay_ops(&ops).map_err(|e| e.to_string())?;
        Ok(Self { wire, ops })
    }
}

/// Every layer of the configuration in effect.
#[derive(Clone, Debug)]
pub(crate) struct Layers {
    /// The file `config.write` edits, if the engine was started from one.
    pub selection: Option<crate::profiles::Selection>,
    pub path: Option<PathBuf>,
    pub file: FileLayer,
    /// In stacking order: oldest first.
    pub overlays: Vec<OverlayEntry>,
    /// Identifier of the next overlay.
    pub next_id: u64,
}
impl Layers {
    fn remove(&mut self, ids: &[u64]) -> Result<Vec<Overlay>, EngineError> {
        let mut removed = Vec::new();
        for id in ids {
            let Some(pos) = self.overlays.iter().position(|o| o.wire.id == *id) else {
                return Err(EngineError::NotFound(format!(
                    "temporary modification {id}"
                )));
            };
            removed.push(self.overlays.remove(pos).wire);
        }
        Ok(removed)
    }

    /// The configuration whose file this is, as `profile.list` names it.
    pub fn profile(&self) -> Option<&str> {
        self.path.as_ref()?;
        self.selection.as_ref().map(|s| s.name.as_str())
    }
    /// These without some of the overlays.
    pub fn without(&self, ids: &[u64]) -> Self {
        let mut layers = self.clone();
        layers.overlays.retain(|o| !ids.contains(&o.wire.id));
        layers
    }
    /// What the overlays `ids` were added with for the connections their
    /// change ends: the strictest of several.
    pub fn policy_of(&self, ids: &[u64]) -> Option<FlowPolicy> {
        self.overlays
            .iter()
            .filter(|o| ids.contains(&o.wire.id))
            .filter_map(|o| o.wire.connection_policy.map(FlowPolicy::from))
            .max_by_key(|policy| match policy {
                FlowPolicy::Keep => 0,
                FlowPolicy::Drain => 1,
                FlowPolicy::Interrupt => 2,
            })
    }
    /// Earliest expiry among the overlays.
    pub fn next_expiry(&self) -> Option<u64> {
        self.overlays
            .iter()
            .filter_map(|o| o.wire.expires_at_ms)
            .min()
    }
    /// The wire view of the layers, for `config.get` and `daemon.info`.
    pub fn view(&self) -> LayerView {
        LayerView {
            base: self.file.config.clone(),
            source: match (&self.file.managed, &self.file.follow, &self.file.text) {
                // The provider's rules are not in the file.
                (Some(_), ..) => None,
                (_, Some(entry), _) => entry.saved().map(RuleSource::Followed),
                (.., text) => text.clone().map(RuleSource::File),
            },
            file: WireFileLayer {
                profile: self.profile().map(str::to_owned),
                config: self.file.local().value().clone(),
                path: self.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                from_file: self.path.is_some() && self.file.hash.is_some(),
                text: self
                    .path
                    .as_ref()
                    .and(self.file.text.as_deref())
                    .map(str::to_owned),
            },
            overlays: if self.file.provider_pending() {
                Vec::new()
            } else {
                self.overlays.iter().map(|o| o.wire.clone()).collect()
            },
            managed_sections: if self.file.provider_pending() {
                Vec::new()
            } else if self.file.managed.is_some() {
                rivulet_config::managed::SECTIONS
                    .map(str::to_owned)
                    .to_vec()
            } else if self.file.follow.is_some() {
                rivulet_config::follow::SECTIONS.map(str::to_owned).to_vec()
            } else {
                Vec::new()
            },
        }
    }
}

/// What a snapshot was stacked from.
#[derive(Clone, Debug)]
pub(crate) struct LayerView {
    /// The configuration below the overlays.
    base: Arc<Config>,
    /// The text its rules were written in, when it is kept.
    source: Option<RuleSource>,
    pub file: WireFileLayer,
    pub overlays: Vec<Overlay>,
    pub managed_sections: Vec<String>,
}

#[derive(Clone)]
enum RuleSource {
    File(Arc<str>),
    Followed(Arc<crate::link::follow::Saved>),
}
impl std::fmt::Debug for RuleSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuleSource").finish_non_exhaustive()
    }
}

/// The blocks and comments of the rules of `config` in its source `text`;
/// none when that has other rules. What the overlays do to rules is done to
/// the text as if they were written to it.
pub(crate) fn rule_layout(
    text: &str,
    overlays: &[Overlay],
    config: &Value,
    factories: &Registry,
) -> (Vec<RuleBlock>, Vec<RuleComment>) {
    let mut text = Cow::Borrowed(text);
    if !overlays.is_empty() {
        let ops = overlays
            .iter()
            .map(|o| serde_json::from_value(o.ops.clone()));
        let ops: Vec<PatchOp> = ops.filter_map(Result::<Vec<_>, _>::ok).flatten().collect();
        match rivulet_config::edit_source(&text, &ops, factories) {
            Ok(edited) => text = Cow::Owned(edited),
            Err(_) => return Default::default(),
        }
    }
    let rules = config["rules"].as_array().map_or(&[][..], Vec::as_slice);
    let layout = rivulet_config::rule_layout(&text, rules).unwrap_or_default();
    let blocks = layout.blocks.into_iter().map(|block| RuleBlock {
        first: block.first as u64,
        spaced: block.spaced,
        above: block.above,
        below: block.below,
    });
    let comments = layout.comments.into_iter().map(|comment| RuleComment {
        index: comment.index as u64,
        text: comment.text,
        beside: comment.beside,
    });
    (blocks.collect(), comments.collect())
}

impl LayerView {
    /// How the rules in effect are laid out.
    fn rule_layout(
        &self,
        config: &Config,
        factories: &Registry,
    ) -> (Vec<RuleBlock>, Vec<RuleComment>) {
        let text = match &self.source {
            Some(RuleSource::File(text)) => Cow::Borrowed(&**text),
            Some(RuleSource::Followed(saved)) => Cow::Borrowed(saved.text.as_str()),
            None if self.overlays.is_empty() => return Default::default(),
            None => Cow::Owned(self.base.value().to_string()),
        };
        rule_layout(&text, &self.overlays, config.value(), factories)
    }

    /// What `config.get` answers for `config`, stacked from these.
    pub fn config_view(
        &self,
        generation: u64,
        config: &Config,
        factories: &Registry,
    ) -> ConfigView {
        let (rule_blocks, rule_comments) = self.rule_layout(config, factories);
        let mut config = config.value().clone();
        for source in ["managed", "follow"] {
            if let Some(source_value) = self.file.config.get(source) {
                config[source] = source_value.clone();
            }
        }
        ConfigView {
            generation,
            config,
            file: self.file.clone(),
            overlays: self.overlays.clone(),
            rule_blocks,
            rule_comments,
            managed_sections: self.managed_sections.clone(),
            subscriptions: Default::default(),
            conversion_report: None,
        }
    }
}

/// Format of the overlays file. Files from before it have none, which
/// means 1.
const OVERLAYS_VERSION: u32 = 1;

#[derive(Default, Serialize, Deserialize)]
struct OverlaysFile {
    #[serde(default = "crate::state::version_one")]
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_epoch: Option<u64>,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    overlays: Vec<Overlay>,
}

/// Persisted overlays as read at startup.
pub(crate) struct Loaded {
    pub overlays: Vec<OverlayEntry>,
    pub next_id: u64,
    pub warnings: Vec<StateProblem>,
    /// Whether something was dropped: expired or unreadable entries.
    pub dropped: bool,
    /// The names that ended with the overlays that expired meanwhile.
    pub renames: Renames,
}

/// Reads the persisted overlays and the next identifier, dropping those
/// that expired while the engine was not running. A missing file is no
/// overlays; an unreadable file or entry is reported and ignored.
pub(crate) fn load(dir: &Path, profile_epoch: Option<u64>) -> Loaded {
    let mut warnings = Vec::new();
    let file = match fs::read(dir.join(OVERLAYS_FILE)) {
        Ok(bytes) => serde_json::from_slice::<OverlaysFile>(&bytes)
            .map(|mut file| {
                for overlay in &mut file.overlays {
                    rivulet_config::structure::prerelease::ops(&mut overlay.ops);
                }
                file
            })
            .unwrap_or_else(|e| {
                warnings.push(StateProblem::unreadable(StateStore::Overlays, e));
                OverlaysFile::default()
            }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => OverlaysFile::default(),
        Err(e) => {
            warnings.push(StateProblem::unreadable(StateStore::Overlays, e));
            OverlaysFile::default()
        }
    };
    let newer = file.version > OVERLAYS_VERSION;
    let file = if newer {
        warnings.push(StateProblem::unsupported_version(
            StateStore::Overlays,
            file.version.into(),
        ));
        OverlaysFile::default()
    } else {
        file
    };
    let now = now_ms();
    let mut dropped = !warnings.is_empty() && !newer;
    let mut next_id = file.next_id.max(1);
    let mut overlays = Vec::new();
    let mut all = Vec::new();
    let mut entries = file.overlays;
    if file.profile_epoch != profile_epoch && !entries.is_empty() {
        entries.clear();
        dropped = true;
    }
    for wire in entries {
        next_id = next_id.max(wire.id.saturating_add(1));
        let id = wire.id;
        let expired = wire.expires_at_ms.is_some_and(|t| t <= now);
        dropped |= expired;
        match OverlayEntry::from_wire(wire) {
            Ok(entry) => {
                if !expired {
                    overlays.push(entry.clone());
                }
                all.push(entry);
            }
            Err(_) if expired => {}
            Err(e) => {
                dropped = true;
                warnings.push(StateProblem::unreadable(StateStore::Overlays, e).entry(id));
            }
        }
    }
    Loaded {
        renames: Renames::between(&all, &[], &overlays),
        overlays,
        next_id,
        warnings,
        dropped,
    }
}

/// Saves the overlays and the next identifier atomically.
pub(crate) fn store(dir: &Path, layers: &Layers) -> io::Result<()> {
    let file = OverlaysFile {
        version: OVERLAYS_VERSION,
        profile_epoch: layers.selection.as_ref().and_then(|s| s.epoch),
        next_id: layers.next_id,
        overlays: layers.overlays.iter().map(|o| o.wire.clone()).collect(),
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    write_atomic(&dir.join(OVERLAYS_FILE), &bytes)
}

/// Changes the saved overlays, which are then of the profile activated as
/// `epoch`. A failed restore keeps the journal for retry.
pub(crate) fn restore_overlays(
    dir: &Path,
    epoch: Option<u64>,
    change: impl FnOnce(Vec<Overlay>) -> Vec<Overlay>,
) -> io::Result<()> {
    let path = dir.join(OVERLAYS_FILE);
    let mut file = match fs::read(&path) {
        Ok(bytes) => {
            let file = serde_json::from_slice::<OverlaysFile>(&bytes)?;
            if file.version > OVERLAYS_VERSION {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "cannot restore newer overlays.json",
                ));
            }
            file
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => OverlaysFile::default(),
        Err(e) => return Err(e),
    };
    file.version = OVERLAYS_VERSION;
    file.profile_epoch = epoch;
    file.overlays = change(file.overlays);
    let last = file.overlays.iter().map(|overlay| overlay.id + 1).max();
    file.next_id = file.next_id.max(last.unwrap_or(0));
    let bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    write_atomic(&path, &bytes)
}

fn declared(config: &Config, target: &OverlayTarget) -> bool {
    let section = target.section.key().replace('.', "/");
    config
        .value()
        .pointer(&format!("/{section}"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|items| items.iter().any(|v| v["name"] == target.name))
}

fn summarize(diagnostics: &[Diagnostic]) -> String {
    diagnostics
        .iter()
        .map(|d| {
            let path = if d.path.is_empty() { "/" } else { &d.path };
            format!("{path}: {}", d.message)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The overlays stacked on `file`, in order: each applies to the result of
/// the ones below it. One whose required components are gone, or whose
/// result fails validation, is left out with the reason; the rest apply.
pub(crate) fn stack(
    file: &Arc<Config>,
    overlays: Vec<OverlayEntry>,
    factories: &dyn FactoryLookup,
) -> (
    Arc<Config>,
    Vec<OverlayEntry>,
    Vec<rivulet_control::OverlayInvalidation>,
) {
    let mut config = file.clone();
    let mut kept = Vec::new();
    let mut invalidated = Vec::new();
    for overlay in overlays {
        if let Some(missing) = overlay
            .wire
            .requires
            .iter()
            .find(|id| !declared(&config, id))
        {
            let reason = format!(
                "{} '{}' no longer exists",
                missing.section.key(),
                missing.name
            );
            invalidated.push(rivulet_control::OverlayInvalidation {
                overlay: overlay.wire,
                reason,
                details: Some(Reason::overlay_target_missing()),
            });
            continue;
        }
        match apply_patch(&config, &overlay.ops, factories) {
            Ok(next) => {
                config = Arc::new(next);
                kept.push(overlay);
            }
            Err(diagnostics) => {
                let reason = format!(
                    "no longer valid on top of the layers below: {}",
                    summarize(&diagnostics)
                );
                invalidated.push(rivulet_control::OverlayInvalidation {
                    overlay: overlay.wire,
                    reason,
                    details: Some(Reason::overlay_invalid()),
                });
            }
        }
    }
    (config, kept, invalidated)
}

/// A change to the layers.
#[derive(Debug)]
pub(crate) enum Edit<'a> {
    /// A complete configuration replaces the file layer; its text is taken
    /// to be the configuration file's content.
    File { text: &'a str },
    /// A patch changes the file layer in memory only.
    FilePatch(&'a str),
    /// A patch edits the configuration file, which is then the file layer.
    Write(&'a str),
    /// A complete text replaces the configuration file, which is then the
    /// file layer.
    WriteText(&'a str),
    /// A retained file layer is restored.
    Restore(Back),
    /// New local settings applied without changing the portable file or overlays.
    Device(&'a serde_json::Value),
    /// An accepted provider update replaces the merged file layer in memory.
    Provider(FileLayer),
    /// Write the accepted provider sections into the local file, changed
    /// by a patch.
    Takeover(Option<&'a str>),
    /// Follow the provider whole again, as before [`Self::Takeover`].
    HandBack,
    /// The file of a profile that follows no longer does and holds `0`.
    Unfollow(&'a str),
    /// A new version of what the profile follows, and the profile's own file
    /// when that is to change with it.
    Followed(FileLayer, Option<String>),
    /// A new overlay goes on top.
    Add {
        replaces: &'a [u64],
        patch: &'a str,
        expires_in_ms: Option<u64>,
        note: Option<String>,
        actor: Option<String>,
        account: Option<String>,
        connection_policy: Option<ConnectionPolicy>,
    },
    /// Overlays are removed, on request or because they expired.
    Remove(&'a [u64]),
    /// What an agent changed is put back, the configuration file included.
    Undo {
        /// The file layer to restore; `None` leaves it.
        file: Option<Restored<'a>>,
        /// All overlays afterwards.
        overlays: Vec<OverlayEntry>,
        /// The device settings afterwards.
        device: &'a serde_json::Value,
    },
}

/// What a provider had sent when a file layer was retained.
#[derive(Debug)]
pub(crate) struct Accepted {
    /// A configuration with the provider's sections.
    pub config: serde_json::Value,
    pub revision: rivulet_control::types::ManagedRevision,
    /// As it was sent, when that was kept.
    pub text: Option<Arc<str>>,
}

/// A retained file layer.
#[derive(Debug)]
pub(crate) struct Back {
    /// The configuration, with a provider's sections.
    pub config: serde_json::Value,
    pub managed: Option<rivulet_control::types::ManagedRevision>,
    /// The text of the file, and what the provider had sent, when they were
    /// kept.
    pub text: Option<Arc<str>>,
    pub provider: Option<Arc<str>>,
    /// The file it is written to when that is another than the one in use,
    /// which is then in use.
    pub place: Option<(crate::profiles::Selection, PathBuf)>,
    /// What the file it is written to holds now. Without a file the layer
    /// is only in memory.
    pub over: Option<Arc<str>>,
}

/// A new text for a configuration file.
#[derive(Clone, Debug)]
pub(crate) struct FileWrite {
    pub path: PathBuf,
    pub text: String,
    /// What the file must still hold then.
    pub over: Option<Arc<str>>,
}

/// A file layer to go back to.
#[derive(Debug)]
pub(crate) enum Restored<'a> {
    /// The configuration file was `text` and still is, or was replaced by
    /// `over`, which is then replaced by it again.
    Text {
        text: &'a str,
        over: Option<&'a str>,
    },
    /// A layer that was in memory only.
    Memory(&'a serde_json::Value),
    /// Another profile was selected, whose file is now `text`.
    Profile {
        selection: crate::profiles::Selection,
        path: PathBuf,
        text: String,
    },
}

/// The layers after a change and the configuration in effect with them.
#[derive(Debug)]
pub(crate) struct Proposal {
    pub config: Arc<Config>,
    pub layers: Layers,
    /// The overlay [`Edit::Add`] adds.
    pub added: Option<Overlay>,
    /// The overlays [`Edit::Remove`] removes.
    pub removed: Vec<Overlay>,
    /// Overlays that no longer apply, with why.
    pub invalidated: Vec<rivulet_control::OverlayInvalidation>,
    /// The file and its new content, written before the switch.
    pub write: Option<FileWrite>,
    /// What the change calls by another name than before.
    pub renames: Renames,
    /// What [`Edit::Takeover`] does with the provider's nodes.
    pub takeover: Option<TakeoverNodes>,
}

/// Computes the layers after `edit` and validates the configuration in
/// effect with them. `current` is the configuration now in effect. Nothing
/// is changed or written.
pub(crate) async fn propose(
    layers: &Layers,
    current: &Arc<Config>,
    edit: Edit<'_>,
    factories: &Registry,
    (state_dir, cache_dir): (&Path, &Path),
) -> Result<Proposal, EngineError> {
    let mut next = layers.clone();
    let added = None;
    let mut removed = Vec::new();
    let mut write = None;
    // What a patch did to the file.
    let mut file_ops = Vec::new();
    // Placeholders of hidden values that match a value in effect stand for it
    // unchanged.
    let real = [
        layers.file.local().value(),
        layers.file.config.value(),
        current.value(),
    ];
    let mut revision = None;
    let mut takeover = None;
    let by_hand = matches!(
        edit,
        Edit::File { .. } | Edit::FilePatch(_) | Edit::Write(_) | Edit::WriteText(_)
    );
    let restore = |text: &str| rivulet_config::control::restore_source(text, &real);
    let restore_ops = |ops: &mut Vec<PatchOp>| rivulet_config::control::restore_ops(ops, &real);
    let device = current.device().to_string();
    let parse_on = |text: &str, device: &str| {
        parse_config_with_device(text, device, factories).map_err(EngineError::Invalid)
    };
    let parse = |text: &str| parse_on(text, &device);
    match edit {
        Edit::Device(value) => {
            let file = layers.file.local();
            let fallback = file.value().to_string();
            let text = layers.file.text.as_deref().unwrap_or(&fallback);
            let config = parse_config_with_device(text, &value.to_string(), factories)
                .map_err(EngineError::Invalid)?;
            next.file.config = Arc::new(config);
            next.file.managed = None;
            next.file.follow = None;
        }
        Edit::File { text } => {
            let text = restore(text);
            next.file = FileLayer::from_text(Arc::new(parse(&text)?), &text);
        }
        Edit::FilePatch(patch) => {
            let mut ops = parse_patch(patch).map_err(EngineError::Invalid)?;
            restore_ops(&mut ops);
            let ops = own_ops(&layers.file, ops)?;
            without_comments(&ops)?;
            next.file = FileLayer::in_memory(Arc::new(
                apply_patch(layers.file.local(), &ops, factories).map_err(EngineError::Invalid)?,
            ));
            file_ops = ops;
        }
        Edit::Restore(back) => {
            if layers.file.follow.is_some() && back.place.is_none() {
                return Err(EngineError::InvalidRequest(
                    "the configuration follows another device's; change it there, or stop \
                     following first (rivulet follow stop)"
                        .into(),
                ));
            }
            let mut value = back.config;
            if let Some(managed) = back.managed {
                let mut local = value.clone();
                let fields = local.as_object_mut().ok_or_else(|| {
                    EngineError::InvalidRequest("invalid managed configuration history".into())
                })?;
                for key in rivulet_config::managed::SECTIONS {
                    fields.remove(key);
                }
                fields.insert("managed".into(), managed.source.clone());
                revision = Some(Accepted {
                    config: value,
                    revision: managed,
                    text: back.provider,
                });
                value = local;
            }
            let text = match back.text {
                Some(text) => text.to_string(),
                None => serde_json::to_string_pretty(&value).map_err(io::Error::other)? + "\n",
            };
            let config = Arc::new(parse(&text)?);
            if let Some((selection, path)) = back.place {
                next.selection = Some(selection);
                next.path = Some(path);
                removed = next.overlays.drain(..).map(|o| o.wire).collect();
            }
            next.file = match (&next.path, back.over) {
                (Some(path), Some(over)) => {
                    write = (*over != *text).then(|| FileWrite {
                        path: path.clone(),
                        text: text.clone(),
                        over: Some(over),
                    });
                    FileLayer::from_text(config, &text)
                }
                _ => FileLayer::in_memory(config),
            };
        }
        Edit::Provider(file) => next.file = file,
        Edit::Followed(file, text) => {
            next.file = file;
            write = layers.path.clone().zip(text).map(|(path, text)| FileWrite {
                path,
                text,
                over: None,
            });
        }
        Edit::Write(_)
        | Edit::WriteText(_)
        | Edit::Takeover(_)
        | Edit::HandBack
        | Edit::Unfollow(_) => {
            let Some(path) = &layers.path else {
                return Err(EngineError::Unsupported(
                    "the daemon was not started from a configuration file; use a temporary modification (overlay.add)".into(),
                ));
            };
            let ops = match &edit {
                Edit::Write(patch) | Edit::Takeover(Some(patch)) => {
                    let mut ops = parse_patch(patch).map_err(EngineError::Invalid)?;
                    restore_ops(&mut ops);
                    Some(ops)
                }
                _ => None,
            };
            let text = tokio::fs::read_to_string(path).await.map_err(|e| {
                EngineError::Io(io::Error::new(
                    e.kind(),
                    format!("cannot read {}: {e}", path.display()),
                ))
            })?;
            match layers.file.hash {
                None => {
                    return Err(EngineError::FileChanged(format!(
                        "the configuration in effect is not the content of {} (a patch changed it in memory); apply the file first",
                        path.display()
                    )));
                }
                Some(hash) if hash != text_hash(&text) => {
                    return Err(EngineError::FileChanged(format!(
                        "{} changed since it was last read; apply it first",
                        path.display()
                    )));
                }
                Some(_) => {}
            }
            let mut seed = None;
            let mut followed = None;
            let removes_managed = ops.as_ref().is_some_and(|ops| {
                ops.iter().any(|op| {
                    matches!(
                        op,
                        PatchOp::RemoveManaged {}
                            | PatchOp::RemoveSection(rivulet_config::RemoveSectionPatch {
                                section: rivulet_config::Section::Managed,
                                ..
                            })
                    )
                })
            });
            let edited = match (&edit, ops) {
                (Edit::Write(patch), Some(ops)) => {
                    // Operations rewritten for the file have another order.
                    let order = if layers.file.follow.is_some() {
                        Default::default()
                    } else {
                        patch_key_order(patch)
                    };
                    let ops = own_ops(&layers.file, ops)?;
                    let edited = edit_source_ordered(&text, &ops, &order, factories)
                        .map_err(EngineError::Invalid)?;
                    file_ops = ops;
                    edited
                }
                (Edit::WriteText(new), _) => restore(new),
                (Edit::Takeover(patch), ops) => {
                    let entry = layers
                        .file
                        .managed
                        .as_ref()
                        .ok_or_else(managed::no_source)?;
                    let order = patch.map(patch_key_order).unwrap_or_default();
                    file_ops = ops.unwrap_or_default();
                    let name = entry.name();
                    let own = entry
                        .provided(&name)
                        .ok_or_else(|| {
                            EngineError::InvalidRequest(
                                "no provider configuration has been accepted yet".into(),
                            )
                        })?
                        .own_source(&text, &file_ops, &order, factories)
                        .map_err(EngineError::Invalid)?;
                    takeover = Some(TakeoverNodes {
                        subscription: own.subscription.as_ref().map(ToString::to_string),
                        fixed_nodes: own.fixed_nodes as u64,
                    });
                    seed = own.subscription.and_then(|tag| entry.seed(tag));
                    own.source
                }
                (Edit::Unfollow(text), _) => (*text).to_owned(),
                (Edit::HandBack, _) => {
                    let back = HandBack::find(
                        layers.profile(),
                        &layers.file,
                        factories,
                        (state_dir, cache_dir),
                    )
                    .await?
                    .ok_or_else(|| {
                        EngineError::InvalidRequest(
                            "the configuration did not follow a provider before, or no longer \
                                 has its nodes from there"
                                .into(),
                        )
                    })?;
                    let (text, file) = back.layer(factories)?;
                    followed = Some(file);
                    text
                }
                _ => unreachable!("a write"),
            };
            let device = patch_device(current.device(), &file_ops).map_err(EngineError::Invalid)?;
            next.file =
                FileLayer::from_text(Arc::new(parse_on(&edited, &device.to_string())?), &edited);
            next.file.seed = seed;
            let mut edited = edited;
            if matches!(edit, Edit::Write(_))
                && next.file.config.managed().is_none()
                && let Some(back) = HandBack::find(
                    layers.profile(),
                    &next.file,
                    factories,
                    (state_dir, cache_dir),
                )
                .await?
                && back.undoes(&text, &edited, factories)
            {
                // Nothing of the user's own is left in the routing.
                let (text, file) = back.layer(factories)?;
                edited = text;
                followed = Some(file);
            }
            let follows_again = followed.is_some();
            if let Some(file) = followed {
                next.file = file;
            }
            if !matches!(edit, Edit::Takeover(_))
                && !removes_managed
                && layers.file.managed.is_some()
                && next.file.config.managed().is_none()
            {
                return Err(EngineError::InvalidRequest(
                    "use config.takeover to write a managed configuration to the file".into(),
                ));
            }
            if !matches!(edit, Edit::Unfollow(_))
                && layers.file.follow.is_some()
                && next.file.config.follow().is_none()
            {
                return Err(EngineError::InvalidRequest(
                    "use follow.stop to make a configuration that follows another device an ordinary one"
                        .into(),
                ));
            }
            write = Some(FileWrite {
                path: path.clone(),
                text: edited,
                over: match edit {
                    Edit::Takeover(_) | Edit::Unfollow(_) => layers.file.text.clone(),
                    _ if follows_again => layers.file.text.clone(),
                    _ => None,
                },
            });
        }
        Edit::Add {
            replaces,
            patch,
            expires_in_ms,
            note,
            actor,
            account,
            connection_policy,
        } => {
            if next.file.provider_pending() {
                return Err(EngineError::InvalidRequest(
                    "no provider configuration has been accepted yet".into(),
                ));
            }
            if expires_in_ms == Some(0) {
                return Err(EngineError::InvalidRequest(
                    "expires_in_ms must be positive".into(),
                ));
            }
            let mut ops = parse_patch(patch).map_err(EngineError::Invalid)?;
            restore_ops(&mut ops);
            validate_overlay_ops(&ops)?;
            // An insertion index names a position after the old rule is gone.
            // Rebuild only for replacement. A plain addition still uses the live config.
            let (base, invalidated) = if replaces.is_empty() {
                (current.clone(), Vec::new())
            } else {
                removed = next.remove(replaces)?;
                let (base, kept, invalidated) = next.file.stack(next.overlays, factories);
                next.overlays = kept;
                (base, invalidated)
            };
            let requires = requirements(&base, &ops)?;
            let config =
                Arc::new(apply_patch(&base, &ops, factories).map_err(EngineError::Invalid)?);
            let now = now_ms();
            let wire = Overlay {
                id: next.next_id,
                ops: serde_json::to_value(&ops)
                    .map_err(|e| EngineError::Io(io::Error::other(e)))?,
                requires,
                actor,
                account,
                note,
                created_at_ms: now,
                expires_at_ms: expires_in_ms.map(|ms| now.saturating_add(ms)),
                connection_policy,
            };
            next.next_id += 1;
            next.overlays.push(OverlayEntry {
                wire: wire.clone(),
                ops,
            });
            // The overlays below are known to apply: only this one is new.
            let renames = Renames::between(&layers.overlays, &[], &next.overlays);
            return Ok(Proposal {
                renames: renames.within(current, &config),
                config,
                layers: next,
                added: Some(wire),
                removed,
                invalidated,
                write,
                takeover: None,
            });
        }
        Edit::Undo {
            file,
            overlays,
            device,
        } => {
            let device = device.to_string();
            let parse = |text: &str| {
                parse_config_with_device(text, &device, factories)
                    .map(Arc::new)
                    .map_err(EngineError::Invalid)
            };
            next.overlays = overlays;
            match file {
                None => {
                    let local = layers.file.local().value().to_string();
                    let text = layers.file.text.as_deref().unwrap_or(&local);
                    next.file.config = parse(text)?;
                    next.file.managed = None;
                    next.file.follow = None;
                }
                Some(Restored::Text { text, over }) => {
                    next.file = FileLayer::from_text(parse(text)?, text);
                    if let Some(path) = &layers.path {
                        let disk = tokio::fs::read_to_string(path).await.map_err(|e| {
                            EngineError::Io(io::Error::new(
                                e.kind(),
                                format!("cannot read {}: {e}", path.display()),
                            ))
                        })?;
                        if disk != text {
                            if over != Some(disk.as_str()) {
                                return Err(EngineError::FileChanged(format!(
                                    "{} changed since the change to undo",
                                    path.display()
                                )));
                            }
                            write = Some(FileWrite {
                                path: path.clone(),
                                text: text.to_owned(),
                                over: Some(disk.into()),
                            });
                        }
                    }
                }
                Some(Restored::Memory(value)) => {
                    next.file = FileLayer::in_memory(parse(&value.to_string())?);
                }
                Some(Restored::Profile {
                    selection,
                    path,
                    text,
                }) => {
                    next.file = FileLayer::from_text(parse(&text)?, &text);
                    next.selection = Some(selection);
                    next.path = Some(path);
                }
            }
        }
        Edit::Remove(ids) => removed = next.remove(ids)?,
    }
    if next.file.managed.is_none() && next.file.config.managed().is_some() {
        next.file = next
            .file
            .load_managed(layers.file.managed.as_ref(), cache_dir, factories, revision)
            .await?;
    }
    if next.file.follow.is_none() && next.file.config.follow().is_some() {
        next.file = next
            .file
            .load_follow(layers.file.follow.as_ref(), state_dir, factories)?;
        if by_hand && let (Some(old), Some(new)) = (&layers.file.follow, &next.file.follow) {
            // Clashes are let pass when the other device brings them, not
            // when they are being made here.
            let clashes = new.newly_left_out(Some(old));
            if !clashes.is_empty() {
                return Err(EngineError::Invalid(clashes));
            }
        }
    }
    let (config, kept, invalidated) = next.file.stack(next.overlays, factories);
    next.overlays = kept;
    let renames = Renames::between(&layers.overlays, &file_ops, &next.overlays);
    Ok(Proposal {
        renames: renames.within(current, &config),
        config,
        layers: next,
        added,
        removed,
        invalidated,
        write,
        takeover,
    })
}

/// `ops` as changes to the file of the profile: of one that follows, they
/// were made to what it follows and what is added here together.
fn own_ops(file: &FileLayer, ops: Vec<PatchOp>) -> Result<Vec<PatchOp>, EngineError> {
    let Some(entry) = &file.follow else {
        return Ok(ops);
    };
    rivulet_config::follow::own_ops(&entry.theirs(), entry.local.value(), &ops)
        .map_err(EngineError::Invalid)
}

/// Refuses what only a file has: comments.
fn without_comments(ops: &[PatchOp]) -> Result<(), EngineError> {
    if ops
        .iter()
        .any(|op| matches!(op, PatchOp::SetRuleBlock { .. }))
    {
        return Err(EngineError::RequestFailure {
            message: "the comments of rules are in the configuration file; write them there \
                      (config.write, rivulet config edit)"
                .into(),
            reason: Reason::overlay_rule_comment(),
        });
    }
    Ok(())
}

fn validate_overlay_ops(ops: &[PatchOp]) -> Result<(), EngineError> {
    without_comments(ops)?;
    if ops.iter().any(|op| {
        matches!(
            op,
            PatchOp::SetManaged { .. }
                | PatchOp::RemoveManaged {}
                | PatchOp::Set {
                    section: rivulet_config::Section::Managed,
                    ..
                }
                | PatchOp::RemoveSection(rivulet_config::RemoveSectionPatch {
                    section: rivulet_config::Section::Managed,
                    ..
                })
        )
    }) {
        return Err(EngineError::InvalidRequest(
            "managed sources belong to the configuration file layer".into(),
        ));
    }
    Ok(())
}

/// The components a new overlay's operations modify, rename or remove that
/// exist below it. A remove of a component that exists neither below nor
/// through an earlier operation of the same overlay is refused; so is such
/// a rename, when the operations apply.
fn requirements(below: &Config, ops: &[PatchOp]) -> Result<Vec<OverlayTarget>, EngineError> {
    let mut requires = Vec::new();
    let mut changes = std::collections::BTreeMap::new();
    for op in ops {
        let (section, name, add) = match op {
            PatchOp::Upsert { section, name, .. } => (*section, name, true),
            PatchOp::Remove { section, name } | PatchOp::Rename { section, name, .. } => {
                (*section, name, false)
            }
            _ => continue,
        };
        let target = OverlayTarget {
            section,
            name: name.to_string(),
        };
        // A name the overlay itself gave or took away is not one below it.
        let own = changes.insert((section.key(), name), add);
        let existed = own.is_none() && declared(below, &target);
        if matches!(op, PatchOp::Remove { .. }) && !own.unwrap_or(existed) {
            return Err(EngineError::InvalidRequest(format!(
                "cannot remove {} '{}': it does not exist",
                section.key(),
                name
            )));
        }
        if let PatchOp::Rename { section, to, .. } = op {
            changes.insert((section.key(), to), true);
        }
        if existed && !requires.contains(&target) {
            requires.push(target);
        }
    }
    Ok(requires)
}

/// Replaces the configuration file with `text` so readers see either the
/// old or the new content: a temporary file next to it with the same
/// permissions and owner, then a rename over it. A symbolic link is
/// followed, so the file it points to is replaced. On failure the file is
/// unchanged.
///
/// The daemon often runs as root while the file belongs to the user who
/// edits it; keeping the owner lets them go on saving it. The temporary
/// file is always created anew, never opened through whatever already sits
/// at its name, so a link planted there cannot redirect the write.
///
/// As root the file's directory and every directory above it must be safe
/// ([`unsafe_config_dir`]), or the write is refused.
///
/// With `expected` the file is only replaced while it holds that.
pub(crate) fn replace_config_file(
    path: &Path,
    text: &str,
    expected: Option<&str>,
) -> io::Result<()> {
    let target = fs::canonicalize(path)?;
    if crate::os::writes_for_others()
        && let Some(dir) = target.parent()
        && let Some(unsafe_dir) = unsafe_config_dir(dir)?
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            unsafe_dir_reason(&unsafe_dir),
        ));
    }
    let metadata = fs::metadata(&target)?;
    let permissions = metadata.permissions();
    let directory = target
        .parent()
        .ok_or(io::Error::other("configuration has no parent directory"))?;
    let mut builder = tempfile::Builder::new();
    let mut name = target
        .file_name()
        .ok_or(io::Error::other("configuration has no name"))?
        .to_owned();
    if expected.is_some() {
        builder.prefix(".rivulet-config-");
    } else {
        name.push(".tmp");
        match fs::remove_file(directory.join(&name)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        builder.prefix(&name).rand_bytes(0);
    }
    let mut temp = builder.tempfile_in(directory)?;
    let file = temp.as_file_mut();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (uid, gid) = (metadata.uid(), metadata.gid());
        // Only root may give a file away; others keep their own anyway.
        if let Err(e) = std::os::unix::fs::fchown(&file, Some(uid), Some(gid))
            && e.kind() != io::ErrorKind::PermissionDenied
        {
            return Err(e);
        }
    }
    io::Write::write_all(file, text.as_bytes())?;
    file.set_permissions(permissions)?;
    file.sync_all()?;
    if let Some(expected) = expected
        && fs::read_to_string(&target)? != expected
    {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "configuration changed while preparing the write",
        ));
    }
    temp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

/// Why a configuration in `dir` is refused, for [`unsafe_config_dir`].
pub fn unsafe_dir_reason(dir: &Path) -> String {
    let (owner, others) = if cfg!(windows) {
        ("administrators", "the system")
    } else {
        ("root", "root")
    };
    format!(
        "{} is not a directory owned by {owner} that only {owner} can write; \
         whoever can replace it could make the kernel, running as {others}, write any file",
        dir.display()
    )
}

/// The first directory on the way to `dir`, itself included, that someone
/// other than the system and administrators could replace, or could create
/// entries in for `dir` itself.
#[cfg(windows)]
pub fn unsafe_config_dir(dir: &Path) -> io::Result<Option<PathBuf>> {
    let dir = std::path::absolute(dir)?;
    let mut way: Vec<_> = dir.ancestors().collect();
    way.reverse();
    for part in way {
        match rivulet_windows::fs::others_can_change_dir(part, part == dir)? {
            Some(false) => {}
            Some(true) => return Ok(Some(part.to_owned())),
            None => break,
        }
    }
    Ok(None)
}

/// The first directory on the way to `dir` (from `/`, `dir` included) that
/// someone other than root could replace or write into: a link or not a
/// directory, not owned by root, or writable by its group or others. The
/// directories above `dir` may be writable by others when they have the
/// sticky bit (`/tmp`): only an entry's owner can rename it there, and the
/// next directory down is checked to be root's. Directories that do not
/// exist yet are fine: root creates them. `None` when all are safe.
///
/// A root kernel rewrites its configuration file; anyone who can replace a
/// directory on the way could point that write at any file.
#[cfg(unix)]
pub fn unsafe_config_dir(dir: &Path) -> io::Result<Option<PathBuf>> {
    use std::os::unix::fs::MetadataExt;
    first_unsafe_dir(dir, |path| match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(DirOwner {
            dir: meta.file_type().is_dir(),
            uid: meta.uid(),
            mode: meta.mode(),
        })),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    })
}

/// What [`first_unsafe_dir`] needs to know about a path.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
struct DirOwner {
    /// A directory, not a link to one.
    dir: bool,
    uid: u32,
    mode: u32,
}

#[cfg(unix)]
fn first_unsafe_dir(
    dir: &Path,
    lookup: impl Fn(&Path) -> io::Result<Option<DirOwner>>,
) -> io::Result<Option<PathBuf>> {
    const STICKY: u32 = 0o1000;
    let dir = std::path::absolute(dir)?;
    let mut current = PathBuf::new();
    let parts: Vec<_> = dir.components().collect();
    for (i, part) in parts.iter().enumerate() {
        current.push(part);
        let Some(owner) = lookup(&current)? else {
            break;
        };
        let last = i + 1 == parts.len();
        let shared = owner.mode & 0o022 != 0 && (last || owner.mode & STICKY == 0);
        if !owner.dir || owner.uid != 0 || shared {
            return Ok(Some(current));
        }
    }
    Ok(None)
}

#[cfg(all(test, unix))]
mod tests {
    use super::{DirOwner, first_unsafe_dir, replace_config_file};
    use std::path::{Path, PathBuf};
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn a_link_at_the_temporary_name_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.jsonc");
        let victim = dir.path().join("victim");
        fs::write(&config, "{}").unwrap();
        fs::write(&victim, "keep").unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("config.jsonc.tmp")).unwrap();

        replace_config_file(&config, "{\"log\":{}}", None).unwrap();

        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        assert_eq!(fs::read_to_string(&config).unwrap(), "{\"log\":{}}");
        let mode = fs::metadata(&config).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        assert!(!dir.path().join("config.jsonc.tmp").exists());
    }

    fn check(dir: &str, table: &[(&str, bool, u32, u32)]) -> Option<PathBuf> {
        first_unsafe_dir(Path::new(dir), |path| {
            Ok(table
                .iter()
                .find(|(p, ..)| Path::new(p) == path)
                .map(|&(_, dir, uid, mode)| DirOwner { dir, uid, mode }))
        })
        .unwrap()
    }

    #[test]
    fn every_directory_on_the_way_must_be_roots_alone() {
        let root = [
            ("/", true, 0, 0o40755),
            ("/usr", true, 0, 0o40755),
            ("/usr/local", true, 0, 0o40755),
            ("/usr/local/etc", true, 0, 0o40755),
            ("/usr/local/etc/rivulet", true, 0, 0o40755),
        ];
        assert_eq!(check("/usr/local/etc/rivulet", &root), None);
        // Not made yet: root makes it.
        assert_eq!(check("/usr/local/etc/rivulet/sub", &root), None);
        // Homebrew on an Intel Mac hands /usr/local/etc to the user.
        let mut brew = root;
        brew[3] = ("/usr/local/etc", true, 501, 0o40755);
        assert_eq!(
            check("/usr/local/etc/rivulet", &brew),
            Some("/usr/local/etc".into())
        );
        let mut group = root;
        group[4] = ("/usr/local/etc/rivulet", true, 0, 0o40775);
        assert_eq!(
            check("/usr/local/etc/rivulet", &group),
            Some("/usr/local/etc/rivulet".into())
        );
        let mut link = root;
        link[2] = ("/usr/local", false, 0, 0o120755);
        assert_eq!(
            check("/usr/local/etc/rivulet", &link),
            Some("/usr/local".into())
        );
    }

    #[test]
    fn a_sticky_directory_above_is_safe_but_not_as_the_files_own() {
        let tmp = [
            ("/", true, 0, 0o40755),
            ("/tmp", true, 0, 0o41777),
            ("/tmp/rivulet", true, 0, 0o40700),
        ];
        assert_eq!(check("/tmp/rivulet", &tmp), None);
        assert_eq!(check("/tmp", &tmp), Some("/tmp".into()));
        let open = [("/", true, 0, 0o40755), ("/tmp", true, 0, 0o40777)];
        assert_eq!(check("/tmp/rivulet", &open), Some("/tmp".into()));
    }
}
