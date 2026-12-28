//! Signed software releases. The source and trust roots belong to this
//! build. Neither profiles nor control requests can supply either one.
mod files;
mod install;
pub use install::{Installer, KernelSeal, verified_installer};
type Launch = fn(&Installer) -> io::Result<()>;
mod manifest;
#[cfg(unix)]
mod take;

use crate::{
    Engine, EngineError, download::Road, engine::Inner, import::System, layers::now_ms, remote,
};
use manifest::{Signed, Source};
use rivulet_control::{
    Event,
    methods::{Reply, Request},
    types::{AppRelease, AppUpdate, NetworkKind, UpdatePhase as Phase},
};
use rivulet_core::{cancel::CancellationToken, tag::Tag};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const DAY: u64 = 86_400_000;

#[derive(Serialize, Deserialize)]
struct Record {
    daily: bool,
    due: u64,
    failures: u32,
    highest: Option<[u32; 3]>,
    signed: Option<Signed>,
    unpublished: bool,
    prefetch: bool,
    error: Option<String>,
    #[serde(default)]
    check_error: bool,
}

impl Default for Record {
    fn default() -> Self {
        Self {
            daily: true,
            due: now_ms() + remote::random() % 900_000,
            failures: 0,
            highest: None,
            signed: None,
            unpublished: false,
            prefetch: false,
            error: None,
            check_error: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Restore,
    Check,
    Download,
}

struct Running {
    job: Job,
    automatic: bool,
    cancel: CancellationToken,
}

struct State {
    record: Record,
    view: AppUpdate,
    running: Option<Running>,
}

pub(crate) struct Updates {
    source: Option<Source>,
    dir: PathBuf,
    state: Mutex<State>,
    engine: Weak<Inner>,
    saving: AtomicBool,
    launch: std::sync::OnceLock<Launch>,
    interactive: std::sync::OnceLock<fn(&AppRelease) -> Option<PathBuf>>,
}

fn message(e: io::Error) -> String {
    e.to_string()
}

impl Updates {
    pub fn new(dir: &Path, engine: Weak<Inner>, mobile: bool) -> Arc<Self> {
        Self::open(dir, engine, mobile, Source::built_in())
    }

    fn open(dir: &Path, engine: Weak<Inner>, mobile: bool, source: Option<Source>) -> Arc<Self> {
        let dir = dir.join("updates");
        let mut record = Record::default();
        let mut phase = if cfg!(target_os = "ios") {
            Phase::Unsupported
        } else {
            Phase::NoSource
        };
        if source.is_some() {
            phase = Phase::Unchecked;
            let path = dir.join("state.json");
            let read = || {
                files::prepare(&dir)?;
                let bytes = fs::read(&path)?;
                serde_json::from_slice::<Record>(&bytes).map_err(io::Error::other)
            };
            match read() {
                Ok(saved) => record = saved,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    record.daily = false;
                    record.error = Some(e.to_string());
                }
            }
            if record.unpublished {
                phase = Phase::Unpublished;
            }
            if record.error.is_some() {
                phase = Phase::Failed;
            }
        }
        let view = AppUpdate {
            phase,
            daily: source.is_some() && record.daily,
            downloaded: 0,
            release: None,
            path: None,
            reason_code: None,
            error: record.error.clone(),
        };
        Arc::new(Self {
            source,
            dir,
            state: Mutex::new(State {
                record,
                view,
                running: None,
            }),
            engine,
            saving: AtomicBool::new(mobile),
            launch: std::sync::OnceLock::new(),
            interactive: std::sync::OnceLock::new(),
        })
    }

    fn save(&self, record: &Record) -> io::Result<()> {
        files::prepare(&self.dir)?;
        let bytes = serde_json::to_vec(record).map_err(io::Error::other)?;
        crate::device::write_private(&self.dir.join("state.json"), &bytes)
    }

    fn changed(&self, view: &AppUpdate) {
        if let Some(inner) = self.engine.upgrade() {
            inner.publish(Event::UpdateChanged(Box::new(
                self.with_install_error(view.clone()),
            )));
        }
    }

    fn wake(&self) {
        if let Some(inner) = self.engine.upgrade() {
            inner.remotes_changed.notify_one();
        }
    }

    fn allowed(&self, inner: &Inner, job: Job) -> bool {
        if self.saving.load(Ordering::Relaxed)
            || inner.power.asleep()
            || crate::standby::on(inner.snapshot.load().config())
            || inner.is_retired()
        {
            return false;
        }
        if let Some(platform) = &inner.env.options.platform {
            let network = platform.current.read().unwrap();
            return network.kind.is_some()
                && (job != Job::Download
                    || (network.kind == Some(NetworkKind::Wifi) && network.unmetered));
        }
        true
    }

    pub fn conditions_changed(&self, inner: &Inner) {
        if self.source.is_none() {
            return;
        }
        if let Some(work) = &self.state.lock().unwrap().running
            && work.automatic
            && !self.allowed(inner, work.job)
        {
            work.cancel.cancel();
        }
        self.wake();
    }

    /// Called by the resource scheduler. On phones, piggyback on work the
    /// engine was already awake for without adding a timer of our own.
    pub fn schedule(self: &Arc<Self>, inner: &Inner, now: u64) -> Option<u64> {
        self.source.as_ref()?;
        let s = self.state.lock().unwrap();
        if !s.record.daily || s.running.is_some() || !self.allowed(inner, Job::Check) {
            return None;
        }
        let job = if now >= s.record.due {
            Job::Check
        } else if s.record.prefetch
            && s.view.phase == Phase::Available
            && self.allowed(inner, Job::Download)
        {
            Job::Download
        } else {
            return inner.env.options.platform.is_none().then_some(s.record.due);
        };
        drop(s);
        self.start(job, true);
        None
    }

    pub fn restore(self: &Arc<Self>) {
        if self.state.lock().unwrap().record.signed.is_some() {
            self.start(Job::Restore, false);
        }
    }

    fn start(self: &Arc<Self>, job: Job, automatic: bool) {
        if let Some(work) = self.begin(job, automatic) {
            let this = self.clone();
            tokio::spawn(async move { this.run(job, work).await });
        }
    }

    fn begin(&self, job: Job, automatic: bool) -> Option<CancellationToken> {
        self.source.as_ref()?;
        let mut s = self.state.lock().unwrap();
        if s.running.is_some()
            || (automatic
                && (!s.record.daily
                    || !self
                        .engine
                        .upgrade()
                        .is_some_and(|inner| self.allowed(&inner, job))))
        {
            return None;
        }
        if job == Job::Download
            && (s.record.signed.is_none() || s.view.phase == Phase::Current || s.record.unpublished)
        {
            return None;
        }
        let cancel = CancellationToken::new();
        if job == Job::Check {
            if !automatic && self.can_install() {
                let _ = fs::remove_file(self.dir.join("install-error"));
            }
            // Reserve the interval before any request, even if killed in flight.
            s.record.due = next(now_ms(), s.record.failures);
            if let Err(e) = self.save(&s.record) {
                if !matches!(s.view.phase, Phase::Ready | Phase::Available) {
                    s.view.phase = Phase::Failed;
                }
                s.view.error = Some(e.to_string());
                self.changed(&s.view);
                return None;
            }
        }
        s.running = Some(Running {
            job,
            automatic,
            cancel: cancel.clone(),
        });
        s.view.phase = if job == Job::Download {
            Phase::Downloading
        } else {
            Phase::Checking
        };
        s.view.error = None;
        s.view.path = None;
        s.view.downloaded = 0;
        self.changed(&s.view);
        Some(cancel)
    }

    fn progress(&self, bytes: u64) {
        let mut s = self.state.lock().unwrap();
        if bytes.abs_diff(s.view.downloaded) >= 256 << 10 {
            s.view.downloaded = bytes;
            self.changed(&s.view);
        }
    }

    async fn run(self: &Arc<Self>, job: Job, cancel: CancellationToken) {
        let inner = self.engine.upgrade();
        let stop = inner
            .as_ref()
            .map_or_else(CancellationToken::new, |i| i.env.root.clone());
        let outcome = tokio::select! {
            biased;
            () = stop.cancelled() => None,
            () = cancel.cancelled() => None,
            result = self.execute(job, inner.as_deref()) => Some(result),
        };
        let cached = if job == Job::Check && matches!(outcome, Some(Err(_))) {
            self.cached_release().await
        } else {
            None
        };
        let mut s = self.state.lock().unwrap();
        let automatic = s.running.take().unwrap().automatic;
        match outcome {
            Some(Ok((signed, view))) => {
                if job == Job::Check {
                    s.record.failures = 0;
                    s.record.due = next(now_ms(), 0);
                    if let Some(release) = &view.release {
                        s.record.highest = manifest::version(&release.version).ok();
                    }
                    s.record.unpublished = signed.is_none();
                    s.record.signed = signed;
                    s.record.prefetch = automatic && view.phase == Phase::Available;
                }
                if view.phase == Phase::Ready {
                    s.record.prefetch = false;
                }
                s.view = view;
                if job == Job::Restore
                    && let Some(error) = s.record.error.clone()
                {
                    if !s.record.check_error || s.view.release.is_none() {
                        s.view.phase = Phase::Failed;
                        s.view.path = None;
                    }
                    s.view.error = Some(error);
                }
            }
            Some(Err(error)) => {
                if job == Job::Check {
                    s.record.failures = s.record.failures.saturating_add(1);
                    s.record.due = next(now_ms(), s.record.failures);
                }
                s.record.prefetch = false;
                if let Some((release, path)) = cached {
                    set_release(&mut s.view, release, path);
                } else {
                    s.view.phase = Phase::Failed;
                    if job == Job::Check {
                        s.view.release = None;
                    }
                }
                s.view.error = Some(error);
            }
            None => {
                s.view.phase = if s.view.release.is_some() {
                    Phase::Available
                } else {
                    Phase::Unchecked
                };
                if !automatic {
                    s.record.prefetch = false;
                }
            }
        }
        s.view.daily = s.record.daily;
        s.record.error = s.view.error.clone();
        s.record.check_error = s.view.error.is_some() && s.view.phase != Phase::Failed;
        if let Err(e) = self.save(&s.record) {
            s.view.phase = Phase::Failed;
            s.view.path = None;
            s.view.error = Some(e.to_string());
        }
        self.changed(&s.view);
        drop(s);
        self.wake();
    }

    async fn cached_release(&self) -> Option<(AppRelease, Option<PathBuf>)> {
        let release = self.authenticated().ok()?.release;
        let path = files::existing(&self.dir, &release).await.ok().flatten();
        Some((release, path))
    }

    async fn execute(
        self: &Arc<Self>,
        job: Job,
        inner: Option<&Inner>,
    ) -> Result<(Option<Signed>, AppUpdate), String> {
        let tag = Tag::new("app-update").unwrap();
        let (dialer, system);
        let road = if let Some(inner) = inner {
            dialer = inner
                .env
                .request_dialer("updates", &tag, "download_route", None, None);
            Road {
                dialer: dialer.as_ref(),
                tls: &inner.http_tls,
                pool: &inner.env.pool,
            }
        } else {
            system = System::new().map_err(|e| e.to_string())?;
            system.road()
        };
        files::prepare(&self.dir).map_err(message)?;
        let source = self.source.as_ref().unwrap();
        let mut view = self.state.lock().unwrap().view.clone();
        let signed = if job == Job::Check {
            let fetched = source.fetch(road, &tag).await?;
            if fetched.is_none() && self.authenticated().is_ok() {
                return Err("update manifest not found (HTTP 404)".into());
            }
            fetched
        } else {
            self.state.lock().unwrap().record.signed.clone()
        };
        let package = match &signed {
            Some(data) => source.verify(data, now_ms() / 1000)?,
            None => None,
        };
        if signed.is_some()
            && let Some(floor) = self.state.lock().unwrap().record.highest
        {
            let offered = package
                .as_ref()
                .map_or(env!("CARGO_PKG_VERSION"), |p| &p.release.version);
            if manifest::version(offered)? < floor {
                return Err("release is older than the last verified update".into());
            }
        }
        files::tidy(&self.dir, package.as_ref().map(|p| &p.release)).map_err(message)?;
        if let Some(package) = package {
            let release = &package.release;
            let mut ready = files::existing(&self.dir, release).await.map_err(message)?;
            if job == Job::Download && ready.is_none() {
                {
                    let mut s = self.state.lock().unwrap();
                    if s.view.release.is_none() {
                        s.view.release = Some(release.clone());
                        self.changed(&s.view);
                    }
                }
                let this = self.clone();
                let free = files::available(&self.dir).map_err(message)?;
                ready = Some(
                    files::download(&self.dir, &package, road, &tag, free, move |n| {
                        this.progress(n)
                    })
                    .await
                    .map_err(message)?,
                );
            }
            set_release(&mut view, package.release, ready);
        } else {
            view.release = None;
            view.phase = if signed.is_some() {
                Phase::Current
            } else {
                Phase::Unpublished
            };
        }
        Ok((signed, view))
    }

    fn status(&self) -> AppUpdate {
        let view = self.state.lock().unwrap().view.clone();
        self.with_install_error(view)
    }

    fn with_install_error(&self, view: AppUpdate) -> AppUpdate {
        // The service publishes a separate, read-only copy only when the
        // verified release needs interactive consent. Keep the private
        // download in the underlying state for subsequent verification.
        if view.phase == Phase::Ready
            && let Some(release) = &view.release
            && let Some(path) = self.interactive.get().and_then(|find| find(release))
        {
            return AppUpdate {
                reason_code: Some("update.license_changed".into()),
                path: Some(path.display().to_string()),
                error: None,
                ..view
            };
        }
        if self.can_install()
            && let Ok(error) = fs::read_to_string(self.dir.join("install-error"))
        {
            return AppUpdate {
                phase: Phase::Failed,
                error: Some(error),
                path: None,
                ..view
            };
        }
        view
    }

    fn set(&self, daily: bool) -> io::Result<()> {
        if self.source.is_none() {
            return Ok(());
        }
        let mut s = self.state.lock().unwrap();
        let previous = s.record.daily;
        s.record.daily = daily;
        if let Err(e) = self.save(&s.record) {
            s.record.daily = previous;
            return Err(e);
        }
        if !daily
            && let Some(work) = &s.running
            && work.automatic
        {
            work.cancel.cancel();
        }
        s.view.daily = daily;
        self.changed(&s.view);
        drop(s);
        self.wake();
        Ok(())
    }

    fn cancel(&self) -> io::Result<()> {
        let mut s = self.state.lock().unwrap();
        if let Some(work) = &s.running {
            work.cancel.cancel();
        }
        if s.record.prefetch {
            s.record.prefetch = false;
            self.save(&s.record)?;
        }
        Ok(())
    }

    pub async fn answer(self: &Arc<Self>, request: Request) -> Result<Reply, EngineError> {
        let online = self.engine.upgrade().is_some();
        let job = match request {
            Request::UpdateTake(take) => {
                let file = take.file.take().ok_or_else(|| {
                    EngineError::InvalidRequest("missing update destination descriptor".into())
                })?;
                #[cfg(unix)]
                if online {
                    self.take(file).await?;
                    return Ok(Reply::UpdateTake(rivulet_control::types::Empty {}));
                }
                #[cfg(not(unix))]
                drop(file);
                return Err(EngineError::Unsupported(
                    "update.take requires a local Unix control socket".into(),
                ));
            }
            Request::UpdateInstall(_) => {
                self.install().await?;
                return Ok(Reply::UpdateInstall(rivulet_control::types::Empty {}));
            }
            Request::UpdateSet(settings) => {
                self.set(settings.daily)?;
                return Ok(Reply::UpdateSet(self.status()));
            }
            Request::UpdateCancel(_) => {
                self.cancel()?;
                return Ok(Reply::UpdateCancel(self.status()));
            }
            Request::UpdateStatus(_) => Job::Restore,
            Request::UpdateDownload(_) => Job::Download,
            Request::UpdateCheck(_) => Job::Check,
            _ => unreachable!(),
        };
        if online {
            if job != Job::Restore {
                self.start(job, false);
            }
        } else if (job != Job::Restore || self.state.lock().unwrap().record.signed.is_some())
            && let Some(cancel) = self.begin(job, false)
        {
            self.run(job, cancel).await;
        }
        let status = self.status();
        Ok(match job {
            Job::Restore => Reply::UpdateStatus(status),
            Job::Check => Reply::UpdateCheck(status),
            Job::Download => Reply::UpdateDownload(status),
        })
    }
}

fn set_release(view: &mut AppUpdate, release: AppRelease, ready: Option<PathBuf>) {
    view.phase = if ready.is_some() {
        Phase::Ready
    } else {
        Phase::Available
    };
    view.downloaded = if ready.is_some() { release.size } else { 0 };
    view.path = ready.map(|p| p.display().to_string());
    view.release = Some(release);
}

fn next(now: u64, failures: u32) -> u64 {
    let days = 1 << failures.saturating_sub(1).min(3);
    remote::at(
        now,
        remote::jittered(Duration::from_millis(DAY * days), remote::random()),
    )
}

impl Engine {
    /// The embedding platform's power saver switched on or off.
    pub fn update_power_saving(&self, saving: bool) {
        self.inner.updates.saving.store(saving, Ordering::Relaxed);
        self.inner.updates.conditions_changed(&self.inner);
    }
}

// The embedded VPN owns the state directory while it runs. In its
// absence the host serializes offline mutations, but status and cancel
// must still reach a request that owns the offline runtime.
static OFFLINE: Mutex<Vec<Weak<Updates>>> = Mutex::new(Vec::new());

pub(crate) fn offline(dir: &Path) -> Arc<Updates> {
    let mut active = OFFLINE.lock().unwrap();
    active.retain(|item| item.strong_count() > 0);
    if let Some(updates) = active
        .iter()
        .filter_map(Weak::upgrade)
        .find(|u| u.dir == dir.join("updates"))
    {
        return updates;
    }
    let updates = Updates::new(dir, Weak::new(), true);
    active.push(Arc::downgrade(&updates));
    updates
}

/// The status of, or a cancellation for, an in-flight offline check or download.
pub fn active_offline_update(dir: &Path, cancel: bool) -> Option<AppUpdate> {
    let active = OFFLINE.lock().unwrap();
    let updates = active
        .iter()
        .filter_map(Weak::upgrade)
        .find(|u| u.dir == dir.join("updates"))?;
    if cancel && let Some(work) = &updates.state.lock().unwrap().running {
        work.cancel.cancel();
    }
    Some(updates.status())
}

/// Check directly while no control socket exists. No installation is attempted.
pub async fn offline_update(dir: &Path, download: bool) -> Result<AppUpdate, EngineError> {
    use rivulet_control::types::Empty;
    if Source::built_in().is_some() {
        crate::prepare_state_dir(dir)?;
    }
    let updates = offline(dir);
    updates.answer(Request::UpdateCheck(Empty {})).await?;
    if download && updates.status().phase == Phase::Available {
        updates.answer(Request::UpdateDownload(Empty {})).await?;
    }
    Ok(updates.status())
}

#[cfg(test)]
mod tests;
