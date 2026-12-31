//! Fake inbounds, outbounds and offers driven directly by tests.
#![allow(dead_code)]
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{Buf, BufPool},
    compat::from_tokio,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, Endpoint,
        EndpointFactory, FileRef, FlowSink, Handoff, Inbound, InboundFactory, OutboundFactory,
        ResolveStrategy, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{AcceptReply, DatagramOffer, StreamOffer},
    stream::{Duplex, SendStream},
    tag::Tag,
};
use rivulet_engine::{Engine, EngineOptions, Registry};
use serde_json::Value;
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::{Notify, mpsc, oneshot},
};

pub const WAIT: Duration = Duration::from_secs(5);
/// Framing the fake outbound's send half asks for.
pub const OUT_HEADROOM: usize = 16;
pub const OUT_TAILROOM: usize = 8;
/// Local address the fake outbound's send half reports.
pub const OUT_LOCAL: &str = "203.0.113.200:50123";

/// A connection a fake outbound opened, as seen by the "remote server".
pub struct Remote {
    /// The outbound's `name` setting.
    pub name: String,
    pub target: Target,
    pub io: DuplexStream,
    /// Fails the engine's side of this connection, as a reset destination
    /// or a dropped node session would.
    pub fault: Fault,
}

/// Makes a stream the engine holds fail: every pending and later read and
/// write returns an error of the kind set, as a socket does after a reset.
#[derive(Clone, Default)]
pub struct Fault(Arc<Mutex<FaultState>>);
/// The failure set, if any: its kind and whether it is the node's answer
/// that it could not reach the destination; and who waits for it. And whether
/// the engine closed its side in order.
#[derive(Default)]
struct FaultState {
    failure: Option<(io::ErrorKind, bool)>,
    closed: bool,
    waiting: Vec<std::task::Waker>,
}
impl Fault {
    pub fn fail(&self, kind: io::ErrorKind) {
        self.set(kind, false);
    }
    /// Fails like a node's late answer that it could not reach the
    /// destination.
    pub fn refuse_destination(&self) {
        self.set(io::ErrorKind::ConnectionRefused, true);
    }
    /// Whether the engine closed the stream in order. One it only dropped was
    /// reset, as its other end would see on a socket.
    pub fn closed(&self) -> bool {
        self.0.lock().unwrap().closed
    }
    fn set(&self, kind: io::ErrorKind, destination: bool) {
        let mut state = self.0.lock().unwrap();
        state.failure = Some((kind, destination));
        for waker in state.waiting.drain(..) {
            waker.wake();
        }
    }
    fn check(&self, cx: &mut Context<'_>) -> Option<io::Error> {
        let mut state = self.0.lock().unwrap();
        match state.failure {
            Some((kind, false)) => Some(kind.into()),
            Some((kind, true)) => Some(io::Error::new(
                kind,
                rivulet_core::error::FlowError::new(
                    rivulet_core::error::FlowErrorKind::Refused,
                    "the node could not reach the destination",
                )
                .with_destination_reply(),
            )),
            None => {
                state.waiting.push(cx.waker().clone());
                None
            }
        }
    }
}

/// `io` failing with `fault`.
struct Faulty {
    io: DuplexStream,
    fault: Fault,
}
impl tokio::io::AsyncRead for Faulty {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(e) = self.fault.check(cx) {
            return Poll::Ready(Err(e));
        }
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}
impl tokio::io::AsyncWrite for Faulty {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(e) = self.fault.check(cx) {
            return Poll::Ready(Err(e));
        }
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(e) = self.fault.check(cx) {
            return Poll::Ready(Err(e));
        }
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(e) = self.fault.check(cx) {
            return Poll::Ready(Err(e));
        }
        self.fault.0.lock().unwrap().closed = true;
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[derive(Debug, Clone)]
pub struct InboundBuild {
    /// Tag the engine passed in the build context.
    pub tag: Option<String>,
    pub listen: String,
    pub listener: u64,
    pub inherited: bool,
}

/// The running inbound on a listen name: run serial, listener id and sink.
type Running = (u64, u64, Arc<dyn FlowSink>);

/// Shared observation point for every fake.
pub struct Hub {
    pub pool: BufPool,
    sinks: Mutex<HashMap<String, Running>>,
    sinks_changed: Notify,
    pub inbound_builds: Mutex<Vec<InboundBuild>>,
    /// Latest fake dialer for each label, without keeping old builds alive.
    pub outbounds: Mutex<HashMap<String, Weak<dyn Dialer>>>,
    pub outbound_builds: Mutex<HashMap<String, usize>>,
    pub datagram_opens: Mutex<HashMap<String, usize>>,
    remotes_tx: mpsc::UnboundedSender<Remote>,
    remotes: tokio::sync::Mutex<mpsc::UnboundedReceiver<Remote>>,
    next_listener: AtomicU64,
    next_run: AtomicU64,
    /// Serials of inbound runs that ended or were dropped.
    pub stopped: Mutex<Vec<u64>>,
    /// Listener ids of inbound instances told to stop listening.
    pub stopped_listening: Mutex<Vec<u64>>,
    /// Strategy and base directory of each fake outbound's latest build, by name.
    pub outbound_contexts: Mutex<HashMap<String, (ResolveStrategy, Option<PathBuf>)>>,
    /// Content of the `file` each fake outbound read in its latest build, by name.
    pub outbound_files: Mutex<HashMap<String, String>>,
    /// How often each fake outbound was told the network changed, by name.
    pub network_changes: Mutex<HashMap<String, usize>>,
    /// Connects each fake outbound saw with `FlowContext::retry` set, by name.
    pub retries: Mutex<HashMap<String, usize>>,
    /// Probe starts, timestamped with Tokio's clock for paused-time tests.
    pub probes: Mutex<Vec<(String, tokio::time::Instant)>>,
    pub stall_probes: AtomicBool,
    pub probe_failures: Mutex<std::collections::HashSet<String>>,
    /// Fake outbounds, by name, whose datagram sessions opened from now on
    /// swallow what is sent and never answer.
    pub udp_blackholes: Mutex<std::collections::HashSet<String>>,
    /// Fake outbounds, by name, whose connects fail from now on with the
    /// kind given; `true` marks the destination's answer relayed by the
    /// node rather than the node's own failure.
    pub failing: Mutex<HashMap<String, (FlowErrorKind, bool)>>,
    /// Milliseconds every fake outbound waits from now on before it
    /// reports `connected`, as if the local network were slow.
    pub connect_delay_ms: AtomicU64,
}
impl Hub {
    /// Strategy and base directory the fake outbound `name` was last built with.
    pub fn outbound_context(&self, name: &str) -> (ResolveStrategy, Option<PathBuf>) {
        self.outbound_contexts.lock().unwrap()[name].clone()
    }
    pub fn new() -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            pool: BufPool::new(16 << 20),
            sinks: Mutex::default(),
            sinks_changed: Notify::new(),
            inbound_builds: Mutex::default(),
            outbounds: Mutex::default(),
            outbound_builds: Mutex::default(),
            datagram_opens: Mutex::default(),
            remotes_tx: tx,
            remotes: tokio::sync::Mutex::new(rx),
            next_listener: AtomicU64::new(1),
            next_run: AtomicU64::new(1),
            stopped: Mutex::default(),
            stopped_listening: Mutex::default(),
            outbound_contexts: Mutex::default(),
            outbound_files: Mutex::default(),
            network_changes: Mutex::default(),
            retries: Mutex::default(),
            probes: Mutex::default(),
            stall_probes: AtomicBool::new(false),
            probe_failures: Mutex::default(),
            udp_blackholes: Mutex::default(),
            failing: Mutex::default(),
            connect_delay_ms: AtomicU64::new(0),
        })
    }
    pub fn registry(self: &Arc<Self>) -> Registry {
        let mut registry = Registry::new();
        registry
            .register_inbound(FakeInboundFactory(self.clone()))
            .unwrap()
            .register_outbound(FakeOutboundFactory(self.clone()))
            .unwrap()
            .register_endpoint(FakeEndpointFactory(self.clone()))
            .unwrap();
        registry
    }
    /// Waits until an inbound listening on `listen` runs, optionally other
    /// than the run with serial `not`. Returns the run serial and its sink.
    pub async fn sink(&self, listen: &str, not: Option<u64>) -> (u64, Arc<dyn FlowSink>) {
        tokio::time::timeout(WAIT, async {
            loop {
                let notified = self.sinks_changed.notified();
                if let Some((run, _, sink)) = self.sinks.lock().unwrap().get(listen)
                    && Some(*run) != not
                {
                    return (*run, sink.clone());
                }
                notified.await;
            }
        })
        .await
        .expect("inbound did not start")
    }
    /// Listener id of the inbound running on `listen`.
    pub fn running(&self, listen: &str) -> Option<u64> {
        self.sinks.lock().unwrap().get(listen).map(|(_, id, _)| *id)
    }
    pub async fn wait_stopped(&self, run: u64) {
        tokio::time::timeout(WAIT, async {
            while !self.stopped.lock().unwrap().contains(&run) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("inbound run did not stop")
    }
    /// Waits until no inbound runs: one of an engine that shuts down still
    /// takes a flow, only to refuse it.
    pub async fn wait_all_stopped(&self) {
        tokio::time::timeout(WAIT, async {
            while !self.sinks.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("inbounds did not stop")
    }
    pub async fn remote(&self) -> Remote {
        tokio::time::timeout(WAIT, async { self.remotes.lock().await.recv().await })
            .await
            .expect("no outbound connection")
            .unwrap()
    }
    /// Content of the `file` the fake outbound `name` read in its latest build.
    pub fn outbound_file(&self, name: &str) -> Option<String> {
        self.outbound_files.lock().unwrap().get(name).cloned()
    }
    pub fn builds(&self, name: &str) -> usize {
        self.outbound_builds
            .lock()
            .unwrap()
            .get(name)
            .copied()
            .unwrap_or(0)
    }
    pub fn opens(&self, name: &str) -> usize {
        self.datagram_opens
            .lock()
            .unwrap()
            .get(name)
            .copied()
            .unwrap_or(0)
    }
}

fn caps() -> Capabilities {
    Capabilities {
        tcp: true,
        udp: UdpSupport::Native,
        multiplexed: false,
        requires_privilege: false,
    }
}
fn object(settings: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
    if settings.is_object() {
        Ok(Box::new(settings.clone()))
    } else {
        Err(vec![SettingsError {
            path: String::new(),
            message: "expected object".into(),
        }])
    }
}
fn field<'a>(settings: &'a ValidatedSettings, key: &str) -> Option<&'a Value> {
    settings.downcast_ref::<Value>().unwrap().get(key)
}

// ---- inbound -------------------------------------------------------------

/// Listener resource handed from one fake inbound instance to the next.
#[derive(Debug)]
struct Listener {
    listen: String,
    id: u64,
}

/// `{"type":"fake","listen":"…"}`; any other field just marks a change.
pub struct FakeInboundFactory(Arc<Hub>);
impl SettingsFactory for FakeInboundFactory {
    fn type_name(&self) -> &'static str {
        "fake"
    }
    fn validate(&self, settings: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        object(settings)
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        caps()
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}
impl InboundFactory for FakeInboundFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Inbound>, BuildError> {
        let listen = field(settings, "listen")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        let inherited = ctx
            .inherited
            .clone()
            .and_then(|r| r.downcast::<Listener>().ok())
            .filter(|l| l.listen == listen);
        let listener = inherited.clone().unwrap_or_else(|| {
            Arc::new(Listener {
                listen: listen.clone(),
                id: self.0.next_listener.fetch_add(1, Ordering::Relaxed),
            })
        });
        self.0.inbound_builds.lock().unwrap().push(InboundBuild {
            tag: ctx.tag.as_ref().map(Tag::to_string),
            listen,
            listener: listener.id,
            inherited: inherited.is_some(),
        });
        Ok(Arc::new(FakeInbound {
            hub: self.0.clone(),
            listener,
            cancel: ctx.cancel,
        }))
    }
}
struct FakeInbound {
    hub: Arc<Hub>,
    listener: Arc<Listener>,
    cancel: rivulet_core::cancel::CancellationToken,
}
/// Unregisters the sink when the run future ends or is dropped.
struct Registration {
    hub: Arc<Hub>,
    listen: String,
    id: u64,
}
impl Drop for Registration {
    fn drop(&mut self) {
        let mut sinks = self.hub.sinks.lock().unwrap();
        if sinks
            .get(&self.listen)
            .is_some_and(|(run, _, _)| *run == self.id)
        {
            sinks.remove(&self.listen);
        }
        drop(sinks);
        self.hub.stopped.lock().unwrap().push(self.id);
        self.hub.sinks_changed.notify_waiters();
    }
}
impl Inbound for FakeInbound {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        Box::pin(async move {
            let run = self.hub.next_run.fetch_add(1, Ordering::Relaxed);
            self.hub
                .sinks
                .lock()
                .unwrap()
                .insert(self.listener.listen.clone(), (run, self.listener.id, sink));
            self.hub.sinks_changed.notify_waiters();
            let _registration = Registration {
                hub: self.hub.clone(),
                listen: self.listener.listen.clone(),
                id: run,
            };
            self.cancel.cancelled().await;
            Ok(())
        })
    }
    fn handoff(&self) -> Option<Handoff> {
        Some(self.listener.clone())
    }
    fn stop_listening(&self) {
        self.hub
            .stopped_listening
            .lock()
            .unwrap()
            .push(self.listener.id);
    }
}

// ---- endpoint ------------------------------------------------------------

/// `{"type":"fake","listen":"…","label":"…"}`: a fake inbound listening on
/// `listen` and a fake outbound named `label` in one.
pub struct FakeEndpointFactory(Arc<Hub>);
impl SettingsFactory for FakeEndpointFactory {
    fn type_name(&self) -> &'static str {
        "fake"
    }
    fn validate(&self, settings: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        object(settings)
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        caps()
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}
impl EndpointFactory for FakeEndpointFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Endpoint>, BuildError> {
        let inbound = FakeInboundFactory(self.0.clone()).build(settings, ctx.clone())?;
        let outbound = FakeOutboundFactory(self.0.clone()).build(settings, ctx)?;
        Ok(Arc::new(FakeEndpoint { inbound, outbound }))
    }
}
struct FakeEndpoint {
    inbound: Arc<dyn Inbound>,
    outbound: Arc<dyn Dialer>,
}
impl Inbound for FakeEndpoint {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        self.inbound.run(sink)
    }
    fn handoff(&self) -> Option<Handoff> {
        self.inbound.handoff()
    }
    fn stop_listening(&self) {
        self.inbound.stop_listening();
    }
}
impl Dialer for FakeEndpoint {
    fn capabilities(&self) -> &Capabilities {
        self.outbound.capabilities()
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        self.outbound.connect(ctx, target)
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        self.outbound.open_datagrams(ctx)
    }
}
impl Endpoint for FakeEndpoint {}

// ---- outbound ------------------------------------------------------------

/// `{"type":"fake","label":"…","mode":"ok|refuse|fail_build","delay_ms":n}`.
pub struct FakeOutboundFactory(Arc<Hub>);
fn outbound_caps(settings: &ValidatedSettings) -> Capabilities {
    let mut capabilities = caps();
    if field(settings, "udp").and_then(Value::as_bool) == Some(false) {
        capabilities.udp = UdpSupport::None;
    }
    capabilities
}

impl SettingsFactory for FakeOutboundFactory {
    fn type_name(&self) -> &'static str {
        "fake"
    }
    fn validate(&self, settings: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        object(settings)
    }
    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        outbound_caps(settings)
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    /// The optional `server` field, standing in for a proxy node's host name.
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        DomainName::new(field(settings, "server")?.as_str()?).ok()
    }
    /// Refuses a `file` whose content is `bad`.
    fn check_file(&self, _: &ValidatedSettings, _: &FileRef, content: &[u8]) -> Result<(), String> {
        if content == b"bad" {
            Err("content is bad".into())
        } else {
            Ok(())
        }
    }
    /// The optional `ignored` field, standing in for one accepted with no
    /// effect.
    fn notes(&self, settings: &ValidatedSettings) -> Vec<SettingsError> {
        field(settings, "ignored")
            .map(|_| SettingsError {
                path: "/ignored".into(),
                message: "ignored: has no effect".into(),
            })
            .into_iter()
            .collect()
    }
    /// The optional `file` field, standing in for a file read when building.
    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        field(settings, "file")
            .and_then(Value::as_str)
            .map(|file| FileRef {
                file: file.into(),
                path: "/file".into(),
            })
            .into_iter()
            .collect()
    }
}
impl OutboundFactory for FakeOutboundFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let name = field(settings, "label")
            .and_then(Value::as_str)
            .unwrap_or("unnamed")
            .to_string();
        self.0
            .outbound_contexts
            .lock()
            .unwrap()
            .insert(name.clone(), (ctx.strategy, ctx.base_dir.clone()));
        let mode = field(settings, "mode")
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_string();
        if mode == "fail_build" {
            return Err("configured to fail".into());
        }
        if let Some(file) = field(settings, "file").and_then(Value::as_str) {
            let content = std::fs::read_to_string(ctx.resolve_path(file))?;
            if content == "fail_build" {
                return Err("file says to fail".into());
            }
            self.0
                .outbound_files
                .lock()
                .unwrap()
                .insert(name.clone(), content);
        }
        *self
            .0
            .outbound_builds
            .lock()
            .unwrap()
            .entry(name.clone())
            .or_default() += 1;
        let outbound: Arc<dyn Dialer> = Arc::new(FakeOutbound {
            resolve: (mode == "ip_only").then_some(ctx.destination_resolver),
            hub: self.0.clone(),
            name: name.clone(),
            refuse: mode == "refuse",
            mode: mode.clone(),
            delay: Duration::from_millis(
                field(settings, "delay_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            ),
            steps: field(settings, "milestones")
                .and_then(Value::as_array)
                .map(|steps| {
                    steps
                        .iter()
                        .map(|step| {
                            let name = step[0].as_str().unwrap().to_owned();
                            (name, step[1].as_u64().unwrap())
                        })
                        .collect()
                })
                .unwrap_or_default(),
            caps: outbound_caps(settings),
        });
        self.0
            .outbounds
            .lock()
            .unwrap()
            .insert(name, Arc::downgrade(&outbound));
        Ok(outbound)
    }
}
struct FakeOutbound {
    resolve: Option<Arc<dyn rivulet_core::component::Resolver>>,
    hub: Arc<Hub>,
    name: String,
    refuse: bool,
    /// `flaky`: the first try of every flow fails as a broken connection;
    /// `broken`: every try does; `offline`: it knows why nothing answers.
    mode: String,
    delay: Duration,
    /// `milestones`: what the outbound reports, each after a delay in
    /// milliseconds: `resolved`, `connected`, `secured`, `confirmed`, or
    /// `reused` (the delay is then the session's round trip, reported at
    /// once). Mode `fail_dns` or `fail_io` fails after them.
    steps: Vec<(String, u64)>,
    caps: Capabilities,
}
impl FakeOutbound {
    async fn walk(&self, ctx: &FlowContext) -> Result<(), FlowError> {
        use rivulet_core::flow::Milestone;
        for (step, ms) in &self.steps {
            let milestone = match step.as_str() {
                "reused" => {
                    ctx.reused(Some(Duration::from_millis(*ms)));
                    continue;
                }
                "resolved" => Milestone::Resolved,
                "connected" => Milestone::Connected,
                "secured" => Milestone::Secured,
                "confirmed" => Milestone::Confirmed,
                other => panic!("unknown milestone {other}"),
            };
            let extra = if milestone == Milestone::Connected {
                self.hub.connect_delay_ms.load(Ordering::Relaxed)
            } else {
                0
            };
            tokio::time::sleep(Duration::from_millis(*ms + extra)).await;
            ctx.reached(milestone);
        }
        match self.mode.as_str() {
            "fail_dns" => Err(FlowError::new(FlowErrorKind::Dns, "no answer by fake")),
            "fail_io" => Err(FlowError::new(FlowErrorKind::Io, "reset by fake")),
            _ => Ok(()),
        }
    }
}
impl FakeOutbound {
    async fn probe(&self) -> Result<Duplex, FlowError> {
        self.hub
            .probes
            .lock()
            .unwrap()
            .push((self.name.clone(), tokio::time::Instant::now()));
        if self.hub.stall_probes.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        if self.hub.probe_failures.lock().unwrap().contains(&self.name) {
            return Err(FlowError::new(
                FlowErrorKind::Refused,
                "probe refused by fake",
            ));
        }
        let (ours, mut theirs) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            for _ in 0..2 {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = theirs.read_u8().await else {
                        return;
                    };
                    head.push(byte);
                }
                assert!(head.starts_with(b"HEAD "));
                if theirs
                    .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        Ok(from_tokio(ours, self.hub.pool.clone()))
    }
}
impl Dialer for FakeOutbound {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            if let (Some(resolver), Target::Domain(name, _)) = (&self.resolve, target) {
                resolver.resolve(name, ResolveStrategy::Ipv4Only).await?;
            }
            if ctx.latency_probe {
                return self.probe().await;
            }
            tokio::time::sleep(self.delay).await;
            self.walk(ctx).await?;
            if ctx.retry {
                *self
                    .hub
                    .retries
                    .lock()
                    .unwrap()
                    .entry(self.name.clone())
                    .or_default() += 1;
            }
            let failing = self.hub.failing.lock().unwrap().get(&self.name).copied();
            if let Some((kind, destination)) = failing {
                let error = FlowError::new(kind, "failing by fake");
                return Err(if destination {
                    error.with_destination_reply()
                } else {
                    error
                });
            }
            if self.mode == "target_unreachable" {
                return Err(
                    FlowError::new(FlowErrorKind::Timeout, "destination unreachable")
                        .with_destination_reply(),
                );
            }
            if self.refuse {
                return Err(FlowError::new(FlowErrorKind::Refused, "refused by fake"));
            }
            let flaky = self.mode == "flaky"
                || self.mode == "group_flaky" && matches!(target, Target::Domain(_, 8443));
            if self.mode == "broken" || (flaky && !ctx.retry) {
                return Err(FlowError::new(
                    FlowErrorKind::Io,
                    "connection reset by fake",
                ));
            }
            let (ours, theirs) = tokio::io::duplex(64 << 10);
            let fault = Fault::default();
            let _ = self.hub.remotes_tx.send(Remote {
                name: self.name.clone(),
                target: target.clone(),
                io: theirs,
                fault: fault.clone(),
            });
            let ours = Faulty { io: ours, fault };
            let Duplex { recv, send } = from_tokio(ours, self.hub.pool.clone());
            Ok(Duplex {
                recv,
                send: Box::pin(Framed(send)),
            })
        })
    }
    fn unanswered(&self, _: &Target) -> Option<rivulet_core::reason::Reason> {
        (self.mode == "offline")
            .then(|| rivulet_core::reason::Reason::tailscale_peer_offline("nas".into(), Some(1)))
    }
    fn network_changed(&self) {
        *self
            .hub
            .network_changes
            .lock()
            .unwrap()
            .entry(self.name.clone())
            .or_default() += 1;
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            *self
                .hub
                .datagram_opens
                .lock()
                .unwrap()
                .entry(self.name.clone())
                .or_default() += 1;
            if self.hub.udp_blackholes.lock().unwrap().contains(&self.name) {
                let (tx, mut swallowed) = mpsc::unbounded_channel::<Datagram>();
                let (silent, rx) = mpsc::unbounded_channel();
                // Open until the engine drops its send half.
                tokio::spawn(async move {
                    while swallowed.recv().await.is_some() {}
                    drop(silent);
                });
                return Ok(DatagramSession {
                    recv: Box::pin(ChanRecv(rx)),
                    send: Box::pin(ChanSend(tx)),
                });
            }
            // Echo: whatever is sent comes back from the same peer.
            let (tx, rx) = mpsc::unbounded_channel();
            Ok(DatagramSession {
                recv: Box::pin(ChanRecv(rx)),
                send: Box::pin(ChanSend(tx)),
            })
        })
    }
}
/// Advertises framing space so tests can check the engine forwards it.
struct Framed(Pin<Box<dyn SendStream>>);
impl SendStream for Framed {
    fn headroom(&self) -> usize {
        OUT_HEADROOM
    }
    fn tailroom(&self) -> usize {
        OUT_TAILROOM
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        self.0.as_mut().start_send(buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.as_mut().poll_close(cx)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        OUT_LOCAL.parse().ok()
    }
}

pub struct ChanRecv(pub mpsc::UnboundedReceiver<Datagram>);
impl RecvDatagrams for ChanRecv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        self.0.poll_recv(cx).map(Ok)
    }
}
pub struct ChanSend(pub mpsc::UnboundedSender<Datagram>);
impl SendDatagrams for ChanSend {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn start_send(self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        self.0
            .send(packet)
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

// ---- offers --------------------------------------------------------------

/// How the engine answered an offer.
#[derive(Debug)]
pub enum Outcome {
    Accepted(AcceptReply),
    Rejected(FlowErrorKind),
    Dropped,
}

struct FakeStreamOffer {
    io: Option<Faulty>,
    pool: BufPool,
    answer: Option<oneshot::Sender<Outcome>>,
}
impl StreamOffer for FakeStreamOffer {
    fn accept(
        mut self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<Duplex, FlowError>> {
        let io = self.io.take().unwrap();
        let _ = self.answer.take().unwrap().send(Outcome::Accepted(reply));
        let mut duplex = from_tokio(io, self.pool.clone());
        duplex.recv.as_mut().set_alloc_hint(reply.alloc);
        Box::pin(async move { Ok(duplex) })
    }
    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        let _ = self
            .answer
            .take()
            .unwrap()
            .send(Outcome::Rejected(reason.kind));
        Box::pin(async {})
    }
}
impl Drop for FakeStreamOffer {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(Outcome::Dropped);
        }
    }
}

pub fn source() -> SocketAddr {
    "192.0.2.1:40000".parse().unwrap()
}
pub fn domain(name: &str, port: u16) -> Target {
    Target::Domain(DomainName::new(name).unwrap(), port)
}
pub fn socket(addr: &str) -> Target {
    Target::Socket(addr.parse().unwrap())
}

/// A client connection offered through `sink`: the client's end of the
/// stream and the engine's answer.
pub fn offer_stream(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    target: Target,
) -> (DuplexStream, oneshot::Receiver<Outcome>) {
    offer_stream_as(hub, sink, inbound, target, None)
}
/// Like [`offer_stream`], for a client the inbound authenticated as `user`.
pub fn offer_stream_as(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    target: Target,
    user: Option<&str>,
) -> (DuplexStream, oneshot::Receiver<Outcome>) {
    let (client, answer, _) = offer_faulty_stream(hub, sink, inbound, target, user);
    (client, answer)
}
/// Like [`offer_stream_as`], with a [`Fault`] that fails the engine's side
/// of the client connection, as an app resetting it would.
pub fn offer_faulty_stream(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    target: Target,
    user: Option<&str>,
) -> (DuplexStream, oneshot::Receiver<Outcome>, Fault) {
    offer_stream_with(hub, sink, inbound, target, |ctx| {
        ctx.set_auth_user(user.map(str::to_owned))
    })
}
/// Like [`offer_stream`], from a proxy client on this device: on the
/// loopback address, connected to the inbound's `endpoint`.
pub fn offer_local_stream(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    target: Target,
    endpoint: SocketAddr,
) -> (DuplexStream, oneshot::Receiver<Outcome>) {
    let (client, answer, _) = offer_stream_with(hub, sink, inbound, target, |ctx| {
        ctx.source = "127.0.0.1:40000".parse().unwrap();
        ctx.proxy_client_endpoint = Some(endpoint);
    });
    (client, answer)
}
fn offer_stream_with(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    target: Target,
    tweak: impl FnOnce(&mut FlowContext),
) -> (DuplexStream, oneshot::Receiver<Outcome>, Fault) {
    let (client, engine_side) = tokio::io::duplex(64 << 10);
    let fault = Fault::default();
    let (tx, rx) = oneshot::channel();
    let mut ctx = FlowContext::new(
        Network::Tcp,
        Tag::new(inbound).unwrap(),
        source(),
        target,
        Generation(0),
    );
    tweak(&mut ctx);
    sink.accept_stream(
        ctx,
        Box::new(FakeStreamOffer {
            io: Some(Faulty {
                io: engine_side,
                fault: fault.clone(),
            }),
            pool: hub.pool.clone(),
            answer: Some(tx),
        }),
    );
    (client, rx, fault)
}
pub async fn outcome(rx: oneshot::Receiver<Outcome>) -> Outcome {
    tokio::time::timeout(WAIT, rx)
        .await
        .expect("offer not answered")
        .unwrap()
}

/// Reads until EOF, with a deadline.
pub async fn read_to_end(io: &mut DuplexStream) -> Vec<u8> {
    let mut out = Vec::new();
    tokio::time::timeout(WAIT, io.read_to_end(&mut out))
        .await
        .expect("stream did not end")
        .unwrap();
    out
}
pub async fn read_exact(io: &mut DuplexStream, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    tokio::time::timeout(WAIT, io.read_exact(&mut out))
        .await
        .expect("data did not arrive")
        .unwrap();
    out
}

/// Client side of an accepted datagram session.
pub struct ClientDatagrams {
    pub to_engine: mpsc::UnboundedSender<Datagram>,
    pub from_engine: mpsc::UnboundedReceiver<Datagram>,
    pool: BufPool,
}
impl ClientDatagrams {
    pub fn send(&self, peer: Target, payload: &[u8]) {
        let mut buf = self.pool.allocate(0, payload.len(), 0);
        buf.append(payload);
        self.to_engine
            .send(Datagram { peer, payload: buf })
            .unwrap();
    }
    pub async fn recv(&mut self, wait: Duration) -> Option<(Target, Vec<u8>)> {
        tokio::time::timeout(wait, self.from_engine.recv())
            .await
            .ok()
            .flatten()
            .map(|d| (d.peer, d.payload.as_slice().to_vec()))
    }
}
struct FakeDatagramOffer {
    session: Option<DatagramSession>,
    answer: Option<oneshot::Sender<Outcome>>,
}
impl DatagramOffer for FakeDatagramOffer {
    fn accept(
        mut self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>> {
        let _ = self.answer.take().unwrap().send(Outcome::Accepted(reply));
        let session = self.session.take().unwrap();
        Box::pin(async move { Ok(session) })
    }
    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        let _ = self
            .answer
            .take()
            .unwrap()
            .send(Outcome::Rejected(reason.kind));
        Box::pin(async {})
    }
}
impl Drop for FakeDatagramOffer {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(Outcome::Dropped);
        }
    }
}
pub fn offer_datagrams(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
) -> (ClientDatagrams, oneshot::Receiver<Outcome>) {
    offer_datagrams_to(hub, sink, inbound, socket("0.0.0.0:0"))
}

pub fn offer_datagrams_to(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    target: Target,
) -> (ClientDatagrams, oneshot::Receiver<Outcome>) {
    offer_datagrams_with(hub, sink, inbound, target, |_| {})
}
/// Like [`offer_datagrams`], from a proxy client on this device: on the
/// loopback address, connected to the inbound's `endpoint`.
pub fn offer_local_datagrams(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    endpoint: SocketAddr,
) -> (ClientDatagrams, oneshot::Receiver<Outcome>) {
    offer_datagrams_with(hub, sink, inbound, socket("0.0.0.0:0"), |ctx| {
        ctx.source = "127.0.0.1:40000".parse().unwrap();
        ctx.proxy_client_endpoint = Some(endpoint);
    })
}
fn offer_datagrams_with(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    target: Target,
    tweak: impl FnOnce(&mut FlowContext),
) -> (ClientDatagrams, oneshot::Receiver<Outcome>) {
    let (to_engine, engine_rx) = mpsc::unbounded_channel();
    let (engine_tx, from_engine) = mpsc::unbounded_channel();
    let (tx, rx) = oneshot::channel();
    let mut ctx = FlowContext::new(
        Network::Udp,
        Tag::new(inbound).unwrap(),
        source(),
        target,
        Generation(0),
    );
    tweak(&mut ctx);
    sink.accept_datagrams(
        ctx,
        Box::new(FakeDatagramOffer {
            session: Some(DatagramSession {
                recv: Box::pin(ChanRecv(engine_rx)),
                send: Box::pin(ChanSend(engine_tx)),
            }),
            answer: Some(tx),
        }),
    );
    (
        ClientDatagrams {
            to_engine,
            from_engine,
            pool: hub.pool.clone(),
        },
        rx,
    )
}

/// An ICMP echo conversation to `destination` offered through `sink`, as
/// the TUN inbound offers pings.
pub fn offer_echo(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    destination: &str,
) -> (ClientDatagrams, oneshot::Receiver<Outcome>) {
    offer_packets(hub, sink, inbound, Network::Icmp, destination)
}

/// A conversation of packets of `network` (ICMP or another IP protocol)
/// with `destination`, offered through `sink` as the TUN inbound does.
pub fn offer_packets(
    hub: &Hub,
    sink: &Arc<dyn FlowSink>,
    inbound: &str,
    network: Network,
    destination: &str,
) -> (ClientDatagrams, oneshot::Receiver<Outcome>) {
    let (to_engine, engine_rx) = mpsc::unbounded_channel();
    let (engine_tx, from_engine) = mpsc::unbounded_channel();
    let (tx, rx) = oneshot::channel();
    let source = if network == Network::Icmp {
        "192.0.2.1:4660"
    } else {
        "192.0.2.1:0"
    };
    let ctx = FlowContext::new(
        network,
        Tag::new(inbound).unwrap(),
        source.parse().unwrap(),
        Target::Socket(SocketAddr::new(destination.parse().unwrap(), 0)),
        Generation(0),
    );
    sink.accept_datagrams(
        ctx,
        Box::new(FakeDatagramOffer {
            session: Some(DatagramSession {
                recv: Box::pin(ChanRecv(engine_rx)),
                send: Box::pin(ChanSend(engine_tx)),
            }),
            answer: Some(tx),
        }),
    );
    (
        ClientDatagrams {
            to_engine,
            from_engine,
            pool: hub.pool.clone(),
        },
        rx,
    )
}

// ---- engine --------------------------------------------------------------

pub struct Fixture {
    pub hub: Arc<Hub>,
    pub dir: TempDir,
    pub engine: Engine,
}
pub fn options(dir: &TempDir) -> EngineOptions {
    let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    options.config_dir = Some(dir.path().to_path_buf());
    options.rule_set_poll_interval = None;
    options
}
pub fn write_device(opts: &EngineOptions, device: &serde_json::Value) {
    std::fs::create_dir_all(&opts.state_dir).unwrap();
    std::fs::write(opts.state_dir.join("device.jsonc"), device.to_string()).unwrap();
}

fn fake_listener(opts: &EngineOptions) {
    write_device(
        opts,
        &serde_json::json!({"inbounds":[{"type":"fake","name":"in","listen":"L1"}]}),
    );
}

pub fn listener_options(dir: &TempDir) -> EngineOptions {
    let opts = options(dir);
    fake_listener(&opts);
    opts
}

pub async fn start_listening(config: &str) -> Fixture {
    start_with_listener(config, |_| {}).await
}

pub async fn start_with_listener(config: &str, tweak: impl FnOnce(&mut EngineOptions)) -> Fixture {
    start_with(config, |opts| {
        fake_listener(opts);
        tweak(opts)
    })
    .await
}

pub async fn start(config: &str) -> Fixture {
    start_with(config, |_| {}).await
}
pub async fn start_with(config: &str, tweak: impl FnOnce(&mut EngineOptions)) -> Fixture {
    let hub = Hub::new();
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(&dir);
    tweak(&mut opts);
    Fixture::launch(hub, dir, opts, config).await
}
impl Fixture {
    async fn launch(hub: Arc<Hub>, dir: TempDir, opts: EngineOptions, config: &str) -> Self {
        let engine = Engine::start(hub.registry(), opts, config).await.unwrap();
        // A randomly scheduled app update check would add its own connection,
        // traffic and events to the ones the test drives through the fake hub.
        engine.update_power_saving(true);
        Self { hub, dir, engine }
    }
    /// Shuts the engine down, before another starts on the same hub.
    pub async fn stop(&self) {
        self.engine.shutdown();
        self.hub.wait_all_stopped().await;
    }
    /// Restarts on the same state directory, with the same hub.
    pub async fn restart(self, config: &str) -> Fixture {
        self.stop().await;
        let opts = options(&self.dir);
        Self::launch(self.hub, self.dir, opts, config).await
    }
    pub async fn apply(
        &self,
        config: &str,
        policy: Option<rivulet_engine::FlowPolicy>,
    ) -> Result<u64, rivulet_engine::EngineError> {
        self.engine
            .apply(
                self.engine.generation(),
                &rivulet_control::types::ConfigInput::Config(config.into()),
                policy,
                Some("test".into()),
            )
            .await
    }
    pub fn instance(&self, kind: rivulet_core::component::ComponentKind, tag: &str) -> u64 {
        self.engine
            .snapshot()
            .instance_id(&rivulet_config::ComponentId {
                kind,
                tag: Tag::new(tag).unwrap(),
            })
            .unwrap()
    }
    /// An established flow from the inbound listening on `listen`, and the
    /// remote side the outbound opened.
    pub async fn connect(&self, listen: &str, target: Target) -> (DuplexStream, Remote) {
        let (client, remote, _) = self.connect_faulty(listen, target).await;
        (client, remote)
    }
    /// Like [`Self::connect`], with a [`Fault`] for the client connection.
    pub async fn connect_faulty(
        &self,
        listen: &str,
        target: Target,
    ) -> (DuplexStream, Remote, Fault) {
        let (_, sink) = self.hub.sink(listen, None).await;
        let (client, answer, fault) = offer_faulty_stream(&self.hub, &sink, "in", target, None);
        let remote = self.hub.remote().await;
        assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
        (client, remote, fault)
    }
    pub async fn wait_flows(&self, n: usize) {
        tokio::time::timeout(WAIT, async {
            while self.engine.flow_count() != n {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {n} flows, have {}", self.engine.flow_count()));
    }
}

/// The next flow-closed event on a subscription to `FlowClosed`.
pub async fn flow_end(events: &mut rivulet_control::EventSubscription) -> rivulet_control::FlowEnd {
    match tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("no flow-closed event")
    {
        rivulet_control::Update::Event(rivulet_control::Notice {
            event: rivulet_control::Event::FlowClosed(end),
            ..
        }) => end,
        other => panic!("{other:?}"),
    }
}

// ---- DNS -----------------------------------------------------------------

/// A plain DNS server on loopback UDP answering A and AAAA from a table;
/// other names get NXDOMAIN. Counts queries per lowercase name.
pub struct DnsServer {
    pub addr: SocketAddr,
    answers: Arc<Mutex<HashMap<String, Vec<std::net::IpAddr>>>>,
    queries: Arc<Mutex<HashMap<String, usize>>>,
    failing: Arc<AtomicBool>,
}
impl DnsServer {
    pub async fn start() -> Self {
        use rivulet_dns::hickory_proto::{
            op::{Message, ResponseCode},
            rr::{RData, Record, RecordType, rdata},
        };
        let socket = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let addr = socket.local_addr().unwrap();
        let answers: Arc<Mutex<HashMap<String, Vec<std::net::IpAddr>>>> = Arc::default();
        let queries: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
        let failing: Arc<AtomicBool> = Arc::default();
        let (table, seen, fails) = (answers.clone(), queries.clone(), failing.clone());
        tokio::spawn(async move {
            let mut buf = vec![0; 4096];
            loop {
                let Ok((n, peer)) = socket.recv_from(&mut buf).await else {
                    return;
                };
                let Ok(request) = Message::from_vec(&buf[..n]) else {
                    continue;
                };
                let Some(q) = request.queries.first().cloned() else {
                    continue;
                };
                let name = q
                    .name()
                    .to_ascii()
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                *seen.lock().unwrap().entry(name.clone()).or_default() += 1;
                let mut m = Message::response(request.metadata.id, request.metadata.op_code);
                m.metadata.recursion_available = true;
                m.add_query(q.clone());
                match table.lock().unwrap().get(&name) {
                    _ if fails.load(Ordering::Relaxed) => {
                        m.metadata.response_code = ResponseCode::ServFail;
                    }
                    None => m.metadata.response_code = ResponseCode::NXDomain,
                    Some(ips) => {
                        for ip in ips {
                            let data = match (ip, q.query_type()) {
                                (std::net::IpAddr::V4(a), RecordType::A) => RData::A(rdata::A(*a)),
                                (std::net::IpAddr::V6(a), RecordType::AAAA) => {
                                    RData::AAAA(rdata::AAAA(*a))
                                }
                                _ => continue,
                            };
                            m.add_answer(Record::from_rdata(q.name().clone(), 300, data));
                        }
                    }
                }
                let _ = socket.send_to(&m.to_vec().unwrap(), peer).await;
            }
        });
        Self {
            addr,
            answers,
            queries,
            failing,
        }
    }
    /// Has it fail at every name, or work again.
    pub fn fail(&self, failing: bool) {
        self.failing.store(failing, Ordering::Relaxed);
    }
    /// Answers `name` with `ips` from now on.
    pub fn set(&self, name: &str, ips: &[&str]) {
        self.answers.lock().unwrap().insert(
            name.to_owned(),
            ips.iter().map(|s| s.parse().unwrap()).collect(),
        );
    }
    /// Queries received for `name` (every record type).
    pub fn queries(&self, name: &str) -> usize {
        self.queries.lock().unwrap().get(name).copied().unwrap_or(0)
    }
    /// A `udp` server entry for `dns.servers`.
    pub fn entry(&self, tag: &str) -> Value {
        serde_json::json!({
            "type": "udp", "name": tag, "detour":"direct", "server": "127.0.0.1", "port": self.addr.port(),
        })
    }
}

thread_local! {
    /// How long this test's system slept ([`fake_sleep`]); the engines of a
    /// current-thread test read it on the test's thread.
    static SLEPT_NS: std::cell::Cell<i128> = const { std::cell::Cell::new(0) };
}

/// Makes the engine measure sleeps with [`sleep_for`] instead of the
/// system's clocks.
pub fn fake_sleep(opts: &mut EngineOptions) {
    opts.sleep_clock = Some(|| Some(SLEPT_NS.with(std::cell::Cell::get)));
}

/// The system sleeps for `duration` (see [`fake_sleep`]); the platform's
/// wake call follows.
pub fn sleep_for(duration: std::time::Duration) {
    SLEPT_NS.with(|slept| slept.set(slept.get() + duration.as_nanos() as i128));
}
