//! Subscription resources and the nodes they contribute to a snapshot.
use crate::stamp::FileStamp;
use crate::{
    download::{Failure, Fetched, FirstDownload, Retry, Road, Validators, read_limited},
    engine::{EngineError, Env, Inner},
    layers::now_ms,
    registry::Registry,
    remote::{at, backoff, jittered, random, write_atomic},
    renames::Renames,
    rulesets::resolve,
};
use rivulet_config::{
    ComponentId, Config,
    import::{self, ContentError, given_interval},
    resolve_subscriptions,
    subscriptions::{
        Import, MAX_BYTES, NodeDefinition, Process, Source, Subscription, UserInfo, parse,
        user_agent_in_cache_key,
    },
};
use rivulet_control::{
    Event,
    RuleSetErrorKind::{Address, Cache, Http, InvalidContent},
    RuleSetFailure, RuleSetFallback,
    types::{
        RuleSetType, SubscriptionChange, SubscriptionPreview, SubscriptionPreviewResult,
        SubscriptionSkipped, SubscriptionStatus,
    },
};
use rivulet_core::{component::ComponentKind, reason::Reason, tag::Tag};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    task::JoinHandle,
};

const LOCAL_RETRY: Duration = Duration::from_secs(60);
const CACHE_LIMIT: usize = MAX_BYTES * 6 + (256 << 10);

/// The last good download of a subscription, as saved.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CacheFile {
    pub text: Arc<str>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub checked_ms: u64,
    pub updated_ms: u64,
    pub userinfo: Option<UserInfo>,
    /// How often the provider wants to be asked.
    #[serde(default)]
    pub interval: Option<Duration>,
}

/// A new subscription whose content is already at hand.
#[derive(Clone)]
pub(crate) struct Seed {
    pub tag: Tag,
    pub cache: Arc<CacheFile>,
}

impl fmt::Debug for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Seed").finish_non_exhaustive()
    }
}

struct Data {
    text: Arc<str>,
    import: Import,
    updated_ms: u64,
}

impl Data {
    async fn reprocess(&self, registry: &Registry, process: &Process) -> Result<Self, Failure> {
        Ok(Self {
            text: self.text.clone(),
            import: parse_text(self.text.clone(), registry.clone(), process.clone()).await?,
            updated_ms: self.updated_ms,
        })
    }
}

#[derive(Clone)]
pub(crate) struct Entry {
    settings: Subscription,
    pub path: Option<PathBuf>,
    stamp: Option<FileStamp>,
    cache: Option<PathBuf>,
    data: Option<Arc<Data>>,
    validators: Validators,
    userinfo: Option<UserInfo>,
    /// How often the provider wants to be asked.
    given_interval: Option<Duration>,
    checked_ms: Option<u64>,
    due: Option<u64>,
    pending: bool,
    failures: u32,
    failure: Option<Failure>,
    lock: Arc<Mutex<()>>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscription").finish_non_exhaustive()
    }
}

pub(crate) type Entries = BTreeMap<Tag, Entry>;

pub(crate) type Migration = BTreeMap<Tag, Option<Tag>>;

fn unfit() -> Failure {
    Failure::new(
        InvalidContent,
        "subscription nodes could not be prepared",
        Reason::subscription_invalid_content(),
    )
}

async fn load_local(path: &Path) -> Result<Arc<str>, Failure> {
    let bytes = read_limited(path, MAX_BYTES).await?;
    Ok(import::utf8(bytes)?.into())
}

pub(crate) async fn parse_text(
    text: Arc<str>,
    registry: Registry,
    process: Process,
) -> Result<Import, Failure> {
    tokio::task::spawn_blocking(move || {
        let mut import = parse(&text, &registry)?;
        process.apply(&mut import);
        Ok(import)
    })
    .await
    .map_err(|_| {
        Failure::new(
            InvalidContent,
            "subscription parser stopped",
            Reason::subscription_invalid_content(),
        )
    })?
    .map_err(|error: ContentError| error.into())
}

/// Subdirectory of the cache directory holding the downloads.
pub(crate) const DIRECTORY: &str = "subscriptions";

/// Where the content of the subscription `tag` is kept, if it is downloaded.
pub(crate) fn cache_path(cache: &Path, tag: &Tag, source: &Source) -> Option<PathBuf> {
    let Source::Remote {
        download,
        user_agent,
    } = source
    else {
        return None;
    };
    let key = crate::remote::cache_key(
        [
            tag.as_str().as_bytes(),
            &[0],
            download.url.as_bytes(),
            &[0],
            user_agent_in_cache_key(user_agent).as_bytes(),
        ]
        .into_iter()
        .flatten()
        .copied(),
    );
    Some(cache.join(DIRECTORY).join(format!("{key}.json")))
}

impl Entry {
    /// Quota information, when the server sends it.
    pub(crate) fn userinfo(&self) -> Option<UserInfo> {
        self.userinfo
    }

    pub(crate) fn new(
        settings: Subscription,
        path: Option<PathBuf>,
        cache: Option<&Path>,
        tag: &Tag,
    ) -> Self {
        let cache = cache.and_then(|dir| cache_path(dir, tag, &settings.source));
        Self {
            settings,
            path,
            cache,
            stamp: None,
            data: None,
            validators: Validators::default(),
            userinfo: None,
            given_interval: None,
            checked_ms: None,
            due: None,
            pending: false,
            failures: 0,
            failure: None,
            lock: Arc::default(),
        }
    }

    /// What the last good download of a subscription in the file brought.
    pub(crate) async fn saved(
        tag: &Tag,
        settings: &Subscription,
        cache: &Path,
    ) -> Option<CacheFile> {
        let path = Self::new(settings.clone(), None, Some(cache), tag).cache?;
        let bytes = read_limited(&path, CACHE_LIMIT).await.ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn same_source(&self, other: &Self) -> bool {
        match (&self.settings.source, &other.settings.source) {
            (Source::Local(_), Source::Local(_)) => self.path == other.path,
            (
                Source::Remote {
                    download: a,
                    user_agent: ua,
                },
                Source::Remote {
                    download: b,
                    user_agent: ub,
                },
            ) => a.url == b.url && ua == ub,
            _ => false,
        }
    }

    pub(crate) fn local_changed(&self) -> bool {
        !self.pending
            && self
                .path
                .as_ref()
                .is_some_and(|path| FileStamp::at(path).ok() != self.stamp)
    }

    fn interval(&self) -> Duration {
        self.interval_given(self.given_interval)
    }

    fn interval_given(&self, given: Option<Duration>) -> Duration {
        match &self.settings.source {
            Source::Local(_) => LOCAL_RETRY,
            Source::Remote { download, .. } => download.interval(given),
        }
    }

    /// Reads the source again, a remote one over `road`.
    async fn fetch(&self, road: Option<Road<'_>>, tag: &Tag) -> Result<Downloaded, Failure> {
        let (
            Source::Remote {
                download,
                user_agent,
            },
            Some(road),
        ) = (&self.settings.source, road)
        else {
            let path = self.path.as_ref().expect("local path");
            let text = load_local(path).await?;
            return Ok(Downloaded {
                text: Some(text),
                validators: Validators::default(),
                userinfo: None,
                interval: None,
            });
        };
        let client = road.client(tag, MAX_BYTES, user_agent);
        let fetched = client
            .get(&download.parsed, &self.validators, self.data.is_some())
            .await?;
        match fetched {
            Fetched::NotModified {
                userinfo, interval, ..
            } if self.data.is_some() => Ok(Downloaded {
                text: None,
                validators: self.validators.clone(),
                userinfo: userinfo
                    .as_deref()
                    .and_then(UserInfo::parse)
                    .or(self.userinfo),
                interval: interval.or(self.given_interval),
            }),
            Fetched::NotModified { .. } => Err(Failure::new(
                Http,
                "HTTP 304 without cached subscription content",
                Reason::download_no_cached_content(),
            )),
            Fetched::Content {
                body,
                validators,
                userinfo,
                interval,
                ..
            } => {
                let text = import::utf8(body)?;
                Ok(Downloaded {
                    interval: given_interval(interval, &text),
                    text: Some(text.into()),
                    validators,
                    userinfo: userinfo.as_deref().and_then(UserInfo::parse),
                })
            }
        }
    }

    /// The nodes of a download, when its content is new.
    async fn read(
        &self,
        mut downloaded: Downloaded,
        registry: &Registry,
    ) -> Result<(Downloaded, Option<Arc<Data>>), Failure> {
        let changed = match downloaded.text.take() {
            Some(text) if self.data.as_ref().is_none_or(|old| old.text != text) => {
                let process = self.settings.process.clone();
                let import = parse_text(text.clone(), registry.clone(), process).await?;
                // The nodes there were are better than none: a list without
                // any is how a provider says that something is wrong.
                if let Some(error) = import.unusable() {
                    return Err(error.into());
                }
                Some(Arc::new(Data {
                    text,
                    import,
                    updated_ms: now_ms(),
                }))
            }
            _ => None,
        };
        Ok((downloaded, changed))
    }

    /// Reads the source of a configuration that is not in use again and
    /// keeps what came for when it is, if `fits` finds it usable.
    pub(crate) async fn update(
        &mut self,
        tag: &Tag,
        road: Road<'_>,
        registry: &Registry,
        fits: impl FnOnce(&Self) -> Result<(), EngineError>,
    ) -> std::io::Result<()> {
        let result = async {
            let downloaded = self.fetch(Some(road), tag).await?;
            let (downloaded, changed) = self.read(downloaded, registry).await?;
            let mut next = self.clone();
            if let Some(data) = &changed {
                next.data = Some(data.clone());
                fits(&next).map_err(|_| unfit())?;
            }
            next.accept_download(downloaded, changed.as_deref(), now_ms())
                .await?;
            Ok(next)
        }
        .await;
        match result {
            Ok(next) => {
                *self = next;
                Ok(())
            }
            Err(error) => self.record_failure(error),
        }
    }

    /// Where a remote one is downloaded through, when not directly.
    pub(crate) fn detour(&self) -> Option<&Tag> {
        match &self.settings.source {
            Source::Remote { download, .. } => download.download_detour.as_ref(),
            Source::Local(_) => None,
        }
    }

    /// Commits the body and validators together before using them.
    async fn accept_download(
        &mut self,
        downloaded: Downloaded,
        changed: Option<&Data>,
        now: u64,
    ) -> Result<(), Failure> {
        let data = changed.or(self.data.as_deref()).expect("usable download");
        if let Some(path) = &self.cache {
            let cache = CacheFile {
                text: data.text.clone(),
                etag: downloaded.validators.etag.clone(),
                last_modified: downloaded.validators.last_modified.clone(),
                checked_ms: now,
                updated_ms: data.updated_ms,
                userinfo: downloaded.userinfo,
                interval: downloaded.interval,
            };
            let bytes = serde_json::to_vec(&cache)
                .map_err(|e| Failure::new(Cache, e.to_string(), Reason::resource_cache()))?;
            write_atomic(path, bytes)
                .await
                .map_err(|e| Failure::new(Cache, e.to_string(), Reason::resource_cache()))?;
            Retry::clear(path)?;
        }
        self.validators = downloaded.validators;
        self.userinfo = downloaded.userinfo;
        self.given_interval = downloaded.interval;
        self.checked_ms = Some(now);
        self.failure = None;
        self.failures = 0;
        self.due = self
            .path
            .is_none()
            .then(|| at(now, jittered(self.interval(), random())));
        Ok(())
    }

    /// A sibling cache write failed and the surviving nodes no longer
    /// fit together. Put back what was in use before this batch.
    async fn restore_cache(&self) -> std::io::Result<()> {
        let Some(path) = &self.cache else {
            return Ok(());
        };
        let Some(data) = &self.data else {
            return tokio::fs::remove_file(path).await;
        };
        let cache = CacheFile {
            text: data.text.clone(),
            etag: self.validators.etag.clone(),
            last_modified: self.validators.last_modified.clone(),
            checked_ms: self.checked_ms.unwrap_or(data.updated_ms),
            updated_ms: data.updated_ms,
            userinfo: self.userinfo,
            interval: self.given_interval,
        };
        write_atomic(path, serde_json::to_vec(&cache)?).await
    }

    fn record_failure(&mut self, error: Failure) -> std::io::Result<()> {
        let retry = Retry::new(
            error,
            self.failures,
            self.interval(),
            now_ms(),
            self.data.is_some(),
        );
        let saved = match &self.cache {
            Some(path) => retry.save(path),
            None => Ok(()),
        };
        self.restore_retry(retry);
        saved
    }

    fn restore_retry(&mut self, retry: Retry) {
        self.checked_ms = Some(retry.checked_ms);
        self.due = Some(retry.due_ms);
        self.failures = retry.attempts;
        self.failure = Some(retry.failure);
    }

    fn needs_first_download(&self) -> bool {
        self.path.is_none() && self.data.is_none() && self.failure.is_none()
    }

    pub(crate) fn missing_download_failure(&self) -> Option<&Reason> {
        if self.data.is_some() || self.path.is_some() {
            return None;
        }
        self.failure.as_ref().map(|failure| &failure.reason)
    }

    pub(crate) fn status(&self, tag: &Tag, kernel_decision: Option<Reason>) -> SubscriptionStatus {
        let mut skipped = BTreeMap::new();
        if let Some(data) = &self.data {
            for skip in &data.import.skipped {
                let count = skipped
                    .entry(skip.reason)
                    .or_insert_with(|| SubscriptionSkipped {
                        reason: skip.reason,
                        count: 0,
                        example: skip.example.clone(),
                        details: Some(skip.reason.details(&skip.example)),
                    });
                count.count += 1;
            }
        }
        SubscriptionStatus {
            kernel_decision,
            tag: tag.to_string(),
            kind: if self.path.is_some() {
                RuleSetType::Local
            } else {
                RuleSetType::Remote
            },
            updated_ms: self.data.as_ref().map(|data| data.updated_ms),
            checked_ms: self.checked_ms,
            nodes: self.data.as_ref().map_or(0, |data| data.import.nodes.len()),
            skipped: skipped.into_values().collect(),
            process: self
                .data
                .as_ref()
                .map(|data| data.import.process.clone())
                .unwrap_or_default(),
            userinfo: self.userinfo,
            update_interval_ms: self
                .path
                .is_none()
                .then(|| crate::latency::millis(self.interval())),
            next_update_ms: self.due,
            expiring_ms: Some(crate::attention::EXPIRING_MS),
            category: self.failure.as_ref().map(|e| e.kind),
            error: self
                .failure
                .as_ref()
                .map(|e| rivulet_control::hide_queries_in(&e.message)),
            details: self.failure.as_ref().map(|e| e.reason.clone()),
        }
    }

    /// Takes over the content of `cache`, if it is usable.
    async fn use_cache(&mut self, cache: &CacheFile, registry: &Registry) {
        let Ok(import) = parse_text(
            cache.text.clone(),
            registry.clone(),
            self.settings.process.clone(),
        )
        .await
        else {
            return;
        };
        self.validators = Validators {
            etag: cache.etag.clone(),
            last_modified: cache.last_modified.clone(),
        };
        self.userinfo = cache.userinfo;
        self.given_interval = cache.interval;
        self.checked_ms = Some(cache.checked_ms);
        self.due = Some(at(cache.checked_ms, jittered(self.interval(), random())));
        self.data = Some(Arc::new(Data {
            text: cache.text.clone(),
            import,
            updated_ms: cache.updated_ms,
        }));
    }

    /// When a remote one that was not loaded is due, as
    /// [`Self::initialize`] finds it. Its content is passed over.
    pub(crate) fn due_by_cache(&self) -> Option<u64> {
        #[derive(Deserialize)]
        struct Checked {
            checked_ms: u64,
            #[serde(default)]
            interval: Option<Duration>,
        }
        let path = self.cache.as_deref()?;
        if let Some(retry) = Retry::load(path) {
            return Some(retry.due_ms);
        }
        let checked = std::fs::File::open(path).ok().and_then(|file| {
            serde_json::from_reader::<_, Checked>(std::io::BufReader::new(file)).ok()
        });
        Some(checked.map_or(0, |checked| {
            let interval = self.interval_given(checked.interval);
            at(checked.checked_ms, jittered(interval, random()))
        }))
    }

    async fn initialize(&mut self, registry: &Registry) {
        let now = now_ms();
        if let Some(path) = &self.path {
            self.stamp = FileStamp::at(path).ok();
            let loaded = async {
                let text = load_local(path).await?;
                let import = parse_text(
                    text.clone(),
                    registry.clone(),
                    self.settings.process.clone(),
                )
                .await?;
                Ok::<_, Failure>(Data {
                    text,
                    import,
                    updated_ms: now,
                })
            }
            .await;
            match loaded {
                Ok(data) => self.data = Some(Arc::new(data)),
                Err(e) => {
                    self.due = Some(at(now, backoff(1, self.interval())));
                    self.failures = 1;
                    self.failure = Some(e);
                }
            }
        } else {
            self.due = Some(now);
            if let Some(path) = &self.cache
                && let Ok(bytes) = read_limited(path, CACHE_LIMIT).await
                && let Ok(cache) = serde_json::from_slice::<CacheFile>(&bytes)
            {
                self.use_cache(&cache, registry).await;
            }
            if let Some(retry) = self.cache.as_deref().and_then(Retry::load) {
                self.restore_retry(retry);
            }
        }
    }
}

pub(crate) async fn load(
    config: &Config,
    registry: &Registry,
    base: Option<&Path>,
    cache: Option<&Path>,
    old: Option<(&Entries, &Renames)>,
    seed: Option<&Seed>,
) -> Result<Entries, EngineError> {
    let mut entries = BTreeMap::new();
    for (tag, settings) in config.subscriptions() {
        let source = &settings.source;
        let path = match source {
            Source::Local(path) => Some(resolve(base, path)),
            Source::Remote { .. } => None,
        };
        let mut entry = Entry::new(settings.clone(), path, cache, tag);
        if let Some(prev) = old
            .and_then(|(entries, renames)| entries.get(renames.old_name(tag)))
            .filter(|prev| prev.same_source(&entry))
        {
            let cache = std::mem::replace(&mut entry, prev.clone()).cache;
            if entry.cache != cache || old.is_some_and(|(_, renames)| renames.old_name(tag) != tag)
            {
                // Under a new name. A download in flight ends under the
                // old one, so it starts again.
                entry.cache = cache;
                entry.lock = Arc::default();
                if std::mem::take(&mut entry.pending) {
                    entry.due = Some(now_ms());
                }
            }
            entry.settings = settings.clone();
            if settings.process != prev.settings.process
                && let Some(data) = &prev.data
            {
                entry.data = Some(Arc::new(
                    data.reprocess(registry, &settings.process)
                        .await
                        .map_err(|e| {
                            EngineError::Policy(format!("subscription '{tag}': {}", e.message))
                        })?,
                ));
            }
            if let (Source::Remote { download, .. }, Source::Remote { download: old, .. }) =
                (source, &prev.settings.source)
            {
                if download.download_detour != old.download_detour {
                    // An in-flight request used the old detour. Schedule a different task.
                    entry.lock = Arc::default();
                    entry.pending = false;
                    entry.due = Some(now_ms());
                } else if entry.interval() != prev.interval() && !entry.pending {
                    let interval = entry.interval();
                    let delay = if entry.failures == 0 {
                        interval
                    } else {
                        backoff(entry.failures, interval)
                    };
                    entry.due = Some(at(
                        entry.checked_ms.unwrap_or_else(now_ms),
                        jittered(delay, random()),
                    ));
                }
            }
        } else if let Some(seed) = seed.filter(|seed| seed.tag == *tag) {
            entry.due = Some(now_ms());
            entry.use_cache(&seed.cache, registry).await;
        } else {
            entry.initialize(registry).await;
        }
        entries.insert(tag.clone(), entry);
    }
    Ok(entries)
}

/// Asks at once for what a change of the configuration added. A download kept
/// from when it was there before gives the nodes until the answer comes, and
/// does not put it off.
pub(crate) fn ask_added(entries: &mut Entries, old: (&Entries, &Renames), seed: Option<&Seed>) {
    let (before, renames) = old;
    for (tag, entry) in entries {
        let there = before
            .get(renames.old_name(tag))
            .is_some_and(|prev| prev.same_source(entry));
        if entry.path.is_none() && !there && seed.is_none_or(|seed| seed.tag != *tag) {
            entry.due = Some(now_ms());
        }
    }
}

pub(crate) fn check_notes(
    text: &str,
    config: &Config,
    entries: &Entries,
) -> Vec<rivulet_config::Diagnostic> {
    config.execution_value()["subscriptions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, item)| {
            let tag = Tag::new(item["tag"].as_str()?).ok()?;
            let failure = entries.get(&tag)?.failure.as_ref()?;
            Some(rivulet_config::diagnostic_at(
                Some(text),
                &format!("/subscriptions/{i}/path"),
                format!("subscription '{tag}': {}", failure.message),
            ))
        })
        .collect()
}

pub(crate) fn effective(
    config: &Arc<Config>,
    registry: &Registry,
    entries: &Entries,
) -> Result<Arc<Config>, EngineError> {
    if entries.values().all(|entry| {
        entry
            .data
            .as_ref()
            .is_none_or(|d| d.import.nodes.is_empty())
    }) {
        return Ok(config.clone());
    }
    let imports = entries
        .iter()
        .filter_map(|(tag, entry)| Some((tag.clone(), &entry.data.as_ref()?.import)))
        .collect();
    resolve_subscriptions(config, registry, &imports)
        .map(Arc::new)
        .map_err(EngineError::Invalid)
}

impl Env {
    pub(crate) async fn load_subscriptions(
        &self,
        config: &Config,
        base: Option<&Path>,
        old: Option<(&Entries, &Renames)>,
        seed: Option<&Seed>,
    ) -> Result<Entries, EngineError> {
        load(
            config,
            &self.registry,
            base,
            Some(&self.options.cache_dir),
            old,
            seed,
        )
        .await
    }
}

/// Saves the content a subscription starts with, so that a start finds it.
pub(crate) fn save_seed(entries: &Entries, seed: &Seed) -> std::io::Result<()> {
    let Some(path) = entries
        .get(&seed.tag)
        .and_then(|entry| entry.cache.as_ref())
    else {
        return Ok(());
    };
    crate::remote::write_atomic_file(path, &serde_json::to_vec(&*seed.cache)?)
}

/// Keeps what was downloaded under the names in `old` available under those
/// in `new` after a restart, before the next download. Without it a start
/// downloads again, so a failure to copy is no error.
pub(crate) async fn keep_caches(old: &Entries, new: &Entries, renames: &Renames) {
    for (before, after) in renames.iter() {
        if let (Some(old), Some(new)) = (old.get(before), new.get(after))
            && let (Some(from), Some(to)) = (&old.cache, &new.cache)
            && old.same_source(new)
        {
            let _ = tokio::fs::copy(from, to).await;
        }
    }
}

/// The names in effect that change: by `renames`, and those of subscription
/// nodes. Pairs duplicate identities by name, then in their
/// subscription's source order.
pub(crate) fn migration(before: &Config, after: &Config, renames: &Renames) -> Migration {
    let mut moved: Migration = renames
        .iter()
        .map(|(old, new)| (old.clone(), Some(new.clone())))
        .collect();
    for (subscription, previous) in before.subscription_nodes() {
        let mut next = BTreeMap::<_, VecDeque<_>>::new();
        for (tag, fingerprint) in after
            .subscription_nodes()
            .get(renames.new_name(subscription))
            .into_iter()
            .flatten()
        {
            next.entry(*fingerprint).or_default().push_back(tag);
        }
        // The same node under the same name is that one, whichever others
        // have its identity.
        let mut same = BTreeSet::new();
        for (tag, fingerprint) in previous {
            if let Some(tags) = next.get_mut(fingerprint)
                && let Some(index) = tags.iter().position(|next| *next == tag)
            {
                tags.remove(index);
                same.insert(tag);
            }
        }
        for (tag, fingerprint) in previous.iter().filter(|(tag, _)| !same.contains(tag)) {
            let replacement = next.get_mut(fingerprint).and_then(VecDeque::pop_front);
            // One that is in the file from now on keeps its name.
            let written = replacement.is_none()
                && after.components().contains_key(&ComponentId {
                    kind: ComponentKind::Outbound,
                    tag: tag.clone(),
                });
            if replacement != Some(tag) && !written {
                moved.insert(tag.clone(), replacement.cloned());
            }
        }
    }
    moved
}

/// The name before of what is called `tag` now.
pub(crate) fn origin<'a>(migration: &'a Migration, tag: &'a Tag) -> &'a Tag {
    migration
        .iter()
        .find_map(|(old, new)| (new.as_ref() == Some(tag)).then_some(old))
        .unwrap_or(tag)
}

pub(crate) fn translated<'a>(migration: &'a Migration, tag: &'a Tag) -> Option<&'a Tag> {
    migration.get(tag).map_or(Some(tag), Option::as_ref)
}

struct Downloaded {
    text: Option<Arc<str>>,
    validators: Validators,
    userinfo: Option<UserInfo>,
    interval: Option<Duration>,
}

/// Keep the source locked until ownership passes to the control lock.
struct Refresh {
    tag: Tag,
    running: OwnedMutexGuard<()>,
    process: Process,
    stamp: Option<FileStamp>,
    result: Result<(Downloaded, Option<Arc<Data>>), Failure>,
}

struct Candidate {
    tag: Tag,
    entry: Entry,
    download: Option<Downloaded>,
    changed: bool,
    nodes_changed: bool,
}

#[cfg(test)]
thread_local! {
    static PREPARES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SWITCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Inner {
    fn subscription_decision(&self, tag: &Tag) -> Option<Reason> {
        self.env.kernel_decision(&format!(
            "subscriptions.{}.download_route",
            crate::facts::segment(tag.as_str())
        ))
    }

    pub(crate) async fn subscription_status(&self) -> Vec<SubscriptionStatus> {
        self.control
            .lock()
            .await
            .subscriptions
            .iter()
            .map(|(tag, entry)| entry.status(tag, self.subscription_decision(tag)))
            .collect()
    }

    pub(crate) async fn preview_subscription(
        &self,
        params: SubscriptionPreview,
    ) -> Result<SubscriptionPreviewResult, EngineError> {
        let tag = Tag::new(&params.tag).map_err(|e| EngineError::InvalidRequest(e.into()))?;
        let process = Process::compile(params.process).map_err(EngineError::InvalidRequest)?;
        let text = self
            .control
            .lock()
            .await
            .subscriptions
            .get(&tag)
            .ok_or_else(|| EngineError::NotFound(format!("subscription '{tag}'")))?
            .data
            .as_ref()
            .map(|data| data.text.clone())
            .ok_or_else(|| {
                EngineError::NotFound(format!("cached content for subscription '{tag}'"))
            })?;
        let import = parse_text(text, self.env.registry.clone(), process)
            .await
            .map_err(|e| EngineError::RequestFailure {
                message: e.message,
                reason: e.reason,
            })?;
        Ok(SubscriptionPreviewResult {
            process: import.process,
        })
    }

    pub(crate) fn announce_subscription(&self, tag: &Tag, entry: &Entry, skipped: bool) {
        let status = entry.status(tag, self.subscription_decision(tag));
        if let Some(error) = &entry.failure {
            self.publish_download(
                Event::SubscriptionFailed(RuleSetFailure {
                    tag: tag.to_string(),
                    category: error.kind,
                    error: rivulet_control::hide_queries_in(&error.message),
                    details: Some(error.reason.clone()),
                    fallback: match (&entry.data, &entry.path) {
                        (Some(_), Some(_)) => RuleSetFallback::Previous,
                        (Some(_), None) => RuleSetFallback::Cached,
                        (None, _) => RuleSetFallback::Empty,
                    },
                    next_attempt_ms: entry.due,
                }),
                entry.data.is_some(),
            );
        } else if skipped {
            for skip in status.skipped {
                self.publish(Event::ResourceProblem(
                    rivulet_control::ResourceProblem::NodesSkipped {
                        name: tag.to_string(),
                        cause: skip.reason,
                        count: skip.count as u64,
                        example: skip.example,
                    },
                ));
            }
        }
    }

    pub(crate) fn announce_subscription_sources(&self, old: &Entries, new: &Entries) {
        for (tag, entry) in new {
            if old.get(tag).is_none_or(|old| !entry.same_source(old)) {
                self.announce_subscription(tag, entry, true);
            }
        }
    }

    pub(crate) async fn update_subscription_now(
        self: &Arc<Self>,
        tag: &str,
    ) -> Result<SubscriptionStatus, EngineError> {
        let tag = Tag::new(tag).map_err(|e| EngineError::InvalidRequest(e.into()))?;
        let not_found = || EngineError::NotFound(format!("subscription '{tag}'"));
        let lock = self
            .control
            .lock()
            .await
            .subscriptions
            .get(&tag)
            .ok_or_else(not_found)?
            .lock
            .clone();
        self.spawn_subscriptions(vec![(tag.clone(), lock)])
            .await
            .map_err(|e| EngineError::InvalidRequest(e.to_string()))?;
        self.control
            .lock()
            .await
            .subscriptions
            .get(&tag)
            .map(|e| e.status(&tag, self.subscription_decision(&tag)))
            .ok_or_else(not_found)
    }

    pub(crate) async fn await_missing_subscriptions(&self, first: FirstDownload) {
        let missing: Vec<_> = {
            let ctl = self.control.lock().await;
            ctl.subscriptions
                .iter()
                .filter_map(|(tag, entry)| {
                    self.announce_subscription(tag, entry, true);
                    entry
                        .needs_first_download()
                        .then(|| (tag.clone(), entry.lock.clone()))
                })
                .collect()
        };
        let results = futures_util::future::join_all(
            missing
                .into_iter()
                .map(|(tag, lock)| self.refresh_subscription(tag, lock, Some(first))),
        )
        .await;
        self.commit_refreshes(results.into_iter().flatten().collect())
            .await;
    }

    fn spawn_subscriptions(self: &Arc<Self>, jobs: Vec<(Tag, Arc<Mutex<()>>)>) -> JoinHandle<()> {
        use futures_util::{StreamExt, stream::FuturesUnordered};
        let inner = self.clone();
        tokio::spawn(async move {
            let mut running: FuturesUnordered<_> = jobs
                .into_iter()
                .map(|(tag, lock)| inner.refresh_subscription(tag, lock, None))
                .collect();
            while let Some(result) = running.next().await {
                let Some(result) = result else { continue };
                let mut ready = vec![result];
                // Collect simultaneous completions without making a fast source
                // wait for a slow provider's network timeout.
                let until = tokio::time::Instant::now() + Duration::from_millis(50);
                while let Ok(Some(next)) = tokio::time::timeout_at(until, running.next()).await {
                    ready.extend(next);
                }
                inner.commit_refreshes(ready).await;
            }
        })
    }

    pub(crate) fn queue_subscriptions(
        self: &Arc<Self>,
        entries: &mut Entries,
        due: impl Fn(&Entry) -> bool,
    ) {
        let mut jobs = Vec::new();
        for (tag, entry) in entries {
            if !entry.pending && due(entry) {
                entry.pending = true;
                entry.due = None;
                jobs.push((tag.clone(), entry.lock.clone()));
            }
        }
        if !jobs.is_empty() {
            drop(self.spawn_subscriptions(jobs));
        }
    }

    pub(crate) async fn schedule_subscriptions(self: &Arc<Self>, now: u64) -> Option<u64> {
        let mut ctl = self.control.lock().await;
        self.queue_subscriptions(&mut ctl.subscriptions, |entry| {
            entry.due.is_some_and(|t| t <= now)
        });
        ctl.subscriptions.values().filter_map(|e| e.due).min()
    }

    /// Fetches only new remote sources that don't have a usable copy.
    /// In-flight work on the active configuration is left to its scheduler.
    pub(crate) async fn prefetch_subscriptions(
        &self,
        old: &Entries,
        proposed: &mut Entries,
        first: FirstDownload,
    ) {
        let missing = proposed.iter_mut().filter(|(tag, entry)| {
            entry.needs_first_download()
                && old.get(*tag).is_none_or(|prev| !prev.same_source(entry))
        });
        futures_util::future::join_all(missing.map(|(tag, entry)| async move {
            let result = async {
                let (downloaded, changed) = self.read_subscription(tag, entry, Some(first)).await?;
                entry
                    .accept_download(downloaded, changed.as_deref(), now_ms())
                    .await?;
                entry.data = changed;
                Ok::<_, Failure>(())
            }
            .await;
            if let Err(error) = result
                && let Err(e) = entry.record_failure(error)
            {
                self.publish(Event::StateProblem(
                    rivulet_control::StateProblem::save_failed(
                        rivulet_control::StateStore::SubscriptionRetry,
                        e,
                    )
                    .named(tag.as_str()),
                ));
            }
        }))
        .await;
    }

    async fn read_subscription(
        &self,
        tag: &Tag,
        entry: &Entry,
        first: Option<FirstDownload>,
    ) -> Result<(Downloaded, Option<Arc<Data>>), Failure> {
        let fetch = async {
            let dialer = match &entry.settings.source {
                Source::Remote { download, .. } => self
                    .download_dialer(download, "subscriptions", tag)
                    .map_err(|e| Failure::new(Address, e, Reason::download_address()))?,
                Source::Local(_) => return entry.fetch(None, tag).await,
            };
            let road = Road {
                dialer: dialer.as_ref(),
                tls: &self.http_tls,
                pool: &self.env.pool,
            };
            entry.fetch(Some(road), tag).await
        };
        let downloaded = FirstDownload::fetch(first, fetch).await?;
        entry.read(downloaded, &self.env.registry).await
    }

    async fn refresh_subscription(
        &self,
        tag: Tag,
        lock: Arc<Mutex<()>>,
        first: Option<FirstDownload>,
    ) -> Option<Refresh> {
        let running = lock.lock_owned().await;
        let entry = {
            let mut ctl = self.control.lock().await;
            let entry = ctl
                .subscriptions
                .get_mut(&tag)
                .filter(|e| Arc::ptr_eq(OwnedMutexGuard::mutex(&running), &e.lock))?;
            entry.pending = true;
            entry.due = None;
            entry.clone()
        };
        let stamp = entry
            .path
            .as_deref()
            .and_then(|path| FileStamp::at(path).ok());
        let result = self.read_subscription(&tag, &entry, first).await;
        Some(Refresh {
            tag,
            running,
            process: entry.settings.process,
            stamp,
            result,
        })
    }

    async fn commit_refreshes(&self, results: Vec<Refresh>) {
        if results.is_empty() {
            return;
        }
        let mut ctl = self.control.lock().await;
        let entries = &mut ctl.subscriptions;
        let mut candidates = Vec::new();
        for Refresh {
            tag,
            running,
            process,
            stamp,
            result,
        } in results
        {
            let Some(current) = entries
                .get_mut(&tag)
                .filter(|e| Arc::ptr_eq(OwnedMutexGuard::mutex(&running), &e.lock))
            else {
                continue;
            };
            current.pending = false;
            current.stamp = stamp;
            // A change of processing keeps the source and its lock. Always
            // use the latest import, including when the body did not change.
            let result = match result {
                Ok((download, Some(data))) if process != current.settings.process => data
                    .reprocess(&self.env.registry, &current.settings.process)
                    .await
                    .map(|new| (download, Some(Arc::new(new)))),
                result => result,
            };
            match result {
                Err(error) => self.refresh_failed(&tag, current, error),
                Ok((download, data)) => {
                    let mut next = current.clone();
                    let nodes_changed = data.as_ref().is_some_and(|data| {
                        current
                            .data
                            .as_ref()
                            .is_none_or(|old| old.import.nodes != data.import.nodes)
                    });
                    let changed = data.is_some();
                    if changed {
                        next.data = data;
                    }
                    candidates.push(Candidate {
                        tag,
                        entry: next,
                        download: Some(download),
                        changed,
                        nodes_changed,
                    });
                }
            }
        }
        self.accept_candidates(entries, candidates).await;
        self.announce_providers(&ctl);
        self.remotes_changed.notify_one();
    }

    async fn accept_candidates(&self, entries: &mut Entries, candidates: Vec<Candidate>) {
        // Split only on a failed preparation. Each half is checked against
        // the entries actually installed so far, including the other half.
        let mut batches = vec![candidates];
        while let Some(mut batch) = batches.pop() {
            let mut prepared = None;
            if batch.iter().any(|c| c.nodes_changed) {
                let mut proposed = entries.clone();
                for c in &batch {
                    proposed.get_mut(&c.tag).expect("current subscription").data =
                        c.entry.data.clone();
                }
                #[cfg(test)]
                PREPARES.set(PREPARES.get() + 1);
                match self.prepare_subscription_update(&proposed) {
                    Ok(pair) => prepared = Some(pair),
                    Err(_) if batch.len() > 1 => {
                        let second = batch.split_off(batch.len() / 2);
                        batches.extend([second, batch]);
                        continue;
                    }
                    Err(_) => {
                        let c = &batch[0];
                        let old = entries.get_mut(&c.tag).expect("current subscription");
                        let mut error = unfit();
                        if c.download.is_none()
                            && let Err(e) = old.restore_cache().await
                        {
                            error = Failure::new(Cache, e.to_string(), Reason::resource_cache());
                        }
                        self.refresh_failed(&c.tag, old, error);
                        continue;
                    }
                }
            }
            // If a cache write fails the prepared snapshot contains nodes
            // we cannot publish. Recheck the survivors before switching.
            let mut recheck = false;
            let mut accepted = Vec::with_capacity(batch.len());
            for mut c in batch {
                if let Some(download) = c.download.take()
                    && let Err(error) = c.entry.accept_download(download, None, now_ms()).await
                {
                    let old = entries.get_mut(&c.tag).expect("current subscription");
                    self.refresh_failed(&c.tag, old, error);
                    recheck |= c.nodes_changed;
                } else {
                    accepted.push(c);
                }
            }
            if recheck {
                batches.push(accepted);
                continue;
            }
            if let Some((previous, next)) = prepared {
                #[cfg(test)]
                SWITCHES.set(SWITCHES.get() + 1);
                self.install_subscription_update(&previous, &next);
            }
            for c in accepted {
                let current = entries.get_mut(&c.tag).expect("current subscription");
                let old = std::mem::replace(current, c.entry);
                let ends = |entry: &Entry| entry.userinfo.and_then(|info| info.expire);
                if c.changed {
                    let data = current.data.as_deref().expect("new data");
                    if old
                        .data
                        .as_ref()
                        .is_none_or(|old| old.import.skipped != data.import.skipped)
                    {
                        self.announce_subscription(&c.tag, current, true);
                    }
                    self.publish(Event::SubscriptionUpdated(node_changes(
                        &c.tag,
                        old.data.as_deref(),
                        data,
                    )));
                } else if ends(current) != ends(&old) {
                    self.publish(Event::SubscriptionUpdated(SubscriptionChange {
                        tag: c.tag.to_string(),
                        added: 0,
                        removed: 0,
                        renamed: 0,
                    }));
                }
                if current.local_changed() {
                    self.snapshot_changed.notify_one();
                }
            }
        }
    }

    fn refresh_failed(&self, tag: &Tag, entry: &mut Entry, error: Failure) {
        let log = entry.failure.as_ref() != Some(&error);
        if let Err(e) = entry.record_failure(error) {
            self.publish(Event::StateProblem(
                rivulet_control::StateProblem::save_failed(
                    rivulet_control::StateStore::SubscriptionRetry,
                    e,
                )
                .named(tag.as_str()),
            ));
        }
        if log {
            self.announce_subscription(tag, entry, true);
        }
        if entry.local_changed() {
            self.snapshot_changed.notify_one();
        }
    }
}

fn node_changes(tag: &Tag, old: Option<&Data>, new: &Data) -> SubscriptionChange {
    fn source_order(data: &Data) -> Vec<&NodeDefinition> {
        let mut nodes: Vec<_> = data.import.nodes.iter().collect();
        nodes.sort_unstable_by_key(|node| node.source_index());
        nodes
    }

    let mut before = BTreeMap::<_, VecDeque<_>>::new();
    for node in old.into_iter().flat_map(source_order) {
        before
            .entry(node.fingerprint())
            .or_default()
            .push_back(&node.name);
    }
    let mut added = 0;
    let mut renamed = 0;
    for node in source_order(new) {
        match before
            .get_mut(&node.fingerprint())
            .and_then(VecDeque::pop_front)
        {
            Some(name) => renamed += usize::from(*name != node.name),
            None => added += 1,
        }
    }
    SubscriptionChange {
        tag: tag.to_string(),
        added,
        removed: before.values().map(VecDeque::len).sum(),
        renamed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_config::subscriptions::{ProcessEffect, ProcessStep};
    use serde_json::json;

    #[tokio::test]
    async fn simultaneous_refreshes_share_one_snapshot_and_follow_config_edits() {
        use crate::{Engine, EngineOptions};
        use rivulet_control::types::ConfigInput;
        use tokio::{
            io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
            net::TcpListener,
        };

        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let feeds = ["a", "b", "c"].map(|name| {
            json!({
                "type":"remote", "name": name, "download_detour":"direct",
                "url":format!("http://{}/{name}", listener.local_addr().unwrap()),
            })
        });
        let mut config = json!({
            "nodes":[{"type":"direct","name":"direct"}], "final":"direct",
            "subscriptions":feeds,
        });
        let mut registry = Registry::new();
        registry
            .register_outbound(rivulet_proto_http::HttpOutboundFactory)
            .unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.rule_set_poll_interval = None;
        // Accept all three before answering any of them.
        let requests = async || {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut requests = BTreeMap::new();
                for _ in 0..3 {
                    let mut stream = BufReader::new(listener.accept().await.unwrap().0);
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") {
                        assert_ne!(stream.read_line(&mut head).await.unwrap(), 0);
                    }
                    requests.insert(
                        head.split_whitespace().nth(1).unwrap().to_owned(),
                        stream.into_inner(),
                    );
                }
                requests
            })
            .await
            .expect("missing subscription requests")
        };
        let answer = async |mut stream: tokio::net::TcpStream, name: &str| {
            let body = if name.is_empty() {
                String::new()
            } else {
                format!("http://127.0.0.1:10001#{name}")
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
        };
        let counts = || (PREPARES.replace(0), SWITCHES.replace(0));
        counts();
        let text = config.to_string();
        let (engine, ()) = tokio::join!(Engine::start(registry, options, &text), async {
            for stream in requests().await.into_values() {
                answer(stream, "old").await;
            }
        });
        let engine = engine.unwrap();
        assert_eq!(counts(), (1, 1));
        for tag in ["a", "b", "c"] {
            assert_eq!(engine.selected(tag).unwrap(), format!("{tag}/old"));
        }
        let finished = async || {
            tokio::time::timeout(Duration::from_secs(5), async {
                while engine
                    .inner
                    .control
                    .lock()
                    .await
                    .subscriptions
                    .values()
                    .any(|e| e.pending)
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        };
        engine.inner.schedule_subscriptions(u64::MAX).await;
        for (path, stream) in requests().await {
            answer(stream, if path == "/c" { "" } else { "new" }).await;
        }
        finished().await;
        assert_eq!(counts(), (1, 1));
        assert_eq!(engine.selected("a").unwrap(), "a/new");
        assert_eq!(engine.selected("b").unwrap(), "b/new");
        assert_eq!(engine.selected("c").unwrap(), "c/old");
        assert!(
            engine
                .inner
                .subscription_status()
                .await
                .iter()
                .find(|s| s.tag == "c")
                .unwrap()
                .error
                .is_some()
        );

        // A failure after preparation must not install the rejected nodes.
        let blocked = dir.path().join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        engine
            .inner
            .control
            .lock()
            .await
            .subscriptions
            .get_mut(&Tag::new("c").unwrap())
            .unwrap()
            .cache = Some(blocked);
        engine.inner.schedule_subscriptions(u64::MAX).await;
        for stream in requests().await.into_values() {
            answer(stream, "saved").await;
        }
        finished().await;
        assert_eq!(counts(), (2, 1));
        assert_eq!(engine.selected("a").unwrap(), "a/saved");
        assert_eq!(engine.selected("b").unwrap(), "b/saved");
        assert_eq!(engine.selected("c").unwrap(), "c/old");

        engine.inner.schedule_subscriptions(u64::MAX).await;
        let inflight = requests().await;
        config["subscriptions"][0]["process"] =
            json!([{"rename":[{"pattern":"^","replace":"edited-"}]}]);
        config["subscriptions"].as_array_mut().unwrap().pop();
        engine
            .apply(
                engine.generation(),
                &ConfigInput::Config(config.to_string()),
                None,
                None,
            )
            .await
            .unwrap();
        for stream in inflight.into_values() {
            answer(stream, "last").await;
        }
        finished().await;
        assert_eq!(counts(), (1, 1));
        assert_eq!(engine.selected("a").unwrap(), "a/edited-last");
        assert_eq!(engine.selected("b").unwrap(), "b/last");
        assert!(engine.selected("c").is_none());
        assert_eq!(engine.inner.subscription_status().await.len(), 2);
    }

    #[tokio::test]
    async fn simultaneous_refreshes_isolate_a_failed_combined_preparation() {
        use crate::{Engine, EngineOptions};
        let dir = tempfile::tempdir().unwrap();
        let feeds = ["a", "b"].map(|name| {
            let path = dir.path().join(name);
            std::fs::write(&path, "http://127.0.0.1:10001#old").unwrap();
            json!({"name":name, "type":"local", "path":path})
        });
        let config = json!({
            "nodes":[{"type":"direct","name":"direct"}],"final":"direct","subscriptions":feeds,
        });
        let mut registry = Registry::new();
        registry
            .register_outbound(rivulet_proto_http::HttpOutboundFactory)
            .unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.rule_set_poll_interval = None;
        let engine = Engine::start(registry, options, &config.to_string())
            .await
            .unwrap();
        let entries = engine.inner.control.lock().await.subscriptions.clone();
        let mut results = Vec::new();
        for (tag, entry) in entries {
            std::fs::write(entry.path.unwrap(), "http://127.0.0.1:10002#new").unwrap();
            let next = engine
                .inner
                .refresh_subscription(tag, entry.lock, None)
                .await
                .unwrap();
            results.push(next);
        }
        // Simulate a node which passed import but fails full validation.
        let bad = results[0].result.as_mut().unwrap().1.as_mut().unwrap();
        Arc::get_mut(bad).unwrap().import.nodes[0].outbound["type"] = json!("unavailable");
        PREPARES.set(0);
        SWITCHES.set(0);
        engine.inner.commit_refreshes(results).await;
        assert_eq!((PREPARES.get(), SWITCHES.get()), (3, 1));
        assert_eq!(engine.selected("a").unwrap(), "a/old");
        assert_eq!(engine.selected("b").unwrap(), "b/new");
        let status = engine.inner.subscription_status().await;
        assert!(status[0].error.is_some());
        assert!(status[1].error.is_none());
    }

    /// The name is the one 0.0.0 gave it: an update must not lose the nodes
    /// when the provider cannot be reached.
    #[test]
    fn a_new_version_finds_the_nodes_the_one_before_downloaded() {
        let config = json!({
            "nodes":[{"type":"direct","name":"direct"}],"final":"direct",
            "subscriptions":[{"type":"remote","name":"airport","url":"http://localhost/nodes"}]
        });
        let config = rivulet_config::parse_config(&config.to_string(), &Registry::new()).unwrap();
        let (tag, settings) = config.subscriptions().iter().next().unwrap();
        let entry = Entry::new(settings.clone(), None, Some(Path::new("cache")), tag);
        assert_eq!(
            entry.cache.unwrap(),
            Path::new("cache/subscriptions/673e9c04c7a00023.json")
        );
    }

    #[tokio::test]
    async fn node_queries_know_subscriptions_names_in_the_source_and_groups() {
        use crate::{Engine, EngineOptions};
        use rivulet_control::{
            Handler,
            methods::{Reply, Request},
            types::InsightNodesQuery,
        };

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("nodes");
        std::fs::write(
            &source,
            "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10002#JP",
        )
        .unwrap();
        let mut registry = Registry::new();
        registry
            .register_outbound(rivulet_proto_http::HttpOutboundFactory)
            .unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.rule_set_poll_interval = None;
        let config = json!({
            "nodes":[{"type":"direct","name":"direct"},{"type":"block","name":"no"}],
            "groups":[{"type":"selector","name":"g","members":["direct",{"subscription":"feed"}]}],
            "final":"g",
            "subscriptions":[{"type":"local","name":"feed","path":source,
              "process":[{"rename":[{"pattern":"^HK$","replace":"香港"}]}]}]
        });
        let engine = Engine::start(registry, options, &config.to_string())
            .await
            .unwrap();
        let ctx = engine.node_context();
        let mut nodes: Vec<(&str, &str)> = ctx
            .original
            .iter()
            .map(|(tag, name)| (tag.as_str(), name.as_str()))
            .collect();
        nodes.sort_unstable_by_key(|(_, name)| *name);
        // Renamed in the configuration, matched by the source's name.
        let [(hk, "HK"), (jp, "JP")] = nodes[..] else {
            panic!("{nodes:?}")
        };
        assert!(hk.contains("香港"), "{hk}");
        for tag in [hk, jp] {
            assert_eq!(ctx.subscription[tag], "feed");
        }
        assert!(ctx.direct.contains("direct") && ctx.not_nodes.contains("no"));
        assert!(
            ctx.groups
                .iter()
                .any(|g| g.iter().any(|m| m == "direct") && g.iter().any(|m| m == hk)),
            "{:?}",
            ctx.groups
        );
        let Ok(Reply::InsightNodesMethod(listed)) = engine
            .handle(Request::InsightNodesMethod(InsightNodesQuery {
                subscription: Some("feed".into()),
                ..InsightNodesQuery::default()
            }))
            .await
        else {
            panic!("insight.nodes failed")
        };
        let mut listed: Vec<_> = listed.nodes.iter().map(|n| n.outbound.as_str()).collect();
        listed.sort_unstable();
        let mut expected = [hk, jp];
        expected.sort_unstable();
        assert_eq!(listed, expected);
    }

    #[tokio::test]
    async fn preview_uses_loaded_source_before_configured_steps() {
        use crate::{Engine, EngineOptions};

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("nodes");
        std::fs::write(
            &source,
            "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10002#JP",
        )
        .unwrap();
        let mut registry = Registry::new();
        registry
            .register_outbound(rivulet_proto_http::HttpOutboundFactory)
            .unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.rule_set_poll_interval = None;
        let config = json!({
            "nodes":[{"type":"direct","name":"direct"}],
            "final":"direct",
            "subscriptions":[
                {"type":"local","name":"feed","path":source,"process":[{"include":"^HK$"}]},
                {"type":"local","name":"empty","path":dir.path().join("missing")}
            ]
        });
        let engine = Engine::start(registry, options, &config.to_string())
            .await
            .unwrap();
        let generation = engine.generation();
        let entries = engine.inner.subscription_status().await;
        let feed = entries.iter().find(|entry| entry.tag == "feed").unwrap();
        assert_eq!(feed.nodes, 1);
        std::fs::write(&source, "http://127.0.0.1:10003#Other").unwrap();

        let preview = engine
            .inner
            .preview_subscription(SubscriptionPreview {
                tag: "feed".into(),
                process: vec![
                    ProcessStep::Exclude("^JP$".into()),
                    ProcessStep::Include("^HK$".into()),
                ],
            })
            .await
            .unwrap();
        assert_eq!(
            preview.process,
            [ProcessEffect::Exclude(1), ProcessEffect::Include(0)]
        );
        assert_eq!(engine.generation(), generation);
        let after = engine.inner.subscription_status().await;
        let after = after.iter().find(|entry| entry.tag == "feed").unwrap();
        assert_eq!(after.process, feed.process);
        assert_eq!(after.updated_ms, feed.updated_ms);
        assert_eq!(
            std::fs::read_to_string(&source).unwrap(),
            "http://127.0.0.1:10003#Other"
        );

        for tag in ["unknown", "empty"] {
            let error = engine
                .inner
                .preview_subscription(SubscriptionPreview {
                    tag: tag.into(),
                    process: Vec::new(),
                })
                .await
                .unwrap_err();
            assert!(matches!(error, EngineError::NotFound(_)));
        }
        let error = engine
            .inner
            .preview_subscription(SubscriptionPreview {
                tag: "feed".into(),
                process: vec![ProcessStep::Exclude("[".into())],
            })
            .await
            .unwrap_err();
        assert!(matches!(error, EngineError::InvalidRequest(_)));
    }
}
