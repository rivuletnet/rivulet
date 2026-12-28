//! Upgrades without a network change: the running engine hands its listening
//! sockets, TUN interfaces, system changes and runtime state to an engine in
//! a new process, then finishes its flows.
//!
//! The steps, on the old side ([`Engine::begin_handover`]):
//!
//! 1. [`Handover::offer`]: every change is held (the control lock stays
//!    taken until the handover ends), state is saved to disk, and the
//!    descriptors the new engine starts with are described: listening
//!    sockets by inbound tag, TUN interfaces, the change journal's lock.
//!    The new engine starts from them and the state on disk
//!    ([`EngineOptions::inherit`](crate::EngineOptions::inherit)), but
//!    admits nothing yet
//!    ([`EngineOptions::hold_inbounds`](crate::EngineOptions::hold_inbounds)).
//! 2. [`Handover::commit`], once the new engine is ready: this engine stops
//!    admitting (its accept loops end, the sockets stay open), its TUN
//!    stacks read the packets the new engine passes on instead of the
//!    device, and it describes its system changes and the runtime state
//!    (DNS cache, reverse mapping, FakeIP mapping on disk, traffic). The
//!    new engine adopts them ([`Engine::take_over`]) and starts admitting.
//! 3. [`Handover::finish`] once the new engine confirmed: the system
//!    changes are disarmed (dropping them no longer undoes them) and the
//!    engine stops writing state. Its flows go on; the new engine passes
//!    it the packets of its TUN flows until they end ([`Drain`]).
//!
//! [`Handover::resume`] instead, at any point before `finish`, undoes the
//! handover: this engine goes on as before.
//!
//! The descriptors travel in a [`Parcel`] next to a serialized message,
//! over a [`Channel`]; the daemon defines the messages and adds its own
//! sockets (the control socket). Both sides must speak [`VERSION`].
use crate::{
    engine::{Engine, EngineError, Inner},
    telemetry::{LedgerExport, Totals},
    tun::{DeviceSettings, InheritedTun, SystemTickets, TunResource},
    tun_path::{OldFlows, Peer},
};
use rivulet_core::{
    component::{ComponentKind, Handoff, InheritedSockets},
    fd::OwnedFd,
    tag::Tag,
};
use rivulet_dns::{DnsSockets, ExportedAnswer, ExportedName};
use rivulet_netstack::stack::{FlowProtocol, FlowTuple};
use rivulet_transport::Listener;
use rivulet_tun::{DnsHold, EgressTicket, Tun, TunTicket};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashMap,
    fmt, io,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, PoisonError, RwLock, RwLockReadGuard,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::oneshot;

/// Version of the handover: the messages, the descriptors they carry and
/// the state described. Both processes must use the same; an upgrade
/// between versions is refused, not turned into a restart.
/// A receiver must understand persisted capture settings and system proxy
/// entries before adopting the network change journal.
pub const VERSION: u32 = 2;

/// Descriptors sent along with a message, referred to by [`FdRef`].
#[derive(Debug, Default)]
pub struct Parcel {
    fds: Vec<Option<OwnedFd>>,
}

/// Refers to a descriptor in a [`Parcel`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FdRef(u32);

impl Parcel {
    /// An empty parcel.
    pub fn new() -> Self {
        Self::default()
    }
    /// Adds a descriptor.
    pub fn push(&mut self, fd: impl Into<OwnedFd>) -> FdRef {
        self.fds.push(Some(fd.into()));
        FdRef(u32::try_from(self.fds.len() - 1).expect("few descriptors"))
    }
    /// Takes a descriptor out; each can be taken once.
    pub fn take(&mut self, fd: FdRef) -> io::Result<OwnedFd> {
        self.fds
            .get_mut(fd.0 as usize)
            .and_then(Option::take)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("descriptor {} is missing from the message", fd.0),
                )
            })
    }
    /// Number of descriptors, taken or not.
    pub fn len(&self) -> usize {
        self.fds.len()
    }
    /// Whether the parcel has no descriptors.
    pub fn is_empty(&self) -> bool {
        self.fds.is_empty()
    }
}

mod channel;
pub use channel::Channel;

/// A flow the old process carries, as the new one recognises its packets.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OldFlow {
    /// TCP rather than UDP.
    pub tcp: bool,
    /// Where its packets come from.
    pub source: SocketAddr,
    /// Where they go.
    pub destination: SocketAddr,
}

impl From<FlowTuple> for OldFlow {
    fn from(t: FlowTuple) -> Self {
        Self {
            tcp: t.protocol == FlowProtocol::Tcp,
            source: t.source,
            destination: t.destination,
        }
    }
}

impl From<OldFlow> for FlowTuple {
    fn from(f: OldFlow) -> Self {
        Self {
            protocol: if f.tcp {
                FlowProtocol::Tcp
            } else {
                FlowProtocol::Udp
            },
            source: f.source,
            destination: f.destination,
        }
    }
}

/// Bytes the old process's draining flows moved, and flows that finished
/// after commit. Keep the v2 byte counters at the top level: older senders
/// omit the extension and older receivers ignore it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Traffic {
    #[serde(flatten)]
    moved: Totals,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended: Option<Ended>,
}

impl Traffic {
    /// Replaying completed flows can flush timeline batches to disk.
    pub fn has_completions(&self) -> bool {
        self.ended.as_ref().is_some_and(|e| !e.records.is_empty())
    }
}

/// Only the previous process writes this queue. A slow or missing receiver
/// must not hold up connection teardown, or grow the old process indefinitely.
const MAX_ENDED_BYTES: usize = 8 << 20;
const MAX_ENDED_FLOWS: usize = 4096;
/// The kernel's own flows are counted apart, so they cannot take the room of
/// the applications'.
const MAX_ENDED_RIVULET_FLOWS: usize = 1000;

/// Each entry is independently encoded so the byte limit is exact and an
/// unreadable entry never strands the byte counters or other completions.
#[derive(Serialize, Deserialize)]
struct EndedFlow<'a> {
    at_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    atlas: bool,
    flow: Cow<'a, rivulet_control::types::Flow>,
    tags: Cow<'a, [String]>,
    sample: Option<crate::insight::Sample>,
    node_hash: Option<u64>,
}

impl EndedFlow<'_> {
    fn read(line: &str) -> serde_json::Result<Self> {
        let mut record: Self = serde_json::from_str(line)?;
        if record.atlas {
            crate::timeline::restore_product(&mut record.flow.to_mut().service);
            if let Some(sample) = &mut record.sample
                && let crate::insight::Subject::Service(id) = &mut sample.key.subject
                && !id.contains(':')
            {
                *id = Arc::from(format!("atlas:{id}"));
            }
        }
        Ok(record)
    }
}

fn node_hash(inner: &Inner, sample: &crate::insight::Sample) -> Option<u64> {
    let tag = Tag::new(sample.key.outbound.as_deref()?).ok()?;
    inner.snapshot.load().routable(&tag).map(|node| node.hash)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Ended {
    sequence: u64,
    records: Vec<String>,
    dropped: u64,
    #[serde(skip)]
    bytes: usize,
    /// Records of the kernel's own flows among `records`.
    #[serde(skip)]
    rivulet: usize,
}

impl Ended {
    fn push(&mut self, record: serde_json::Result<String>, rivulet: bool) {
        let room = if rivulet {
            self.rivulet < MAX_ENDED_RIVULET_FLOWS
        } else {
            self.records.len() - self.rivulet < MAX_ENDED_FLOWS
        };
        if room
            && let Ok(record) = record
            && record.len() <= MAX_ENDED_BYTES - self.bytes
        {
            self.bytes += record.len();
            self.rivulet += usize::from(rivulet);
            self.records.push(record);
        } else {
            self.dropped += 1;
        }
    }

    fn apply(&self, inner: &Inner, rollback: bool) {
        let mut dropped = self.dropped;
        let mut bytes = 0;
        for line in &self.records {
            let Ok(record) = EndedFlow::read(line) else {
                dropped += 1;
                continue;
            };
            if let Some(mut sample) = record.sample {
                // A reload during draining can reuse the name for another
                // server. Preserve the service count without blaming it.
                if record.node_hash.is_none() || node_hash(inner, &sample) != record.node_hash {
                    sample.key.outbound = None;
                    sample.group = None;
                }
                if sample
                    .failed
                    .is_none_or(|f| usize::from(f) < crate::insight::FAILURE_STAGES.len())
                {
                    inner.insight.record_drained(&sample, record.at_ms);
                } else {
                    dropped += 1;
                }
            }
            inner.timeline.flow(&record.flow, &record.tags);
            // A large report can outrun the timeline's bounded writer.
            bytes += line.len();
            if bytes >= crate::timeline::BATCH_BYTES {
                if let Err(e) = inner.timeline.flush(inner.now_ms()) {
                    inner.save_failed(rivulet_control::StateStore::Timeline, e);
                }
                bytes = 0;
            }
            // The previous process has already kept its own in-memory copy.
            if !rollback {
                inner.recent.restored(crate::flows::RecentFlow {
                    flow: record.flow.into_owned(),
                    tags: record.tags.into_owned(),
                    facts: None,
                });
            }
        }
        if dropped != 0 {
            inner.save_failed(
                rivulet_control::StateStore::Insight,
                format!("handover lost {dropped} flow records"),
            );
        }
    }
}

/// The read guard spans removal from the flow table through recording.
/// Commit and the last drain report thus cannot split, miss or double
/// count a completion, even if the table has just become empty.
#[derive(Default)]
pub(crate) struct Completions {
    queue: RwLock<Option<Mutex<Ended>>>,
    received: AtomicU64,
}

pub(crate) struct Completion<'a>(RwLockReadGuard<'a, Option<Mutex<Ended>>>);

impl Completions {
    pub(crate) fn enter(&self) -> Completion<'_> {
        Completion(self.queue.read().unwrap())
    }

    /// A flow leaves the active table before it records insight and timeline
    /// data. Wait for those synchronous records before the final save.
    pub(crate) fn finish_pending(&self) {
        drop(self.queue.write().unwrap());
    }

    fn start(&self) {
        *self.queue.write().unwrap() = Some(Mutex::new(Ended {
            sequence: 1,
            ..Ended::default()
        }));
    }

    fn report(&self) -> Option<Ended> {
        let mut queue = self.queue.write().unwrap();
        let pending = queue.as_mut()?.get_mut().unwrap();
        let next = Ended {
            sequence: pending.sequence + 1,
            ..Ended::default()
        };
        Some(std::mem::replace(pending, next))
    }

    fn resume(&self, inner: &Inner) {
        let pending = self.queue.write().unwrap().take();
        if let Some(pending) = pending {
            pending.into_inner().unwrap().apply(inner, true);
        }
    }
}

impl Completion<'_> {
    pub(crate) fn record(
        self,
        inner: &Inner,
        entry: &crate::flows::FlowEntry,
        mut record: crate::flows::RecentFlow,
        sample: Option<crate::insight::Sample>,
    ) {
        let now = inner.now_ms();
        // A closure on a five-minute boundary must be retrievable in the
        // same half-open interval as its insight sample, even on handover.
        record.flow.ended_ms = Some(now);
        record.flow.destination_family = sample
            .as_ref()
            .filter(|s| !s.kernel)
            .and_then(|s| s.key.family.wire());
        inner.recent.admit_curve(&mut record.flow);
        if let Some(pending) = self.0.as_ref() {
            let line = serde_json::to_string(&EndedFlow {
                at_ms: now,
                atlas: false,
                flow: Cow::Borrowed(&record.flow),
                tags: Cow::Borrowed(&record.tags),
                node_hash: sample.as_ref().and_then(|s| node_hash(inner, s)),
                sample,
            });
            pending
                .lock()
                .unwrap()
                .push(line, crate::flows::is_rivulet(&record.flow));
        } else {
            if let Some(sample) = sample {
                inner.insight.record(&sample, now);
            }
            inner.timeline.flow(&record.flow, &record.tags);
        }
        inner.recent.finish(entry, record, now);
    }
}

/// The descriptors and facts the new engine starts with.
#[derive(Debug, Serialize, Deserialize)]
pub struct EngineOffer {
    inbounds: Vec<InboundOffer>,
    #[cfg(unix)]
    journal: Option<FdRef>,
    /// What the old engine recorded of the system resolver: Rivulet's
    /// addresses and the servers before.
    system_resolver: Option<(Vec<IpAddr>, Vec<SocketAddr>)>,
    started_at_ms: u64,
    #[serde(default)]
    resumed_at_ms: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct InboundOffer {
    tag: Tag,
    #[serde(flatten)]
    resource: ResourceOffer,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "resource", rename_all = "snake_case")]
enum ResourceOffer {
    /// A TCP listening socket.
    Listener { configured: SocketAddr, tcp: FdRef },
    /// A DNS inbound's UDP socket and TCP listener.
    Dns {
        configured: SocketAddr,
        udp: FdRef,
        tcp: FdRef,
    },
    /// A TUN interface.
    Tun {
        device: DeviceSettings,
        ticket: TunTicket,
        queues: Vec<FdRef>,
        /// Where the new engine passes on the old flows' packets.
        peer: FdRef,
        #[cfg(windows)]
        token: [u8; 16],
    },
}

/// What the new engine adopts once the old one stopped admitting.
#[derive(Debug, Serialize, Deserialize)]
pub struct EngineCommit {
    tuns: Vec<TunCommit>,
    egress: Option<EgressTicket>,
    flows: Vec<OldFlow>,
    dns_cache: Vec<ExportedAnswer>,
    reverse: Vec<ExportedName>,
    ledger: LedgerExport,
    rejected: u64,
    #[serde(default)]
    reclaimed: u64,
    dropped: u64,
    retried: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct TunCommit {
    tag: Tag,
    system: SystemTickets,
    /// The strict routing ownership descriptor (nftables socket on Linux,
    /// machine-wide lock on macOS).
    table: Option<FdRef>,
}

#[cfg(unix)]
pub(crate) type JournalLock = OwnedFd;
#[cfg(windows)]
pub(crate) struct JournalLock;

/// What an engine started from an [`EngineOffer`] inherits, for
/// [`EngineOptions::inherit`](crate::EngineOptions::inherit).
pub struct Inheritance {
    pub(crate) journal: Option<JournalLock>,
    pub(crate) inbounds: HashMap<Tag, Handoff>,
    pub(crate) system_resolver: Option<(Vec<IpAddr>, Vec<SocketAddr>)>,
    pub(crate) old: Arc<OldFlows>,
    pub(crate) started_at_ms: u64,
    pub(crate) resumed_at_ms: u64,
}

impl fmt::Debug for Inheritance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inheritance")
            .field("inbounds", &self.inbounds.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Inheritance {
    /// Takes the descriptors `offer` refers to out of `parcel`.
    pub fn from_offer(offer: EngineOffer, parcel: &mut Parcel) -> io::Result<Self> {
        let old = Arc::new(OldFlows::default());
        let mut inbounds: HashMap<Tag, Handoff> = HashMap::new();
        for inbound in offer.inbounds {
            let handoff: Handoff = match inbound.resource {
                ResourceOffer::Listener { configured, tcp } => {
                    let sockets = InheritedSockets::default();
                    *sockets.tcp.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some((configured, parcel.take(tcp)?.into()));
                    Arc::new(sockets)
                }
                ResourceOffer::Dns {
                    configured,
                    udp,
                    tcp,
                } => {
                    let sockets = InheritedSockets::default();
                    *sockets.udp.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some((configured, parcel.take(udp)?.into()));
                    *sockets.tcp.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some((configured, parcel.take(tcp)?.into()));
                    Arc::new(sockets)
                }
                ResourceOffer::Tun {
                    device,
                    ticket,
                    queues,
                    peer,
                    #[cfg(windows)]
                    token,
                } => {
                    let fds = queues
                        .into_iter()
                        .map(|q| parcel.take(q))
                        .collect::<io::Result<Vec<_>>>()?;
                    let tun = Tun::adopt(&ticket, fds).map_err(io::Error::other)?;
                    #[cfg(unix)]
                    let peer = Peer::adopt(parcel.take(peer)?)?;
                    #[cfg(windows)]
                    let peer = Peer::adopt(parcel.take(peer)?, token)?;
                    Arc::new(InheritedTun {
                        device,
                        tun,
                        peer: Arc::new(peer),
                        old: old.clone(),
                    })
                }
            };
            inbounds.insert(inbound.tag, handoff);
        }
        Ok(Self {
            #[cfg(windows)]
            journal: Some(JournalLock),
            #[cfg(unix)]
            journal: offer.journal.map(|j| parcel.take(j)).transpose()?,
            inbounds,
            system_resolver: offer.system_resolver,
            old,
            started_at_ms: offer.started_at_ms,
            resumed_at_ms: offer.resumed_at_ms,
        })
    }
}

/// Holds an [`Inheritance`] for [`EngineOptions`](crate::EngineOptions),
/// which is cloned; the engine takes it once.
#[derive(Clone, Default)]
pub struct InheritanceSlot(Arc<Mutex<Option<Inheritance>>>);

impl InheritanceSlot {
    /// A slot holding `inheritance`.
    pub fn new(inheritance: Inheritance) -> Self {
        Self(Arc::new(Mutex::new(Some(inheritance))))
    }
    pub(crate) fn take(&self) -> Option<Inheritance> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl fmt::Debug for InheritanceSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("InheritanceSlot").finish_non_exhaustive()
    }
}

/// An engine handing over to a new process; see the module documentation.
/// Dropping it without [`Handover::finish`] resumes, as
/// [`Handover::resume`] does.
pub struct Handover {
    engine: Engine,
    /// Releases the control lock when dropped.
    _hold: oneshot::Sender<()>,
    tuns: Vec<(Tag, Arc<TunResource>)>,
    committed: bool,
    detached: bool,
    finished: bool,
    /// The traffic totals handed over at the commit.
    reported: Totals,
}

impl fmt::Debug for Handover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handover")
            .field("committed", &self.committed)
            .finish_non_exhaustive()
    }
}

/// The old engine after [`Handover::finish`]: its flows finish while the
/// new engine admits everything new.
#[derive(Clone)]
pub struct Drain {
    engine: Engine,
    tuns: Vec<Arc<TunResource>>,
    /// Traffic already reported to the new engine.
    reported: Arc<Mutex<Totals>>,
}

impl fmt::Debug for Drain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Drain").finish_non_exhaustive()
    }
}

impl Engine {
    /// The previous process still owns flows or has a final report pending.
    pub fn following_previous(&self) -> bool {
        self.inner.previous.lock().unwrap().is_some()
    }

    /// Begins handing over to a new process. Every change waits until the
    /// handover ends (the control lock is held); the state is saved to
    /// disk so the new engine starts from it.
    pub async fn begin_handover(&self) -> Result<Handover, EngineError> {
        if self.following_previous() {
            return Err(EngineError::InvalidRequest(
                "the previous process is still draining".into(),
            ));
        }
        let (locked_tx, locked_rx) = oneshot::channel();
        let (hold, released) = oneshot::channel::<()>();
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ctl = engine.inner.control.lock().await;
            // The next process knows nothing of a connection made since.
            engine.settle_change(&mut ctl).await;
            let _ = locked_tx.send(());
            let _ = released.await;
        });
        locked_rx
            .await
            .map_err(|_| EngineError::InvalidRequest("the engine is shutting down".into()))?;
        let inner = &self.inner;
        if !inner.accepting.load(Ordering::SeqCst) {
            return Err(EngineError::InvalidRequest(
                "the engine is shutting down".into(),
            ));
        }
        inner.end_redemption(None);
        inner.persist_state();
        inner.save_traffic();
        inner.persist_latency_now();
        if let Err(e) = inner.env.network.fakeip.save() {
            inner.save_failed(rivulet_control::StateStore::FakeipMapping, e);
        }
        let tuns = inner
            .snapshot
            .load()
            .components
            .iter()
            .filter(|(id, _)| id.kind == ComponentKind::Inbound)
            .filter_map(|(id, instance)| {
                let resource = instance.inbound()?.handoff()?;
                let tun = resource.downcast::<TunResource>().ok()?;
                Some((id.tag.clone(), tun))
            })
            .collect();
        Ok(Handover {
            engine: self.clone(),
            _hold: hold,
            tuns,
            committed: false,
            detached: false,
            finished: false,
            reported: Totals::default(),
        })
    }

    /// Adopts what the old engine described when it stopped admitting,
    /// then starts admitting. For an engine started with
    /// [`EngineOptions::inherit`](crate::EngineOptions::inherit) and
    /// [`EngineOptions::hold_inbounds`](crate::EngineOptions::hold_inbounds).
    /// Returns once the TUN inbounds took over the system changes (at most
    /// a few seconds), so the old process can let go of its own (macOS: its
    /// DNS key) without a gap.
    pub async fn take_over(&self, commit: EngineCommit, parcel: &mut Parcel) -> Result<(), String> {
        let inner = &self.inner;
        inner.env.network.take_over(commit.egress)?;
        let snapshot = inner.snapshot.load_full();
        let mut tables = Vec::new();
        let mut adopted = Vec::new();
        for tun in commit.tuns {
            let table = tun
                .table
                .map(|t| parcel.take(t))
                .transpose()
                .map_err(|e| e.to_string())?;
            tables.push((tun.tag, tun.system, table));
        }
        for (tag, system, table) in tables {
            let resource = snapshot
                .components
                .iter()
                .find(|(id, _)| id.kind == ComponentKind::Inbound && id.tag == tag)
                .and_then(|(_, instance)| instance.inbound()?.handoff())
                .and_then(|r| r.downcast::<TunResource>().ok());
            match resource {
                Some(resource) => {
                    resource.take_over(system, table, &inner.env.network)?;
                    adopted.push(resource);
                }
                None => inner.publish(rivulet_control::Event::Lifecycle(
                    rivulet_control::Lifecycle::HandoverTunMissing {
                        inbound: tag.to_string(),
                    },
                )),
            }
        }
        if let Some(old) = &inner.old_flows {
            old.set(commit.flows.into_iter().map(FlowTuple::from));
        }
        inner.env.dns_cache.import(commit.dns_cache);
        inner.env.reverse.import(commit.reverse);
        inner.ledger.import(commit.ledger);
        if let Some(warning) = inner.env.rule_hits.attach() {
            inner.publish(rivulet_control::Event::StateProblem(warning));
        }
        if let Some(warning) = inner.insight.attach() {
            inner.publish(rivulet_control::Event::StateProblem(warning));
        }
        if let Some(warning) = inner.timeline.attach() {
            inner.publish(rivulet_control::Event::StateProblem(warning));
        }
        // The states saved by the old process, judged against now.
        inner.insight.tick(inner.now_ms());
        inner.rejected.fetch_add(commit.rejected, Ordering::Relaxed);
        inner
            .reclaimed
            .fetch_add(commit.reclaimed, Ordering::Relaxed);
        inner.dropped.fetch_add(commit.dropped, Ordering::Relaxed);
        inner.retried.fetch_add(commit.retried, Ordering::Relaxed);
        if let Err(e) = inner.env.network.fakeip.reload() {
            inner.publish(rivulet_control::Event::StateProblem(
                rivulet_control::StateProblem::unreadable(
                    rivulet_control::StateStore::FakeipMapping,
                    e,
                ),
            ));
        }
        self.start_inbounds();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !adopted.iter().all(|r| r.is_applied()) {
            if tokio::time::Instant::now() >= deadline {
                return Err("the TUN inbounds did not take over the system changes in time".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        #[cfg(windows)]
        for resource in adopted {
            resource.prepare_session()?;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn windows_tuns(&self) -> Vec<Arc<TunResource>> {
        self.inner
            .snapshot
            .load()
            .components
            .values()
            .filter_map(|instance| {
                instance
                    .inbound()?
                    .handoff()?
                    .downcast::<TunResource>()
                    .ok()
            })
            .collect()
    }

    /// Starts the Windows sessions once the old kernel has released them.
    #[cfg(windows)]
    pub fn start_sessions(&self) -> Result<(), String> {
        for tun in self.windows_tuns() {
            tun.switch_in()?;
        }
        Ok(())
    }

    /// The flows the old engine still carries changed.
    pub fn old_flows(&self, flows: Vec<OldFlow>) {
        if let Some(old) = &self.inner.old_flows {
            old.set(flows.into_iter().map(FlowTuple::from));
        }
    }

    /// The old engine's draining flows moved this much.
    pub fn old_traffic(&self, traffic: &Traffic) {
        if let Some(ended) = &traffic.ended {
            // One ordered socket per handover. Ignore a duplicate report
            // in its entirety, including its incremental traffic counters.
            if self
                .inner
                .completions
                .received
                .fetch_max(ended.sequence, Ordering::Relaxed)
                >= ended.sequence
            {
                return;
            }
            ended.apply(&self.inner, false);
        }
        self.inner.ledger.absorb(&traffic.moved);
    }

    /// The old engine is gone: nothing is passed on any more.
    pub fn old_gone(&self) {
        if let Some(old) = &self.inner.old_flows {
            old.clear();
        }
        #[cfg(windows)]
        for tun in self.windows_tuns() {
            tun.end_replies();
        }
        self.set_previous_process(None);
    }

    /// How many flows the old engine still carries through TUN, and how
    /// many of their packets were passed on.
    pub fn old_flow_count(&self) -> Option<(usize, u64)> {
        self.inner
            .old_flows
            .as_ref()
            .map(|o| (o.len(), o.passed.load(Ordering::Relaxed)))
    }
}

impl Handover {
    /// Describes the descriptors the new engine starts with, adding them
    /// to `parcel`.
    pub fn offer(&self, parcel: &mut Parcel) -> io::Result<EngineOffer> {
        let inner = &self.engine.inner;
        let mut inbounds = Vec::new();
        for (id, instance) in &inner.snapshot.load().components {
            if id.kind != ComponentKind::Inbound {
                continue;
            }
            let Some(resource) = instance.inbound().and_then(|i| i.handoff()) else {
                continue;
            };
            let offer = if let Ok(listener) = Arc::clone(&resource).downcast::<Listener>() {
                let Some(socket) = listener.duplicate()? else {
                    continue;
                };
                ResourceOffer::Listener {
                    configured: listener.configured_addr(),
                    tcp: parcel.push(OwnedFd::from(socket)),
                }
            } else if let Ok(sockets) = Arc::clone(&resource).downcast::<DnsSockets>() {
                let Some((udp, tcp)) = sockets.duplicate()? else {
                    continue;
                };
                ResourceOffer::Dns {
                    configured: sockets.configured_addr(),
                    udp: parcel.push(OwnedFd::from(udp)),
                    tcp: parcel.push(OwnedFd::from(tcp)),
                }
            } else if let Ok(tun) = resource.downcast::<TunResource>() {
                let offer = tun.hand_over()?;
                ResourceOffer::Tun {
                    device: offer.device,
                    ticket: offer.ticket,
                    queues: offer.fds.into_iter().map(|fd| parcel.push(fd)).collect(),
                    #[cfg(windows)]
                    token: offer.peer.token,
                    peer: parcel.push(OwnedFd::from(offer.peer)),
                }
            } else {
                // Tailscale: one node identity cannot be in two processes.
                continue;
            };
            inbounds.push(InboundOffer {
                tag: id.tag.clone(),
                resource: offer,
            });
        }
        #[cfg(windows)]
        inner.env.network.journal().map_err(io::Error::other)?;
        #[cfg(unix)]
        let journal = match inner.env.network.journal_lock() {
            Some(lock) => Some(parcel.push(lock?)),
            None => None,
        };
        Ok(EngineOffer {
            inbounds,
            #[cfg(unix)]
            journal,
            system_resolver: crate::network::SYSTEM_SOURCE.recorded(),
            started_at_ms: inner.started_at_ms,
            resumed_at_ms: inner.resumed_at_ms.load(Ordering::Relaxed),
        })
    }

    /// The new engine is ready: stops admitting, switches the TUN stacks
    /// to the packets the new engine passes on, and describes the system
    /// changes and runtime state, adding descriptors to `parcel`. On
    /// failure, call [`Handover::resume`].
    pub fn commit(&mut self, parcel: &mut Parcel) -> Result<EngineCommit, String> {
        let inner = &self.engine.inner;
        self.committed = true;
        inner.retire(true);
        inner.pause_admission();
        inner.env.network.freeze(true);
        let mut tuns = Vec::new();
        let mut flows = Vec::new();
        for (tag, tun) in &self.tuns {
            let (system, table, tun_flows) = tun.begin_drain()?;
            tuns.push(TunCommit {
                tag: tag.clone(),
                system,
                table: table.map(|t| parcel.push(t)),
            });
            flows.extend(tun_flows.into_iter().map(OldFlow::from));
        }
        if let Err(e) = inner.env.network.fakeip.detach() {
            inner.save_failed(rivulet_control::StateStore::FakeipMapping, e);
        }
        let ledger = inner.ledger.export(&inner.flows);
        self.reported = ledger.totals().clone();
        // Switch both sinks together, before either takes its final snapshot.
        inner.completions.start();
        self.detached = true;
        if let Err(e) = inner.insight.detach(inner.now_ms()) {
            inner.save_failed(rivulet_control::StateStore::Insight, e);
        }
        if let Err(e) = inner.env.rule_hits.detach(crate::layers::now_ms()) {
            inner.save_failed(rivulet_control::StateStore::RuleHits, e);
        }
        if let Err(e) = inner.timeline.detach(inner.now_ms()) {
            inner.save_failed(rivulet_control::StateStore::Timeline, e);
        }
        Ok(EngineCommit {
            tuns,
            egress: inner.env.network.egress_ticket(),
            flows,
            dns_cache: inner.env.dns_cache.export(),
            reverse: inner.env.reverse.export(),
            ledger,
            rejected: inner.rejected.load(Ordering::Relaxed),
            reclaimed: inner.reclaimed.load(Ordering::Relaxed),
            dropped: inner.dropped.load(Ordering::Relaxed),
            retried: inner.retried.load(Ordering::Relaxed),
        })
    }

    /// Protects the route prefixes, then releases the exclusive sessions.
    #[cfg(windows)]
    pub fn release_sessions(&self) -> Result<(), String> {
        for (_, tun) in &self.tuns {
            tun.switch_out()?;
        }
        Ok(())
    }

    /// Undoes the handover: the engine goes on as before.
    pub fn resume(mut self) {
        self.undo();
    }

    fn undo(&mut self) {
        if self.finished || !self.committed {
            return;
        }
        self.committed = false;
        let inner = &self.engine.inner;
        for (_, tun) in &self.tuns {
            tun.resume();
        }
        inner.env.network.freeze(false);
        inner.env.network.fakeip.reattach();
        if self.detached {
            if let Some(warning) = inner.insight.attach() {
                inner.publish(rivulet_control::Event::StateProblem(warning));
            }
            if let Some(warning) = inner.timeline.attach() {
                inner.publish(rivulet_control::Event::StateProblem(warning));
            }
            inner.env.rule_hits.resume();
            inner.completions.resume(inner);
            inner.insight.tick(inner.now_ms());
        }
        inner.retire(false);
        inner.resume_admission();
        inner.publish(rivulet_control::Event::Lifecycle(
            rivulet_control::Lifecycle::UpgradeResumed,
        ));
    }

    /// The new engine adopted everything: the system changes are disarmed,
    /// the old DNS setting is let go (macOS: the new process has its own
    /// key already), and the engine only finishes its flows.
    pub fn finish(mut self) -> Drain {
        self.finished = true;
        let inner = &self.engine.inner;
        let holds: Vec<DnsHold> = self.tuns.iter().filter_map(|(_, t)| t.disarm()).collect();
        inner.env.network.disarm();
        drop(holds);
        // Endpoints (Tailscale) cannot share their node identity with the
        // new process: their flows end now.
        inner.stop_endpoints();
        // Pings and other IP protocols keep no state worth finishing here:
        // the new process takes their next packets as new conversations.
        inner
            .flows
            .cancel(rivulet_control::FlowEndReason::Shutdown, |f| {
                matches!(
                    f.network,
                    rivulet_control::types::Network::Icmp | rivulet_control::types::Network::Ip
                )
            });
        Drain {
            engine: self.engine.clone(),
            tuns: self.tuns.iter().map(|(_, t)| t.clone()).collect(),
            reported: Arc::new(Mutex::new(std::mem::take(&mut self.reported))),
        }
    }
}

impl Drop for Handover {
    fn drop(&mut self) {
        self.undo();
    }
}

impl Drain {
    /// The engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The TUN flows still here, for the new engine to pass on.
    pub fn tun_flows(&self) -> Vec<OldFlow> {
        let mut flows: Vec<OldFlow> = self
            .tuns
            .iter()
            .flat_map(|t| t.drained_flows())
            .map(OldFlow::from)
            .collect();
        flows.sort_by_key(|f| (f.tcp, f.source, f.destination));
        flows
    }

    /// Interrupts remaining flows at the drain deadline, while their
    /// completions can still reach the new process.
    pub fn close_flows(&self) {
        self.engine
            .inner
            .flows
            .cancel(rivulet_control::FlowEndReason::Shutdown, |_| true);
    }

    /// Bytes moved since the last call (or the handover), for the new
    /// engine's traffic accounting.
    pub fn traffic(&self) -> Traffic {
        let inner = &self.engine.inner;
        let (now, _) = inner.ledger.totals(&inner.flows);
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        let delta = now.minus(&reported);
        *reported = now;
        Traffic {
            moved: delta,
            ended: inner.completions.report(),
        }
    }
}

impl Inner {
    /// Stops admission without closing the listening sockets, which the new
    /// process shares.
    fn pause_admission(&self) {
        self.accepting.store(false, Ordering::SeqCst);
        let runs: Vec<_> = self.inbound_runs.lock().unwrap().drain().collect();
        for (_, run) in runs {
            run.abort();
        }
        self.statuses.lock().unwrap().clear();
    }

    /// Admits again after a failed handover.
    fn resume_admission(&self) {
        self.accepting.store(true, Ordering::SeqCst);
        for instance in self.snapshot.load_full().components.values() {
            self.start_inbound(instance);
        }
    }

    /// Stops the endpoints for good.
    fn stop_endpoints(&self) {
        for (id, instance) in &self.snapshot.load().components {
            if id.kind == ComponentKind::Endpoint
                && let Some(endpoint) = instance.inbound()
            {
                endpoint.stop_listening();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_is_compatible_in_both_directions_with_the_previous_v2_shape() {
        let mut moved = Totals::default();
        moved.total.uploaded_bytes = 23;
        let old: Traffic = serde_json::from_value(serde_json::to_value(&moved).unwrap()).unwrap();
        assert_eq!(old.moved, moved);
        assert!(old.ended.is_none());
        let new = Traffic {
            moved: moved.clone(),
            ended: Some(Ended {
                sequence: 1,
                records: vec!["record".into()],
                ..Default::default()
            }),
        };
        let read_by_old: Totals =
            serde_json::from_value(serde_json::to_value(new).unwrap()).unwrap();
        assert_eq!(read_by_old, moved);
    }

    #[test]
    fn old_drain_records_keep_flow_and_sample_together() {
        let mut line = serde_json::json!({
            "at_ms": 10, "tags": [],
            "flow": {
                "id": 1, "generation": 1, "inbound": "in", "source": "127.0.0.1:1",
                "destination": "192.0.2.1:443", "network": "tcp", "domain": "www.google.com",
                "service": "google", "route": {"outbound":"direct","reason":"", "selectors":[]},
                "state": "closed", "started_ms": 1, "ended_ms": 10, "end": {"reason": "completed"}
            },
            "sample":{"key":{"network":"net","subject":{"Service":"google"},"family":"V4","transport":"Tcp"},
                "up":1,"down":10,"values":[null,null,null,null,null,null]}
        });
        for expected in ["google", "atlas:google"] {
            let record = EndedFlow::read(&line.to_string()).unwrap();
            assert_eq!(record.flow.service.as_deref(), Some(expected));
            assert_eq!(
                record.sample.unwrap().key.subject.name().map(AsRef::as_ref),
                Some(expected)
            );
            line["atlas"] = true.into();
        }
    }

    #[tokio::test]
    async fn drained_subjects_link_history_to_recent_and_persisted_flows() {
        use rivulet_control::{
            Handler,
            methods::{Reply, Request},
            types::{FlowScope, InsightHistoryQuery, InsightServicesQuery},
        };
        use serde_json::json;

        const NOW: u64 = 1_800_000_000_100;
        let dir = tempfile::tempdir().unwrap();
        let mut options =
            crate::EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.clock = Some(crate::Clock(Arc::new(|| NOW)));
        let engine = Engine::start(
            crate::Registry::new(),
            options,
            r#"{"nodes":[{"type":"direct","name":"a"}],"final":"a"}"#,
        )
        .await
        .unwrap();
        // The old service can have a completely unrelated registrable domain.
        let cases = [
            (1, None, "example.com", "example.com"),
            (2, Some("example.com"), "other.org", "service:example.com"),
            (
                3,
                Some("service:example.com"),
                "other.org",
                "service:service:example.com",
            ),
            (4, None, "other.org", "other.org"),
            (5, Some("youtube"), "other.org", "youtube"),
            (6, Some("atlas:foo.bar"), "other.org", "atlas:foo.bar"),
        ];
        let mut batch = Ended::default();
        for (id, service, domain, _) in cases {
            let subject = match service {
                Some(s) => json!({"Service": s}),
                None => json!({"Domain": domain}),
            };
            let mut line = json!({
                "at_ms": NOW, "tags": [],
                "flow": {
                    "id": id, "generation": 1, "inbound": "in", "source": "127.0.0.1:1",
                    "destination": "192.0.2.1:443", "network": "tcp", "network_id": "net",
                    "domain": format!("www.{domain}"), "registrable_domain": domain, "service": service,
                    "route": {"outbound":"a","reason":"", "selectors":[]},
                    "state": "closed", "started_ms": NOW - 1, "ended_ms": NOW, "end": {"reason": "completed"}
                },
                "sample":{"key":{"network":"net","subject":subject,"family":"V4","transport":"Tcp"},
                    "up":id,"down":10,"values":[null,null,null,null,null,null]}
            });
            batch.push(serde_json::to_string(&line), false);
            // Rejections are memory-only and never contribute to the aggregate.
            let flow = &mut line["flow"];
            flow["state"] = json!("rejected");
            flow["end"] = json!(null);
            flow["rejection"] = json!({"cause":"rule", "method":"default", "reason":"test"});
            engine.inner.recent.rejected(crate::flows::RecentFlow {
                flow: serde_json::from_value(flow.take()).unwrap(),
                tags: vec![],
                facts: None,
            });
        }
        batch.apply(&engine.inner, false);
        engine.inner.timeline.close(NOW).unwrap();
        let request = Request::InsightServicesMethod(InsightServicesQuery {
            network: Some("net".into()),
        });
        let Reply::InsightServicesMethod(report) = engine.handle(request).await.unwrap() else {
            panic!()
        };
        assert_eq!(report.rows.len(), cases.len());
        assert!(
            report.activity.is_empty(),
            "drain history cannot establish activity"
        );
        let list = async |scope, since: Option<u64>, service: Option<&str>| {
            let page = serde_json::from_value(json!({
                "scope": scope, "since_ms": since, "filter": {"service": service, "network_id":"net"}
            }))
            .unwrap();
            let Reply::FlowsList(list) = engine.handle(Request::FlowsList(page)).await.unwrap()
            else {
                panic!()
            };
            assert_eq!(list.total, list.flows.len() as u64);
            list.flows
        };
        for (id, raw, domain, expected) in cases {
            let row = report
                .rows
                .iter()
                .find(|r| r.counts.uploaded_bytes == id)
                .unwrap();
            let service = row.key.name.as_deref();
            assert_eq!(service, Some(expected));
            let request = Request::InsightHistoryMethod(InsightHistoryQuery {
                network: report.network.clone(),
                service: row.key.name.clone(),
                ..Default::default()
            });
            let Reply::InsightHistoryMethod(history) = engine.handle(request).await.unwrap() else {
                panic!()
            };
            let point = &history.series[0].points[0];
            assert_eq!(point.counts, row.counts);
            // A start earlier than the oldest in-memory flow forces a timeline read.
            for (scope, since) in [
                (FlowScope::Closed, None),
                (FlowScope::Rejected, None),
                (FlowScope::Closed, Some(point.start_ms)),
            ] {
                let flows = list(scope, since, service).await;
                assert_eq!(
                    flows.iter().map(|f| f.id).collect::<Vec<_>>(),
                    [id],
                    "{scope:?} {since:?} {expected}"
                );
                let all = list(scope, since, None).await;
                let unfiltered = all.iter().find(|f| f.id == id).unwrap();
                for flow in [&flows[0], unfiltered] {
                    assert_eq!(
                        flow.state == rivulet_control::types::FlowState::Rejected,
                        scope == FlowScope::Rejected
                    );
                    assert_eq!(flow.registrable_domain.as_deref(), Some(domain));
                    assert_eq!(flow.service.as_deref(), raw.map(|_| expected));
                    assert_eq!(
                        flow.service
                            .as_deref()
                            .or(flow.registrable_domain.as_deref()),
                        service
                    );
                }
            }
        }

        // The wire selector must never be written back to either archive.
        let export = engine.inner.insight.export(None, NOW).unwrap();
        let entries = &export.current.unwrap().slots[0].entries;
        let (lines, warnings) = engine.inner.timeline.read(NOW, NOW + 1);
        assert!(warnings.is_empty());
        for (id, service, domain, _) in cases {
            let entry = entries
                .iter()
                .find(|e| e.counts.uploaded_bytes == id)
                .unwrap();
            assert_eq!(entry.key.name.as_deref(), Some(service.unwrap_or(domain)));
            assert!(lines.iter().any(
                |line| matches!(line, crate::timeline::Line::Flow { flow, .. }
                if flow.id == id && flow.service.as_deref() == service)
            ));
        }
        engine.shutdown();
    }

    #[tokio::test]
    async fn handed_over_flows_keep_their_origin_and_target() {
        use rivulet_control::types::{FlowFilter, FlowScope};
        use serde_json::json;

        const NOW: u64 = 1_800_000_000_100;
        let dir = tempfile::tempdir().unwrap();
        let mut options =
            crate::EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.clock = Some(crate::Clock(Arc::new(|| NOW)));
        let engine = Engine::start(
            crate::Registry::new(),
            options,
            r#"{"nodes":[{"type":"direct","name":"a"}],"final":"a"}"#,
        )
        .await
        .unwrap();
        let ends = [
            (
                json!({"kind": "app", "key": "com.google.Chrome"}),
                json!({"kind": "domain", "key": "githubusercontent.com", "host": "camo.githubusercontent.com"}),
                None,
            ),
            (
                json!({"kind": "rivulet", "key": "endpoints"}),
                json!({"kind": "address", "key": "192.0.2.9", "host": "192.0.2.9"}),
                Some(json!({"key": "endpoints.ts.peer_route", "class": "peer_udp"})),
            ),
        ];
        let mut batch = Ended::default();
        for (id, (origin, target, kernel)) in ends.iter().enumerate() {
            let flow = json!({
                "id": id, "generation": 1, "inbound": "in", "source": "127.0.0.1:1",
                "destination": "192.0.2.9:443", "network": "tcp", "network_id": "net",
                "origin": origin, "target": target,
                "route": {"outbound": "a", "reason": "", "selectors": [], "kernel": kernel},
                "state": "closed", "started_ms": NOW - 1, "ended_ms": NOW,
                "end": {"reason": "completed"},
            });
            let line =
                json!({"at_ms": NOW, "tags": [], "flow": flow, "sample": null, "node_hash": null});
            batch.push(serde_json::to_string(&line), kernel.is_some());
        }
        batch.apply(&engine.inner, false);
        engine.inner.timeline.close(NOW).unwrap();
        let kept = engine
            .inner
            .recent
            .filtered(FlowScope::Closed, &FlowFilter::default());
        let (lines, _) = engine.inner.timeline.read(NOW - 1, NOW + 1);
        assert_eq!(kept.len(), ends.len());
        assert_eq!(lines.len(), ends.len());
        for (origin, target, _) in &ends {
            let origin = serde_json::from_value(origin.clone()).unwrap();
            let target = serde_json::from_value(target.clone()).unwrap();
            assert!(
                kept.iter()
                    .any(|f| f.origin.as_ref() == Some(&origin)
                        && f.target.as_ref() == Some(&target))
            );
            assert!(
                lines
                    .iter()
                    .any(|l| matches!(l, crate::timeline::Line::Flow { flow, .. }
                if flow.origin.as_ref() == Some(&origin) && flow.target.as_ref() == Some(&target)))
            );
        }
        engine.shutdown();
    }

    #[test]
    fn a_stalled_drain_is_bounded_and_reports_overflow_once() {
        let output = Completions::default();
        output.start();
        {
            let slot = output.enter();
            let mut batch = slot.0.as_ref().unwrap().lock().unwrap();
            batch.push(Ok("x".repeat(MAX_ENDED_BYTES + 1)), false);
            for _ in 0..=MAX_ENDED_FLOWS {
                batch.push(Ok("record".into()), false);
            }
            // The kernel's own flows have room of their own.
            for _ in 0..=MAX_ENDED_RIVULET_FLOWS {
                batch.push(Ok("kernel".into()), true);
            }
        }
        let first = output.report().unwrap();
        assert_eq!(
            first.records.len(),
            MAX_ENDED_FLOWS + MAX_ENDED_RIVULET_FLOWS
        );
        assert_eq!(first.dropped, 3);
        let next = output.report().unwrap();
        assert_eq!(next.sequence, first.sequence + 1);
        assert!(next.records.is_empty());
        assert_eq!(next.dropped, 0);
    }
}
