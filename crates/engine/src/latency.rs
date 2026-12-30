//! Manual latency tests through outbounds: the measurement, the merging of
//! concurrent requests and the last result of each outbound, kept in the
//! state directory.
//!
//! A test measures what sing-box's URL test measures: from the start of the
//! connection through the outbound to the response head of a `HEAD`
//! request to the test URL. An `https` URL uses the kernel's TLS with the
//! Chrome profile (ALPN `h2` and `http/1.1`, HTTP/2 when negotiated).
use crate::{
    auto_group::{AutoGroup, Sample},
    download::{ConnectPurpose, OpenError, connect, secure, secure_target},
    engine::{EngineError, Inner},
    layers::now_ms,
    snapshot::{Instance, Role, Snapshot},
    state::write_atomic,
    timing::{Mark, Timing},
};
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use rivulet_config::{ComponentSettings, FactoryLookup, latency::MAX_TIMEOUT, rules::HttpUrl};
use rivulet_control::{
    Event,
    types::{
        DiagnoseFailure, DiagnoseFailureClass, DiagnoseProbe, InsightLeg, InsightMeasure,
        InsightSegment, InsightSiteOutbound, LatencyError, LatencyErrorKind, LatencyResult,
        LatencySegments, LatencyTest,
    },
};
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{Buf, BufPool},
    component::{Dialer, ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
    flow::{ConnectObservation, FlowContext, Milestone},
    stream::RecvStream,
    tag::Tag,
};
use rivulet_tls::{ClientConfig, ServerName};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Notify, Semaphore, watch},
};

/// File of the last results in the state directory.
pub(crate) const LATENCY_FILE: &str = "latency.json";
/// Tests running at once, across all requests (sing-box's URL test group
/// also tests 10 at a time).
pub(crate) const CONCURRENT_TESTS: usize = 10;
/// Largest response head read.
const MAX_HEAD: usize = 64 << 10;
/// Longest a finished test spends ending its connection, in the
/// background.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);

/// A change can return to the same network, or settle its identity later.
/// Neither result can stand in for a measurement on the new path.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ProbePath {
    generation: u64,
    network: Option<Arc<String>>,
}

/// Shared by all members of one manual test or automatic group probe.
struct Probe {
    url: HttpUrl,
    timeout: Duration,
    purpose: ConnectPurpose,
}

impl Probe {
    fn new(url: HttpUrl, timeout: Duration, targets: usize) -> Self {
        // One wave of tests can keep its sessions as usual. Larger sweeps
        // would otherwise retain a session for every node, even with a
        // semaphore bounding the number of simultaneous requests.
        let purpose = if targets > CONCURRENT_TESTS {
            ConnectPurpose::Sweep
        } else {
            ConnectPurpose::Probe
        };
        Self {
            url,
            timeout,
            purpose,
        }
    }
}

type InFlight =
    HashMap<(ProbePath, u64, u64, String, Duration), watch::Receiver<Option<LatencyResult>>>;

/// The latency tests of an engine.
pub(crate) struct Latency {
    store: LatencyStore,
    in_flight: Mutex<InFlight>,
    permits: Arc<Semaphore>,
    path_changed: Arc<Notify>,
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    trim_scheduled: std::sync::atomic::AtomicBool,
}
impl Latency {
    /// Reads the last results from `dir`; see [`LatencyStore::load`].
    pub fn load(dir: &Path) -> (Self, Option<rivulet_control::StateProblem>) {
        let (store, warning) = LatencyStore::load(dir);
        (
            Self {
                store,
                in_flight: Mutex::default(),
                permits: Arc::new(Semaphore::new(CONCURRENT_TESTS)),
                path_changed: Arc::default(),
                #[cfg(all(target_os = "linux", target_env = "gnu"))]
                trim_scheduled: Default::default(),
            },
            warning,
        )
    }
    /// Wake both queued and running tests to recheck the path they pinned.
    pub(crate) fn path_changed(&self) {
        self.path_changed.notify_waiters();
    }
    /// The last result of each outbound, by tag.
    pub fn results(&self) -> BTreeMap<String, LatencyResult> {
        self.store.results()
    }
}

pub(crate) fn unchanged_subscription_nodes<'a>(
    previous: Option<&rivulet_config::Config>,
    next: &'a rivulet_config::Config,
) -> BTreeSet<&'a Tag> {
    next.subscription_nodes()
        .iter()
        .flat_map(|(source, nodes)| {
            let before: BTreeMap<_, _> = previous
                .and_then(|p| p.subscription_nodes().get(source))
                .into_iter()
                .flatten()
                .map(|(tag, identity)| (tag, identity))
                .collect();
            nodes.iter().filter_map(move |(tag, identity)| {
                (before.get(tag) == Some(&identity)).then_some(tag)
            })
        })
        .collect()
}

impl Inner {
    /// Drops the results of outbounds `next` no longer has or rebuilt,
    /// saving the rest if any was dropped. With `previous`, the snapshot
    /// `next` replaces, an outbound counts as rebuilt when its instance
    /// changed (its own configuration, a dependency or a file it reads);
    /// without it (at startup), when its configuration differs from the one
    /// the result was measured on.
    pub fn reconcile_latency(
        &self,
        previous: Option<&Snapshot>,
        next: &Snapshot,
        migration: &crate::subscriptions::Migration,
    ) {
        let unchanged_subscriptions =
            unchanged_subscription_nodes(previous.map(|s| s.effective.as_ref()), &next.effective);
        let dropped = self.latency.store.retain(|tag, config_hash| {
            let Ok(tag) = Tag::new(tag) else {
                return false;
            };
            if migration.contains_key(&tag) {
                return true;
            }
            let Some(instance) = next.routable(&tag) else {
                return false;
            };
            match previous {
                Some(previous) => {
                    unchanged_subscriptions.contains(&tag)
                        || previous.routable(&tag).map(|i| i.id) == Some(instance.id)
                }
                None => instance.hash == config_hash,
            }
        });
        if dropped {
            self.persist_latency(Save::Force);
        }
    }
    pub(crate) fn move_latency(
        &self,
        migration: &crate::subscriptions::Migration,
        next: &Snapshot,
    ) {
        if self.latency.store.move_results(migration, next) {
            self.persist_latency(Save::Force);
        }
    }

    /// Saves the latency results now, for a process taking over.
    pub(crate) fn persist_latency_now(&self) {
        self.persist_latency(Save::Force);
    }
    fn persist_latency(&self, save: Save) {
        if self.is_retired() {
            return;
        }
        if let Err(e) = self.latency.store.persist(save) {
            self.save_failed(rivulet_control::StateStore::LatencyResults, e);
        }
    }
    pub(crate) fn probe_path(&self) -> ProbePath {
        ProbePath {
            generation: self.env.network.egress.network_changes(),
            network: self.flows.network_arc(),
        }
    }

    /// Runs `request`: every named outbound (selectors expanded) is tested
    /// once, at most [`CONCURRENT_TESTS`] at a time overall.
    pub async fn test_latency(
        &self,
        request: &LatencyTest,
    ) -> Result<Vec<LatencyResult>, EngineError> {
        let snapshot = self.snapshot.load_full();
        let settings = snapshot.config.latency_test();
        let url = match &request.url {
            Some(text) => HttpUrl::parse(text)
                .map_err(|e| EngineError::InvalidRequest(format!("url: {e}")))?,
            None => settings.url.clone(),
        };
        let timeout = match request.timeout_ms {
            Some(ms) if ms == 0 || Duration::from_millis(ms) > MAX_TIMEOUT => {
                return Err(EngineError::InvalidRequest(format!(
                    "timeout_ms must be between 1 and {}",
                    MAX_TIMEOUT.as_millis()
                )));
            }
            Some(ms) => Duration::from_millis(ms),
            None => settings.timeout,
        };
        let targets = expand(&snapshot, &request.outbounds)?;
        let url_text = url.to_string();
        let path = self.probe_path();
        let results = self
            .measure_targets(&snapshot, &targets, url, timeout, &path, |_, _| {})
            .await;
        if path != self.probe_path() {
            return Ok(results);
        }
        let current = self.snapshot.load();
        let updated = targets
            .iter()
            .zip(&results)
            .filter(|(target, _)| {
                current
                    .routable(&target.component.tag)
                    .is_some_and(|i| i.id == target.id)
            })
            .map(|(_, result)| (result.outbound.clone(), result.clone()))
            .collect();
        // Another address than the groups' own says nothing of their members.
        if url_text == snapshot.config.latency_test().url.to_string() {
            self.apply_manual_group_results(&updated);
        }
        Ok(results)
    }

    /// Tests each immediate member through its current TCP selection, `first`
    /// before the others. `each` has every result as it comes in.
    pub(crate) async fn probe_group(
        &self,
        group: &AutoGroup,
        path: &ProbePath,
        first: &[Option<Tag>],
        mut each: impl FnMut(&Tag, Sample) + Send,
    ) {
        let snapshot = self.snapshot.load_full();
        let settings = snapshot.config.latency_test();
        let mut seen = BTreeSet::new();
        let mut targets: Vec<_> = group
            .members
            .iter()
            .filter(|(tag, _)| seen.insert(tag))
            .map(|(_, member)| member.clone())
            .collect();
        targets.sort_by_key(|member| !first.contains(&Some(member.component.tag.clone())));
        self.measure_targets(
            &snapshot,
            &targets,
            settings.url.clone(),
            settings.timeout,
            path,
            |index, result| each(&targets[index].component.tag, Sample::from(result)),
        )
        .await;
    }

    async fn measure_targets(
        &self,
        snapshot: &Snapshot,
        targets: &[Arc<Instance>],
        url: HttpUrl,
        timeout: Duration,
        path: &ProbePath,
        mut each: impl FnMut(usize, &LatencyResult) + Send,
    ) -> Vec<LatencyResult> {
        self.measure_router();
        let probe = Arc::new(Probe::new(url, timeout, targets.len()));
        // Start every test before waiting for any.
        let running: Vec<_> = targets
            .iter()
            .map(|instance| {
                let tag = instance.component.tag.to_string();
                // Pin the member for the whole measurement, including any
                // local DNS lookup, just as dispatch pins it for a flow.
                let leaf = crate::auto_group::selected_leaf(instance.clone(), false);
                let local = local_name(snapshot, &self.env.registry, &leaf, &probe.url.host).map(
                    |(name, purpose)| LocalName {
                        resolver: snapshot
                            .dns
                            .for_purpose(purpose)
                            .resolver(rivulet_config::rules::Origin::Outbound),
                        name,
                        strategy: snapshot.strategy,
                    },
                );
                (
                    tag,
                    self.start_test(instance.clone(), leaf, local, probe.clone(), path.clone()),
                )
            })
            .collect();
        let url = &probe.url;
        let mut running: FuturesUnordered<_> = running
            .into_iter()
            .enumerate()
            .map(|(index, (tag, mut result))| async move {
                let result = match result.wait_for(Option::is_some).await {
                    Ok(result) => result.clone().expect("waited for a result"),
                    Err(_) => Measured::failed(failure(
                        LatencyErrorKind::Connect,
                        "shutting down",
                        Reason::flow_shutdown(),
                    ))
                    .into_result_for(tag, url),
                };
                (index, result)
            })
            .collect();
        let mut results = Vec::with_capacity(running.len());
        while let Some((index, result)) = running.next().await {
            each(index, &result);
            results.push((index, result));
        }
        drop(running);
        results.sort_unstable_by_key(|(index, _)| *index);
        let results = results.into_iter().map(|(_, result)| result).collect();
        // Another request can still be running. Persist our results before
        // returning even if this request only joined existing tests.
        self.persist_latency(Save::Flush);
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        if matches!(probe.purpose, ConnectPurpose::Sweep) {
            self.trim_after_sweep();
        }
        results
    }

    /// Most probe allocations aren't buffer-pool blocks, so normal pool
    /// trimming can miss them. Give graceful closes time to finish, with
    /// at most one pending wakeup across concurrent groups.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn trim_after_sweep(&self) {
        use std::sync::atomic::Ordering;
        if self.latency.trim_scheduled.swap(true, Ordering::Relaxed) {
            return;
        }
        let weak = self.weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(crate::memory::QUIET).await;
            if let Some(inner) = weak.upgrade() {
                inner.latency.trim_scheduled.store(false, Ordering::Relaxed);
                crate::memory::release_free_memory();
            }
        });
    }

    /// Starts testing one outbound, or joins the same test already running.
    fn start_test(
        &self,
        instance: Arc<Instance>,
        leaf: Arc<Instance>,
        local: Option<LocalName>,
        probe: Arc<Probe>,
        path: ProbePath,
    ) -> watch::Receiver<Option<LatencyResult>> {
        // Session retention does not change the measurement. A concurrent
        // duplicate shares the first caller's test and its retention policy.
        let key = (
            path.clone(),
            instance.id,
            leaf.id,
            probe.url.to_string(),
            probe.timeout,
        );
        let mut in_flight = self.latency.in_flight.lock().unwrap();
        // A test task that ended without a result (it never does short of
        // a panic) leaves a closed channel; start afresh then.
        if let Some(running) = in_flight.get(&key)
            && running.has_changed().is_ok()
        {
            return running.clone();
        }
        let (done, result) = watch::channel(None);
        in_flight.insert(key.clone(), result.clone());
        let weak = self.weak.clone();
        let permits = self.latency.permits.clone();
        let changes = self.latency.path_changed.clone();
        drop(in_flight);
        let tls = self.http_tls.standard().cloned();
        let pool = self.env.pool.clone();
        let stop = self.env.root.clone();
        tokio::spawn(async move {
            let stale = || {
                weak.upgrade()
                    .is_none_or(|inner| path != inner.probe_path())
            };
            let changed = async {
                loop {
                    // Register before checking, including on the first poll:
                    // the path may have changed before the task even started.
                    let notified = changes.notified();
                    if stale() {
                        return;
                    }
                    notified.await;
                }
            };
            let cancelled = || {
                Measured::failed(failure(
                    LatencyErrorKind::Connect,
                    "network changed during latency test",
                    Reason::outbound_cancelled(),
                ))
            };
            let test = async {
                match permits.acquire_owned().await {
                    Ok(_) if stale() => cancelled(),
                    // Keep the handshake future out of every queued task.
                    // Only the tests holding permits need space for it.
                    Ok(_permit) => Box::pin(run(&leaf, local.as_ref(), &probe, tls, &pool)).await,
                    Err(_) => Measured::failed(failure(
                        LatencyErrorKind::Connect,
                        "shutting down",
                        Reason::flow_shutdown(),
                    )),
                }
            };
            let measured = tokio::select! {
                biased;
                () = stop.cancelled() => Measured::failed(failure(LatencyErrorKind::Connect, "shutting down", Reason::flow_shutdown())),
                () = changed => cancelled(),
                measured = test => measured,
            };
            let result = measured.into_result(&instance, &probe.url);
            if let Some(inner) = weak.upgrade() {
                if probe.url.to_string()
                    == inner.snapshot.load().config.latency_test().url.to_string()
                    && path == inner.probe_path()
                    && crate::auto_group::selected_leaf(instance.clone(), false).id == leaf.id
                {
                    inner.record_latency(
                        &result,
                        &instance,
                        path.network.as_deref().map(String::as_str),
                    );
                }
                let last = {
                    let mut running = inner.latency.in_flight.lock().unwrap();
                    running.remove(&key);
                    running.is_empty()
                };
                // The caller may have gone away before collecting the results.
                if last {
                    inner.persist_latency(Save::Flush);
                }
            }
            done.send_replace(Some(result));
        });
        result
    }
    /// Keeps `result`, measured on `instance`, as its outbound's last one
    /// and announces it, unless the outbound was removed or rebuilt while
    /// it was being tested.
    fn record_latency(&self, result: &LatencyResult, instance: &Instance, network: Option<&str>) {
        let current = self
            .snapshot
            .load()
            .routable(&instance.component.tag)
            .map(|i| i.id);
        if current != Some(instance.id) {
            return;
        }
        self.latency.store.record(result.clone(), instance.hash);
        self.persist_latency(Save::Progress);
        if let Some(network) = network {
            self.insight.record_test(network, result, self.now_ms());
        }
        self.publish(Event::LatencyTested(result.clone()));
    }
}

/// The outbounds `tags` name, in order and each once, with selectors
/// replaced by their members (recursively). No tags: the members of every
/// selector.
pub(crate) fn expand(
    snapshot: &Snapshot,
    tags: &[String],
) -> Result<Vec<Arc<Instance>>, EngineError> {
    let roots: Vec<Arc<Instance>> = if tags.is_empty() {
        snapshot
            .components
            .values()
            .filter(|i| matches!(i.role, Role::Selector(_) | Role::AutoGroup(_)))
            .cloned()
            .collect()
    } else {
        tags.iter()
            .map(|tag| {
                Tag::new(tag)
                    .ok()
                    .and_then(|t| snapshot.routable(&t).cloned())
                    .ok_or_else(|| EngineError::NotFound(format!("outbound or endpoint '{tag}'")))
            })
            .collect::<Result<_, _>>()?
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut stack: Vec<Arc<Instance>> = roots.into_iter().rev().collect();
    while let Some(instance) = stack.pop() {
        if !seen.insert(instance.component.tag.clone()) {
            continue;
        }
        match &instance.role {
            Role::Selector(selector) => {
                stack.extend(selector.members.iter().rev().map(|(_, m)| m.clone()));
            }
            Role::AutoGroup(group) => {
                stack.extend(group.members.iter().rev().map(|(_, m)| m.clone()));
            }
            _ => out.push(instance),
        }
    }
    Ok(out)
}

/// The name a test of `instance` resolves on this side before connecting,
/// the way the outbound itself will (the same resolver, origin and
/// strategy, so the outbound's own lookup is then answered from the
/// cache): the server name of an outbound without a `detour`, or the URL's
/// host for `direct`. With a `detour` the name may never be looked up
/// here, so it is left to the outbound and its time counts as connecting.
fn local_name(
    snapshot: &Snapshot,
    registry: &crate::Registry,
    instance: &Instance,
    host: &str,
) -> Option<(DomainName, rivulet_core::flow::ResolvePurpose)> {
    use rivulet_core::flow::ResolvePurpose;
    let component = snapshot.effective.components().get(&instance.component)?;
    if component.detour.is_some() {
        return None;
    }
    match &component.settings {
        ComponentSettings::Direct => {
            if host.parse::<IpAddr>().is_ok() {
                return None;
            }
            DomainName::new(host)
                .ok()
                .map(|name| (name, ResolvePurpose::Destination))
        }
        ComponentSettings::Protocol(settings) => registry
            .lookup(instance.component.kind, &component.protocol)
            .and_then(|factory| factory.server_name(settings))
            .map(|name| {
                (
                    name,
                    crate::dns::server_purpose(&instance.component, component),
                )
            }),
        _ => None,
    }
}

/// A name to resolve before connecting; see [`local_name`].
pub(crate) struct LocalName {
    pub resolver: Arc<dyn Resolver>,
    pub name: DomainName,
    pub strategy: ResolveStrategy,
}

/// Tests one outbound instance.
async fn run(
    instance: &Instance,
    local: Option<&LocalName>,
    probe: &Probe,
    tls: Result<ClientConfig, String>,
    pool: &BufPool,
) -> Measured {
    if instance.is_block() {
        return Measured::failed(failure(
            LatencyErrorKind::Blocked,
            "block outbound refuses every connection",
            Reason::latency_blocked(),
        ));
    }
    let Some(dialer) = instance.dialer() else {
        return Measured::failed(failure(
            LatencyErrorKind::Connect,
            "cannot dial",
            Reason::latency_connect(),
        ));
    };
    let tls = match tls {
        Ok(tls) => tls,
        Err(e) => {
            return Measured::failed(failure(LatencyErrorKind::Tls, e, Reason::latency_tls()));
        }
    };
    measure(dialer.as_ref(), local, probe, &tls, pool).await
}

/// What one test found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Measured {
    pub cold: Option<Duration>,
    pub unified: Option<Duration>,
    pub segments: Option<LatencySegments>,
    pub status: Option<u16>,
    pub error: Option<LatencyError>,
}
impl Measured {
    fn failed(error: LatencyError) -> Self {
        Self {
            cold: None,
            unified: None,
            segments: None,
            status: None,
            error: Some(error),
        }
    }
    fn into_result(self, instance: &Instance, url: &HttpUrl) -> LatencyResult {
        self.into_result_for(instance.component.tag.to_string(), url)
    }
    fn into_result_for(self, outbound: String, url: &HttpUrl) -> LatencyResult {
        LatencyResult {
            outbound,
            url: url.to_string(),
            tested_at_ms: now_ms(),
            cold_ms: self.cold.map(millis),
            cold_us: self.cold.map(micros),
            unified_ms: self.unified.map(millis),
            unified_us: self.unified.map(micros),
            segments: self.segments,
            status: self.status,
            error: self.error,
        }
    }
}

pub(crate) fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

fn succeeded(status: u16) -> bool {
    (200..400).contains(&status)
}

/// How far a test got: when each stage of the first request ended, its
/// status, and the second request's time.
#[derive(Debug, Default)]
struct Progress {
    resolved: Option<Instant>,
    connected: Option<Instant>,
    secured: Option<Instant>,
    head: Option<(u16, Instant)>,
    unified: Option<Duration>,
}
impl Progress {
    fn pending_stage(&self) -> &'static str {
        if self.resolved.is_none() {
            "resolve"
        } else if self.connected.is_none() {
            "connect"
        } else if self.secured.is_none() {
            "tls"
        } else {
            "http"
        }
    }
    fn segments(&self, start: Instant) -> Option<LatencySegments> {
        let between =
            |from: Option<Instant>, to: Option<Instant>| Some(to?.saturating_duration_since(from?));
        let resolved = self.resolved?;
        let resolve = between(Some(start), Some(resolved));
        let connect = between(Some(resolved), self.connected);
        let handshake = between(self.connected, self.secured);
        let request = between(self.secured, self.head.map(|(_, at)| at));
        Some(LatencySegments {
            resolve_ms: resolve.map(millis),
            resolve_us: resolve.map(micros),
            connect_ms: connect.map(millis),
            connect_us: connect.map(micros),
            handshake_ms: handshake.map(millis),
            handshake_us: handshake.map(micros),
            request_ms: request.map(millis),
            request_us: request.map(micros),
        })
    }
}

impl Inner {
    /// The connection portion of a latency test, without an HTTP exchange or
    /// recording a latency sample. Inspect errors the dialer can attribute to
    /// the target separately from those on the proxy path.
    pub(crate) async fn diagnose_tcp(
        &self,
        snapshot: &Snapshot,
        leaf: &Instance,
        dialer: &dyn Dialer,
        mut ctx: FlowContext,
        target: &Target,
    ) -> (DiagnoseProbe, Option<DiagnoseFailure>) {
        use DiagnoseFailureClass::{ConnectNode, ConnectTarget, Dns, Handshake};

        let limit = snapshot.config.latency_test().timeout;
        let mut progress = Progress::default();
        let (host, port) = match target {
            Target::Domain(name, port) => (name.as_str().to_owned(), *port),
            Target::Socket(addr) => (addr.ip().to_string(), addr.port()),
        };
        let tls = (port == 443).then(|| self.http_tls.standard());
        let start = Instant::now();
        let node = crate::dispatch::is_node(leaf);
        let timing = Arc::new(Timing::new(start));
        timing.dial(!node);
        let observer: std::sync::Weak<Timing> = Arc::downgrade(&timing);
        ctx.timing = Some(observer);
        let mut stage = Dns;
        let mut handshake = false;
        let outcome = tokio::time::timeout(limit, async {
            if let Some((name, purpose)) = local_name(snapshot, &self.env.registry, leaf, &host) {
                let local = LocalName {
                    resolver: snapshot
                        .dns
                        .for_purpose(purpose)
                        .resolver(rivulet_config::rules::Origin::Outbound),
                    name,
                    strategy: snapshot.strategy,
                };
                timing.milestone(Milestone::Resolving);
                first_addresses(&local)
                    .await
                    .map_err(|e| (Dns, crate::logs::error_category(&e)))?;
                timing.milestone(Milestone::Resolved);
            }
            progress.resolved = Some(Instant::now());
            stage = if node { ConnectNode } else { ConnectTarget };
            let mut stream = dialer.connect(&ctx, target).await.map_err(|e| {
                let class = if e.is_destination_reply() {
                    ConnectTarget
                } else {
                    match e.kind {
                        FlowErrorKind::Dns => Dns,
                        FlowErrorKind::Auth
                        | FlowErrorKind::Certificate
                        | FlowErrorKind::Protocol
                            if node =>
                        {
                            Handshake
                        }
                        _ => stage,
                    }
                };
                (class, crate::logs::error_category(&e))
            })?;
            // For a proxy with a deferred request, closing the send half
            // drives the request even when the probe sends no payload.
            if node && port != 443 {
                stage = ConnectTarget;
                std::future::poll_fn(|cx| stream.send.as_mut().poll_close(cx))
                    .await
                    .map_err(|e| (stage, io_message(&e)))?;
            }
            progress.connected = Some(Instant::now());
            timing.mark(Mark::Handoff);
            if let Some(tls) = tls {
                stage = Handshake;
                // What is sent first asks for a handshake.
                timing.first_upload(&[0x16, 0x03, 0, 0, 0, 0x01], false);
                stream.recv = Box::pin(Answered {
                    recv: stream.recv,
                    timing: timing.clone(),
                });
                let tls = tls.map_err(|e| (stage, e))?;
                let name = match target {
                    Target::Domain(name, _) => ServerName::Dns(name.as_str().into()),
                    Target::Socket(addr) => ServerName::Ip(addr.ip()),
                };
                secure_target(stream, tls, &self.env.pool, &name)
                    .await
                    .map_err(|e| (stage, open_failed(e).message))?;
                handshake = true;
                progress.secured = Some(Instant::now());
            }
            Ok(())
        })
        .await;
        let failure = match outcome {
            Ok(result) => result.err().map(|(class, message)| {
                let details = match class {
                    ConnectNode => Reason::diagnose_connect_node(),
                    ConnectTarget => Reason::diagnose_connect_target(),
                    Handshake => Reason::diagnose_handshake(),
                    _ => Reason::dns_failed(),
                };
                DiagnoseFailure {
                    class,
                    message,
                    details: Some(details),
                }
            }),
            Err(_) => {
                let name = match stage {
                    ConnectNode => "connect_node",
                    ConnectTarget => "connect_target",
                    Handshake => "handshake",
                    _ => "resolve",
                };
                Some(DiagnoseFailure {
                    class: stage,
                    message: format!("timed out after {} ms", limit.as_millis()),
                    details: Some(
                        matches!(stage, ConnectTarget)
                            .then(|| dialer.unanswered(target))
                            .flatten()
                            .unwrap_or_else(|| {
                                Reason::diagnose_probe_timeout(name.into(), millis(limit))
                            }),
                    ),
                })
            }
        };
        (
            DiagnoseProbe {
                tcp_connected: progress.connected.is_some(),
                tls_handshake: handshake,
                segments: progress.segments(start),
                way: way(leaf, &timing).filter(|_| failure.is_none()),
                ..DiagnoseProbe::default()
            },
            failure,
        )
    }
}

/// The way a probe went, with one time for each of its parts: together they
/// are the whole.
fn way(leaf: &Instance, timing: &Timing) -> Option<InsightSiteOutbound> {
    let timing = timing.snapshot()?;
    let wait = &timing.wait;
    // The probe itself is ready at once: what that took goes with the site.
    let site = wait.site_ms + wait.routing_ms + wait.app_ms;
    let parts = [
        (InsightLeg::Dns, wait.dns_ms),
        (InsightLeg::Node, wait.node_ms),
        (InsightLeg::Site, site),
        (InsightLeg::Processing, wait.processing_ms),
    ];
    Some(InsightSiteOutbound {
        outbound: leaf.component.tag.to_string(),
        response: once(timing.first_download_ms.or(timing.handoff_ms)?),
        segments: parts
            .into_iter()
            .filter(|(_, ms)| *ms > 0.0)
            .map(|(leg, ms)| InsightSegment {
                leg,
                time: once(ms),
            })
            .collect(),
        ..Default::default()
    })
}

/// A time taken once.
pub(crate) fn once(ms: f64) -> InsightMeasure {
    InsightMeasure {
        samples: 1,
        enough: true,
        now_ms: Some(ms),
        ..Default::default()
    }
}

/// Notes when the first bytes arrive.
struct Answered {
    recv: Pin<Box<dyn RecvStream>>,
    timing: Arc<Timing>,
}
impl RecvStream for Answered {
    fn observe_connect(mut self: Pin<&mut Self>, observation: ConnectObservation) {
        self.recv.as_mut().observe_connect(observation);
    }
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let chunk = ready!(self.recv.as_mut().poll_recv(cx));
        if matches!(chunk, Ok(Some(_))) {
            self.timing.mark(Mark::FirstDownload);
        }
        Poll::Ready(chunk)
    }
}

/// Requests `url` through `dialer` and times it: from before the
/// connection starts (resolving `local` first) to the complete response
/// head, then a second request on the same connection. Fails at the first
/// stage that fails, or with `timeout` after `limit` unless the first
/// response arrived; the second request only has the time that is left.
async fn measure(
    dialer: &dyn Dialer,
    local: Option<&LocalName>,
    probe: &Probe,
    tls: &ClientConfig,
    pool: &BufPool,
) -> Measured {
    let limit = probe.timeout;
    let start = Instant::now();
    let mut progress = Progress::default();
    let outcome = tokio::time::timeout(
        limit,
        exchange(dialer, local, probe, tls, pool, &mut progress),
    )
    .await;
    let segments = progress.segments(start);
    match (progress.head, outcome) {
        (Some((status, head)), _) if succeeded(status) => Measured {
            cold: Some(head.saturating_duration_since(start)),
            unified: progress.unified,
            segments,
            status: Some(status),
            error: None,
        },
        (Some((status, _)), _) => Measured {
            status: Some(status),
            segments,
            ..Measured::failed(failure(
                LatencyErrorKind::Status,
                format!("HTTP {status}"),
                Reason::latency_status(status),
            ))
        },
        (None, Err(_)) => Measured {
            segments,
            ..Measured::failed(failure(
                LatencyErrorKind::Timeout,
                format!("no response within {} ms", limit.as_millis()),
                Reason::latency_timeout(progress.pending_stage().into(), millis(limit)),
            ))
        },
        (None, Ok(Err(error))) => Measured {
            segments,
            ..Measured::failed(error)
        },
        (None, Ok(Ok(()))) => Measured {
            segments,
            ..Measured::failed(failure(
                LatencyErrorKind::Http,
                "connection closed before the response head",
                Reason::latency_http(),
            ))
        },
    }
}

/// Resolves, connects and exchanges the requests, noting each step in
/// `progress`. An error after the first response head only ends the second
/// request.
async fn exchange(
    dialer: &dyn Dialer,
    local: Option<&LocalName>,
    probe: &Probe,
    tls: &ClientConfig,
    pool: &BufPool,
    progress: &mut Progress,
) -> Result<(), LatencyError> {
    if let Some(local) = local {
        first_addresses(local).await.map_err(|e| {
            failure(
                LatencyErrorKind::Connect,
                crate::logs::error_category(&e),
                Reason::latency_resolve(),
            )
        })?;
    }
    progress.resolved = Some(Instant::now());
    let tag = Tag::new("latency-test").expect("valid tag");
    let url = &probe.url;
    let stream = connect(dialer, &tag, url, probe.purpose)
        .await
        .map_err(open_failed)?;
    progress.connected = Some(Instant::now());
    let opened = secure(stream, || Ok(tls), pool, url)
        .await
        .map_err(open_failed)?;
    progress.secured = Some(Instant::now());
    if opened.h2 {
        http2(opened.io, url, progress).await
    } else {
        http1(opened.io, url, progress).await
    }
}

/// Waits for the first addresses of `local.name`: a dialer connects as
/// soon as one address family answered (Happy Eyeballs), so the other
/// family's lookup is not waited for.
async fn first_addresses(local: &LocalName) -> Result<(), FlowError> {
    let mut batches = local.resolver.resolve_batches(&local.name, local.strategy);
    let mut last = None;
    while let Some(batch) = std::future::poll_fn(|cx| batches.as_mut().poll_next(cx)).await {
        match batch {
            Ok(addresses) if !addresses.is_empty() => return Ok(()),
            Ok(_) => {}
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| FlowError::new(FlowErrorKind::Dns, "no address for the name")))
}

fn failure(kind: LatencyErrorKind, message: impl Into<String>, reason: Reason) -> LatencyError {
    LatencyError {
        kind,
        message: message.into(),
        details: Some(reason),
    }
}

fn open_failed(e: OpenError) -> LatencyError {
    match e {
        OpenError::Address(e) => failure(LatencyErrorKind::Connect, e, Reason::latency_connect()),
        OpenError::Connect(e) => failure(
            LatencyErrorKind::Connect,
            crate::logs::error_category(&e),
            Reason::latency_connect(),
        ),
        OpenError::Tls(e) => failure(
            LatencyErrorKind::Tls,
            tls_message(&e),
            Reason::latency_tls(),
        ),
    }
}

/// A TLS failure: certificate and handshake errors in full (they quote no
/// credentials), transport failures by category only.
fn tls_message(error: &FlowError) -> String {
    match error.kind {
        FlowErrorKind::Certificate | FlowErrorKind::Protocol => error.to_string(),
        _ => crate::logs::error_category(error),
    }
}

/// An I/O failure by kind only: the stream's error can carry an outbound's
/// message, which may quote credentials.
fn io_message(error: &io::Error) -> String {
    format!("io ({})", error.kind())
}

fn http_failed(message: impl Into<String>) -> LatencyError {
    failure(LatencyErrorKind::Http, message, Reason::latency_http())
}

/// Ends a finished test's connection in the background instead of
/// abandoning it, so an outbound that reuses its connections to the server
/// once a tunnel ended cleanly (Snell) can keep this one for the next test.
fn close_later(close: impl Future<Output = ()> + Send + 'static) {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(CLOSE_LIMIT, close).await;
    });
}

/// Reads one final response head into `buf` (informational responses are
/// skipped; what follows the head stays in `buf`): its status and whether
/// the server keeps the connection open.
async fn read_head<S: AsyncRead + Unpin>(
    io: &mut S,
    buf: &mut Vec<u8>,
) -> Result<(u16, bool), LatencyError> {
    let mut chunk = [0u8; 4096];
    loop {
        loop {
            let mut headers = [httparse::EMPTY_HEADER; 100];
            let mut response = httparse::Response::new(&mut headers);
            match response.parse(buf) {
                Ok(httparse::Status::Complete(len)) => {
                    let code = response.code.unwrap_or_default();
                    let keep = response.version == Some(1)
                        && !response.headers.iter().any(|h| {
                            h.name.eq_ignore_ascii_case("connection")
                                && String::from_utf8_lossy(h.value)
                                    .split(',')
                                    .any(|t| t.trim().eq_ignore_ascii_case("close"))
                        });
                    buf.drain(..len);
                    if (100..200).contains(&code) && code != 101 {
                        continue;
                    }
                    return Ok((code, keep));
                }
                Ok(httparse::Status::Partial) if buf.len() > MAX_HEAD => {
                    return Err(http_failed("response head too large"));
                }
                Ok(httparse::Status::Partial) => break,
                Err(e) => return Err(http_failed(format!("not an HTTP response ({e})"))),
            }
        }
        let n = io
            .read(&mut chunk)
            .await
            .map_err(|e| http_failed(io_message(&e)))?;
        if n == 0 {
            return Err(http_failed("connection closed before the response head"));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Two `HEAD`s over HTTP/1.1 on one connection, the second (with
/// `Connection: close`) only when the first succeeded and the server keeps
/// the connection.
async fn http1<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut io: S,
    url: &HttpUrl,
    progress: &mut Progress,
) -> Result<(), LatencyError> {
    let request = |close: bool| {
        format!(
            "HEAD {} HTTP/1.1\r\nHost: {}\r\nAccept: */*\r\n{}\r\n",
            url.path,
            url.authority(),
            if close { "Connection: close\r\n" } else { "" }
        )
    };
    let io_failed = |e: io::Error| http_failed(io_message(&e));
    io.write_all(request(false).as_bytes())
        .await
        .map_err(io_failed)?;
    io.flush().await.map_err(io_failed)?;
    let mut buf = Vec::with_capacity(1024);
    let (code, keep) = read_head(&mut io, &mut buf).await?;
    progress.head = Some((code, Instant::now()));
    if succeeded(code) && keep {
        let sent = Instant::now();
        let second = async {
            io.write_all(request(true).as_bytes()).await.ok()?;
            io.flush().await.ok()?;
            read_head(&mut io, &mut buf).await.ok()
        };
        if let Some((code, _)) = second.await
            && succeeded(code)
        {
            progress.unified = Some(sent.elapsed());
        }
    }
    close_later(async move {
        let _ = io.shutdown().await;
    });
    Ok(())
}

fn h2_failed(error: &h2::Error) -> LatencyError {
    match error.get_io() {
        Some(e) => http_failed(io_message(e)),
        None => http_failed(format!("HTTP/2: {error}")),
    }
}

/// Two `HEAD`s over HTTP/2 on one connection, the second only when the
/// first succeeded.
async fn http2<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    io: S,
    url: &HttpUrl,
    progress: &mut Progress,
) -> Result<(), LatencyError> {
    let (send, connection) = h2::client::handshake(io).await.map_err(|e| h2_failed(&e))?;
    let uri = format!("https://{}{}", url.authority(), url.path);
    let request = || {
        http::Request::builder()
            .method(http::Method::HEAD)
            .uri(&uri)
            .body(())
            .map_err(|e| http_failed(format!("invalid request: {e}")))
    };
    let (first, second) = (request()?, request()?);
    let exchange = async {
        let mut send = send.ready().await.map_err(|e| h2_failed(&e))?;
        let (response, _) = send.send_request(first, true).map_err(|e| h2_failed(&e))?;
        let status = response.await.map_err(|e| h2_failed(&e))?.status().as_u16();
        progress.head = Some((status, Instant::now()));
        if succeeded(status) {
            let sent = Instant::now();
            let again = async {
                let mut send = send.ready().await.ok()?;
                let (response, _) = send.send_request(second, true).ok()?;
                Some(response.await.ok()?.status().as_u16())
            };
            if let Some(status) = again.await
                && succeeded(status)
            {
                progress.unified = Some(sent.elapsed());
            }
        }
        Ok(())
    };
    let mut connection = Box::pin(connection);
    let result = tokio::select! {
        result = exchange => result,
        result = &mut connection => Err(match result {
            Ok(()) => http_failed("connection closed before the response head"),
            Err(e) => h2_failed(&e),
        }),
    };
    // With the request handle and the streams gone, the connection sends
    // GOAWAY and shuts its transport down.
    close_later(async move {
        let _ = connection.await;
    });
    result
}

/// A kept result and the hash of its outbound's configuration when it was
/// measured, so a restart can tell whether the outbound changed meanwhile.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Stored {
    #[serde(flatten)]
    result: LatencyResult,
    config_hash: u64,
}

/// Limit the unsaved part of a long sweep without rewriting the entire
/// results file for every single response.
const CHECKPOINT_RESULTS: usize = 64;

enum Save {
    /// One new result. Write a checkpoint if enough have accumulated.
    Progress,
    /// Finish a request, or the last outstanding test if the caller left.
    Flush,
    /// Configuration changes and process handover always save immediately.
    Force,
}

/// The last result of each outbound, written atomically to the state directory.
pub(crate) struct LatencyStore {
    path: PathBuf,
    results: Mutex<BTreeMap<String, Stored>>,
    // Also serializes writers so the temporary file is never shared.
    pending: Mutex<usize>,
}
impl LatencyStore {
    /// Reads the results file. A missing file is no results; an unreadable
    /// one is reported and replaced.
    pub fn load(dir: &Path) -> (Self, Option<rivulet_control::StateProblem>) {
        let path = dir.join(LATENCY_FILE);
        let (results, warning) = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<BTreeMap<String, Stored>>(&bytes) {
                Ok(mut results) => {
                    for stored in results.values_mut() {
                        if let Some(error) = &mut stored.result.error
                            && error.details.is_none()
                        {
                            error.details = Some(Reason::latency_previous_failure());
                        }
                    }
                    (results, None)
                }
                Err(e) => (
                    BTreeMap::new(),
                    Some(rivulet_control::StateProblem::unreadable(
                        rivulet_control::StateStore::LatencyResults,
                        e,
                    )),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (BTreeMap::new(), None),
            Err(e) => (
                BTreeMap::new(),
                Some(rivulet_control::StateProblem::unreadable(
                    rivulet_control::StateStore::LatencyResults,
                    e,
                )),
            ),
        };
        (
            Self {
                path,
                results: Mutex::new(results),
                pending: Mutex::new(0),
            },
            warning,
        )
    }
    pub fn results(&self) -> BTreeMap<String, LatencyResult> {
        self.results
            .lock()
            .unwrap()
            .iter()
            .map(|(tag, stored)| (tag.clone(), stored.result.clone()))
            .collect()
    }
    /// Keeps `result`, measured on an outbound whose configuration hashes
    /// to `config_hash`.
    pub fn record(&self, result: LatencyResult, config_hash: u64) {
        self.results.lock().unwrap().insert(
            result.outbound.clone(),
            Stored {
                result,
                config_hash,
            },
        );
    }
    /// Keeps the results `keep` accepts, given the tag and the stored
    /// configuration hash; returns whether any was dropped.
    pub fn retain(&self, mut keep: impl FnMut(&str, u64) -> bool) -> bool {
        let mut results = self.results.lock().unwrap();
        let before = results.len();
        results.retain(|tag, stored| keep(tag, stored.config_hash));
        results.len() != before
    }
    fn move_results(&self, migration: &crate::subscriptions::Migration, next: &Snapshot) -> bool {
        if migration.is_empty() {
            return false;
        }
        let mut results = self.results.lock().unwrap();
        let moved = migration
            .iter()
            .filter_map(|(old, target)| Some((target.as_ref(), results.remove(old.as_str())?)))
            .collect::<Vec<_>>();
        let changed = !moved.is_empty();
        for (target, mut stored) in moved {
            if let Some(tag) = target
                && let Some(instance) = next.routable(tag)
            {
                stored.result.outbound = tag.to_string();
                stored.config_hash = instance.hash;
                results.insert(tag.to_string(), stored);
            }
        }
        changed
    }

    fn persist(&self, save: Save) -> io::Result<()> {
        let mut pending = self.pending.lock().unwrap();
        match save {
            Save::Progress => {
                *pending += 1;
                if *pending < CHECKPOINT_RESULTS {
                    return Ok(());
                }
            }
            Save::Flush if *pending == 0 => return Ok(()),
            Save::Flush | Save::Force => {}
        }
        let bytes =
            serde_json::to_vec_pretty(&*self.results.lock().unwrap()).map_err(io::Error::other)?;
        write_atomic(&self.path, &bytes)?;
        *pending = 0;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use boring::{
        asn1::Asn1Time,
        bn::BigNum,
        ec::{EcGroup, EcKey},
        hash::MessageDigest,
        nid::Nid,
        pkey::{PKey, Private},
        x509::{
            X509, X509Name,
            extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
        },
    };
    use rivulet_core::{
        addr::Target,
        compat,
        component::{BoxFuture, Capabilities, UdpSupport},
        datagram::DatagramSession,
        flow::FlowContext,
        stream::Duplex,
    };
    use rivulet_tls::ChromeProfile;
    use rivulet_tls::{RootStore, ServerConfig};
    use std::net::SocketAddr;
    use tokio::net::{TcpListener, TcpStream};

    #[tokio::test(start_paused = true)]
    async fn a_change_of_identity_cancels_tests_even_before_their_first_poll() {
        use crate::{Engine, EngineOptions, Registry, fingerprint::Settlement};
        let dir = tempfile::tempdir().unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.clock = Some(crate::Clock(Arc::new(|| 1_700_000_000_000)));
        let engine = Engine::start(
            Registry::new(),
            options,
            r#"{"nodes":[{"type":"block","name":"no"}],"final":"no"}"#,
        )
        .await
        .unwrap();
        let inner = &engine.inner;
        let request = LatencyTest {
            outbounds: vec!["no".into()],
            ..LatencyTest::default()
        };
        let _held = inner
            .latency
            .permits
            .acquire_many(CONCURRENT_TESTS as u32)
            .await
            .unwrap();
        for queued in [false, true] {
            inner.flows.set_network(Some(Arc::new("wifi".into())));
            let test = inner.test_latency(&request);
            tokio::pin!(test);
            assert!(futures_util::poll!(&mut test).is_pending());
            if queued {
                tokio::task::yield_now().await;
            }
            inner.network_settled(Settlement::Resolving);
            let results = tokio::time::timeout(Duration::from_millis(1), test)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                results[0].error.as_ref().unwrap().details,
                Some(Reason::outbound_cancelled())
            );
            assert!(inner.latency.results().is_empty());
            assert!(inner.latency.in_flight.lock().unwrap().is_empty());
        }
    }

    /// Connects every flow to `addr`.
    struct Fixed {
        addr: SocketAddr,
        pool: BufPool,
        caps: Capabilities,
    }
    impl Dialer for Fixed {
        fn capabilities(&self) -> &Capabilities {
            &self.caps
        }
        fn connect<'a>(
            &'a self,
            _: &'a FlowContext,
            _: &'a Target,
        ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
            Box::pin(async move {
                let stream = TcpStream::connect(self.addr)
                    .await
                    .map_err(|e| FlowError::new(FlowErrorKind::Refused, e))?;
                Ok(compat::from_tokio(stream, self.pool.clone()))
            })
        }
        fn open_datagrams<'a>(
            &'a self,
            _: &'a FlowContext,
        ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
            Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "no UDP")) })
        }
    }
    fn fixed(addr: SocketAddr, pool: &BufPool) -> Fixed {
        Fixed {
            addr,
            pool: pool.clone(),
            caps: Capabilities {
                tcp: true,
                udp: UdpSupport::None,
                multiplexed: false,
                requires_privilege: false,
            },
        }
    }

    pub(crate) fn key() -> PKey<Private> {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
    }
    /// A self-signed CA, or a leaf for 127.0.0.1 signed by `issuer`.
    pub(crate) fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
        let mut name = X509Name::builder().unwrap();
        name.append_entry_by_text("CN", if issuer.is_none() { "CA" } else { "leaf" })
            .unwrap();
        let name = name.build();
        let mut x = X509::builder().unwrap();
        x.set_version(2).unwrap();
        let serial = BigNum::from_u32(if issuer.is_some() { 2 } else { 1 }).unwrap();
        x.set_serial_number(&serial.to_asn1_integer().unwrap())
            .unwrap();
        x.set_subject_name(&name).unwrap();
        x.set_issuer_name(issuer.map_or(&name, |(ca, _)| ca.subject_name()))
            .unwrap();
        x.set_pubkey(key).unwrap();
        x.set_not_before(&Asn1Time::days_from_now(0).unwrap())
            .unwrap();
        x.set_not_after(&Asn1Time::days_from_now(2).unwrap())
            .unwrap();
        if issuer.is_none() {
            x.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
                .unwrap();
            x.append_extension(&KeyUsage::new().key_cert_sign().build().unwrap())
                .unwrap();
        } else {
            let san = SubjectAlternativeName::new()
                .ip("127.0.0.1")
                .build(&x.x509v3_context(issuer.map(|(ca, _)| &**ca), None))
                .unwrap();
            x.append_extension(&san).unwrap();
        }
        x.sign(issuer.map_or(key, |(_, k)| k), MessageDigest::sha256())
            .unwrap();
        x.build()
    }

    /// A TLS server for 127.0.0.1 offering `alpn`, answering `HEAD` with
    /// 204 after `delay`, and a client configuration trusting it.
    async fn tls_server(alpn: &'static [u8], delay: Duration) -> (SocketAddr, ClientConfig) {
        let ca_key = key();
        let ca = cert(&ca_key, None);
        let leaf_key = key();
        let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
        let server = Arc::new(
            ServerConfig::builder(
                &leaf.to_pem().unwrap(),
                &leaf_key.private_key_to_pem_pkcs8().unwrap(),
            )
            .alpn(&[alpn])
            .build()
            .unwrap(),
        );
        let client = ClientConfig::builder(ChromeProfile::v154())
            .root_store(RootStore::from_pem(&ca.to_pem().unwrap()).unwrap())
            .build()
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = server.accept(tcp).await else {
                        return;
                    };
                    if alpn == b"h2" {
                        let mut conn = h2::server::handshake(tls).await.unwrap();
                        while let Some(Ok((request, mut respond))) = conn.accept().await {
                            assert_eq!(request.method(), http::Method::HEAD);
                            assert_eq!(request.uri().path(), "/generate_204");
                            tokio::time::sleep(delay).await;
                            let response = http::Response::builder().status(204).body(()).unwrap();
                            respond.send_response(response, true).unwrap();
                        }
                    } else {
                        // Requests one after another on the connection,
                        // until one asks to close it.
                        let mut buf = [0u8; 1024];
                        loop {
                            let mut head = Vec::new();
                            while !head.ends_with(b"\r\n\r\n") {
                                match tls.read(&mut buf).await {
                                    Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
                                    _ => return,
                                }
                            }
                            assert!(head.starts_with(b"HEAD /generate_204 HTTP/1.1\r\n"));
                            tokio::time::sleep(delay).await;
                            // An informational response first.
                            tls.write_all(
                                b"HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
                            )
                            .await
                            .unwrap();
                            if String::from_utf8_lossy(&head).contains("Connection: close") {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                                return;
                            }
                        }
                    }
                });
            }
        });
        (addr, client)
    }

    #[tokio::test]
    async fn https_over_http2_and_http1() {
        let pool = BufPool::new(1 << 20);
        for alpn in [b"h2".as_slice(), b"http/1.1"] {
            let (addr, client) = tls_server(alpn, Duration::from_millis(100)).await;
            let url = HttpUrl::parse(&format!("https://{addr}/generate_204")).unwrap();
            let started = Instant::now();
            let measured = measure(
                &fixed(addr, &pool),
                None,
                &Probe::new(url.clone(), Duration::from_secs(3), 1),
                &client,
                &pool,
            )
            .await;
            assert_eq!(measured.error, None, "{alpn:?}");
            assert_eq!(measured.status, Some(204));
            let cold = measured.cold.unwrap();
            assert!(cold >= Duration::from_millis(100), "{cold:?}");
            // The second request waits for the server again, without the
            // connection and TLS (which cost little on loopback).
            let unified = measured.unified.expect("a second request");
            assert!(unified >= Duration::from_millis(100), "{unified:?}");
            assert!(
                unified < cold + Duration::from_millis(100),
                "{unified:?} {cold:?}"
            );
            let segments = measured.segments.unwrap();
            assert_eq!(segments.resolve_ms, Some(0));
            let parts = [
                segments.connect_ms.unwrap(),
                segments.handshake_ms.unwrap(),
                segments.request_ms.unwrap(),
            ];
            assert!(parts[2] >= 100, "{segments:?}");
            let sum: u64 = parts.iter().sum();
            assert!(millis(cold).abs_diff(sum) <= 3, "{segments:?} {cold:?}");
            assert!(started.elapsed() < Duration::from_secs(2));

            // The Chrome root store does not trust the test CA.
            let chrome = ClientConfig::builder(ChromeProfile::v154())
                .build()
                .unwrap();
            let measured = measure(
                &fixed(addr, &pool),
                None,
                &Probe::new(url.clone(), Duration::from_secs(3), 1),
                &chrome,
                &pool,
            )
            .await;
            assert_eq!(measured.error.map(|e| e.kind), Some(LatencyErrorKind::Tls));
        }
    }

    #[tokio::test]
    async fn timing_starts_before_the_connection() {
        /// Takes 200 ms to connect.
        struct Slow(Fixed);
        impl Dialer for Slow {
            fn capabilities(&self) -> &Capabilities {
                self.0.capabilities()
            }
            fn connect<'a>(
                &'a self,
                ctx: &'a FlowContext,
                target: &'a Target,
            ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    self.0.connect(ctx, target).await
                })
            }
            fn open_datagrams<'a>(
                &'a self,
                ctx: &'a FlowContext,
            ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
                self.0.open_datagrams(ctx)
            }
        }
        let pool = BufPool::new(1 << 20);
        let (addr, client) = tls_server(b"h2", Duration::ZERO).await;
        let url = HttpUrl::parse(&format!("https://{addr}/generate_204")).unwrap();
        let measured = measure(
            &Slow(fixed(addr, &pool)),
            None,
            &Probe::new(url.clone(), Duration::from_secs(3), 1),
            &client,
            &pool,
        )
        .await;
        let cold = measured.cold.unwrap();
        assert!(cold >= Duration::from_millis(200), "{cold:?}");
        assert!(measured.segments.unwrap().connect_ms.unwrap() >= 200);

        /// Answers every name after 150 ms.
        struct SlowResolver;
        impl Resolver for SlowResolver {
            fn resolve<'a>(
                &'a self,
                _: &'a DomainName,
                _: ResolveStrategy,
            ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    Ok(vec![IpAddr::from([127, 0, 0, 1])])
                })
            }
        }
        let local = LocalName {
            resolver: Arc::new(SlowResolver),
            name: DomainName::new("node.example").unwrap(),
            strategy: ResolveStrategy::PreferIpv4,
        };
        let measured = measure(
            &fixed(addr, &pool),
            Some(&local),
            &Probe::new(url.clone(), Duration::from_secs(3), 1),
            &client,
            &pool,
        )
        .await;
        let segments = measured.segments.unwrap();
        assert!(segments.resolve_ms.unwrap() >= 150, "{segments:?}");
        assert!(measured.cold.unwrap() >= Duration::from_millis(150));

        /// One family answers at once, the other after 2 seconds.
        struct OneSlowFamily;
        impl Resolver for OneSlowFamily {
            fn resolve<'a>(
                &'a self,
                _: &'a DomainName,
                _: ResolveStrategy,
            ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
                unreachable!("the test resolves in batches")
            }
            fn resolve_batches<'a>(
                &'a self,
                _: &'a DomainName,
                _: ResolveStrategy,
            ) -> rivulet_core::component::ResolveBatches<'a> {
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                tx.send(Ok(vec![IpAddr::from([127, 0, 0, 1])])).unwrap();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let _ = tx.send(Ok(Vec::new()));
                });
                Box::pin(Batches(rx))
            }
        }
        struct Batches(tokio::sync::mpsc::UnboundedReceiver<Result<Vec<IpAddr>, FlowError>>);
        impl futures_core::Stream for Batches {
            type Item = Result<Vec<IpAddr>, FlowError>;
            fn poll_next(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Option<Self::Item>> {
                self.0.poll_recv(cx)
            }
        }
        // Like a dialer, the test connects with the first family's answer.
        let local = LocalName {
            resolver: Arc::new(OneSlowFamily),
            ..local
        };
        let measured = measure(
            &fixed(addr, &pool),
            Some(&local),
            &Probe::new(url.clone(), Duration::from_secs(3), 1),
            &client,
            &pool,
        )
        .await;
        assert!(measured.segments.unwrap().resolve_ms.unwrap() < 500);
        assert!(measured.cold.unwrap() < Duration::from_secs(1));

        // The deadline covers connecting too.
        let measured = measure(
            &Slow(fixed(addr, &pool)),
            None,
            &Probe::new(url.clone(), Duration::from_millis(100), 1),
            &client,
            &pool,
        )
        .await;
        assert_eq!(
            measured.error.map(|e| e.kind),
            Some(LatencyErrorKind::Timeout)
        );
    }

    #[tokio::test]
    async fn the_connection_is_closed_not_abandoned() {
        use rivulet_core::stream::SendStream;
        use std::{
            pin::Pin,
            sync::atomic::{AtomicBool, Ordering},
            task::{Context, Poll},
        };
        /// A send half that records whether it was closed.
        struct Recording {
            inner: Pin<Box<dyn SendStream>>,
            closed: Arc<AtomicBool>,
        }
        impl SendStream for Recording {
            fn headroom(&self) -> usize {
                self.inner.headroom()
            }
            fn tailroom(&self) -> usize {
                self.inner.tailroom()
            }
            fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                self.inner.as_mut().poll_ready(cx)
            }
            fn start_send(mut self: Pin<&mut Self>, buf: rivulet_core::buf::Buf) -> io::Result<()> {
                self.inner.as_mut().start_send(buf)
            }
            fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                self.inner.as_mut().poll_flush(cx)
            }
            fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                let closed = self.inner.as_mut().poll_close(cx);
                if closed.is_ready() {
                    self.closed.store(true, Ordering::SeqCst);
                }
                closed
            }
        }
        /// Hands out connections whose send half records its close.
        struct Watched(Fixed, Arc<AtomicBool>);
        impl Dialer for Watched {
            fn capabilities(&self) -> &Capabilities {
                self.0.capabilities()
            }
            fn connect<'a>(
                &'a self,
                ctx: &'a FlowContext,
                target: &'a Target,
            ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
                Box::pin(async move {
                    let stream = self.0.connect(ctx, target).await?;
                    Ok(Duplex {
                        recv: stream.recv,
                        send: Box::pin(Recording {
                            inner: stream.send,
                            closed: self.1.clone(),
                        }),
                    })
                })
            }
            fn open_datagrams<'a>(
                &'a self,
                ctx: &'a FlowContext,
            ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
                self.0.open_datagrams(ctx)
            }
        }
        // Snell returns a connection to its pool only when the tunnel was
        // closed; a dropped one is discarded.
        let pool = BufPool::new(1 << 20);
        for alpn in [b"h2".as_slice(), b"http/1.1"] {
            let (addr, client) = tls_server(alpn, Duration::ZERO).await;
            let url = HttpUrl::parse(&format!("https://{addr}/generate_204")).unwrap();
            let closed = Arc::new(AtomicBool::new(false));
            let dialer = Watched(fixed(addr, &pool), closed.clone());
            let measured = measure(
                &dialer,
                None,
                &Probe::new(url.clone(), Duration::from_secs(3), 1),
                &client,
                &pool,
            )
            .await;
            assert_eq!(measured.status, Some(204), "{alpn:?}");
            let deadline = Instant::now() + Duration::from_secs(2);
            while !closed.load(Ordering::SeqCst) {
                assert!(Instant::now() < deadline, "{alpn:?}: not closed");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    #[test]
    fn timing_keeps_sub_millisecond_results_and_completed_segments() {
        let start = Instant::now();
        let resolved = start + Duration::from_micros(125);
        let connected = resolved + Duration::from_micros(250);
        let secured = connected + Duration::from_micros(375);
        let head = secured + Duration::from_micros(450);
        let progress = Progress {
            resolved: Some(resolved),
            connected: Some(connected),
            secured: Some(secured),
            head: Some((204, head)),
            unified: Some(Duration::from_micros(555)),
        };
        let result = Measured {
            cold: Some(head - start),
            unified: progress.unified,
            segments: progress.segments(start),
            status: Some(204),
            error: None,
        }
        .into_result_for(
            "direct".into(),
            &HttpUrl::parse("http://127.0.0.1/").unwrap(),
        );
        assert_eq!((result.cold_ms, result.cold_us), (Some(1), Some(1200)));
        assert_eq!((result.unified_ms, result.unified_us), (Some(0), Some(555)));
        let segments = result.segments.unwrap();
        assert_eq!(segments.resolve_us, Some(125));
        assert_eq!(segments.connect_us, Some(250));
        assert_eq!(segments.handshake_us, Some(375));
        assert_eq!(segments.request_us, Some(450));

        let partial = Progress {
            resolved: Some(resolved),
            ..Progress::default()
        }
        .segments(start)
        .unwrap();
        assert_eq!(partial.resolve_us, Some(125));
        assert_eq!(partial.connect_us, None);
        assert_eq!(partial.handshake_us, None);
        assert_eq!(partial.request_us, None);
    }

    #[test]
    fn results_survive_a_reload_of_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let (store, warning) = LatencyStore::load(dir.path());
        assert!(warning.is_none());
        let result = |tag: &str| LatencyResult {
            outbound: tag.into(),
            url: "http://127.0.0.1/".into(),
            tested_at_ms: 1,
            cold_ms: Some(12),
            cold_us: Some(12_345),
            unified_ms: Some(5),
            unified_us: Some(5_678),
            segments: None,
            status: Some(204),
            error: None,
        };
        for _ in 0..CHECKPOINT_RESULTS {
            store.record(result("a"), 1);
            store.persist(Save::Progress).unwrap();
        }
        assert_eq!(LatencyStore::load(dir.path()).0.results(), store.results());
        store.record(result("b"), 2);
        store.persist(Save::Progress).unwrap();
        assert!(!LatencyStore::load(dir.path()).0.results().contains_key("b"));
        store.persist(Save::Flush).unwrap();
        let (again, _) = LatencyStore::load(dir.path());
        assert_eq!(again.results(), store.results());
        assert!(again.retain(|tag, hash| tag == "a" && hash == 1));
        assert!(!again.retain(|tag, _| tag == "a"));
        assert_eq!(again.results().keys().collect::<Vec<_>>(), ["a"]);

        // Files written before the result had two figures name the first
        // one `latency_ms`.
        std::fs::write(
            dir.path().join(LATENCY_FILE),
            r#"{"a": {"outbound": "a", "url": "http://127.0.0.1/", "tested_at_ms": 1,
                      "latency_ms": 12, "status": 204, "config_hash": 1}}"#,
        )
        .unwrap();
        let (old, warning) = LatencyStore::load(dir.path());
        assert!(warning.is_none());
        assert_eq!(old.results()["a"].cold_ms, Some(12));
        assert_eq!(old.results()["a"].unified_ms, None);
        assert_eq!(old.results()["a"].cold_us, None);

        std::fs::write(dir.path().join(LATENCY_FILE), "not json").unwrap();
        let (broken, warning) = LatencyStore::load(dir.path());
        assert!(warning.is_some());
        assert!(broken.results().is_empty());
    }
}
