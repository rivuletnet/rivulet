//! Managed provider profile lifecycle and its last known good configuration.
use crate::{
    Engine, EngineError, Registry,
    apply::ControlState,
    download::{Failure, Fetched, Road, Validators},
    engine::{ControlGuard, FlowPolicy, Inner, check_generation},
    layers::{self, Edit, FileLayer, now_ms},
    remote::{at, backoff, cache_key, jittered, random, write_atomic},
    subscriptions::{CacheFile, Seed},
};
use rivulet_config::{
    Config,
    import::{self, MAX_BYTES, Preview, Provided},
    managed::{self, Source},
    subscriptions::{UserInfo, user_agent_in_cache_key},
};
use rivulet_control::{
    Event,
    RuleSetErrorKind::{Address, Cache, Http, InvalidContent},
    types::{
        HandBack, HistorySource, ManagedFailure, ManagedPending, ManagedRevision, ManagedStatus,
        Takeover,
    },
};
use rivulet_core::reason::Reason;
use rivulet_core::tag::Tag;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::io::AsyncReadExt;

const CACHE_LIMIT: usize = 12 * MAX_BYTES + (256 << 10);

/// Subdirectory of the cache directory holding what providers sent.
pub(crate) const DIRECTORY: &str = "managed";

/// Where what the provider `source` sent is kept.
pub(crate) fn cache_path(cache: &Path, source: &Source) -> PathBuf {
    let url = source.download.url.bytes();
    let agent = user_agent_in_cache_key(&source.user_agent).bytes();
    let key = cache_key(url.chain([0]).chain(agent));
    cache.join(DIRECTORY).join(format!("{key}.json"))
}

pub(crate) type Digest = [u8; rivulet_tls::crypto::SHA256_LEN];

#[derive(Clone, Deserialize, Serialize)]
struct Accepted {
    preview: Preview,
    digest: Option<Digest>,
    updated_at_ms: u64,
    /// What the provider sent. Caches from before it was kept have none.
    #[serde(default)]
    text: Option<Arc<str>>,
}

impl Accepted {
    /// Tells apart what makes a difference, which a comment in the content
    /// does not.
    fn sections(&self) -> Digest {
        sections(&self.preview)
    }
}

fn sections(preview: &Preview) -> Digest {
    let bytes = serde_json::to_vec(&preview.fragment).expect("a configuration is JSON");
    rivulet_tls::crypto::sha256(&[&bytes])
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Cached {
    accepted: Option<Arc<Accepted>>,
    /// The sections last sent, when the user went back to others: they stay
    /// away until the provider sends something else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held: Option<Digest>,
    etag: Option<String>,
    last_modified: Option<String>,
    checked_at_ms: Option<u64>,
    failure: Option<ManagedFailure>,
    failures: u32,
    /// What the provider calls the configuration.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    userinfo: Option<UserInfo>,
    /// How often the provider wants to be asked.
    #[serde(default)]
    interval: Option<Duration>,
}

/// What a download brought besides new content.
pub(crate) struct Answer {
    /// The content, unless the provider says it is what it was.
    content: Option<(Digest, String)>,
    validators: Validators,
    name: Option<String>,
    userinfo: Option<UserInfo>,
    interval: Option<Duration>,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub local: Arc<Config>,
    path: PathBuf,
    /// Serializes requests and identifies the source across a configuration change.
    lock: Arc<tokio::sync::Mutex<()>>,
    cached: Cached,
    due: u64,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Managed").finish_non_exhaustive()
    }
}

impl Entry {
    pub(crate) async fn load(local: Arc<Config>, old: Option<&Self>, cache_dir: &Path) -> Self {
        let source = local.managed().expect("managed source");
        let path = cache_path(cache_dir, source);
        if let Some(old) = old.filter(|old| {
            old.source().download.url == source.download.url
                && old.source().user_agent == source.user_agent
        }) {
            let mut entry = old.clone();
            if old.source() != source {
                entry.lock = Arc::default();
                entry.due = now_ms();
            }
            entry.local = local;
            return entry;
        }
        let mut cached = load_cache(&path).await.unwrap_or_default();
        if let Some(accepted) = &mut cached.accepted {
            rivulet_config::structure::prerelease::fragment(
                &mut Arc::make_mut(accepted).preview.fragment,
            );
        }
        if cached
            .accepted
            .as_ref()
            .is_none_or(|accepted| accepted.text.is_none())
        {
            // The content itself is wanted, not that it did not change.
            cached.etag = None;
            cached.last_modified = None;
            if cached.failure.is_none() {
                cached.checked_at_ms = None;
            }
            if let Some(accepted) = &mut cached.accepted {
                Arc::make_mut(accepted).digest = None;
            }
        }
        if let Some(failure) = &mut cached.failure
            && failure.details.is_none()
        {
            failure.details = Some(Reason::managed_previous_failure());
        }
        let now = now_ms();
        let due = cached.failure.as_ref().map_or_else(
            || {
                cached.checked_at_ms.map_or(now, |checked| {
                    let interval = source.download.interval(cached.interval);
                    at(checked, jittered(interval, random()))
                })
            },
            |failure| failure.next_attempt_ms,
        );
        Self {
            local,
            path,
            lock: Arc::default(),
            cached,
            due,
        }
    }

    /// The source with what its address was just found to give.
    pub(crate) fn starting_with(
        mut self,
        preview: Preview,
        downloaded: crate::import::Downloaded,
    ) -> Self {
        let now = now_ms();
        let digest = digest(&downloaded.text);
        // Another configuration here may follow the address already: what it
        // has is no newer for having been downloaded once more.
        let updated_at_ms = match &self.cached.accepted {
            Some(accepted) if accepted.digest == Some(digest) => accepted.updated_at_ms,
            _ => now,
        };
        self.cached.accepted = Some(Arc::new(Accepted {
            digest: Some(digest),
            preview,
            updated_at_ms,
            text: Some(downloaded.text.as_str().into()),
        }));
        self.accepted(
            now,
            &Answer {
                content: None,
                interval: import::given_interval(downloaded.interval, &downloaded.text),
                validators: downloaded.validators,
                name: downloaded
                    .name
                    .or_else(|| import::written_name(&downloaded.text)),
                userinfo: downloaded.userinfo.as_deref().and_then(UserInfo::parse),
            },
        );
        self
    }

    pub(crate) fn source(&self) -> &Source {
        self.local.managed().expect("managed source")
    }

    /// How often the provider is asked.
    fn interval(&self) -> Duration {
        self.source().download.interval(self.cached.interval)
    }

    /// When to ask it for something new.
    pub(crate) fn due(&self) -> u64 {
        self.due
    }

    pub(crate) fn preview(&self) -> Option<&Preview> {
        Some(&self.cached.accepted.as_ref()?.preview)
    }

    /// What to call the configuration, or a subscription to its address.
    pub(crate) fn name(&self) -> String {
        let url = &self.source().download.url;
        self.cached
            .name
            .clone()
            .or_else(|| import::address_name(url))
            .unwrap_or_else(|| "Subscription".into())
    }

    /// Usage and expiry, when the provider reports them.
    pub(crate) fn userinfo(&self) -> Option<UserInfo> {
        self.cached.userinfo
    }

    /// The nodes the provider gave.
    pub(crate) fn nodes(&self) -> Arc<[Tag]> {
        let nodes = self.preview().map_or(&[][..], |p| &p.fragment.nodes);
        let name = |node: &serde_json::Value| Tag::new(node["name"].as_str()?).ok();
        nodes.iter().filter_map(name).collect()
    }

    /// The accepted sections, for making them the file's own.
    pub(crate) fn provided<'a>(&'a self, name: &'a str) -> Option<Provided<'a>> {
        let accepted = self.cached.accepted.as_ref()?;
        Some(Provided {
            preview: &accepted.preview,
            text: accepted.text.as_deref(),
            name,
        })
    }

    /// The accepted content, for a subscription `tag` to the same address.
    pub(crate) fn seed(&self, tag: Tag) -> Option<Seed> {
        let accepted = self.cached.accepted.as_ref()?;
        // The validators are those of what was sent last.
        let latest = |validator: &Option<String>| {
            let latest = self.cached.held.is_none();
            validator.clone().filter(|_| latest)
        };
        Some(Seed {
            tag,
            cache: Arc::new(CacheFile {
                text: accepted.text.clone()?,
                etag: latest(&self.cached.etag),
                last_modified: latest(&self.cached.last_modified),
                checked_ms: self.cached.checked_at_ms.unwrap_or(accepted.updated_at_ms),
                updated_ms: accepted.updated_at_ms,
                userinfo: self.cached.userinfo,
                interval: self.cached.interval,
            }),
        })
    }

    /// The source with what a subscription to the same address had, the
    /// other way round than [`Self::seed`].
    pub(crate) fn with_nodes_of(&self, cache: &CacheFile, registry: &Registry) -> Option<Self> {
        let local = self.local.value().to_string();
        let preview = managed::convert(&cache.text, &local, registry).ok()?;
        let mut entry = self.clone();
        entry.cached = Cached {
            accepted: Some(Arc::new(Accepted {
                preview,
                digest: Some(digest(&cache.text)),
                updated_at_ms: cache.updated_ms,
                text: Some(cache.text.clone()),
            })),
            etag: cache.etag.clone(),
            last_modified: cache.last_modified.clone(),
            checked_at_ms: Some(cache.checked_ms),
            name: self.cached.name.clone(),
            userinfo: cache.userinfo,
            interval: cache.interval,
            ..Cached::default()
        };
        entry.due = at(cache.checked_ms, jittered(entry.interval(), random()));
        Some(entry)
    }

    fn pending(&self) -> Option<ManagedPending> {
        self.cached.accepted.is_none().then(|| ManagedPending {
            reason: "no usable cached provider configuration; traffic is refused while waiting for the first successful fetch".into(),
            details: Some(Reason::managed_pending()),
        })
    }

    pub(crate) fn status(&self, kernel_decision: Option<Reason>) -> ManagedStatus {
        ManagedStatus {
            kernel_decision,
            source: self.source().download.url.clone(),
            name: Some(self.name()),
            userinfo: self.cached.userinfo,
            expiring_ms: Some(crate::attention::EXPIRING_MS),
            update_interval_ms: Some(crate::latency::millis(self.interval())),
            checked_at_ms: self.cached.checked_at_ms,
            updated_at_ms: self.cached.accepted.as_ref().map(|data| data.updated_at_ms),
            format: self.preview().map(|preview| preview.format),
            report: self.preview().map(|preview| preview.report.clone()),
            failure: self.cached.failure.clone(),
            pending: self.pending(),
            held: self.cached.held.is_some(),
        }
    }

    pub(crate) fn revision(&self) -> ManagedRevision {
        ManagedRevision {
            source: self.local.value()["managed"].clone(),
            format: self.preview().map(|preview| preview.format),
            report: self.preview().map(|preview| preview.report.clone()),
            updated_at_ms: self.cached.accepted.as_ref().map(|data| data.updated_at_ms),
        }
    }

    /// Which sections were accepted.
    pub(crate) fn accepted_sections(&self) -> Option<Digest> {
        Some(self.cached.accepted.as_ref()?.sections())
    }

    /// What was accepted, as the provider sent it.
    pub(crate) fn accepted_text(&self) -> Option<Arc<str>> {
        self.cached.accepted.as_ref()?.text.clone()
    }

    /// Goes back to what the provider had sent before. What it sent last
    /// does not come back by itself.
    pub(crate) fn restore(&mut self, before: layers::Accepted) -> Result<(), EngineError> {
        self.lock = Arc::default();
        let revision = before.revision;
        let (Some(format), Some(report), Some(updated_at_ms)) =
            (revision.format, revision.report, revision.updated_at_ms)
        else {
            // Nothing had arrived then, which is nothing to go back to.
            return Ok(());
        };
        let fragment = managed::fragment(&before.config).ok_or_else(|| {
            EngineError::InvalidRequest(
                "managed configuration history is missing its routing sections".into(),
            )
        })?;
        let accepted = Accepted {
            preview: Preview {
                format,
                fragment,
                report,
                name: None,
                userinfo: None,
            },
            digest: before.text.as_deref().map(digest),
            updated_at_ms,
            text: before.text,
        };
        let sections = accepted.sections();
        let latest = self.cached.held.or_else(|| self.accepted_sections());
        self.cached.held = latest.filter(|latest| *latest != sections);
        self.cached.accepted = Some(Arc::new(accepted));
        Ok(())
    }

    /// What was accepted, as the provider sent it.
    fn digest(&self) -> Option<&Digest> {
        self.cached.accepted.as_ref()?.digest.as_ref()
    }

    /// Asks the provider for something new.
    pub(crate) async fn fetch(&self, road: Road<'_>, tag: &Tag) -> Result<Answer, Failure> {
        let source = self.source();
        let client = road.client(tag, MAX_BYTES, &source.user_agent);
        let validators = Validators {
            etag: self.cached.etag.clone(),
            last_modified: self.cached.last_modified.clone(),
        };
        let fetched = client
            .get(
                &source.download.parsed,
                &validators,
                self.cached.accepted.is_some(),
            )
            .await
            .map_err(|e| {
                if e.reason.code == rivulet_control::ReasonCode::KernelPolicyDenied {
                    return e;
                }
                let message = format!("managed configuration download failed ({:?})", e.kind);
                e.with_message(message)
            })?;
        let info = |header: Option<String>| header.as_deref().and_then(UserInfo::parse);
        match fetched {
            Fetched::NotModified {
                userinfo,
                name,
                interval,
            } if self.cached.accepted.is_some() => Ok(Answer {
                content: None,
                validators,
                name: name.or_else(|| self.cached.name.clone()),
                userinfo: info(userinfo).or(self.cached.userinfo),
                interval: interval.or(self.cached.interval),
            }),
            Fetched::NotModified { .. } => Err(Failure::new(
                Http,
                "provider returned 304 without a cached profile",
                Reason::download_no_cached_content(),
            )),
            Fetched::Content {
                body,
                validators,
                userinfo,
                name,
                interval,
            } => {
                let digest = rivulet_tls::crypto::sha256(&[&body]);
                let text = String::from_utf8(body).map_err(|_| {
                    Failure::new(
                        InvalidContent,
                        "provider configuration is not UTF-8",
                        Reason::managed_invalid_content(),
                    )
                })?;
                Ok(Answer {
                    validators,
                    name: name.or_else(|| import::written_name(&text)),
                    userinfo: info(userinfo),
                    interval: import::given_interval(interval, &text),
                    content: Some((digest, text)),
                })
            }
        }
    }

    /// Takes in what [`Self::fetch`] brought. Returns whether the content is
    /// new; it still has to be checked with the file then.
    pub(crate) async fn receive(
        &mut self,
        answer: Answer,
        checked: u64,
        registry: &Registry,
    ) -> Result<bool, Failure> {
        self.accepted(checked, &answer);
        let Some((digest, text)) = answer.content else {
            return Ok(false);
        };
        if self.digest() == Some(&digest) {
            self.cached.held = None;
            return Ok(false);
        }
        let local = self.local.value().to_string();
        let registry = registry.clone();
        let text: Arc<str> = text.into();
        let source = text.clone();
        let preview =
            tokio::task::spawn_blocking(move || managed::convert(&source, &local, &registry))
                .await
                .map_err(|_| {
                    Failure::new(
                        InvalidContent,
                        "provider configuration conversion stopped",
                        Reason::managed_invalid_content(),
                    )
                })??;
        if self.cached.held == Some(sections(&preview)) {
            return Ok(false);
        }
        self.cached.held = None;
        self.cached.accepted = Some(Arc::new(Accepted {
            preview,
            digest: Some(digest),
            updated_at_ms: checked,
            text: Some(text),
        }));
        Ok(true)
    }

    pub(crate) fn discard_cache(&mut self, error: &EngineError) {
        self.cached = Cached::default();
        self.failed(
            now_ms(),
            Failure::new(
                InvalidContent,
                describe("cached provider configuration is unusable", error),
                Reason::managed_invalid_content(),
            ),
        );
    }

    fn accepted(&mut self, checked: u64, answer: &Answer) {
        self.cached.etag.clone_from(&answer.validators.etag);
        self.cached
            .last_modified
            .clone_from(&answer.validators.last_modified);
        self.cached.name.clone_from(&answer.name);
        self.cached.userinfo = answer.userinfo;
        self.cached.interval = answer.interval;
        self.cached.checked_at_ms = Some(checked);
        self.cached.failures = 0;
        self.cached.failure = None;
        self.due = at(checked, jittered(self.interval(), random()));
    }

    pub(crate) fn failed(&mut self, checked: u64, failure: Failure) {
        self.cached.checked_at_ms = Some(checked);
        self.cached.failures =
            failure.retry_attempts(self.cached.failures, self.cached.accepted.is_some());
        let delay = if self.cached.failures == 0 {
            jittered(self.interval(), random())
        } else {
            backoff(self.cached.failures, self.interval())
        };
        self.due = at(checked, delay);
        self.cached.failure = Some(ManagedFailure {
            category: failure.kind,
            error: failure.message,
            details: Some(failure.reason),
            next_attempt_ms: self.due,
        });
    }

    fn cache_bytes(&self) -> std::io::Result<Vec<u8>> {
        let bytes = serde_json::to_vec(&self.cached).map_err(std::io::Error::other)?;
        if bytes.len() > CACHE_LIMIT {
            return Err(std::io::Error::other(
                "managed configuration cache is too large",
            ));
        }
        Ok(bytes)
    }

    pub(crate) async fn save(&self) -> std::io::Result<()> {
        write_atomic(&self.path, self.cache_bytes()?).await
    }

    pub(crate) fn save_for_commit(&self) -> std::io::Result<()> {
        crate::remote::write_atomic_file(&self.path, &self.cache_bytes()?)
    }
}

pub(crate) fn digest(text: &str) -> Digest {
    rivulet_tls::crypto::sha256(&[text.as_bytes()])
}

async fn load_cache(path: &Path) -> Option<Cached> {
    if !tokio::fs::metadata(path).await.ok()?.is_file() {
        return None;
    }
    let file = tokio::fs::File::open(path).await.ok()?;
    let mut bytes = Vec::new();
    file.take(CACHE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > CACHE_LIMIT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn cache_failure() -> Failure {
    Failure::new(
        Cache,
        "could not save managed configuration cache",
        Reason::resource_cache(),
    )
}

pub(crate) fn describe(stage: &str, error: &EngineError) -> String {
    match error {
        EngineError::Invalid(diagnostics) => {
            let path = diagnostics.first().map_or("/", |d| d.path.as_str());
            format!("{stage} at {}", rivulet_control::hide_queries_in(path))
        }
        EngineError::Prepare { component, .. } => {
            format!("{stage} while preparing {:?}", component.kind)
        }
        EngineError::Policy(_) => format!("{stage} while compiling route or DNS policy"),
        EngineError::Io(_) => format!("{stage} while writing the cache"),
        _ => stage.into(),
    }
}

impl Engine {
    pub(crate) async fn takeover_guarded(
        &self,
        request: &Takeover,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        self.change_source(
            crate::profiles::Change {
                edit: Edit::Takeover(request.patch.as_deref()),
                base_path: None,
                base_sha256: None,
                base_generation: request.base_generation,
                source: HistorySource::Takeover,
                actor: crate::apply::Actor::new(&request.actor, &request.account),
            },
            request.profile.as_deref(),
            &request.replaces_overlays,
            request.connection_policy.map(Into::into),
            guard,
        )
        .await
    }

    pub(crate) async fn hand_back_guarded(
        &self,
        request: &HandBack,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        self.change_source(
            crate::profiles::Change {
                edit: Edit::HandBack,
                base_path: None,
                base_sha256: None,
                base_generation: request.base_generation,
                source: HistorySource::Write,
                actor: crate::apply::Actor::new(&request.actor, &request.account),
            },
            request.profile.as_deref(),
            &[],
            None,
            guard,
        )
        .await
    }

    /// Changes where the routing of a configuration comes from.
    async fn change_source(
        &self,
        change: crate::profiles::Change<'_>,
        profile: Option<&str>,
        replaces_overlays: &[u64],
        policy: Option<FlowPolicy>,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let mut ctl = self.inner.control.lock().await;
        if let Some(name) = self.inner.other(&ctl, profile)? {
            return self
                .inner
                .change_other(&mut ctl, &name, change, guard)
                .await;
        }
        let current = self.inner.snapshot.load_full();
        check_generation(change.base_generation, &current)?;
        let layers = ctl.layers.without(replaces_overlays);
        let proposal = self
            .inner
            .propose_on(&layers, &current, change.edit)
            .await?;
        guard.check(&current, &proposal)?;
        self.inner
            .commit(
                &mut ctl,
                proposal,
                current.base_dir.clone(),
                policy,
                change.actor,
                change.source,
            )
            .await
    }
}

pub(crate) fn no_source() -> EngineError {
    EngineError::NotFound("managed configuration source".into())
}

impl Inner {
    pub(crate) fn announce_managed_pending(&self, source: Option<&Entry>) {
        if let Some(pending) = source.and_then(Entry::pending) {
            self.publish(Event::ManagedPending(pending));
        } else {
            self.events.clear_managed_pending();
        }
    }

    pub(crate) async fn managed_status(&self) -> Option<ManagedStatus> {
        let status = self
            .control
            .lock()
            .await
            .layers
            .file
            .managed
            .as_ref()?
            .status(self.env.kernel_decision("managed.download_route"));
        Some(status)
    }

    pub(crate) async fn update_managed_now(self: &Arc<Self>) -> Result<ManagedStatus, EngineError> {
        let lock = self
            .control
            .lock()
            .await
            .layers
            .file
            .managed
            .as_ref()
            .ok_or_else(no_source)?
            .lock
            .clone();
        let inner = self.clone();
        let update = async move {
            let guard = lock.lock().await;
            let result = inner.refresh_managed(&lock, None).await;
            drop(guard);
            inner.remotes_changed.notify_one();
            result
        };
        tokio::spawn(rivulet_control::Requester::current().scope(update))
            .await
            .map_err(|_| {
                EngineError::InvalidRequest("managed configuration update stopped".into())
            })?
    }

    pub(crate) async fn schedule_managed(self: &Arc<Self>, now: u64) -> Option<u64> {
        let ctl = self.control.lock().await;
        let entry = ctl.layers.file.managed.as_ref()?;
        if entry.due > now {
            return Some(entry.due);
        }
        // The updater wakes the scheduler when it finishes. The guard also
        // keeps a manual check from racing the automatic one.
        let lock = entry.lock.clone();
        let guard = lock.clone().try_lock_owned().ok()?;
        let inner = self.clone();
        tokio::spawn(async move {
            let _ = inner.refresh_managed(&lock, Some(now)).await;
            drop(guard);
            inner.remotes_changed.notify_one();
        });
        None
    }

    async fn refresh_managed(
        &self,
        lock: &Arc<tokio::sync::Mutex<()>>,
        due: Option<u64>,
    ) -> Result<ManagedStatus, EngineError> {
        let entry = self
            .control
            .lock()
            .await
            .layers
            .file
            .managed
            .clone()
            .filter(|entry| Arc::ptr_eq(&entry.lock, lock))
            .ok_or_else(no_source)?;
        if due.is_some_and(|now| entry.due > now) || self.is_retired() {
            Ok(entry.status(self.env.kernel_decision("managed.download_route")))
        } else {
            let downloaded = self.fetch_managed(&entry).await;
            let mut ctl = self.control.lock().await;
            let old = ctl
                .layers
                .file
                .managed
                .clone()
                .filter(|entry| Arc::ptr_eq(&entry.lock, lock))
                .ok_or_else(no_source)?;
            if self.is_retired() || self.env.root.is_cancelled() {
                return Ok(old.status(self.env.kernel_decision("managed.download_route")));
            }
            let checked = now_ms();
            let result = match downloaded {
                Ok(answer) => {
                    self.accept_managed(&mut ctl, old.clone(), answer, checked)
                        .await
                }
                Err(failure) => Err(failure),
            };
            if let Err(failure) = result {
                let mut entry = old;
                let persist = failure.kind != Cache;
                let repeated = failure.refused()
                    && entry
                        .cached
                        .failure
                        .as_ref()
                        .and_then(|f| f.details.as_ref())
                        == Some(&failure.reason);
                let cached = entry.cached.accepted.is_some();
                if cached && failure.refused() {
                    self.attention_managed_updated();
                }
                entry.failed(checked, failure);
                if persist && entry.save().await.is_err() {
                    self.publish(Event::StateProblem(
                        rivulet_control::StateProblem::not_saved(
                            rivulet_control::StateStore::ManagedStatus,
                        ),
                    ));
                }
                if !repeated && let Some(failure) = &entry.cached.failure {
                    self.publish_download(Event::ManagedFailed(failure.clone()), cached);
                }
                ctl.layers.file.managed = Some(entry);
            } else {
                self.attention_managed_updated();
                self.announce_providers(&ctl);
            }
            Ok(ctl
                .layers
                .file
                .managed
                .as_ref()
                .ok_or_else(no_source)?
                .status(self.env.kernel_decision("managed.download_route")))
        }
    }

    async fn fetch_managed(&self, entry: &Entry) -> Result<Answer, Failure> {
        let source = entry.source();
        let tag = Tag::new("managed").expect("static tag");
        let dialer = self
            .download_dialer(&source.download, "managed", &tag)
            .map_err(|e| Failure::new(Address, e, Reason::download_address()))?;
        let road = Road {
            dialer: dialer.as_ref(),
            tls: &self.http_tls,
            pool: &self.env.pool,
        };
        entry.fetch(road, &tag).await
    }

    async fn accept_managed(
        &self,
        ctl: &mut ControlState,
        mut entry: Entry,
        answer: Answer,
        checked: u64,
    ) -> Result<(), Failure> {
        if !entry.receive(answer, checked, &self.env.registry).await? {
            entry.save().await.map_err(|_| cache_failure())?;
            ctl.layers.file.managed = Some(entry);
            return Ok(());
        }
        let file = FileLayer::with_managed(ctl.layers.file.clone(), entry, &self.env.registry)
            .map_err(|e| {
                Failure::new(
                    InvalidContent,
                    describe("provider configuration failed validation", &e),
                    Reason::managed_invalid_content(),
                )
            })?;
        let current = self.snapshot.load_full();
        let proposal = self
            .propose(ctl, &current, Edit::Provider(file))
            .await
            .map_err(|e| {
                Failure::new(
                    InvalidContent,
                    describe("provider configuration failed preview", &e),
                    Reason::managed_invalid_content(),
                )
            })?;
        self.preview_proposal(ctl, &current, &proposal, current.base_dir.as_deref())
            .await
            .map_err(|e| {
                Failure::new(
                    InvalidContent,
                    describe("provider configuration failed preview", &e),
                    Reason::managed_invalid_content(),
                )
            })?;
        // Who asked for this update, or the provider when it was due.
        let mut actor = crate::apply::Actor::requested();
        actor.name.get_or_insert_with(|| "managed provider".into());
        self.commit(
            ctl,
            proposal,
            current.base_dir.clone(),
            None,
            actor,
            HistorySource::ManagedUpdate,
        )
        .await
        .map_err(|e| {
            if matches!(e, EngineError::Io(_)) {
                Failure::new(
                    Cache,
                    describe("provider configuration could not be applied", &e),
                    Reason::resource_cache(),
                )
            } else {
                Failure::new(
                    InvalidContent,
                    describe("provider configuration could not be applied", &e),
                    Reason::managed_invalid_content(),
                )
            }
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_config::{import::Format, parse_config};

    /// The name is the one 0.0.0 gave it: an update must not lose the
    /// provider's configuration when the provider cannot be reached.
    #[tokio::test]
    async fn a_new_version_finds_the_profile_the_one_before_downloaded() {
        let config = r#"{"managed":{"url":"http://localhost/profile"}}"#;
        let config = Arc::new(parse_config(config, &crate::Registry::new()).unwrap());
        let entry = Entry::load(config, None, Path::new("cache")).await;
        assert_eq!(entry.path, Path::new("cache/managed/78444ef820bdf9aa.json"));
    }

    #[tokio::test]
    async fn a_cache_without_an_accepted_profile_cannot_validate_a_request() {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(
            parse_config(
                r#"{"managed":{"url":"http://localhost/profile"}}"#,
                &crate::Registry::new(),
            )
            .unwrap(),
        );
        let entry = Entry::load(config.clone(), None, dir.path()).await;
        write_atomic(&entry.path, br#"{"accepted":null,"etag":"v1","last_modified":"old","checked_at_ms":123,"failures":0}"#.to_vec()).await.unwrap();
        let restored = Entry::load(config, None, dir.path()).await;
        assert!(restored.cached.etag.is_none() && restored.cached.last_modified.is_none());
        assert!(restored.due <= now_ms());
    }

    #[tokio::test]
    async fn failed_check_persists_the_last_accepted_profile_and_its_validators() {
        let dir = tempfile::tempdir().unwrap();
        let local = r#"{"managed":{"url":"http://localhost/profile"}}"#;
        let registry = crate::Registry::new();
        let config = Arc::new(parse_config(local, &registry).unwrap());
        let preview = managed::convert("rules: ['MATCH,DIRECT']", local, &registry).unwrap();
        let mut entry = Entry::load(config.clone(), None, dir.path()).await;
        entry.cached.accepted = Some(Arc::new(Accepted {
            preview,
            digest: None,
            updated_at_ms: 123,
            text: Some("rules: ['MATCH,DIRECT']".into()),
        }));
        entry.accepted(
            123,
            &Answer {
                interval: None,
                content: None,
                validators: Validators {
                    etag: Some("good".into()),
                    last_modified: None,
                },
                name: None,
                userinfo: None,
            },
        );
        entry.failed(
            456,
            Failure::new(
                InvalidContent,
                "invalid provider configuration",
                Reason::managed_invalid_content(),
            ),
        );
        entry.save().await.unwrap();

        let restored = Entry::load(config, None, dir.path()).await;
        assert_eq!(restored.cached.etag.as_deref(), Some("good"));
        let status = restored.status(None);
        assert_eq!(status.format, Some(Format::Clash));
        assert_eq!(status.checked_at_ms, Some(456));
        assert_eq!(status.updated_at_ms, Some(123));
        assert_eq!(status.failure.unwrap().category, InvalidContent);
        assert_eq!(restored.preview().unwrap().fragment.fallback, "direct");
    }
}
