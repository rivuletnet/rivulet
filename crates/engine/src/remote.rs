//! Remote rule sets: their cache files, the update schedule (interval with
//! jitter, backoff after failures) and the downloads.
//!
//! A remote rule set is downloaded into the cache directory and from then
//! on read like a local file (see [`crate::rulesets`]): a successful
//! download replaces the cache file atomically after the content parsed,
//! then the rule sets are reloaded, which swaps the tables and announces
//! `rule_set_updated`.
use crate::{
    download::{Client, Failure, Fetched, FirstDownload, Retry, Validators},
    engine::{EngineError, Inner},
    layers::now_ms,
    rulesets::{Unusable, Verified, allowance, left, read_rule_set, same_content},
};
use rivulet_config::{
    ComponentId, Config,
    rules::{MihomoBehavior, RemoteRuleSet, RuleSetFormat, RuleSetSource},
};
use rivulet_control::{
    Event, RuleSetFailure, RuleSetFallback,
    types::{RuleSetResult, RuleSetStatus, RuleSetType},
};
use rivulet_core::reason::Reason;
use rivulet_core::{component::ComponentKind, component::Dialer, tag::Tag};
use rivulet_route::{MAX_RULE_SET_BYTES, RuleSet};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    hash::BuildHasher,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

/// Subdirectory of the cache directory holding the downloads.
pub(crate) const DIRECTORY: &str = "rule-sets";
/// Longest a single download may take, redirects included.
pub(crate) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// First retry delay after a failure; doubles with each further failure.
const FIRST_RETRY: Duration = Duration::from_secs(30);
/// Longest retry delay.
const LONGEST_RETRY: Duration = Duration::from_secs(60 * 60);
/// Where the wall clock is not followed, the scheduler looks again at least
/// this often, so a changed one is noticed.
const LONGEST_SLEEP: Duration = Duration::from_secs(60);

/// The cache file of a remote rule set: named after its URL and format, so
/// another URL or format never reads this one's content.
pub(crate) fn data_path(cache: &Path, remote: &RemoteRuleSet, format: RuleSetFormat) -> PathBuf {
    let extension = match format {
        RuleSetFormat::Json => "json",
        RuleSetFormat::Srs => "srs",
        RuleSetFormat::MihomoYaml(_) => "yaml",
        RuleSetFormat::MihomoText(_) | RuleSetFormat::SurgeDomain => "txt",
        RuleSetFormat::MihomoMrs(_) => "mrs",
    };
    cache
        .join(DIRECTORY)
        .join(format!("{}.{extension}", key(remote, format)))
}
fn meta_path(cache: &Path, remote: &RemoteRuleSet, format: RuleSetFormat) -> PathBuf {
    cache
        .join(DIRECTORY)
        .join(format!("{}.meta.json", key(remote, format)))
}
/// A stable 64-bit FNV-1a hash of the format and URL, in hex.
fn key(remote: &RemoteRuleSet, format: RuleSetFormat) -> String {
    let tag = match format {
        RuleSetFormat::Json => b'j',
        RuleSetFormat::Srs => b's',
        RuleSetFormat::SurgeDomain => b'o',
        RuleSetFormat::MihomoYaml(MihomoBehavior::Domain) => b'a',
        RuleSetFormat::MihomoYaml(MihomoBehavior::Ipcidr) => b'b',
        RuleSetFormat::MihomoYaml(MihomoBehavior::Classical) => b'c',
        RuleSetFormat::MihomoText(MihomoBehavior::Domain) => b'd',
        RuleSetFormat::MihomoText(MihomoBehavior::Ipcidr) => b'e',
        RuleSetFormat::MihomoText(MihomoBehavior::Classical) => b'f',
        RuleSetFormat::MihomoMrs(None) => b'm',
        RuleSetFormat::MihomoMrs(Some(MihomoBehavior::Domain)) => b'g',
        RuleSetFormat::MihomoMrs(Some(MihomoBehavior::Ipcidr)) => b'h',
        RuleSetFormat::MihomoMrs(Some(MihomoBehavior::Classical)) => b'i',
    };
    cache_key(std::iter::once(tag).chain(remote.url.bytes()))
}

pub(crate) fn cache_key(bytes: impl IntoIterator<Item = u8>) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// What is known about a cache file, kept next to it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Meta {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// When the server was last asked successfully (Unix milliseconds).
    pub checked_ms: u64,
    /// When the content last changed.
    pub updated_ms: u64,
}

/// The cache metadata of `remote`, if its cache file and metadata exist and
/// belong to its URL.
pub(crate) fn load_meta(
    cache: &Path,
    remote: &RemoteRuleSet,
    format: RuleSetFormat,
) -> Option<Meta> {
    if !data_path(cache, remote, format).is_file() {
        return None;
    }
    read_meta(cache, remote, format)
}

fn read_meta(cache: &Path, remote: &RemoteRuleSet, format: RuleSetFormat) -> Option<Meta> {
    let text = std::fs::read(meta_path(cache, remote, format)).ok()?;
    let meta: Meta = serde_json::from_slice(&text).ok()?;
    (meta.url == remote.url).then_some(meta)
}

/// A validator applies only to the representation whose bytes we accepted.
/// The current parser may reject a format written by an older daemon.
fn checked_cache(
    cache: &Path,
    remote: &RemoteRuleSet,
    format: RuleSetFormat,
    loaded: Option<&crate::rulesets::Fingerprint>,
) -> Result<Option<Meta>, Reason> {
    let path = data_path(cache, remote, format);
    let meta = read_meta(cache, remote, format);
    let current = match loaded.filter(|p| p.path == path) {
        Some(print) => print.is_current(),
        None => std::fs::metadata(&path).map(|_| false),
    };
    match current {
        Ok(true) => Ok(meta),
        Ok(false) => Err(Reason::rule_set_invalid_content()),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound && meta.is_none() && loaded.is_none() =>
        {
            Ok(None)
        }
        Err(_) => Err(Reason::resource_read()),
    }
}

/// Writes to an independent temporary file, then renames it into place.
pub(crate) async fn write_atomic(path: &Path, bytes: Vec<u8>) -> std::io::Result<()> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || write_atomic_file(&path, &bytes))
        .await
        .map_err(std::io::Error::other)?
}

/// Synchronous variant for a configuration commit that also changes capture.
/// After a power cut `path` has the old or the new content.
pub(crate) fn write_atomic_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let (temporary, mut file) = Temporary::create(path)?;
    file.write_all(bytes)?;
    drop(file);
    temporary.replace(path)
}

/// A new file next to the one it is to replace, removed unless it does.
struct Temporary(PathBuf);
impl Temporary {
    fn create(path: &Path) -> std::io::Result<(Self, std::fs::File)> {
        #[cfg(windows)]
        use rivulet_windows::fs::OpenOptionsExt;
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        use std::{
            fs,
            sync::atomic::{AtomicU64, Ordering},
        };
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut tmp = path.as_os_str().to_owned();
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        tmp.push(format!("{TEMPORARY}{}-{id}", std::process::id()));
        let tmp = PathBuf::from(tmp);
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        Ok((Self(tmp), file))
    }
    /// Its content goes to the disk first: the rename may get there before
    /// it, and a power cut in between would leave `path` empty.
    fn replace(self, path: &Path) -> std::io::Result<()> {
        // Windows flushes only what is open for writing.
        let file = std::fs::OpenOptions::new().write(true).open(&self.0)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&self.0, path)
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        // Gone already when it replaced the file.
        let _ = std::fs::remove_file(&self.0);
    }
}
const TEMPORARY: &str = ".tmp-";
/// Removes downloads next to `path` that a process ended in the middle of.
fn remove_abandoned(path: &Path) {
    let files = path.parent().and_then(|dir| std::fs::read_dir(dir).ok());
    for file in files.into_iter().flatten().flatten() {
        let old = || {
            let modified = file.metadata().and_then(|m| m.modified()).ok()?;
            modified.elapsed().ok()
        };
        if file.file_name().to_string_lossy().contains(TEMPORARY)
            && old().is_some_and(|age| age > 10 * DOWNLOAD_TIMEOUT)
        {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// The network phase only keeps a temporary file. Parsing and consuming
/// its result happen together, one download at a time.
struct Download {
    body: Temporary,
    fetched: Fetched,
    meta: Option<Meta>,
    recovery: Option<Reason>,
}

fn not_written(data: &Path, error: std::io::Error) -> Failure {
    Failure::new(
        rivulet_control::RuleSetErrorKind::Cache,
        format!("cannot write {}: {error}", data.display()),
        Reason::resource_cache(),
    )
}

/// What the last update attempt gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// New content replaced the cache file.
    Updated(Option<Reason>),
    /// The server confirmed the cached copy (or sent the same content).
    NotModified,
    /// The download or its content failed; the cached copy (if any) stays.
    Failed(Failure),
}

pub(crate) enum Prefetched {
    Recovered(Reason),
    Failed(Retry),
}

/// The update state of one remote rule set.
#[derive(Debug)]
pub(crate) struct Entry {
    pub remote: RemoteRuleSet,
    pub format: RuleSetFormat,
    /// Last attempt (Unix milliseconds).
    pub attempted_ms: Option<u64>,
    /// Last time the content changed, from the cache metadata.
    pub updated_ms: Option<u64>,
    pub outcome: Option<Outcome>,
    /// Next scheduled check (Unix milliseconds); `None` while one runs.
    pub next_ms: Option<u64>,
    /// Failures in a row.
    pub failures: u32,
    /// Serializes the downloads of this rule set.
    pub lock: Arc<tokio::sync::Mutex<()>>,
}

impl Entry {
    fn failure_event(&self, tag: &Tag) -> Option<RuleSetFailure> {
        let Outcome::Failed(error) = self.outcome.as_ref()? else {
            return None;
        };
        Some(RuleSetFailure {
            tag: tag.to_string(),
            category: error.kind,
            error: error.message.clone(),
            details: Some(error.reason.clone()),
            fallback: if self.updated_ms.is_some() {
                RuleSetFallback::Cached
            } else {
                RuleSetFallback::Empty
            },
            next_attempt_ms: self.next_ms,
        })
    }
}

/// Every remote rule set of the configuration in effect, by tag.
#[derive(Debug, Default)]
pub(crate) struct Remotes {
    pub entries: BTreeMap<Tag, Entry>,
}

/// `interval` plus up to a tenth of it more, picked by `random`, so
/// daemons started together do not ask the server at the same moment.
pub(crate) fn jittered(interval: Duration, random: u64) -> Duration {
    let spread = (interval.as_millis() / 10).min(u128::from(u64::MAX - 1)) as u64;
    interval.saturating_add(Duration::from_millis(random % (spread + 1)))
}
/// The delay before retrying after `failures` failures in a row: 30 s,
/// doubling each time, at most an hour and at most `interval`.
pub(crate) fn backoff(failures: u32, interval: Duration) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_RETRY
        .saturating_mul(1 << doublings)
        .min(LONGEST_RETRY)
        .min(interval)
}
pub(crate) fn random() -> u64 {
    std::hash::RandomState::new().hash_one(now_ms())
}
pub(crate) fn at(now: u64, delay: Duration) -> u64 {
    now.saturating_add(delay.as_millis().min(u128::from(u64::MAX)) as u64)
}

/// The remote rule sets of `config`.
pub(crate) fn remote_sets(
    config: &Config,
) -> impl Iterator<Item = (&Tag, &RemoteRuleSet, RuleSetFormat)> {
    config
        .route()
        .rule_sets
        .iter()
        .filter_map(|(tag, set)| match &set.source {
            RuleSetSource::Remote(remote) => Some((tag, remote, set.format)),
            RuleSetSource::Local { .. } => None,
        })
}

impl Inner {
    /// Brings the update state in line with `config`: new remote rule sets
    /// are scheduled from their cache metadata (at once without a cache),
    /// a changed URL or format starts over, a changed `download_detour`
    /// checks at once and a changed `update_interval` reschedules; removed
    /// ones are forgotten. Wakes the scheduler.
    pub(crate) fn sync_remotes(
        &self,
        config: &Config,
        files: &BTreeMap<Tag, crate::rulesets::Fingerprint>,
        mut prefetched: BTreeMap<Tag, Prefetched>,
    ) {
        let cache = &self.env.options.cache_dir;
        let now = now_ms();
        let mut remotes = self.remotes.lock().unwrap();
        let mut next = BTreeMap::new();
        for (tag, remote, format) in remote_sets(config) {
            let entry = match remotes.entries.remove(tag) {
                Some(mut old) if old.remote.url == remote.url && old.format == format => {
                    let detour_changed = old.remote.download_detour != remote.download_detour;
                    let interval_changed = old.remote.update_interval != remote.update_interval;
                    old.remote = remote.clone();
                    if detour_changed {
                        // A response still in flight took the old route.
                        old.lock = Arc::default();
                        old.next_ms = Some(now);
                    } else if let Some(due) = &mut old.next_ms {
                        if old.failures == 0 && !files.contains_key(tag) {
                            *due = now;
                        } else if interval_changed && old.failures == 0 {
                            let from = old.attempted_ms.or(old.updated_ms).unwrap_or(now);
                            *due = at(from, jittered(remote.update_interval, random()));
                        }
                    }
                    old
                }
                _ => {
                    let meta = files
                        .contains_key(tag)
                        .then(|| load_meta(cache, remote, format))
                        .flatten();
                    let next_ms = meta.as_ref().map_or(now, |m| {
                        at(m.checked_ms, jittered(remote.update_interval, random()))
                    });
                    let (retry, recovered) = match prefetched.remove(tag) {
                        Some(Prefetched::Recovered(why)) => {
                            (None, Some(Outcome::Updated(Some(why))))
                        }
                        Some(Prefetched::Failed(r)) => (Some(r), None),
                        None => (Retry::load(&data_path(cache, remote, format)), None),
                    };
                    let entry = Entry {
                        remote: remote.clone(),
                        format,
                        attempted_ms: retry
                            .as_ref()
                            .map(|r| r.checked_ms)
                            .or_else(|| meta.as_ref().map(|m| m.checked_ms)),
                        updated_ms: meta.as_ref().map(|m| m.updated_ms),
                        next_ms: Some(retry.as_ref().map_or(next_ms, |r| r.due_ms)),
                        failures: retry.as_ref().map_or(0, |r| r.attempts),
                        outcome: retry.map(|r| Outcome::Failed(r.failure)).or(recovered),
                        lock: Arc::default(),
                    };
                    if let Some(warning) = entry.failure_event(tag) {
                        self.publish_download(
                            Event::RuleSetFailed(warning),
                            entry.updated_ms.is_some(),
                        );
                    }
                    entry
                }
            };
            next.insert(tag.clone(), entry);
        }
        remotes.entries = next;
        drop(remotes);
        self.remotes_changed.notify_one();
    }

    /// The dialer downloads of `remote` go through: its `download_detour`
    /// in the active snapshot, or the routing policy for ordinary kernel requests.
    pub(crate) fn download_dialer(
        &self,
        remote: &RemoteRuleSet,
        section: &str,
        tag: &Tag,
    ) -> Result<Arc<dyn Dialer>, String> {
        let snapshot = self.snapshot.load();
        let detour = remote
            .download_detour
            .as_ref()
            .map(|via| {
                let dialer = [ComponentKind::Outbound, ComponentKind::Endpoint]
                    .into_iter()
                    .find_map(|kind| {
                        snapshot
                            .components
                            .get(&ComponentId {
                                kind,
                                tag: via.clone(),
                            })
                            .and_then(|i| i.dialer())
                    })
                    .ok_or_else(|| format!("download_detour '{via}' is not available"))?;
                Ok::<_, String>((via.clone(), dialer))
            })
            .transpose()?;
        Ok(self
            .env
            .request_dialer(section, tag, "download_route", None, detour))
    }

    /// Checks one remote rule set now: downloads it (conditionally when a
    /// cached copy exists), replaces the cache file when new content
    /// parsed, records the outcome and the next check, and reloads the
    /// rule sets when the content changed. Waits for a check of the same
    /// rule set already running. Does nothing for a tag that is not (or no
    /// longer) a remote rule set.
    pub(crate) async fn update_remote(&self, tag: &Tag, first: Option<FirstDownload>) {
        let Some(lock) = self
            .remotes
            .lock()
            .unwrap()
            .entries
            .get(tag)
            .map(|e| e.lock.clone())
        else {
            return;
        };
        let _running = lock.lock().await;
        let Some((remote, format)) = self
            .remotes
            .lock()
            .unwrap()
            .entries
            .get_mut(tag)
            .filter(|e| Arc::ptr_eq(&e.lock, &lock))
            .map(|e| {
                e.next_ms = None;
                (e.remote.clone(), e.format)
            })
        else {
            return;
        };
        let cached = {
            let ctl = self.control.lock().await;
            checked_cache(
                &self.env.options.cache_dir,
                &remote,
                format,
                ctl.rule_sets.get(tag),
            )
        };
        // One reading for the whole check: what it reports, persists and
        // counts the next check from, before and after a restart.
        let now = now_ms();
        let fetched = self.download(tag, &remote, format, first, cached).await;
        // No network waits under control. Check the source again before
        // replacing anything, and charge the parse against the live sets.
        let mut ctl = self.control.lock().await;
        if !self
            .remotes
            .lock()
            .unwrap()
            .entries
            .get(tag)
            .is_some_and(|e| Arc::ptr_eq(&lock, &e.lock))
        {
            return;
        }
        let result = match fetched {
            Ok(download) => {
                self.accept_rule_set(tag, &remote, format, download, self.memory_beside(tag), now)
                    .await
            }
            Err(error) => Err(error),
        };
        let (outcome, verified) = result.unwrap_or_else(|error| (Outcome::Failed(error), None));
        let changed = matches!(outcome, Outcome::Updated(_));
        let warning = {
            let mut remotes = self.remotes.lock().unwrap();
            let entry = remotes.entries.get_mut(tag).expect("current remote");
            entry.attempted_ms = Some(now);
            let repeated = entry.outcome.as_ref() == Some(&outcome);
            match &outcome {
                Outcome::Failed(error) => {
                    let retry = Retry::new(
                        error.clone(),
                        entry.failures,
                        entry.remote.update_interval,
                        now,
                        entry.updated_ms.is_some(),
                    );
                    self.save_rule_retry(tag, &remote, format, &retry);
                    entry.failures = retry.attempts;
                    entry.next_ms = Some(retry.due_ms);
                }
                Outcome::Updated(_) | Outcome::NotModified => {
                    entry.failures = 0;
                    if changed {
                        entry.updated_ms = Some(now);
                    }
                    entry.next_ms = Some(at(now, jittered(entry.remote.update_interval, random())));
                }
            }
            entry.outcome = Some(outcome);
            if repeated {
                None
            } else {
                entry.failure_event(tag)
            }
        };
        self.remotes_changed.notify_one();
        // Logged as a warning; no separate `warning` event.
        if let Some(failure) = warning {
            let cached = failure.fallback == RuleSetFallback::Cached;
            self.publish_download(Event::RuleSetFailed(failure), cached);
        }
        if changed {
            let _ = self.reload_with(&mut ctl, verified).await;
        }
    }

    /// The memory a rule set may take beside the others in use.
    fn memory_beside(&self, tag: &Tag) -> usize {
        let snapshot = self.snapshot.load();
        let others = snapshot.sets.iter().filter(|(other, _)| *other != tag);
        let all = allowance(self.env.options.memory_limit);
        left(all, others.map(|(_, set)| set))
    }

    /// What it says about a rule set that takes too much memory.
    fn too_large(&self, message: String) -> Failure {
        Failure::new(
            rivulet_control::RuleSetErrorKind::TooLarge,
            message,
            Reason::rule_set_too_large(allowance(self.env.options.memory_limit)),
        )
    }

    /// Has the failure of downloaded rule sets that were left empty shown,
    /// and downloads them again only when their next update is due.
    pub(crate) fn note_refused(&self, config: &Config, refused: &[(Tag, String)]) {
        let now = now_ms();
        for (tag, remote, format) in remote_sets(config) {
            let Some((_, message)) = refused.iter().find(|(refused, _)| refused == tag) else {
                continue;
            };
            let failure = self.too_large(message.clone());
            let retry = Retry::new(failure, 0, remote.update_interval, now, false);
            self.save_rule_retry(tag, remote, format, &retry);
        }
    }

    fn save_rule_retry(
        &self,
        tag: &Tag,
        remote: &RemoteRuleSet,
        format: RuleSetFormat,
        retry: &Retry,
    ) {
        if let Err(e) = retry.save(&data_path(&self.env.options.cache_dir, remote, format)) {
            self.publish(Event::StateProblem(
                rivulet_control::StateProblem::save_failed(
                    rivulet_control::StateStore::RuleSetRetry,
                    e,
                )
                .named(tag.as_str()),
            ));
        }
    }

    async fn download(
        &self,
        tag: &Tag,
        remote: &RemoteRuleSet,
        format: RuleSetFormat,
        first: Option<FirstDownload>,
        cached: Result<Option<Meta>, Reason>,
    ) -> Result<Download, Failure> {
        use rivulet_control::RuleSetErrorKind::Address;
        let cache = &self.env.options.cache_dir;
        let (meta, recovery) = match cached {
            Ok(meta) => (meta, None),
            Err(why) => {
                self.publish(Event::ResourceProblem(
                    rivulet_control::ResourceProblem::CacheUnusable {
                        resource: rivulet_control::CachedResource::RuleSet,
                        name: Some(tag.to_string()),
                        error: None,
                        reason: why.clone(),
                    },
                ));
                (None, Some(why))
            }
        };
        let validators = meta
            .as_ref()
            .map(|m| Validators {
                etag: m.etag.clone(),
                last_modified: m.last_modified.clone(),
            })
            .unwrap_or_default();
        let dialer = self
            .download_dialer(remote, "rule_sets", tag)
            .map_err(|e| Failure::new(Address, e, Reason::download_address()))?;
        let client = Client {
            dialer: dialer.as_ref(),
            tls: &self.http_tls,
            pool: &self.env.pool,
            tag,
            limit: MAX_RULE_SET_BYTES,
            user_agent: crate::download::USER_AGENT,
        };
        let data = data_path(cache, remote, format);
        remove_abandoned(&data);
        let (body, file) = Temporary::create(&data).map_err(|e| not_written(&data, e))?;
        let fetched = client.get_into(&remote.parsed, &validators, meta.is_some(), file);
        let fetched = FirstDownload::fetch(first, fetched).await?;
        Ok(Download {
            body,
            fetched,
            meta,
            recovery,
        })
    }

    async fn accept_rule_set(
        &self,
        tag: &Tag,
        remote: &RemoteRuleSet,
        format: RuleSetFormat,
        download: Download,
        memory: usize,
        now: u64,
    ) -> Result<(Outcome, Option<Verified>), Failure> {
        use rivulet_control::RuleSetErrorKind::{Cache, InvalidContent};
        let Download {
            body,
            fetched,
            meta,
            recovery,
        } = download;
        let cache = &self.env.options.cache_dir;
        let data = data_path(cache, remote, format);
        let mut verified = None;
        let (outcome, validators, updated_ms) = match fetched {
            Fetched::NotModified { .. } => {
                let meta = meta.ok_or_else(|| {
                    Failure::new(
                        rivulet_control::RuleSetErrorKind::Http,
                        "HTTP 304 without cached rule set content",
                        Reason::download_no_cached_content(),
                    )
                })?;
                (
                    Outcome::NotModified,
                    Validators {
                        etag: meta.etag,
                        last_modified: meta.last_modified,
                    },
                    meta.updated_ms,
                )
            }
            Fetched::Content { validators, .. } => {
                let (print, set) = read_rule_set(body.0.clone(), format, memory)
                    .await
                    .map_err(|e| match e {
                        Unusable::Content(e) if e.is_too_large() => self.too_large(e.to_string()),
                        e => Failure::new(
                            InvalidContent,
                            format!("invalid content: {e}"),
                            Reason::rule_set_invalid_content(),
                        ),
                    })?;
                let paths = (body.0.clone(), data.clone());
                let same = meta.is_some()
                    && tokio::task::spawn_blocking(move || same_content(&paths.0, &paths.1))
                        .await
                        .is_ok_and(|same| same.unwrap_or(false));
                if same {
                    let updated = meta.as_ref().map_or(now, |m| m.updated_ms);
                    (Outcome::NotModified, validators, updated)
                } else {
                    let to = data.clone();
                    tokio::task::spawn_blocking(move || body.replace(&to))
                        .await
                        .map_err(std::io::Error::other)
                        .flatten()
                        .map_err(|e| not_written(&data, e))?;
                    verified = Some(Verified {
                        tag: tag.clone(),
                        format,
                        path: data.clone(),
                        print,
                        set,
                    });
                    (Outcome::Updated(recovery), validators, now)
                }
            }
        };
        let meta = Meta {
            url: remote.url.clone(),
            etag: validators.etag,
            last_modified: validators.last_modified,
            checked_ms: now,
            updated_ms,
        };
        let text = serde_json::to_vec_pretty(&meta)
            .map_err(|e| Failure::new(Cache, e.to_string(), Reason::resource_cache()))?;
        write_atomic(&meta_path(cache, remote, format), text)
            .await
            .map_err(|e| {
                Failure::new(
                    Cache,
                    format!("cannot write the cache metadata: {e}"),
                    Reason::resource_cache(),
                )
            })?;
        Retry::clear(&data)?;
        if let Outcome::Updated(Some(why)) = &outcome {
            self.publish(Event::ResourceProblem(
                rivulet_control::ResourceProblem::CacheRestored {
                    name: tag.to_string(),
                    reason: why.clone(),
                },
            ));
        }
        Ok((outcome, verified))
    }

    /// Wait only for unseen, uncached sources. The scheduler owns retries.
    pub(crate) async fn await_missing_remotes(&self, config: &Config, first: FirstDownload) {
        let missing: Vec<_> = {
            let ctl = self.control.lock().await;
            let remotes = self.remotes.lock().unwrap();
            remote_sets(config)
                .filter(|(tag, ..)| {
                    !ctl.rule_sets.contains_key(*tag) && remotes.entries[*tag].outcome.is_none()
                })
                .map(|(tag, ..)| tag)
                .collect()
        };
        futures_util::future::join_all(
            missing
                .into_iter()
                .map(|tag| self.update_remote(tag, Some(first))),
        )
        .await;
    }

    /// Remote rule sets that need their first download for a proposed config.
    pub(crate) async fn prefetch_rule_sets(
        &self,
        config: &Config,
        loaded: &mut crate::rulesets::Loaded,
        first: FirstDownload,
    ) -> BTreeMap<Tag, Prefetched> {
        let cache = &self.env.options.cache_dir;
        let missing: Vec<_> = {
            let remotes = self.remotes.lock().unwrap();
            remote_sets(config)
                .filter(|(tag, remote, format)| {
                    !loaded.files.contains_key(*tag)
                        && !remotes
                            .entries
                            .get(*tag)
                            .is_some_and(|e| e.remote.url == remote.url && e.format == *format)
                        && Retry::load(&data_path(cache, remote, *format)).is_none()
                })
                .collect()
        };
        let now = now_ms();
        let all = allowance(self.env.options.memory_limit);
        let results = futures_util::future::join_all(missing.into_iter().map(
            |(tag, remote, format)| async move {
                let cached = checked_cache(cache, remote, format, None);
                let result = self
                    .download(tag, remote, format, Some(first), cached)
                    .await;
                (tag, remote, format, result)
            },
        ))
        .await;
        let mut finished = Vec::with_capacity(results.len());
        for (tag, remote, format, result) in results {
            let result = async {
                let (outcome, verified) = self
                    .accept_rule_set(tag, remote, format, result?, loaded.left(all), now)
                    .await?;
                let path = data_path(cache, remote, format);
                if let Some(message) = loaded.read_remote(tag, path, format, all, verified).await {
                    return Err(self.too_large(message));
                }
                Ok(outcome)
            }
            .await;
            finished.push((tag, remote, format, result));
        }
        let mut prefetched = BTreeMap::new();
        for (tag, remote, format, mut result) in finished {
            // Two names may download to the same file. Both must use
            // what was published last, also after an external replacement.
            if result.is_ok()
                && let Some(print) = loaded.files.get(tag)
                && !print.is_current().unwrap_or(false)
                && let Some(message) = loaded
                    .read_remote(tag, print.path.clone(), format, all, None)
                    .await
            {
                result = Err(self.too_large(message));
            }
            match result {
                Ok(outcome) => {
                    if let Outcome::Updated(Some(why)) = outcome {
                        prefetched.insert(tag.clone(), Prefetched::Recovered(why));
                    }
                }
                Err(error) => {
                    let retry = Retry::new(error, 0, remote.update_interval, now, false);
                    self.save_rule_retry(tag, remote, format, &retry);
                    prefetched.insert(tag.clone(), Prefetched::Failed(retry));
                }
            }
        }
        prefetched
    }

    /// Checks `tag` in the background, after a check already running.
    pub(crate) fn spawn_update(self: &Arc<Self>, tag: Tag) -> tokio::task::JoinHandle<()> {
        if let Some(entry) = self.remotes.lock().unwrap().entries.get_mut(&tag) {
            entry.next_ms = None;
        }
        let inner = self.clone();
        tokio::spawn(async move { inner.update_remote(&tag, None).await })
    }
}

/// Checks every remote rule set, subscription and managed profile when due; sleeps until the earliest check, woken early
/// when the schedule changes, the system resumes or the wall clock is set
/// (at most a minute where the clock is not followed). With nothing to
/// check it only waits for a change. Ends with the engine.
pub(crate) async fn schedule(engine: Weak<Inner>) {
    let mut tidied: Option<std::time::Instant> = None;
    loop {
        let (wait, notify, root) = {
            let Some(inner) = engine.upgrade() else {
                return;
            };
            if inner.env.root.is_cancelled() {
                return;
            }
            // Handed over: the new process downloads them.
            if inner.is_retired() {
                (None, inner.remotes_changed.clone(), inner.env.root.clone())
            } else {
                inner.tidy_downloads(&mut tidied).await;
                let now = now_ms();
                let due: Vec<Tag> = inner
                    .remotes
                    .lock()
                    .unwrap()
                    .entries
                    .iter()
                    .filter(|(_, e)| e.next_ms.is_some_and(|t| t <= now))
                    .map(|(tag, _)| tag.clone())
                    .collect();
                for tag in due {
                    drop(inner.spawn_update(tag));
                }
                let subscription_due = inner.schedule_subscriptions(now).await;
                let managed_due = inner.schedule_managed(now).await;
                let others_due = inner.schedule_others(now);
                let update_due = inner.updates.schedule(&inner, now);
                let earliest = inner
                    .remotes
                    .lock()
                    .unwrap()
                    .entries
                    .values()
                    .filter_map(|e| e.next_ms)
                    .chain(subscription_due)
                    .chain(managed_due)
                    .chain(others_due)
                    .chain(update_due)
                    .min();
                // Without a check due there is nothing to wait for but a
                // change. A resume and the wall clock being set wake it;
                // where the clock is not followed it looks once a minute.
                let watched = inner
                    .clock_watched
                    .load(std::sync::atomic::Ordering::Relaxed);
                let wait = earliest.map(|t| {
                    let wait = Duration::from_millis(t.saturating_sub(now));
                    if watched {
                        wait
                    } else {
                        wait.min(LONGEST_SLEEP)
                    }
                });
                (wait, inner.remotes_changed.clone(), inner.env.root.clone())
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {}
            () = notify.notified() => {}
            () = root.cancelled() => return,
        }
    }
}

fn modified_ms(meta: &std::fs::Metadata) -> Option<u64> {
    let since = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    u64::try_from(since.as_millis()).ok()
}

impl crate::Engine {
    /// The state of every rule set of the configuration in effect, in tag
    /// order (`rule_set.list`).
    pub async fn rule_sets(&self) -> Vec<RuleSetStatus> {
        self.inner.rule_set_statuses(None).await
    }

    /// Updates rule sets now (`rule_set.update`): every one when `tags` is
    /// empty. Remote ones are downloaded (conditionally, waiting for a
    /// check already running) and local files re-read; answers with their
    /// state once done. A failed download shows in its `result`; a local
    /// file that cannot be reloaded fails the call. Unknown tags fail with
    /// [`EngineError::NotFound`] before anything is done.
    pub async fn update_rule_sets(
        &self,
        tags: &[String],
    ) -> Result<Vec<RuleSetStatus>, EngineError> {
        let config = self.inner.snapshot.load().config.clone();
        let sets = &config.route().rule_sets;
        let mut chosen = Vec::new();
        for name in tags {
            let tag = Tag::new(name.as_str())
                .ok()
                .filter(|t| sets.contains_key(t))
                .ok_or_else(|| EngineError::NotFound(format!("rule set '{name}'")))?;
            if !chosen.contains(&tag) {
                chosen.push(tag);
            }
        }
        if tags.is_empty() {
            chosen = sets.keys().cloned().collect();
        }
        let (remote, local): (Vec<&Tag>, Vec<&Tag>) = chosen
            .iter()
            .partition(|t| matches!(sets[*t].source, RuleSetSource::Remote(_)));
        let downloads: Vec<_> = remote
            .iter()
            .map(|t| self.inner.spawn_update((*t).clone()))
            .collect();
        for download in downloads {
            let _ = download.await;
        }
        if !local.is_empty() {
            let mut ctl = self.inner.control.lock().await;
            self.inner.reload_files(&mut ctl).await?;
        }
        Ok(self.inner.rule_set_statuses(Some(&chosen)).await)
    }
}

impl Inner {
    async fn rule_set_statuses(&self, only: Option<&[Tag]>) -> Vec<RuleSetStatus> {
        let snapshot = self.snapshot.load_full();
        let cache = &self.env.options.cache_dir;
        let mut statuses = Vec::new();
        for (tag, set) in &snapshot.config.route().rule_sets {
            if only.is_some_and(|only| !only.contains(tag)) {
                continue;
            }
            let format = set.format.name();
            let report = snapshot.sets.get(tag).and_then(RuleSet::import_report);
            let counted = snapshot
                .rule_set_entries
                .get(tag)
                .copied()
                .unwrap_or_default();
            let entries = counted.rules;
            let items = rivulet_control::types::RuleSetItems {
                domain: counted.domain,
                domain_suffix: counted.domain_suffix,
                domain_keyword: counted.domain_keyword,
                domain_regex: counted.domain_regex,
                ip_cidr: counted.ip_cidr,
                source_ip_cidr: counted.source_ip_cidr,
            };
            let status = match &set.source {
                RuleSetSource::Local { path } => {
                    let resolved = crate::rulesets::resolve(snapshot.base_dir.as_deref(), path);
                    let updated_at_ms = tokio::fs::metadata(&resolved)
                        .await
                        .ok()
                        .and_then(|m| modified_ms(&m));
                    RuleSetStatus {
                        kernel_decision: self.env.kernel_decision(&format!(
                            "rule_sets.{}.download_route",
                            crate::facts::segment(tag.as_str())
                        )),
                        tag: tag.to_string(),
                        kind: RuleSetType::Local,
                        format: format.into(),
                        source: path.clone(),
                        path: Some(resolved.display().to_string()),
                        entries,
                        items,
                        skipped: report.map(|r| r.skipped.clone()).unwrap_or_default(),
                        no_resolve: report.map_or(0, |r| r.no_resolve),
                        updated_at_ms,
                        checked_at_ms: None,
                        result: None,
                        error: None,
                        details: None,
                        category: None,
                        next_update_ms: None,
                        update_interval_ms: None,
                        download_detour: None,
                    }
                }
                RuleSetSource::Remote(remote) => {
                    let data = data_path(cache, remote, set.format);
                    let exists = tokio::fs::metadata(&data).await.is_ok();
                    let remotes = self.remotes.lock().unwrap();
                    let entry = remotes.entries.get(tag);
                    let (result, error, category, details) =
                        match entry.and_then(|e| e.outcome.as_ref()) {
                            Some(Outcome::Updated(why)) => {
                                (Some(RuleSetResult::Updated), None, None, why.clone())
                            }
                            Some(Outcome::NotModified) => {
                                (Some(RuleSetResult::NotModified), None, None, None)
                            }
                            Some(Outcome::Failed(e)) => (
                                Some(RuleSetResult::Failed),
                                Some(e.message.clone()),
                                Some(e.kind),
                                Some(e.reason.clone()),
                            ),
                            None => (None, None, None, None),
                        };
                    RuleSetStatus {
                        kernel_decision: self.env.kernel_decision(&format!(
                            "rule_sets.{}.download_route",
                            crate::facts::segment(tag.as_str())
                        )),
                        tag: tag.to_string(),
                        kind: RuleSetType::Remote,
                        format: format.into(),
                        source: remote.url.clone(),
                        path: exists.then(|| data.display().to_string()),
                        entries,
                        items,
                        skipped: report.map(|r| r.skipped.clone()).unwrap_or_default(),
                        no_resolve: report.map_or(0, |r| r.no_resolve),
                        updated_at_ms: entry.and_then(|e| e.updated_ms),
                        checked_at_ms: entry.and_then(|e| e.attempted_ms),
                        result,
                        error,
                        category,
                        details,
                        next_update_ms: entry.and_then(|e| e.next_ms),
                        update_interval_ms: Some(
                            u64::try_from(remote.update_interval.as_millis()).unwrap_or(u64::MAX),
                        ),
                        download_detour: remote.download_detour.as_ref().map(ToString::to_string),
                    }
                }
            };
            statuses.push(status);
        }
        statuses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(url: &str) -> RemoteRuleSet {
        RemoteRuleSet {
            url: url.into(),
            parsed: rivulet_config::rules::HttpUrl::parse(url).unwrap(),
            update_interval: Duration::from_secs(86_400),
            interval_set: false,
            download_detour: None,
        }
    }

    #[tokio::test]
    async fn a_download_is_parsed_once_and_cannot_outlive_a_changed_source() {
        use crate::{Engine, EngineOptions, Registry, rulesets::PARSES};
        use rivulet_control::types::ConfigInput;
        use serde_json::json;
        use tokio::{
            io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
            net::{TcpListener, TcpStream},
        };

        let dir = tempfile::tempdir().unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.rule_set_poll_interval = None;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = |path: &str| {
            json!({
                "nodes":[{"type":"direct","name":"direct"}], "final":"direct",
                "rule_sets":[{"name":"feed","type":"remote","format":"surge-domain",
                    "url":format!("http://{}/{path}",listener.local_addr().unwrap()),"download_detour":"direct"}],
            }).to_string()
        };
        let request = async || {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut stream = BufReader::new(listener.accept().await.unwrap().0);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(stream.read_line(&mut head).await.unwrap(), 0);
                }
                stream.into_inner()
            })
            .await
            .unwrap()
        };
        let answer = async |mut stream: TcpStream, body: &str| {
            let status = if body.is_empty() {
                "304 Not Modified"
            } else {
                "200 OK"
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\netag: \"v1\"\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
        };
        let initial = config("first");
        PARSES.set(0);
        let (engine, ()) = tokio::join!(Engine::start(Registry::new(), options, &initial), async {
            answer(request().await, "first.test\n").await;
        });
        let engine = engine.unwrap();
        assert_eq!(PARSES.replace(0), 1);
        assert_eq!(engine.rule_sets().await[0].entries, 1);
        for (body, expected, parses) in [
            ("changed.test\nextra.test\n", RuleSetResult::Updated, 1),
            ("", RuleSetResult::NotModified, 0),
        ] {
            let (status, ()) = tokio::join!(engine.update_rule_sets(&[]), async {
                answer(request().await, body).await;
            });
            assert_eq!(PARSES.replace(0), parses);
            assert_eq!(status.unwrap()[0].result, Some(expected));
            assert_eq!(engine.rule_sets().await[0].entries, 2);
        }
        let original = engine.rule_sets().await[0].path.clone().unwrap();
        let (status, ()) = tokio::join!(engine.update_rule_sets(&[]), async {
            let late = request().await;
            let change = ConfigInput::Config(config("next"));
            let (applied, ()) = tokio::join!(
                engine.apply(engine.generation(), &change, None, None),
                async {
                    answer(request().await, "next.test\n").await;
                }
            );
            applied.unwrap();
            answer(late, "obsolete.test\n").await;
        });
        assert_eq!(PARSES.replace(0), 1, "only the prefetched replacement");
        assert_eq!(status.unwrap()[0].entries, 1);
        assert_eq!(
            std::fs::read_to_string(original).unwrap(),
            "changed.test\nextra.test\n"
        );
        let path = engine.rule_sets().await[0].path.clone().unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "next.test\n");

        let mut shared: serde_json::Value = serde_json::from_str(&config("shared")).unwrap();
        let mut alias = shared["rule_sets"][0].clone();
        alias["name"] = json!("alias");
        shared["rule_sets"].as_array_mut().unwrap().push(alias);
        let change = ConfigInput::Config(shared.to_string());
        let (applied, ()) = tokio::join!(
            engine.apply(engine.generation(), &change, None, None),
            async {
                let first = request().await;
                let second = request().await;
                answer(first, "one.test\n").await;
                answer(second, "two.test\nthree.test\n").await;
            }
        );
        applied.unwrap();
        let sets = engine.rule_sets().await;
        assert_eq!(sets.len(), 2);
        let published = std::fs::read_to_string(sets[0].path.as_ref().unwrap()).unwrap();
        assert!(
            sets.iter()
                .all(|set| set.entries == published.lines().count() as u64)
        );
    }

    #[test]
    fn jitter_stays_within_a_tenth_of_the_interval() {
        let day = Duration::from_secs(86_400);
        for random in [0, 1, 12345, u64::MAX / 3, u64::MAX] {
            let d = jittered(day, random);
            assert!(d >= day && d <= day + day / 10, "{d:?}");
        }
        assert_eq!(jittered(day, 0), day);
        assert_eq!(jittered(day, 8_640_000), day + day / 10);
        assert_eq!(jittered(Duration::ZERO, 7), Duration::ZERO);
        assert_eq!(jittered(Duration::MAX, u64::MAX - 1), Duration::MAX);
    }

    #[test]
    fn backoff_doubles_up_to_an_hour_and_the_interval() {
        let day = Duration::from_secs(86_400);
        let secs = |n| Duration::from_secs(n);
        assert_eq!(backoff(1, day), secs(30));
        assert_eq!(backoff(2, day), secs(60));
        assert_eq!(backoff(3, day), secs(120));
        assert_eq!(backoff(7, day), secs(1920));
        assert_eq!(backoff(8, day), secs(3600));
        assert_eq!(backoff(u32::MAX, day), secs(3600));
        assert_eq!(backoff(5, secs(90)), secs(90));
    }

    #[test]
    fn cache_files_are_named_by_url_and_format() {
        let dir = Path::new("/cache");
        let a = remote("https://example.com/a.srs");
        let b = remote("https://example.com/b.srs");
        let json = data_path(dir, &a, RuleSetFormat::Json);
        let srs = data_path(dir, &a, RuleSetFormat::Srs);
        assert_ne!(json.file_stem(), srs.file_stem());
        assert_ne!(srs, data_path(dir, &b, RuleSetFormat::Srs));
        assert_eq!(srs, data_path(dir, &a, RuleSetFormat::Srs));
        assert!(srs.starts_with("/cache/rule-sets"));
        assert_eq!(srs.extension().unwrap(), "srs");
        // Stable across builds: the name is part of the cache format.
        assert_eq!(
            key(&remote("https://example.com/a.srs"), RuleSetFormat::Srs),
            key(&remote("https://example.com/a.srs"), RuleSetFormat::Srs)
        );
    }

    #[test]
    fn metadata_needs_the_data_file_and_the_same_url() {
        let dir = tempfile::tempdir().unwrap();
        let a = remote("http://127.0.0.1:1/a.json");
        let meta = Meta {
            url: a.url.clone(),
            etag: Some("\"1\"".into()),
            last_modified: None,
            checked_ms: 5,
            updated_ms: 4,
        };
        std::fs::create_dir_all(dir.path().join(DIRECTORY)).unwrap();
        std::fs::write(
            meta_path(dir.path(), &a, RuleSetFormat::Json),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();
        assert_eq!(load_meta(dir.path(), &a, RuleSetFormat::Json), None);
        std::fs::write(data_path(dir.path(), &a, RuleSetFormat::Json), b"{}").unwrap();
        assert_eq!(load_meta(dir.path(), &a, RuleSetFormat::Json), Some(meta));
    }
}
