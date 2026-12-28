//! The configurations on this device as files: what a running engine does to
//! those it does not use, and what is done to any of them while none runs.
use super::{BLANK, Catalog, Change, Selection, modified_at_ms};
use crate::{
    EngineError, Registry,
    apply::{Actor, plan_edit},
    download::{Failure, Road},
    engine::ControlGuard,
    import::Downloaded,
    layers::{self, Edit, FileLayer, Layers, Proposal, now_ms},
    link::Links,
    managed,
    subscriptions::{self, CacheFile, Entries, Seed},
    versions::{Made, Versions},
};
use rivulet_config::{
    import::{Clash, FirstProfile, free_name, given_interval},
    rules::RemoteRuleSet,
    subscriptions::{Source, UserInfo},
};
use rivulet_control::types::{
    ConfigView, DeviceUpdate, FollowSource, HistoryEntry, HistorySource, ManagedStatus, NewProfile,
    PlanRequest, PlanTarget, Preview, ProfileInfo, RuleFinding, SubscriptionStatus,
};
use rivulet_core::{component::BoxFuture, reason::Reason, tag::Tag};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Where they are and what they are read with.
pub(crate) struct Stored<'a> {
    pub catalog: Catalog<'a>,
    pub state_dir: &'a Path,
    pub cache_dir: &'a Path,
    /// Where relative paths start.
    pub base_dir: Option<&'a Path>,
    pub registry: &'a Registry,
    /// The device settings they run with here.
    pub device: String,
    /// The configuration the device settings change with: the selected one
    /// while no engine runs. A running engine changes them with its own.
    pub selected: Option<String>,
    pub memory_limit: Option<u64>,
    /// Whether the rules of what is checked are left to whoever uses it, who
    /// compiles them anyway: a phone has no room to do it twice in the
    /// background.
    pub rules_later: bool,
    pub versions: Versions<'a>,
    /// The generation in effect, or the last one: new versions come after.
    pub running: u64,
    /// Told when a version could not be kept.
    pub failed: Box<dyn Fn(io::Error) + Send + Sync + 'a>,
}

/// A configuration that would work.
pub(crate) struct Checked {
    pub entries: Entries,
    findings: Vec<RuleFinding>,
}

/// Its own nodes are only there to download through while it is in use.
pub(super) fn direct(detour: Option<&Tag>) -> Result<(), EngineError> {
    match detour {
        Some(tag) if tag.as_str() != "direct" => Err(EngineError::InvalidRequest(format!(
            "its download_detour '{tag}' only works while this configuration is in use"
        ))),
        _ => Ok(()),
    }
}

/// Refuses a request that says more than one thing about what the new
/// configuration holds.
pub(crate) fn one_source(req: &NewProfile) -> Result<(), EngineError> {
    let choice = [req.config.is_some(), req.from.is_some(), req.url.is_some()];
    if choice.iter().filter(|c| **c).count() > 1 || (req.user_agent.is_some() && req.url.is_none())
    {
        return Err(EngineError::InvalidRequest(
            "choose one of config, from and url".into(),
        ));
    }
    Ok(())
}

/// Downloads a configuration from an address the user gave, over the way
/// later updates take. It takes over `own`, what the configuration in use
/// has besides routing.
pub(crate) async fn download(
    road: Road<'_>,
    tag: &Tag,
    url: String,
    user_agent: Option<String>,
    own: Map<String, Value>,
    registry: &Registry,
) -> Result<(FirstProfile, Downloaded), EngineError> {
    let (parsed, agent) = crate::import::download_options(&url, user_agent.as_deref())?;
    let client = road.client(tag, rivulet_config::import::MAX_BYTES, agent);
    let downloaded = crate::import::fetch(&client, &parsed).await?;
    let source = Some((url, user_agent));
    let first = crate::import::first(downloaded.clone(), source, registry.clone()).await?;
    let first = first.with_own(own, registry).map_err(|clash| match clash {
        Clash::Name(name) => EngineError::RequestFailure {
            message: format!("something in it has the name of the endpoint '{name}' here"),
            reason: Reason::import_name_taken(name),
        },
        Clash::Invalid(errors) => EngineError::Invalid(errors),
    })?;
    Ok((first, downloaded))
}

/// What a configuration takes from an address.
pub(crate) enum Provided {
    /// It follows it as a whole.
    Whole,
    /// Its nodes, through this subscription.
    Nodes(Tag),
}

fn not_updated(error: &str, reason: Option<&Reason>) -> EngineError {
    match reason {
        Some(reason) => EngineError::RequestFailure {
            message: error.into(),
            reason: reason.clone(),
        },
        None => EngineError::InvalidRequest(error.into()),
    }
}

/// Whether the update that led to this status brought what the provider has.
pub(crate) fn updated(status: &ManagedStatus) -> Result<(), EngineError> {
    match &status.failure {
        Some(failure) => Err(not_updated(&failure.error, failure.details.as_ref())),
        None => Ok(()),
    }
}

/// [`updated`] for a subscription.
pub(crate) fn nodes_updated(status: &SubscriptionStatus) -> Result<(), EngineError> {
    match &status.error {
        Some(error) => Err(not_updated(error, status.details.as_ref())),
        None => Ok(()),
    }
}

pub(super) fn changed_meanwhile() -> EngineError {
    EngineError::InvalidRequest("the configuration changed meanwhile".into())
}

/// What a new configuration is to be called.
pub(crate) enum Wish {
    /// This, which has to be free.
    Exactly(String),
    /// This, or with a number after it.
    Like(String),
    Missing,
}

impl Wish {
    /// `name`, or what the provider calls what was downloaded.
    pub fn new(
        name: Option<String>,
        downloaded: Option<&(FirstProfile, Downloaded)>,
        first_use: bool,
    ) -> Self {
        let provider = || downloaded.and_then(|(first, _)| first.name.clone());
        match (name, first_use) {
            (Some(name), false) => Self::Exactly(name),
            (name, _) => name.or_else(provider).map_or(Self::Missing, Self::Like),
        }
    }
}

impl Stored<'_> {
    /// The configuration that is from the address `url` already, preferring
    /// `current`: it follows it, or has all its subscribed nodes from there.
    /// One asked for with another user agent may be something else.
    pub fn at_address(
        &self,
        url: &str,
        user_agent: Option<&str>,
        current: &str,
    ) -> Result<Option<(String, Provided)>, EngineError> {
        let same = |download: &RemoteRuleSet, agent: &str| {
            download.url == url && user_agent.is_none_or(|asked| asked == agent)
        };
        let mut names = self.catalog.listed(current)?;
        names.sort_by_key(|name| name != current);
        Ok(names.into_iter().find_map(|name| {
            let text = fs::read_to_string(self.catalog.path(&name)).ok()?;
            let config = rivulet_config::parse_config(&text, self.registry).ok()?;
            let provided = match config.managed() {
                Some(source) => {
                    same(&source.download, &source.user_agent).then_some(Provided::Whole)
                }
                None => {
                    let mut all = config.subscriptions().iter();
                    match (all.next(), all.next()) {
                        (Some((tag, only)), None) => match &only.source {
                            Source::Remote {
                                download,
                                user_agent,
                            } if same(download, user_agent) => Some(Provided::Nodes(tag.clone())),
                            _ => None,
                        },
                        _ => None,
                    }
                }
            };
            provided.map(|provided| (name, provided))
        }))
    }

    /// What a file with this text amounts to, with what was kept of a
    /// provider or another device.
    pub async fn read(&self, text: &str) -> Result<FileLayer, EngineError> {
        let local = rivulet_config::parse_config_with_device(text, &self.device, self.registry)
            .map_err(EngineError::Invalid)?;
        FileLayer::from_text(Arc::new(local), text)
            .load_follow(None, self.state_dir, self.registry)?
            .load_managed(None, self.cache_dir, self.registry, None)
            .await
    }

    /// The nodes its subscriptions have.
    async fn subscriptions(&self, file: &FileLayer) -> Result<Entries, EngineError> {
        subscriptions::load(
            &file.config,
            self.registry,
            self.base_dir,
            Some(self.cache_dir),
            None,
            file.seed.as_ref(),
        )
        .await
    }

    /// The part of an apply that needs neither ports nor the network.
    pub async fn check(&self, file: &FileLayer) -> Result<Checked, EngineError> {
        let entries = self.subscriptions(file).await?;
        let effective = subscriptions::effective(&file.config, self.registry, &entries)?;
        crate::apply::build_order(self.registry, &effective)?;
        if self.rules_later {
            return Ok(Checked {
                entries,
                findings: Vec::new(),
            });
        }
        let place = crate::rulesets::Place {
            base: self.base_dir,
            cache: Some(self.cache_dir),
            memory: crate::rulesets::allowance(self.memory_limit),
            known: None,
        };
        let compiled = crate::check::compile(&effective, self.registry, place).await?;
        Ok(Checked {
            entries,
            findings: crate::check::findings(&file.config, &compiled.rules),
        })
    }

    /// A name for a new configuration.
    fn new_name(&self, wish: &Wish) -> Result<String, EngineError> {
        match wish {
            Wish::Exactly(name) => {
                self.catalog.destination(name)?;
                Ok(name.clone())
            }
            Wish::Like(like) => self.name_like(like, None),
            Wish::Missing => Err(EngineError::InvalidRequest(
                "a new configuration needs a name".into(),
            )),
        }
    }

    /// `like`, or with a number after it when another than `own` has it.
    fn name_like(&self, like: &str, own: Option<&str>) -> Result<String, EngineError> {
        super::name_ok(like)?;
        let names = self.catalog.names()?;
        Ok(free_name(like, |name| {
            own != Some(name)
                && (name == super::DEFAULT
                    || names.iter().any(|n| n == name)
                    || fs::symlink_metadata(self.catalog.path(name)).is_ok())
        }))
    }

    /// What the configuration `own` can be called now that is more like the
    /// name wished for it.
    pub fn better_name(&self, wish: &Wish, own: &str) -> Result<Option<String>, EngineError> {
        let Wish::Like(like) = wish else {
            return Ok(None);
        };
        let name = self.name_like(like, Some(own))?;
        Ok((name != own).then_some(name))
    }

    /// The layer of a configuration that follows the address it was just
    /// downloaded from, with what came: nothing is downloaded again to use
    /// it.
    pub async fn followed(
        &self,
        first: &FirstProfile,
        downloaded: Downloaded,
    ) -> Result<FileLayer, EngineError> {
        let mut file = self.read(&first.config_text).await?;
        if let Some(entry) = file.managed.take() {
            let entry = entry.starting_with(first.preview.clone(), downloaded);
            file.config = entry.local.clone();
            return FileLayer::with_managed(file, entry, self.registry);
        }
        if let (true, Some(tag)) = (first.nodes_only, file.config.subscriptions().keys().next()) {
            let now = now_ms();
            let interval = given_interval(downloaded.interval, &downloaded.text);
            file.seed = Some(Seed {
                tag: tag.clone(),
                cache: Arc::new(CacheFile {
                    interval,
                    text: downloaded.text.into(),
                    etag: downloaded.validators.etag,
                    last_modified: downloaded.validators.last_modified,
                    checked_ms: now,
                    updated_ms: now,
                    userinfo: downloaded.userinfo.as_deref().and_then(UserInfo::parse),
                }),
            });
        }
        Ok(file)
    }

    /// Keeps what a checked layer was made of besides its file, so that the
    /// next one to read the file finds it.
    pub fn keep(&self, file: &FileLayer, entries: &Entries) -> Result<(), EngineError> {
        if let Some(entry) = &file.managed
            && entry.preview().is_some()
        {
            entry.save_for_commit()?;
        }
        if let Some(seed) = &file.seed {
            subscriptions::save_seed(entries, seed)?;
        }
        Ok(())
    }

    /// A new configuration: from an address, or with `text`.
    pub async fn new_file(
        &self,
        wish: &Wish,
        downloaded: Option<(FirstProfile, Downloaded)>,
        text: &str,
    ) -> Result<(String, FileLayer), EngineError> {
        let name = self.new_name(wish)?;
        let file = match downloaded {
            Some((first, downloaded)) => self.followed(&first, downloaded).await?,
            None => self.read(text).await?,
        };
        Ok((name, file))
    }

    /// The text of a copy of `name`: its file, or for one that follows
    /// another device everything it amounts to, as when it stops following.
    pub async fn copied(&self, name: &str) -> Result<String, EngineError> {
        let (_, text) = self.file(name)?;
        let follow = match self.read(&text).await {
            Ok(file) => file.follow,
            // To be put right in the copy.
            Err(EngineError::Invalid(_)) => None,
            Err(e) => return Err(e),
        };
        match (follow, self.base_dir) {
            (Some(entry), Some(dir)) => entry.as_ordinary(dir, self.registry),
            _ => Ok(text),
        }
    }

    /// Checks a new configuration and writes its file.
    pub async fn add(&self, name: &str, file: &FileLayer) -> Result<PathBuf, EngineError> {
        let checked = self.check(file).await?;
        self.keep(file, &checked.entries)?;
        let path = self.catalog.destination(name)?;
        let text = file.text.as_deref().expect("a file's layer");
        self.catalog.write_new(&path, text)?;
        Ok(path)
    }

    /// The generation a configuration has: its newest version, or that of
    /// the device settings when they change with it.
    pub fn generation(&self, name: &str) -> io::Result<u64> {
        let device = match self.selected.as_deref() {
            Some(selected) if selected == name => crate::device::generation(&self.device),
            _ => 0,
        };
        Ok(self.versions.last(name)?.max(device))
    }

    fn check_generation(&self, name: &str, base: Option<u64>) -> Result<u64, EngineError> {
        let current = self.generation(name)?;
        if base.is_some_and(|base| base != current) {
            return Err(EngineError::Conflict { current });
        }
        Ok(current)
    }

    /// Keeps what a file holds as a version of it.
    pub fn keep_version(&self, name: &str, file: &FileLayer, made: Made) -> Option<u64> {
        let kept = self
            .versions
            .record(name, self.running, file, made)
            .map(|v| v.map(|v| v.id));
        kept.unwrap_or_else(|e| {
            (self.failed)(e);
            None
        })
    }

    /// The configuration `name` as its file has it.
    pub async fn open(&self, name: &str) -> Result<Layers, EngineError> {
        let (path, text) = self.file(name)?;
        let file = self.read(&text).await?;
        Ok(alone(name, path, file))
    }

    /// [`Self::open`] to put something else in its place, which a file that
    /// cannot be read must not prevent; whether it can.
    pub async fn open_to_replace(&self, name: &str) -> Result<(Layers, bool), EngineError> {
        let (path, text) = self.file(name)?;
        let mut readable = true;
        let file = match self.read(&text).await {
            Err(EngineError::Invalid(_)) => {
                let blank =
                    rivulet_config::parse_config_with_device(BLANK, &self.device, self.registry)
                        .map_err(EngineError::Invalid)?;
                readable = false;
                FileLayer::from_text(Arc::new(blank), &text)
            }
            file => file?,
        };
        Ok((alone(name, path, file), readable))
    }

    fn file(&self, name: &str) -> Result<(PathBuf, String), EngineError> {
        let path = self.catalog.existing(name)?;
        let text = fs::read_to_string(&path)?;
        Ok((path, text))
    }

    /// What `edit` makes of it.
    async fn propose(
        &self,
        name: &str,
        layers: &Layers,
        edit: Edit<'_>,
    ) -> Result<Proposal, EngineError> {
        let config = layers.file.config.clone();
        let dirs = (self.state_dir, self.cache_dir);
        let proposal = layers::propose(layers, &config, edit, self.registry, dirs).await?;
        let own = self.selected.as_deref() == Some(name);
        if !own && proposal.config.device() != config.device() {
            return Err(EngineError::InvalidRequest(
                "device settings do not belong to one configuration; change them with device.set"
                    .into(),
            ));
        }
        Ok(proposal)
    }

    /// Previews a change to it.
    pub async fn plan(&self, name: &str, request: &PlanRequest) -> Result<Preview, EngineError> {
        let edit = match request.target {
            Some(PlanTarget::Write | PlanTarget::Takeover) => {
                plan_edit(&request.input, request.target)?
            }
            _ => {
                return Err(EngineError::InvalidRequest(format!(
                    "'{name}' is not in use; only changes to its file can be previewed"
                )));
            }
        };
        let before = match edit {
            Edit::WriteText(_) => self.open_to_replace(name).await?.0,
            _ => self.open(name).await?,
        };
        let proposal = self.propose(name, &before, edit).await?;
        let checked = self.check(&proposal.layers.file).await?;
        let text = proposal.write.as_ref().filter(|_| request.file);
        Ok(Preview {
            base_generation: self.generation(name)?,
            diff: rivulet_config::diff(&before.file.config, &proposal.config),
            facts: Vec::new(),
            facts_unchanged: 0,
            facts_omitted: 0,
            affected_flows: 0,
            rebuilt: Vec::new(),
            dns: None,
            invalidated: Vec::new(),
            file: text.map(|write| write.text.clone()),
            findings: checked.findings,
            takeover: proposal.takeover.clone(),
        })
    }

    /// Changes it. Returns the version it is then.
    pub async fn change(
        &self,
        name: &str,
        mut change: Change<'_>,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let (before, readable) = match change.edit {
            Edit::WriteText(_) | Edit::Restore(_) => self.open_to_replace(name).await?,
            _ => (self.open(name).await?, true),
        };
        guard.check_source(change.base_sha256, before.file.text.as_deref())?;
        if let Some(expected) = change.base_path
            && before.path.as_deref().and_then(Path::to_str) != Some(expected)
        {
            return Err(EngineError::FileChanged(
                "the configuration is at another path".into(),
            ));
        }
        let current = self.check_generation(name, change.base_generation)?;
        if let Edit::Restore(back) = &mut change.edit {
            back.over.clone_from(&before.file.text);
        }
        let proposal = Box::pin(self.propose(name, &before, change.edit)).await?;
        guard.check_config(&before.file.config, &proposal.config)?;
        if readable {
            self.keep_version(name, &before.file, Made::default());
        }
        let generation = self.commit(name, &before, &proposal).await?;
        let made = Made {
            source: Some(change.source),
            actor: change.actor.name,
            account: change.actor.account,
            from_device: crate::apply::from_device(),
            brought: self.brought(&proposal.layers.file).await,
        };
        let version = self.keep_version(name, &proposal.layers.file, made);
        Ok(version.max(generation).unwrap_or(current))
    }

    /// Changes the device settings, which go with it. Returns their
    /// generation then.
    pub async fn set_device(&self, name: &str, update: &DeviceUpdate) -> Result<u64, EngineError> {
        let before = self.open(name).await?;
        let current = self.check_generation(name, Some(update.base_generation))?;
        let old = before.file.config.device();
        let device = rivulet_config::structure::update_device(old, &update.changes)
            .map_err(|e| EngineError::Invalid(vec![e]))?;
        let proposal = self.propose(name, &before, Edit::Device(&device)).await?;
        let generation = self.commit(name, &before, &proposal).await?;
        Ok(generation.unwrap_or(current))
    }

    /// Checks a change to it and writes it. Returns the generation of the
    /// device settings if they changed.
    async fn commit(
        &self,
        name: &str,
        before: &Layers,
        proposal: &Proposal,
    ) -> Result<Option<u64>, EngineError> {
        let checked = self.check(&proposal.layers.file).await?;
        self.keep(&proposal.layers.file, &checked.entries)?;
        let device = proposal.config.device();
        let generation = if device == before.file.config.device() {
            None
        } else {
            // First, as when an engine runs: a renamed endpoint has its
            // identity under both names if the file cannot be written.
            let last = self.running.max(self.versions.last(name)?);
            let next = last.checked_add(1).ok_or(EngineError::Exhausted)?;
            fs::create_dir_all(self.state_dir)?;
            crate::device::save(self.state_dir, next, device)?;
            Some(next)
        };
        if let Some(write) = &proposal.write {
            let over = before.file.text.as_deref();
            layers::replace_config_file(&write.path, &write.text, over).map_err(|e| {
                if e.kind() == io::ErrorKind::WouldBlock {
                    EngineError::FileChanged(e.to_string())
                } else {
                    EngineError::Io(e)
                }
            })?;
        }
        Ok(generation)
    }

    /// It as `config.get` shows it.
    pub async fn view(&self, name: &str) -> Result<ConfigView, EngineError> {
        let layers = self.open(name).await?;
        let generation = self.generation(name)?;
        let mut view = layers
            .view()
            .config_view(generation, &layers.file.config, self.registry);
        let effective = self.with_nodes(&layers.file).await?;
        view.subscriptions = crate::nodes::of(&effective);
        Ok(view)
    }

    /// It with the nodes its subscriptions downloaded.
    pub async fn effective(&self, name: &str) -> Result<Arc<rivulet_config::Config>, EngineError> {
        self.with_nodes(&self.open(name).await?.file).await
    }

    /// How many nodes each subscription has.
    fn brought<'b>(&'b self, file: &'b FileLayer) -> BoxFuture<'b, BTreeMap<String, u64>> {
        Box::pin(async move {
            match self.with_nodes(file).await {
                Ok(effective) => crate::apply::brought(&effective),
                Err(_) => BTreeMap::new(),
            }
        })
    }

    async fn with_nodes(
        &self,
        file: &FileLayer,
    ) -> Result<Arc<rivulet_config::Config>, EngineError> {
        let entries = self.subscriptions(file).await?;
        subscriptions::effective(&file.config, self.registry, &entries)
    }

    /// What each of its versions changed, oldest first.
    pub fn history(&self, name: &str) -> Result<Vec<HistoryEntry>, EngineError> {
        self.catalog.existing(name)?;
        Ok(self.versions.list(name)?)
    }

    /// The configuration `old` is called `new`, or is gone, while no engine
    /// runs; one that takes its name later is another.
    pub fn renamed(&self, old: &str, new: Option<&str>) {
        if let Err(e) = self.versions.moved(old, new) {
            (self.failed)(e);
        }
        let (mut history, _) = crate::state::load_history(self.state_dir, self.registry);
        if crate::history::renamed(&mut history, old, new)
            && let Err(e) = crate::state::store_history(self.state_dir, &history)
        {
            (self.failed)(e);
        }
    }

    /// The source it follows, for asking it for something new with
    /// [`managed::Entry::fetch`].
    pub async fn provider(&self, name: &str) -> Result<managed::Entry, EngineError> {
        let entry = self.open(name).await?.file.managed;
        let entry = entry.ok_or_else(managed::no_source)?;
        direct(entry.source().download.download_detour.as_ref())?;
        Ok(entry)
    }

    /// How following its provider goes.
    pub async fn status(&self, name: &str) -> Result<Option<ManagedStatus>, EngineError> {
        let file = self.open(name).await?.file;
        Ok(file.managed.map(|entry| entry.status(None)))
    }

    /// Takes in what `asked`, its provider, answered.
    pub async fn take_answer(
        &self,
        name: &str,
        asked: &managed::Entry,
        answer: Result<managed::Answer, Failure>,
    ) -> Result<ManagedStatus, EngineError> {
        let mut layers = self.open(name).await?;
        let now = layers.file.managed.as_ref();
        if now.is_none_or(|now| now.source() != asked.source()) {
            return Err(changed_meanwhile());
        }
        self.keep_version(name, &layers.file, Made::default());
        if self.receive(&mut layers, answer).await? {
            let actor = Actor::requested();
            let made = Made {
                source: Some(HistorySource::ManagedUpdate),
                actor: actor.name,
                account: actor.account,
                ..Made::default()
            };
            self.keep_version(name, &layers.file, made);
        }
        let entry = layers.file.managed.expect("a followed provider");
        Ok(entry.status(None))
    }

    /// Returns whether the content is new.
    async fn receive(
        &self,
        layers: &mut Layers,
        answer: Result<managed::Answer, Failure>,
    ) -> Result<bool, EngineError> {
        let checked = now_ms();
        let mut entry = layers.file.managed.clone().ok_or_else(managed::no_source)?;
        let taken = async {
            let mut entry = entry.clone();
            let changed = entry.receive(answer?, checked, self.registry).await?;
            let mut file = layers.file.clone();
            if changed {
                file = file
                    .with_managed(entry, self.registry)
                    .map_err(|e| unusable(&e))?;
                self.check(&file).await.map_err(|e| unusable(&e))?;
            } else {
                file.managed = Some(entry);
            }
            Ok::<_, Failure>((file, changed))
        }
        .await;
        let changed = match taken {
            Ok((file, changed)) => {
                layers.file = file;
                changed
            }
            Err(failure) => {
                entry.failed(checked, failure);
                layers.file.managed = Some(entry);
                false
            }
        };
        let entry = layers.file.managed.as_ref().expect("a followed provider");
        entry.save().await?;
        Ok(changed)
    }

    /// How its subscriptions are.
    pub async fn statuses(&self, name: &str) -> Result<Vec<SubscriptionStatus>, EngineError> {
        let entries = self.subscriptions(&self.open(name).await?.file).await?;
        Ok(entries
            .iter()
            .map(|(tag, entry)| entry.status(tag, None))
            .collect())
    }

    /// It as `profile.list` shows it.
    pub async fn info(
        &self,
        name: &str,
        current: bool,
        links: &Links,
        decision: Option<Reason>,
    ) -> ProfileInfo {
        let path = self.catalog.path(name);
        let config = fs::read_to_string(&path)
            .ok()
            .and_then(|text| rivulet_config::parse_config(&text, self.registry).ok());
        let follows = config
            .as_ref()
            .and_then(|config| config.follow())
            .map(|source| FollowSource {
                device: source.device.clone(),
                device_name: links.name_of(&source.device),
                profile: source.profile.clone(),
            });
        let provider = config
            .as_ref()
            .and_then(|config| crate::hand_back::provider(&self.versions, name, config));
        let managed = match config.filter(|config| config.managed().is_some()) {
            Some(config) => {
                let entry = managed::Entry::load(Arc::new(config), None, self.cache_dir).await;
                Some(entry.status(decision))
            }
            None => None,
        };
        ProfileInfo {
            name: name.to_owned(),
            current,
            startup: name == self.catalog.startup,
            source: managed.as_ref().map(|status| status.source.clone()),
            provider,
            updated_at_ms: managed.as_ref().and_then(|status| status.updated_at_ms),
            checked_at_ms: managed
                .filter(|status| status.failure.is_none())
                .and_then(|status| status.checked_at_ms),
            modified_at_ms: modified_at_ms(&path),
            follows,
        }
    }

    /// Reads one of its subscriptions again.
    pub async fn update_subscription(
        &self,
        name: &str,
        tag: &Tag,
        road: Road<'_>,
    ) -> Result<SubscriptionStatus, EngineError> {
        let file = self.open(name).await?.file;
        let mut entries = self.subscriptions(&file).await?;
        let mut entry = entries
            .get(tag)
            .cloned()
            .ok_or_else(|| EngineError::NotFound(format!("subscription '{tag}'")))?;
        direct(entry.detour())?;
        let fits = |entry: &subscriptions::Entry| {
            entries.insert(tag.clone(), entry.clone());
            subscriptions::effective(&file.config, self.registry, &entries).map(|_| ())
        };
        entry.update(tag, road, self.registry, fits).await?;
        Ok(entry.status(tag, None))
    }
}

fn unusable(error: &EngineError) -> Failure {
    Failure::new(
        rivulet_control::RuleSetErrorKind::InvalidContent,
        managed::describe("provider configuration failed validation", error),
        Reason::managed_invalid_content(),
    )
}

/// The layers of a configuration that is not in use: its file.
fn alone(name: &str, path: std::path::PathBuf, file: FileLayer) -> Layers {
    Layers {
        selection: Some(Selection {
            name: name.into(),
            epoch: None,
            capture: None,
        }),
        path: Some(path),
        file,
        overlays: Vec::new(),
        next_id: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::cache_key;
    use rivulet_config::import::{Remote, first_profile};

    /// The names are those 0.0.0 gave: whatever version downloaded, the next
    /// one finds it, also for a configuration that is not in use, and for the
    /// subscription its nodes become.
    #[tokio::test]
    async fn a_new_version_finds_what_a_configuration_not_in_use_downloaded() {
        const URL: &str = "http://localhost/profile";
        const AGENT: &str = "rivulet/0.0.0 (mihomo compatible)";
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::new();
        registry
            .register_outbound(rivulet_proto_socks::SocksOutboundFactory)
            .unwrap();
        let anchor = dir.path().join("config.jsonc");
        fs::write(&anchor, BLANK).unwrap();
        let (state, cache) = (dir.path().join("state"), dir.path().join("cache"));
        let stored = Stored {
            catalog: Catalog::new(&anchor),
            state_dir: &state,
            cache_dir: &cache,
            base_dir: Some(dir.path()),
            registry: &registry,
            device: "{}".into(),
            selected: None,
            memory_limit: None,
            rules_later: false,
            versions: Versions::new(&state, &registry, 20),
            running: 0,
            failed: Box::new(|e| panic!("{e}")),
        };
        let text = "proxies:\n  - {name: hk, type: socks5, server: 127.0.0.1, port: 1}\n\
             proxy-groups:\n  - {name: pick, type: select, proxies: [hk]}\nrules:\n  - MATCH,pick\n";
        let remote = Remote {
            url: URL,
            user_agent: None,
            name: Some("airport"),
        };
        let first = first_profile(text.into(), Some(remote), &registry).unwrap();
        let downloaded = Downloaded {
            text: text.into(),
            name: Some("airport".into()),
            ..Downloaded::default()
        };
        let wish = Wish::Like("airport".into());
        let made = stored.new_file(&wish, Some((first, downloaded)), "").await;
        let (name, file) = made.unwrap();
        stored.add(&name, &file).await.unwrap();
        let whole = cache_key(URL.bytes().chain([0]).chain(AGENT.bytes()));
        let files = |kind: &str| -> Vec<_> {
            let entries = fs::read_dir(cache.join(kind)).unwrap();
            let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect()
        };
        assert_eq!(files("managed"), [format!("{whole}.json")]);
        let nodes = async || stored.view(&name).await.unwrap().config["nodes"].clone();
        assert_eq!(nodes().await[0]["name"], "hk");

        let change = Change {
            edit: Edit::Takeover(None),
            base_path: None,
            base_sha256: None,
            base_generation: None,
            source: HistorySource::Takeover,
            actor: Actor::requested(),
        };
        stored
            .change(&name, change, ControlGuard::Open)
            .await
            .unwrap();
        let tag = b"airport\0".iter().copied();
        let nodes = cache_key(tag.chain(URL.bytes()).chain([0]).chain(AGENT.bytes()));
        assert_eq!(files("subscriptions"), [format!("{nodes}.json")]);
        let members = stored.view(&name).await.unwrap().subscriptions;
        let names = members["airport"].iter().map(|node| node.name.as_str());
        assert_eq!((members.len(), names.collect::<Vec<_>>()), (1, vec!["hk"]));
    }
}
