//! What is answered while no kernel runs: a phone gets, reads and changes
//! its configurations, and pairs, before its VPN is on.
//!
//! Every configuration is one that is not in use then (`Stored`), the
//! selected one too, which is the one meant when none is named. Requests
//! leave over this device's own network.
use crate::{
    Engine, EngineError, Registry,
    apply::Actor,
    engine::{ControlGuard, write_edit},
    import::{Downloaded, System},
    layers::Edit,
    link::{self, Links},
    profiles::{self, Catalog, Change, Provided, Stored, Wish},
    state::{self, RuntimeStore},
    versions::Versions,
};
use rivulet_config::{ComponentSettings, Config};
use rivulet_control::{
    RpcError,
    methods::{Reply, Request},
    types::{
        CreatedProfile, DeviceSettings, Empty, GroupKind, GroupStatus, HistorySource, LogLevel,
        LogList, LogQuery, ManagedStatus, RenameProfile, RuntimeState, Selection,
        SubscriptionStatus, Version,
    },
};
use rivulet_core::tag::Tag;
use serde_json::{Map, Value};
use std::{fs, io, path::Path, sync::Arc};

/// The log of the last run, in the state directory ([`keep_log`]).
const LAST_LOG: &str = "last-log.json";
/// Entries of it kept.
const LAST_LOG_ENTRIES: u32 = 500;

/// Keeps the newest entries of the stopping `engine`'s log for `logs.read`
/// while none runs.
pub fn keep_log(state_dir: &Path, engine: &Engine) -> io::Result<()> {
    crate::prepare_state_dir(state_dir)?;
    let log = engine.logs(&LogQuery {
        limit: LAST_LOG_ENTRIES,
        ..LogQuery::default()
    });
    let bytes = serde_json::to_vec(&log).map_err(io::Error::other)?;
    state::write_atomic(&state_dir.join(LAST_LOG), &bytes)
}

/// Another run began: the log kept is not that of the last one any more,
/// should this one end without a word.
pub fn forget_log(state_dir: &Path) {
    if crate::check_state_dir(state_dir).is_err() {
        return;
    }
    let _ = fs::remove_file(state_dir.join(LAST_LOG));
}

/// What [`keep_log`] left of the entries matching `query`, as the engine's
/// own log answers.
fn kept_log(state_dir: &Path, query: &LogQuery) -> Result<LogList, EngineError> {
    let bytes = match fs::read(state_dir.join(LAST_LOG)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(LogList {
                entries: Vec::new(),
                level: LogLevel::Info,
                capacity: 0,
            });
        }
        Err(e) => return Err(e.into()),
    };
    let mut log: LogList = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    log.entries.retain(|e| {
        query.level.is_none_or(|level| e.level <= level)
            && query.before_seq.is_none_or(|seq| e.seq < seq)
    });
    let older = log.entries.len().saturating_sub(query.limit as usize);
    log.entries.drain(..older);
    Ok(log)
}

/// Calls the configuration in `config_file` `name`, as `profile.rename` does,
/// unless it is called so. No engine may run on it.
pub async fn name_startup(
    config_file: &Path,
    state_dir: &Path,
    cache_dir: &Path,
    registry: &Registry,
    name: &str,
) -> Result<(), EngineError> {
    let old = Catalog::new(config_file).startup;
    if old == name {
        return Ok(());
    }
    let place = Place {
        config_file,
        state_dir,
        cache_dir,
        registry,
    };
    let rename = Request::ProfileRename(RenameProfile {
        name: old,
        new_name: name.into(),
    });
    place.answer(rename).await.map(|_| ())
}

/// The selected profile with locally available managed, followed and
/// subscription nodes. Does not start the engine or download anything.
pub async fn offline_config(
    config_file: &Path,
    state_dir: &Path,
    cache_dir: &Path,
    registry: &Registry,
) -> Result<Arc<Config>, EngineError> {
    Place {
        config_file,
        state_dir,
        cache_dir,
        registry,
    }
    .effective()
    .await
}

/// Answers a control request with what the state and cache directories and
/// the configurations of an installation started with `config_file` hold:
/// pairing (`link.status`, `link.join`, `link.rename`, `link.remove`,
/// `link.profiles`, `follow.start`), the configurations (`profile.list`,
/// `profile.create`, `profile.rename`, `profile.delete`, `profile.switch`,
/// `config.schema`, `config.get`, `config.plan` for a change to the file,
/// `config.write`, `config.takeover`, `config.history`, `config.rollback`,
/// `managed.status`, `managed.update`, `follow.status`, `subscription.list`,
/// `subscription.update`), the member the next start uses in a group of the
/// selected one (`selector.select`; `state.get` has the mode, these groups
/// and their members, but nothing measured or running), the device settings,
/// which go with the selected one (`device.get`, `device.set`), and the last
/// run's log (`logs.read`, see [`keep_log`]). No engine may run on them.
pub async fn request(
    config_file: &Path,
    state_dir: &Path,
    cache_dir: &Path,
    registry: &Registry,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let request = Request::parse(method, params)?;
    let place = Place {
        config_file,
        state_dir,
        cache_dir,
        registry,
    };
    let reply = place.answer(request).await.map_err(|e| e.to_rpc())?;
    reply.encode(method)
}

/// Keeps `download`, what [`crate::first_profile`] made the configuration in
/// `config_file` of, so that its first start does not ask the address again.
/// Returns whether it is that configuration. No engine may run on it.
pub async fn keep_download(
    config_file: &Path,
    state_dir: &Path,
    cache_dir: &Path,
    registry: &Registry,
    download: &str,
) -> Result<bool, EngineError> {
    crate::prepare_state_dir(state_dir)?;
    let downloaded: Downloaded = serde_json::from_str(download).map_err(io::Error::other)?;
    let text = fs::read_to_string(config_file)?;
    let config = rivulet_config::parse_config(&text, registry).map_err(EngineError::Invalid)?;
    let value = config.value();
    let source = value.get("managed").unwrap_or(&value["subscriptions"][0]);
    let field = |name: &str| source[name].as_str().map(str::to_owned);
    let Some(url) = field("url") else {
        return Ok(false);
    };
    let source = Some((url, field("user_agent")));
    let first = crate::import::first(downloaded.clone(), source, registry.clone()).await?;
    if first.config_text != text {
        return Ok(false);
    }
    let place = Place {
        config_file,
        state_dir,
        cache_dir,
        registry,
    };
    let stored = place.stored()?;
    let file = stored.followed(&first, downloaded).await?;
    stored.keep(&file, &stored.check(&file).await?.entries)?;
    Ok(true)
}

struct Place<'a> {
    config_file: &'a Path,
    state_dir: &'a Path,
    cache_dir: &'a Path,
    registry: &'a Registry,
}

impl Place<'_> {
    fn stored(&self) -> Result<Stored<'_>, EngineError> {
        let device = crate::device::read(self.state_dir)?;
        let running = state::last_generation(self.state_dir)?;
        Ok(Stored {
            catalog: Catalog::new(self.config_file),
            state_dir: self.state_dir,
            cache_dir: self.cache_dir,
            base_dir: self.config_file.parent(),
            registry: self.registry,
            running: running.max(crate::device::generation(&device)),
            device,
            selected: Some(profiles::selected(self.config_file)?),
            memory_limit: None,
            rules_later: false,
            versions: Versions::new(
                self.state_dir,
                self.registry,
                crate::engine::DEFAULT_HISTORY_LIMIT,
            ),
            // The change is made all the same.
            failed: Box::new(|_| {}),
        })
    }

    /// The configuration a request is about.
    fn name(&self, named: Option<String>) -> Result<String, EngineError> {
        match named {
            Some(name) => Ok(name),
            None => profiles::selected(self.config_file),
        }
    }

    /// What a new configuration takes over from the selected one, if there
    /// is one that works.
    fn own_parts(&self) -> Map<String, Value> {
        let text = profiles::selected_config_file(self.config_file).and_then(fs::read_to_string);
        let config = text
            .ok()
            .and_then(|text| rivulet_config::parse_config(&text, self.registry).ok());
        config.map_or_else(Map::new, |config| {
            rivulet_config::import::own_parts(config.value())
        })
    }

    async fn change(
        &self,
        named: Option<String>,
        change: Change<'_>,
    ) -> Result<Version, EngineError> {
        let name = self.name(named)?;
        let stored = self.stored()?;
        let generation = stored.change(&name, change, ControlGuard::Open).await?;
        Ok(Version { generation })
    }

    fn rename(&self, name: &str, new_name: &str) -> Result<(), EngineError> {
        let stored = self.stored()?;
        let req = RenameProfile {
            name: name.into(),
            new_name: new_name.into(),
        };
        profiles::rename_offline(self.config_file, &req)?;
        Links::new(self.state_dir, true).profile_renamed(name, new_name);
        stored.renamed(name, Some(new_name));
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<(), EngineError> {
        let stored = self.stored()?;
        profiles::delete_offline(self.config_file, name)?;
        stored.renamed(name, None);
        Ok(())
    }

    /// Asks its provider for something new now.
    async fn update(&self, name: &str, part: &Provided) -> Result<(), EngineError> {
        match part {
            Provided::Whole => profiles::updated(&self.update_managed(name).await?),
            Provided::Nodes(tag) => {
                profiles::nodes_updated(&self.update_subscription(name, tag).await?)
            }
        }
    }

    async fn update_managed(&self, name: &str) -> Result<ManagedStatus, EngineError> {
        let (stored, system) = (self.stored()?, System::new()?);
        let entry = stored.provider(name).await?;
        let answer = entry.fetch(system.road(), &tag("managed")).await;
        stored.take_answer(name, &entry, answer).await
    }

    async fn update_subscription(
        &self,
        name: &str,
        tag: &Tag,
    ) -> Result<SubscriptionStatus, EngineError> {
        let (stored, system) = (self.stored()?, System::new()?);
        stored.update_subscription(name, tag, system.road()).await
    }

    async fn switch(&self, name: &str) -> Result<(), EngineError> {
        let stored = self.stored()?;
        let file = stored.open(name).await?.file;
        profiles::arrived(&file)?;
        stored.check(&file).await?;
        profiles::select_profile(self.config_file, name)
    }

    /// The selected configuration with the nodes of its subscriptions.
    async fn effective(&self) -> Result<Arc<Config>, EngineError> {
        self.stored()?.effective(&self.name(None)?).await
    }

    /// The mode and the picks the next start goes on with.
    async fn state(&self) -> Result<RuntimeState, EngineError> {
        let config = self.effective().await?;
        let (picks, ..) = RuntimeStore::load(self.state_dir);
        let mode = picks.mode();
        let mut state = RuntimeState {
            modes: crate::control::modes(&config, &mode),
            mode,
            selectors: Default::default(),
            components: Vec::new(),
            subscriptions: crate::nodes::of(&config),
            groups: Default::default(),
            latency: Default::default(),
        };
        let whole = crate::nodes::Whole::of(&state.subscriptions);
        let choices = crate::facts::initial_groups(self.registry, &config, &picks);
        for (group, members) in selectors(&config) {
            let (tcp, udp) = &choices[group];
            let member = tcp.as_ref().map(Tag::to_string);
            if let Some(member) = &member {
                state.selectors.insert(group.to_string(), member.clone());
            }
            let mut status = GroupStatus {
                kind: GroupKind::Selector,
                manual: true,
                members: members.iter().map(Tag::to_string).collect(),
                subscriptions: Vec::new(),
                tcp: member,
                udp: udp.as_ref().map(Tag::to_string),
                last_probe_ms: None,
                in_use: false,
            };
            whole.fold(&mut status);
            state.groups.insert(group.to_string(), status);
        }
        Ok(state)
    }

    /// Has the next start use this member of a group.
    async fn select(&self, selection: &Selection) -> Result<(), EngineError> {
        let config = self.effective().await?;
        let (group, member) = (&selection.group, &selection.member);
        let Some((group, members)) =
            selectors(&config).find(|(tag, ..)| tag.as_str() == group.as_str())
        else {
            return Err(EngineError::NotFound(format!("selector '{group}'")));
        };
        let Some(member) = members.iter().find(|tag| tag.as_str() == member.as_str()) else {
            return Err(EngineError::NotFound(format!(
                "member '{member}' of selector '{group}'"
            )));
        };
        let (picks, warning) = RuntimeStore::load(self.state_dir);
        if let Some(problem) = warning {
            let message =
                rivulet_core::fs::quarantine(&self.state_dir.join(state::STATE_FILE), problem)?;
            eprintln!("{message}");
        }
        picks.select(group.clone(), member.clone());
        fs::create_dir_all(self.state_dir)?;
        Ok(picks.persist()?)
    }

    async fn answer(&self, request: Request) -> Result<Reply, EngineError> {
        crate::prepare_state_dir(self.state_dir)?;
        Ok(match request {
            Request::StateGet(_) => Reply::StateGet(self.state().await?),
            Request::SelectorSelect(selection) => {
                self.select(&selection).await?;
                Reply::SelectorSelect(Empty {})
            }
            Request::ProfileList(_) => {
                let stored = self.stored()?;
                let links = Links::new(self.state_dir, true);
                let selected = profiles::selected(self.config_file)?;
                let mut rows = Vec::new();
                for name in stored.catalog.listed(&selected)? {
                    // The first one is there only once something is.
                    if stored.catalog.path(&name).try_exists()? {
                        let current = name == selected;
                        rows.push(stored.info(&name, current, &links, None).await);
                    }
                }
                Reply::ProfileList(rows)
            }
            Request::ProfileCreate(req) => {
                profiles::one_source(&req)?;
                let stored = self.stored()?;
                let earlier = req.first_use.then(|| stored.catalog.first_use()).flatten();
                if let Some(url) = &req.url {
                    let current = profiles::selected(self.config_file)?;
                    let agent = req.user_agent.as_deref();
                    if let Some((name, part)) = stored.at_address(url, agent, &current)? {
                        self.update(&name, &part).await?;
                        if req.select {
                            self.switch(&name).await?;
                        }
                        if let Some(earlier) = earlier.filter(|earlier| *earlier != name) {
                            let _ = self.delete(&earlier);
                        }
                        return Ok(Reply::ProfileCreate(CreatedProfile {
                            name,
                            existing: true,
                        }));
                    }
                }
                if let Some(name) = req.name.as_ref().filter(|_| !req.first_use) {
                    // Before anything is downloaded.
                    stored.catalog.destination(name)?;
                }
                let downloaded = match req.url {
                    Some(url) => {
                        let (system, tag) = (System::new()?, tag("new"));
                        let road = system.road();
                        let agent = req.user_agent;
                        let (own, registry) = (self.own_parts(), self.registry);
                        Some(profiles::download(road, &tag, url, agent, own, registry).await?)
                    }
                    None => None,
                };
                let text = match (&downloaded, req.config) {
                    (Some(_), _) => String::new(),
                    (None, Some(text)) => text,
                    (None, None) => {
                        let from = self.name(req.from)?;
                        stored.copied(&from).await?
                    }
                };
                let wish = Wish::new(req.name, downloaded.as_ref(), req.first_use);
                let (name, file) = stored.new_file(&wish, downloaded, &text).await?;
                let path = stored.add(&name, &file).await?;
                profiles::chosen_offline(self.config_file, &name, &path, req.select)?;
                let made = |name| CreatedProfile {
                    name,
                    existing: false,
                };
                if !req.first_use {
                    return Ok(Reply::ProfileCreate(made(name)));
                }
                // As the engine does it.
                if let Some(earlier) = earlier {
                    let _ = self.delete(&earlier);
                }
                let name = match stored.better_name(&wish, &name)? {
                    Some(better) => self
                        .rename(&name, &better)
                        .map_or(name.clone(), |()| better),
                    None => name,
                };
                stored.catalog.made_in_first_use(&name)?;
                Reply::ProfileCreate(made(name))
            }
            Request::ProfileRename(req) => {
                self.rename(&req.name, &req.new_name)?;
                Reply::ProfileRename(Empty {})
            }
            Request::ProfileDelete(req) => {
                self.delete(&req.name)?;
                Reply::ProfileDelete(Empty {})
            }
            Request::ProfileSwitch(req) => {
                self.switch(&req.name).await?;
                let generation = self.stored()?.generation(&req.name)?;
                Reply::ProfileSwitch(Version { generation })
            }
            Request::LogsRead(query) => Reply::LogsRead(kept_log(self.state_dir, &query)?),
            Request::ConfigSchema(_) => Reply::ConfigSchema(rivulet_config::schema::schema()),
            Request::UpdateInstall(_)
            | Request::UpdateCheck(_)
            | Request::UpdateDownload(_)
            | Request::UpdateTake(_)
            | Request::UpdateStatus(_)
            | Request::UpdateCancel(_)
            | Request::UpdateSet(_) => {
                crate::app_update::offline(self.state_dir)
                    .answer(request)
                    .await?
            }
            Request::DeviceGet(_) => {
                let (stored, name) = (self.stored()?, self.name(None)?);
                Reply::DeviceGet(DeviceSettings {
                    generation: stored.generation(&name)?,
                    settings: stored.open(&name).await?.file.config.device().clone(),
                })
            }
            Request::DeviceSet(update) => {
                let (stored, name) = (self.stored()?, self.name(None)?);
                let generation = stored.set_device(&name, &update).await?;
                Reply::DeviceSet(Version { generation })
            }
            Request::FollowStatusMethod(_) => {
                let layers = self.stored()?.open(&self.name(None)?).await?;
                let links = Links::new(self.state_dir, true);
                Reply::FollowStatusMethod(links.follow_status(&layers))
            }
            Request::ConfigGet(query) => {
                let name = self.name(query.profile)?;
                let stored = self.stored()?;
                let view = match query.generation {
                    Some(id) => {
                        let view = stored.versions.view(&name, id)?;
                        view.ok_or_else(|| missing(id))?
                    }
                    None => stored.view(&name).await?,
                };
                Reply::ConfigGet(rivulet_control::types::ConfigPage::new(view, query.offset))
            }
            Request::ConfigPlan(request) => {
                let name = self.name(request.profile.clone())?;
                Reply::ConfigPlan(self.stored()?.plan(&name, &request).await?)
            }
            Request::ConfigWrite(request) => {
                let change = Change {
                    edit: write_edit(&request)?,
                    base_path: request.base_path.as_deref(),
                    base_sha256: request.base_sha256.as_deref(),
                    base_generation: request.base_generation,
                    source: HistorySource::Write,
                    actor: Actor::new(&request.actor, &None),
                };
                Reply::ConfigWrite(self.change(request.profile.clone(), change).await?)
            }
            Request::ConfigTakeover(request) => {
                let change = Change {
                    edit: Edit::Takeover(request.patch.as_deref()),
                    base_path: None,
                    base_sha256: None,
                    base_generation: request.base_generation,
                    source: HistorySource::Takeover,
                    actor: Actor::new(&request.actor, &None),
                };
                Reply::ConfigTakeover(self.change(request.profile.clone(), change).await?)
            }
            Request::ConfigHandBack(request) => {
                let change = Change {
                    edit: Edit::HandBack,
                    base_path: None,
                    base_sha256: None,
                    base_generation: request.base_generation,
                    source: HistorySource::Write,
                    actor: Actor::new(&request.actor, &None),
                };
                Reply::ConfigHandBack(self.change(request.profile.clone(), change).await?)
            }
            Request::ConfigHistory(query) => {
                let name = self.name(query.profile)?;
                Reply::ConfigHistory(self.stored()?.history(&name)?)
            }
            Request::ConfigRollback(request) => {
                let name = self.name(request.profile)?;
                let id = request.generation;
                let past = self.stored()?.versions.past(&name, id)?;
                let actor = request.actor;
                let change = Change {
                    edit: Edit::Restore(past.ok_or_else(|| missing(id))?.back),
                    base_path: None,
                    base_sha256: None,
                    base_generation: request.base_generation,
                    source: HistorySource::Rollback,
                    actor: Some(actor.unwrap_or_else(|| format!("rollback to {id}"))).into(),
                };
                Reply::ConfigRollback(self.change(Some(name), change).await?)
            }
            Request::ManagedStatusMethod(query) => {
                let name = self.name(query.profile)?;
                Reply::ManagedStatusMethod(self.stored()?.status(&name).await?)
            }
            Request::ManagedUpdate(query) => {
                let name = self.name(query.profile)?;
                Reply::ManagedUpdate(self.update_managed(&name).await?)
            }
            Request::SubscriptionList(query) => {
                let name = self.name(query.profile)?;
                Reply::SubscriptionList(self.stored()?.statuses(&name).await?)
            }
            Request::SubscriptionUpdateMethod(request) => {
                let name = self.name(request.profile)?;
                let tag = Tag::new(request.tag.as_str())
                    .map_err(|e| EngineError::InvalidRequest(e.into()))?;
                Reply::SubscriptionUpdateMethod(self.update_subscription(&name, &tag).await?)
            }
            request => {
                link::offline::answer(self.config_file, self.state_dir, self.registry, request)
                    .await?
            }
        })
    }
}

/// Manual groups and their members.
fn selectors(config: &Config) -> impl Iterator<Item = (&Tag, &[Tag])> {
    config
        .components()
        .iter()
        .filter_map(|(id, component)| match &component.settings {
            ComponentSettings::Selector { members, .. } => Some((&id.tag, members.as_slice())),
            _ => None,
        })
}

fn tag(name: &str) -> Tag {
    Tag::new(name).expect("static tag")
}

fn missing(id: u64) -> EngineError {
    EngineError::NotFound(format!("generation {id}"))
}
