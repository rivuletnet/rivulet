//! Multiplexed sessions with bounded admission and independently owned stream halves.
//!
//! A session carries TCP streams and, when the protocol supports them, UDP
//! streams ([`Session::open_datagrams`]). The pool picks a session for each
//! new stream by its [`Strategy`], and [`SessionPool::invalidate`] retires
//! every session established so far, for example after the network changed.
use crate::cancelled;
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, Buf},
    cancel::CancellationToken,
    component::BoxFuture,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::HashMap,
    fmt, io,
    net::SocketAddr,
    num::NonZeroUsize,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep_until},
};

/// Protocol-side admission state, independent of the pool's stream limit.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SessionState {
    /// New streams may be admitted.
    Ready,
    /// The peer's current concurrency limit is exhausted.
    Full,
    /// GOAWAY received. Existing streams can finish.
    Draining,
    /// Transport has terminated.
    Closed,
}
/// How the packets of a UDP stream in a session are addressed.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum UdpAddressing {
    /// Every packet goes to and comes from the stream's target, so packets
    /// carry no address.
    Connected,
    /// Every packet carries its own peer address in both directions (full
    /// cone), whatever the stream's target.
    PerPacket,
}
/// One protocol connection. Release its transport when the last owner drops it.
pub trait Session: Send + Sync + 'static {
    /// Opens a TCP stream, rechecking protocol admission if state changed during selection.
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>>;
    /// Opens a stream with access to flow metadata for local target resolution.
    fn open_stream_with_flow<'a>(
        &'a self,
        _flow: Option<&'a FlowContext>,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        self.open_stream(target)
    }
    /// Opens a UDP stream to `target`, with the same admission rules as
    /// [`Session::open_stream`]. The stream counts as one stream of the
    /// session. The default fails with [`FlowErrorKind::Unsupported`], for
    /// protocols that carry only TCP.
    fn open_datagrams<'a>(
        &'a self,
        target: &'a Target,
        addressing: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        let _ = (target, addressing);
        Box::pin(async {
            Err(FlowError::new(
                FlowErrorKind::Unsupported,
                "this session does not carry UDP",
            ))
        })
    }
    /// Opens a packet flow. IP tunnels use the flow to distinguish ICMP from UDP.
    fn open_datagrams_with_flow<'a>(
        &'a self,
        _flow: Option<&'a FlowContext>,
        target: &'a Target,
        addressing: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        self.open_datagrams(target, addressing)
    }
    /// Subscribes to current and future admission state. Draining and closed are terminal for admission.
    fn state(&self) -> watch::Receiver<SessionState>;
    /// The pool has stopped admitting new requests on this generation.
    /// Called under the registry lock, so it must not call back into the pool.
    fn retired(&self) {}
    /// Typed session transitions, when the protocol can report them.
    fn trace(&self) -> Option<&rivulet_core::session::SessionTrace> {
        None
    }
    /// The latest round trip the session measured, if it measures one.
    fn rtt(&self) -> Option<Duration> {
        None
    }
    /// The path the session's connection runs over, which every flow on
    /// the session reads (see [`rivulet_core::path`]). Read it at most once
    /// a second ([`rivulet_core::path::Throttled`]): many flows end at once.
    fn path(&self) -> Option<Arc<dyn rivulet_core::path::PathSource>> {
        None
    }
}
/// Creates one connected protocol session on demand.
pub trait SessionConnector: Send + Sync + 'static {
    /// Establishes a session. Dropping the future must cancel the attempt.
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>>;
    /// Establishes the transport (for example TCP and TLS) without starting
    /// the protocol, for [`ConnectPolicy::PerRequest`]. The default starts
    /// the session at once, so a discarded attempt still spoke the protocol.
    fn establish(&self) -> BoxFuture<'_, Result<Box<dyn Established>, FlowError>> {
        Box::pin(async {
            let session = self.connect().await?;
            Ok(Box::new(Started(session)) as Box<dyn Established>)
        })
    }
}
/// A transport whose protocol has not started. Dropping it closes the
/// transport without sending anything more.
pub trait Established: Send + 'static {
    /// Starts the protocol (for HTTP/2, the connection preface).
    fn start(self: Box<Self>) -> Arc<dyn Session>;
}
struct Started(Arc<dyn Session>);
impl Established for Started {
    fn start(self: Box<Self>) -> Arc<dyn Session> {
        self.0
    }
}
/// How a request that finds no usable session gets one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectPolicy {
    /// One connection attempt at a time, within `max_sessions`; other
    /// requests wait for its session.
    #[default]
    Shared,
    /// Each such request establishes its own connection, as Chromium's
    /// `HttpProxyConnectJob` does (net/http/http_proxy_connect_job.cc,
    /// `DoTransportConnect` and `DoSpdyProxyCreateStream`). Once that
    /// connection is up the request uses a session another request started
    /// in the meantime, dropping its own connection before the protocol
    /// starts, or else starts a session on it. While its connection is
    /// being made it does not use other sessions, unless the attempt has
    /// stalled for [`STALLED_CONNECT`]: then the first session to become
    /// usable takes the request and the attempt is dropped (sing-box's
    /// cronet client, with the server unreachable for a while, moves
    /// waiting requests onto the first new session within a fraction of a
    /// second). A failed attempt fails the request.
    ///
    /// Admission follows Chromium's socket pool instead of `max_sessions`:
    /// requests that are connecting or hold a stream count against their
    /// target's group and against the pool, and wait while either is full.
    PerRequest {
        /// Requests per target (`max_sockets_per_group`).
        per_target: NonZeroUsize,
        /// Requests in all (`max_sockets_per_proxy_chain`).
        total: NonZeroUsize,
    },
}
/// How long a [`ConnectPolicy::PerRequest`] attempt runs before its request
/// may move to a session another request got: far longer than a handshake
/// on a working path, so only attempts to an unreachable server give way.
pub const STALLED_CONNECT: Duration = Duration::from_secs(1);
/// How the pool picks a session for a new stream among those that admit it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// The oldest session with room, so one session fills up before the
    /// next is opened (HTTP/2, gRPC).
    Fill,
    /// The session with the fewest streams (the oldest of those on a tie).
    /// Another session is opened instead once even that one carries
    /// `min_streams` streams, while the session limit allows; at the limit,
    /// or while another session is being connected, the least busy one is
    /// used up to `max_streams` (sing-box multiplexing).
    Balanced {
        /// Streams the least busy session must carry before another
        /// session is opened.
        min_streams: NonZeroUsize,
    },
}
/// [`PoolOptions::max_streams`] where the peer sets the limit: streams wait
/// for it inside the session. QUIC protocols whose UDP sessions use no
/// streams need this, or many UDP sessions would hold up every connection.
pub const PEER_LIMIT: NonZeroUsize = NonZeroUsize::new(1 << 20).unwrap();
/// Pool capacity and retention settings.
#[derive(Debug, Clone, Copy)]
pub struct PoolOptions {
    /// Maximum concurrent sessions, including draining sessions with live
    /// streams. Sessions retired by [`SessionPool::invalidate`] do not count.
    pub max_sessions: NonZeroUsize,
    /// Maximum live or opening streams per session.
    pub max_streams: NonZeroUsize,
    /// Retention after the last stream releases both halves.
    pub idle_timeout: Duration,
    /// How a session is picked for a new stream.
    pub strategy: Strategy,
}
struct Entry {
    id: u64,
    /// When the session was established (Unix milliseconds).
    established_ms: u64,
    session: Arc<dyn Session>,
    state: watch::Receiver<SessionState>,
    active: usize,
    // A session used only by probes should not warm the entire subscription.
    keep_idle: bool,
    idle_since: Option<Instant>,
    usage: Arc<Notify>,
    /// The pool's generation when the connection attempt started.
    generation: u64,
}
#[derive(Default)]
struct Registry {
    entries: Vec<Entry>,
    /// Connection attempts in progress.
    connecting: usize,
    /// [`ConnectPolicy::PerRequest`] admissions by target, and in all.
    requests: HashMap<Target, usize>,
    requests_total: usize,
    /// Advanced by every [`SessionPool::invalidate`].
    generation: u64,
}
struct Shared {
    registry: Mutex<Registry>,
    changed: watch::Sender<()>,
    /// Notified by every [`SessionPool::network_changed`].
    network: watch::Sender<()>,
    cancel: CancellationToken,
    options: PoolOptions,
    policy: ConnectPolicy,
}
/// A reusable pool tied to a component lifetime. Dropping it closes admission.
pub struct SessionPool {
    shared: Arc<Shared>,
    connector: Arc<dyn SessionConnector>,
}
impl fmt::Debug for SessionPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionPool")
            .field("options", &self.shared.options)
            .finish_non_exhaustive()
    }
}
impl SessionPool {
    /// Uses a child of the component's cancellation token, so close only affects this pool.
    pub fn new(
        connector: Arc<dyn SessionConnector>,
        options: PoolOptions,
        cancel: &CancellationToken,
    ) -> Self {
        Self::with_policy(connector, options, ConnectPolicy::Shared, cancel)
    }
    /// Like [`SessionPool::new`] with the given connect policy.
    pub fn with_policy(
        connector: Arc<dyn SessionConnector>,
        options: PoolOptions,
        policy: ConnectPolicy,
        cancel: &CancellationToken,
    ) -> Self {
        Self {
            connector,
            shared: Arc::new(Shared {
                registry: Mutex::default(),
                changed: watch::channel(()).0,
                network: watch::channel(()).0,
                cancel: cancel.child_token(),
                options,
                policy,
            }),
        }
    }
    /// Stops admission and pending connects. Established streams retain their sessions.
    pub fn close(&self) {
        self.shared.cancel.cancel();
    }
    /// Retires every session established or being connected so far: they
    /// take no new streams, their streams finish undisturbed, and each is
    /// released once its last stream ends. New streams go to new sessions,
    /// once an attempt in progress has ended.
    pub fn invalidate(&self) {
        let mut registry = self.shared.registry.lock().unwrap();
        registry.generation = registry
            .generation
            .checked_add(1)
            .expect("generation exhausted");
        for entry in &registry.entries {
            entry.session.retired();
            entry.usage.notify_one();
        }
        drop(registry);
        self.shared.changed.send_replace(());
    }
    /// The hook for network changes: sessions dialed over the old network
    /// may be silently broken, so nothing new should wait on them. Like
    /// [`SessionPool::invalidate`], and the attempts in progress start over:
    /// a handshake whose packets had nowhere to go only ends at its timeout.
    pub fn network_changed(&self) {
        self.invalidate();
        self.shared.network.send_replace(());
    }
    /// Waits for a slot and opens a TCP stream. Both returned halves own the reservation.
    ///
    /// `flow`, the flow the stream is for, learns whether the stream went
    /// over an existing session.
    pub async fn open_stream(
        &self,
        flow: Option<&FlowContext>,
        target: &Target,
    ) -> Result<Duplex, FlowError> {
        tokio::select! {
            biased;
            _ = self.shared.cancel.cancelled() => Err(cancelled()),
            result = async {
                let lease = self.acquire(flow, target, false).await?;
                let stream = lease.session.open_stream_with_flow(flow, target).await?;
                let lease = Arc::new(lease);
                Ok(Duplex {
                    recv: Box::pin(HeldRecv {
                        inner: stream.recv,
                        _lease: lease.clone(),
                    }),
                    send: Box::pin(HeldSend {
                        inner: stream.send,
                        _lease: lease,
                    }),
                })
            } => result,
        }
    }
    /// Like [`SessionPool::open_stream`], but on a session connected for
    /// this stream (it joins the pool afterwards), for a retry after a
    /// pooled session failed. Other streams keep using the pool as before.
    pub async fn open_stream_on_new_session(
        &self,
        flow: Option<&FlowContext>,
        target: &Target,
    ) -> Result<Duplex, FlowError> {
        tokio::select! {
            biased;
            _ = self.shared.cancel.cancelled() => Err(cancelled()),
            result = async {
                let lease = self.acquire(flow, target, true).await?;
                let stream = lease.session.open_stream_with_flow(flow, target).await?;
                let lease = Arc::new(lease);
                Ok(Duplex {
                    recv: Box::pin(HeldRecv {
                        inner: stream.recv,
                        _lease: lease.clone(),
                    }),
                    send: Box::pin(HeldSend {
                        inner: stream.send,
                        _lease: lease,
                    }),
                })
            } => result,
        }
    }
    /// Waits for a slot and opens a UDP stream (see
    /// [`Session::open_datagrams`]). Both returned halves own the reservation.
    pub async fn open_datagrams(
        &self,
        flow: Option<&FlowContext>,
        target: &Target,
        addressing: UdpAddressing,
    ) -> Result<DatagramSession, FlowError> {
        tokio::select! {
            biased;
            _ = self.shared.cancel.cancelled() => Err(cancelled()),
            result = async {
                let lease = self.acquire(flow, target, false).await?;
                let session = lease.session.open_datagrams_with_flow(flow, target, addressing).await?;
                let lease = Arc::new(lease);
                Ok(DatagramSession {
                    recv: Box::pin(HeldRecvDatagrams {
                        inner: session.recv,
                        _lease: lease.clone(),
                    }),
                    send: Box::pin(HeldSendDatagrams {
                        inner: session.send,
                        _lease: lease,
                    }),
                })
            } => result,
        }
    }
    // Picks a session for a new stream, or decides to connect one or wait.
    // Without `allow_connect` it only picks (or waits); with `fresh` it
    // never picks an existing session.
    fn select(&self, registry: &mut Registry, allow_connect: bool, fresh: bool) -> Action {
        let options = &self.shared.options;
        let generation = registry.generation;
        let usable = |e: &Entry| {
            e.generation == generation
                && e.state.has_changed().is_ok()
                && *e.state.borrow() == SessionState::Ready
                && e.active < options.max_streams.get()
                && e.idle_since
                    .is_none_or(|t| t.elapsed() < options.idle_timeout)
        };
        let live = registry
            .entries
            .iter()
            .filter(|e| e.generation == generation)
            .count();
        let can_connect = allow_connect
            && match self.shared.policy {
                ConnectPolicy::Shared => {
                    registry.connecting == 0 && live < options.max_sessions.get()
                }
                // Admission already bounded the requests, and so their attempts.
                ConnectPolicy::PerRequest { .. } => true,
            };
        let chosen = match options.strategy {
            _ if fresh => None,
            Strategy::Fill => registry.entries.iter().position(usable),
            Strategy::Balanced { min_streams } => registry
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| usable(e))
                // The first of equally busy sessions is the oldest.
                .min_by_key(|(i, e)| (e.active, *i))
                .map(|(i, _)| i)
                .filter(|&i| !can_connect || registry.entries[i].active < min_streams.get()),
        };
        if let Some(index) = chosen {
            Action::Open(self.reserve(&mut registry.entries[index]))
        } else if can_connect {
            registry.connecting += 1;
            Action::Connect(generation)
        } else {
            Action::Wait
        }
    }
    // Waits until a PerRequest pool admits one more request for `target`.
    async fn admit(&self, target: &Target) -> Option<Admission> {
        let ConnectPolicy::PerRequest { per_target, total } = self.shared.policy else {
            return None;
        };
        let mut changes = self.shared.changed.subscribe();
        loop {
            {
                let mut registry = self.shared.registry.lock().unwrap();
                let group = registry.requests.get(target).copied().unwrap_or(0);
                if group < per_target.get() && registry.requests_total < total.get() {
                    *registry.requests.entry(target.clone()).or_default() += 1;
                    registry.requests_total += 1;
                    return Some(Admission {
                        pool: Arc::downgrade(&self.shared),
                        target: target.clone(),
                    });
                }
            }
            changes.changed().await.expect("pool owns sender");
        }
    }
    // Waits for a slot. The lease counts as one stream of its session.
    async fn acquire(
        &self,
        flow: Option<&FlowContext>,
        target: &Target,
        fresh: bool,
    ) -> Result<Lease, FlowError> {
        let admission = self.admit(target).await;
        let mut lease = self.lease(fresh).await?;
        lease.admission = admission;
        if let Some(flow) = flow {
            lease.keep_idle = flow.retain_session;
            if let Some(observer) = &flow.session_observer
                && let Some(trace) = lease.session.trace()
            {
                trace.bind(
                    rivulet_core::session::FlowSessionKey {
                        id: lease.id,
                        established_ms: lease.established_ms,
                    },
                    observer,
                );
            }
            let rtt = lease.session.rtt();
            if lease.fresh {
                // A shared session is connected without the flow's context,
                // so nothing below reported the connection for the flow.
                if self.shared.policy == ConnectPolicy::Shared {
                    flow.reached(Milestone::Connected);
                }
                if let Some(rtt) = rtt {
                    flow.node_rtt(rtt);
                }
            } else {
                // A session that has not measured its round trip itself,
                // such as one whose first PING is still out, falls back to
                // the round trip its connection's socket keeps.
                let rtt = rtt.or_else(|| lease.session.path().and_then(|path| path.rtt()));
                flow.reused(rtt);
            }
            // The opening flow shares the same fate as the later streams.
            flow.session(rivulet_core::flow::SessionFacts {
                id: lease.id,
                established_ms: lease.established_ms,
                flows: u32::try_from(lease.flows).unwrap_or(u32::MAX),
                remote: None,
            });
            if let Some(path) = lease.session.path() {
                flow.path(path, true);
            }
        }
        Ok(lease)
    }
    async fn lease(&self, mut fresh: bool) -> Result<Lease, FlowError> {
        let mut changes = self.shared.changed.subscribe();
        'lease: loop {
            let action = self.select(&mut self.shared.registry.lock().unwrap(), true, fresh);
            match action {
                Action::Wait => {
                    changes.changed().await.expect("pool owns sender");
                }
                Action::Connect(generation) => {
                    // Release the slot and wake waiters even if this caller drops its future.
                    let _connecting = Connecting(&self.shared);
                    let mut network = self.shared.network.subscribe();
                    let network = async {
                        network.changed().await.expect("pool owns sender");
                    };
                    let lease = match self.shared.policy {
                        ConnectPolicy::Shared => {
                            let session = tokio::select! {
                                biased;
                                session = self.connector.connect() => session?,
                                () = network => continue,
                            };
                            let mut registry = self.shared.registry.lock().unwrap();
                            self.register(&mut registry, session, generation)?
                        }
                        ConnectPolicy::PerRequest { .. } => {
                            let establishing = self.connector.establish();
                            tokio::pin!(establishing, network);
                            let stalled_at = Instant::now() + STALLED_CONNECT;
                            let established = loop {
                                tokio::select! {
                                    result = &mut establishing => break result?,
                                    () = &mut network => continue 'lease,
                                    // A stalled attempt (the server was out
                                    // of reach) gives way to a session
                                    // another request got meanwhile.
                                    changed = changes.changed(), if !fresh => {
                                        changed.expect("pool owns sender");
                                        if Instant::now() < stalled_at {
                                            continue;
                                        }
                                        let mut registry = self.shared.registry.lock().unwrap();
                                        if let Action::Open(lease) = self.select(&mut registry, false, false) {
                                            return Ok(lease);
                                        }
                                    }
                                    () = sleep_until(stalled_at), if !fresh && Instant::now() < stalled_at => {
                                        let mut registry = self.shared.registry.lock().unwrap();
                                        if let Action::Open(lease) = self.select(&mut registry, false, false) {
                                            return Ok(lease);
                                        }
                                    }
                                }
                            };
                            let mut registry = self.shared.registry.lock().unwrap();
                            // A retry starts a session on its own connection.
                            match self.select(&mut registry, false, fresh) {
                                Action::Open(lease) => {
                                    drop(registry);
                                    drop(established);
                                    Some(lease)
                                }
                                _ => {
                                    self.register(&mut registry, established.start(), generation)?
                                }
                            }
                        }
                    };
                    if let Some(lease) = lease {
                        return Ok(lease);
                    }
                    // Only one session is connected on purpose.
                    fresh = false;
                }
                Action::Open(lease) => return Ok(lease),
            }
        }
    }
    // Adds a new session; reserves a stream on it unless it is already full.
    fn register(
        &self,
        registry: &mut Registry,
        session: Arc<dyn Session>,
        generation: u64,
    ) -> Result<Option<Lease>, FlowError> {
        let state = session.state();
        let usage = Arc::new(Notify::new());
        let id = rivulet_core::flow::next_session_id();
        // A session that became stale while it was being connected still
        // serves the request that asked for it.
        let mut entry = Entry {
            id,
            established_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            session,
            state: state.clone(),
            active: 0,
            keep_idle: false,
            idle_since: Some(Instant::now()),
            usage: usage.clone(),
            generation,
        };
        let initial = *state.borrow();
        let lease = match initial {
            SessionState::Ready => {
                let mut lease = self.reserve(&mut entry);
                lease.fresh = true;
                Some(lease)
            }
            SessionState::Full => None,
            _ => {
                return Err(FlowError::new(
                    FlowErrorKind::Protocol,
                    "new session already closed",
                ));
            }
        };
        registry.entries.push(entry);
        tokio::spawn(maintain(
            Arc::downgrade(&self.shared),
            id,
            state,
            usage,
            self.shared.cancel.clone(),
        ));
        Ok(lease)
    }
    fn reserve(&self, entry: &mut Entry) -> Lease {
        entry.active += 1;
        entry.idle_since = None;
        entry.usage.notify_one();
        Lease {
            pool: Arc::downgrade(&self.shared),
            id: entry.id,
            established_ms: entry.established_ms,
            flows: entry.active,
            session: entry.session.clone(),
            fresh: false,
            keep_idle: true,
            admission: None,
        }
    }
}
impl Drop for SessionPool {
    fn drop(&mut self) {
        self.close();
    }
}

enum Action {
    Open(Lease),
    /// Connect a session; the pool's generation when the attempt starts.
    Connect(u64),
    Wait,
}

struct Connecting<'a>(&'a Shared);
impl Drop for Connecting<'_> {
    fn drop(&mut self) {
        self.0.registry.lock().unwrap().connecting -= 1;
        self.0.changed.send_replace(());
    }
}
struct Lease {
    pool: Weak<Shared>,
    id: u64,
    /// When the session was established (Unix milliseconds).
    established_ms: u64,
    /// Streams on the session with this one.
    flows: usize,
    session: Arc<dyn Session>,
    /// The session was connected for this request.
    fresh: bool,
    keep_idle: bool,
    /// Released with the stream, after the session's count.
    admission: Option<Admission>,
}
/// One request admitted by a [`ConnectPolicy::PerRequest`] pool.
struct Admission {
    pool: Weak<Shared>,
    target: Target,
}
impl Drop for Admission {
    fn drop(&mut self) {
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        let mut registry = pool.registry.lock().unwrap();
        if let Some(count) = registry.requests.get_mut(&self.target) {
            *count -= 1;
            if *count == 0 {
                registry.requests.remove(&self.target);
            }
        }
        registry.requests_total -= 1;
        drop(registry);
        pool.changed.send_replace(());
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        let mut registry = pool.registry.lock().unwrap();
        if let Some(index) = registry.entries.iter().position(|e| e.id == self.id) {
            let entry = &mut registry.entries[index];
            entry.active -= 1;
            // A regular stream may have joined a probe and finished first,
            // or the probe may have reused an ordinary idle session.
            entry.keep_idle |= self.keep_idle;
            if entry.active == 0 {
                entry.usage.notify_one();
                if entry.keep_idle {
                    entry.idle_since = Some(Instant::now());
                } else {
                    // This lease owns the session until after we unlock.
                    registry.entries.swap_remove(index);
                }
            }
        }
        pool.changed.send_replace(());
    }
}

// A worker holds neither the session nor the pool while waiting.
async fn maintain(
    pool: Weak<Shared>,
    id: u64,
    mut state: watch::Receiver<SessionState>,
    usage: Arc<Notify>,
    cancel: CancellationToken,
) {
    let mut disconnected = false;
    loop {
        let deadline = {
            let Some(shared) = pool.upgrade() else { return };
            let mut registry = shared.registry.lock().unwrap();
            let Some(index) = registry.entries.iter().position(|e| e.id == id) else {
                return;
            };
            let entry = &registry.entries[index];
            let current = *state.borrow();
            let deadline = entry
                .idle_since
                .and_then(|t| t.checked_add(shared.options.idle_timeout));
            let retired =
                current == SessionState::Draining || entry.generation != registry.generation;
            if cancel.is_cancelled()
                || disconnected
                || current == SessionState::Closed
                || (retired && entry.active == 0)
                || deadline.is_some_and(|t| t <= Instant::now())
            {
                let removed = registry.entries.swap_remove(index);
                drop(registry);
                drop(removed);
                shared.changed.send_replace(());
                return;
            }
            deadline
        };
        tokio::select! {
            _ = cancel.cancelled() => {},
            _ = usage.notified() => {},
            result = state.changed() => {
                disconnected = result.is_err();
                if let Some(shared) = pool.upgrade() {
                    shared.changed.send_replace(());
                }
            }
            _ = async { sleep_until(deadline.unwrap()).await }, if deadline.is_some() => {},

        }
    }
}
struct HeldRecv {
    inner: Pin<Box<dyn RecvStream>>,
    _lease: Arc<Lease>,
}
impl RecvStream for HeldRecv {
    fn observe_connect(
        mut self: Pin<&mut Self>,
        observation: rivulet_core::flow::ConnectObservation,
    ) {
        self.inner.as_mut().observe_connect(observation);
    }
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        self.inner.as_mut().poll_recv(cx)
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.inner.as_mut().set_alloc_hint(hint);
    }
}
struct HeldSend {
    inner: Pin<Box<dyn SendStream>>,
    _lease: Arc<Lease>,
}
impl SendStream for HeldSend {
    fn relay_group(&self) -> Option<rivulet_core::stream::RelayGroup> {
        self.inner.relay_group()
    }
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        self.inner.as_mut().start_send(buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_close(cx)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.local_addr()
    }
}
struct HeldRecvDatagrams {
    inner: Pin<Box<dyn RecvDatagrams>>,
    _lease: Arc<Lease>,
}
impl RecvDatagrams for HeldRecvDatagrams {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        self.inner.as_mut().poll_recv(cx)
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.inner.as_mut().set_alloc_hint(hint);
    }
}
struct HeldSendDatagrams {
    inner: Pin<Box<dyn SendDatagrams>>,
    _lease: Arc<Lease>,
}
impl SendDatagrams for HeldSendDatagrams {
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        self.inner.as_mut().start_send(packet)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_close(cx)
    }
}
