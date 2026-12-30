//! Datagram sessions: per-destination routing and per (outbound, destination)
//! outbound sessions.
use crate::{
    adaptation::{PathState, QUIC_REPLY_TIMEOUT},
    dispatch::{
        FLOW_LIMIT, Refusal, Routed, blocked_reason, reverse_name, target_string, with_owner,
    },
    engine::Inner,
    flows::{FlowEntry, KnownDomain, RouteInfo, Traffic},
    insight::{Attempt, Destination},
    relay::{End, Failure, Peer, Side},
    snapshot::{Instance, Snapshot},
    timing::Mark,
};
use crate::{
    dispatch::{SniffResult, SniffSource},
    quic::{QuicSniffer, is_initial},
    sniff::{Sniffed, datagram_protocol, sniffed_name},
};
use rivulet_config::rules::Network as RouteNetwork;
use rivulet_config::rules::Protocol;
use rivulet_control::{
    Event, RejectCause,
    types::{FlowState, Network, RouteSummary},
};
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{AllocHint, BufPool},
    component::UdpSupport,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Observation},
    offer::{AcceptReply, DatagramOffer},
    tag::Tag,
};
use rivulet_route::Need;
use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    future::poll_fn,
    io,
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    task::ready,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout},
};

/// Pending, refused and open destinations share a session limit.
const ROUTE_CACHE: usize = 4096;
/// Bound slow lookups separately from the number of established peers.
const MAX_ROUTING: usize = 256;
const PENDING_PACKETS: usize = 4096;
const PENDING_BYTES: usize = 4 << 20;
/// Replies buffered from outbound sessions toward the client.
const REPLY_QUEUE: usize = 256;
/// Datagrams kept per destination while its route is being decided; later
/// ones are dropped until the decision arrives.
const PENDING_LIMIT: usize = 32;
/// Leave time for the next datagram on the same TUN tuple after a DNS reply.
const DNS_REPLY_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// Transaction IDs for a fixed-peer DNS session. If traffic cannot be tracked
/// within this bound, use the ordinary UDP idle timeout.
#[derive(Default)]
struct DnsExchange {
    pending: Vec<u16>,
}
impl DnsExchange {
    fn query(&mut self, bytes: &[u8]) -> bool {
        let Some(id) = Self::id(bytes, false) else {
            return false;
        };
        if !self.pending.contains(&id) {
            if self.pending.len() == PENDING_LIMIT {
                return false;
            }
            self.pending.push(id);
        }
        true
    }

    fn reply(&mut self, bytes: &[u8]) -> bool {
        let Some(id) = Self::id(bytes, true) else {
            return false;
        };
        let Some(index) = self.pending.iter().position(|&query| query == id) else {
            return false;
        };
        self.pending.swap_remove(index);
        self.pending.is_empty()
    }

    fn id(bytes: &[u8], response: bool) -> Option<u16> {
        (bytes.len() >= 12 && (bytes[2] & 0x80 != 0) == response)
            .then(|| u16::from_be_bytes([bytes[0], bytes[1]]))
    }
}

type Key = (u64, Target);

struct OutSession {
    send: Pin<Box<dyn SendDatagrams>>,
    reader: JoinHandle<()>,
    last: Instant,
}
impl Drop for OutSession {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn send_one(
    send: &mut Pin<Box<dyn SendDatagrams>>,
    packet: Datagram,
    mut on_wait: impl FnMut(),
) -> io::Result<()> {
    let mut packet = Some(packet);
    poll_fn(|cx| {
        let result = (|| {
            if packet.is_some() {
                ready!(send.as_mut().poll_ready(cx))?;
                send.as_mut().start_send(packet.take().unwrap())?;
            }
            send.as_mut().poll_flush(cx)
        })();
        if result.is_pending() {
            on_wait();
        }
        result
    })
    .await
}

enum Next {
    Outgoing(io::Result<Option<Datagram>>),
    Reply(Option<(Key, Datagram)>),
    Routed(Box<(Target, Result<Routed, Refusal>)>),
    Sweep,
}

struct Waiting {
    packets: Vec<Datagram>,
    bytes: usize,
}

enum Route {
    Pending(Waiting),
    /// A decided route, or None to drop the peer's datagrams.
    Ready(Option<Arc<OutboundRoute>>),
}

#[derive(Default)]
struct Routes {
    entries: HashMap<Target, Route>,
    pending: usize,
    packets: usize,
    bytes: usize,
    /// Only refusals can be displaced before the outbound goes idle.
    refused: VecDeque<Target>,
    /// Original FakeIP addresses, for replies and routing observations.
    unfaked: HashMap<Target, Target>,
}

impl Routes {
    /// Queues a packet for an undecided destination. Returns the first
    /// packet of a newly admitted route so its lookup can start.
    fn queue(
        &mut self,
        mut packet: Datagram,
        pool: &BufPool,
        sniff: bool,
        fake: Option<Target>,
    ) -> Option<&Datagram> {
        let new = match self.entries.get(&packet.peer) {
            Some(Route::Pending(w)) if w.packets.len() < PENDING_LIMIT => false,
            Some(_) => return None,
            None => true,
        };
        let full = self.entries.len() >= ROUTE_CACHE;
        if self.packets >= PENDING_PACKETS
            || (new && (self.pending >= MAX_ROUTING || (full && self.refused.is_empty())))
        {
            return None;
        }
        // A short SOCKS datagram may own an entire receive slab. Count
        // backing allocations (even for split views) and the sniffer's copy.
        let len = packet.payload.as_slice().len();
        if len < packet.payload.storage_len() / 8 {
            let mut compact = pool.allocate(0, len, 0);
            compact.append(packet.payload.as_slice());
            packet.payload = compact;
        }
        let bytes = packet.payload.storage_len() + if new && sniff { len } else { 0 };
        if bytes > PENDING_BYTES - self.bytes {
            return None;
        }
        if new && full {
            let old = self.refused.pop_front().unwrap();
            self.forget(&old);
        }
        if let Some(fake) = fake {
            self.unfaked.insert(packet.peer.clone(), fake);
        }
        self.packets += 1;
        self.bytes += bytes;
        let route = self.entries.entry(packet.peer.clone()).or_insert_with(|| {
            self.pending += 1;
            Route::Pending(Waiting {
                packets: Vec::with_capacity(1),
                bytes: 0,
            })
        });
        let Route::Pending(waiting) = route else {
            unreachable!()
        };
        waiting.bytes += bytes;
        waiting.packets.push(packet);
        if new { waiting.packets.first() } else { None }
    }

    fn take(&mut self, peer: &Target) -> Vec<Datagram> {
        let Some(Route::Pending(waiting)) = self.entries.remove(peer) else {
            unreachable!()
        };
        self.pending -= 1;
        self.packets -= waiting.packets.len();
        self.bytes -= waiting.bytes;
        waiting.packets
    }

    fn decided(&mut self, peer: Target, route: Option<Arc<OutboundRoute>>) {
        if route.is_none() {
            self.refused.push_back(peer.clone());
        }
        self.entries.insert(peer, Route::Ready(route));
    }

    fn forget(&mut self, peer: &Target) {
        self.entries.remove(peer);
        self.unfaked.remove(peer);
    }
}

struct OutboundRoute {
    confirmation: Option<(DomainName, Arc<rivulet_dns::Confirmations>)>,
    leaf: Arc<Instance>,
    choices: Vec<(Tag, Tag)>,
    /// For a destination on port 443: the path told whether a QUIC
    /// Initial opening an outbound session is answered.
    quic: Option<(Arc<PathState>, Destination)>,
}

/// What a routing decision asks of the session.
struct Decided {
    route: Option<Arc<OutboundRoute>>,
    /// Reported to a single-destination inbound.
    refusal: Option<FlowErrorKind>,
    /// A QUIC shadow attempt that is due: the path, its conclusion and
    /// the outbound.
    shadow: Option<(Arc<PathState>, u64, Arc<Instance>)>,
}

struct Session {
    engine: Arc<Inner>,
    /// Only needed until a fixed TUN tuple has its route. Multiplexed
    /// sessions can still receive new destinations from this generation.
    snapshot: Option<Arc<Snapshot>>,
    fake_pool: Arc<rivulet_dns::FakeIpStore>,
    ctx: FlowContext,
    entry: Arc<FlowEntry>,
    /// Routing state per destination.
    routes: Routes,
    /// Routing decisions in progress, one per pending destination.
    routing: JoinSet<(Target, Result<Routed, Refusal>)>,
    outbound: HashMap<Key, OutSession>,
    /// Traffic counters per dialing instance, for per-outbound statistics.
    legs: HashMap<u64, Arc<Traffic>>,
    hinted: bool,
    /// The peer of an established TUN tuple survives a change of inferred prefix.
    tun_fake: Option<(Target, Target)>,
    /// Whether destinations may be sniffed: the session came through a TUN
    /// inbound, whose clients name hosts only inside their data.
    sniffable: bool,
    process: Option<Arc<crate::process::SessionLookup>>,
    /// QUIC sniffing of destinations whose route is being decided.
    quic: HashMap<Target, (QuicSniffer, watch::Sender<Sniffed>)>,
    /// The first upload and download were timed.
    timed: [bool; 2],
}

/// How long routing waits for the rest of a ClientHello split across
/// Initial packets; clients send them back to back.
const QUIC_SNIFF_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

/// The first datagram and any QUIC name being assembled by the session.
struct PacketSniff {
    first: Vec<u8>,
    quic_checked: bool,
    quic: bool,
    name: Option<watch::Receiver<Sniffed>>,
}

impl SniffSource for PacketSniff {
    fn sniff(&mut self, need: Need) -> rivulet_core::component::BoxFuture<'_, SniffResult> {
        Box::pin(async move {
            match need {
                Need::Protocol => {
                    let protocol = if self.quic || (!self.quic_checked && is_initial(&self.first)) {
                        Some(Protocol::Quic)
                    } else {
                        datagram_protocol(&self.first)
                    };
                    let name = self
                        .name
                        .as_ref()
                        .and_then(|rx| sniffed_name(rx.borrow().clone()));
                    SniffResult { protocol, name }
                }
                Need::Domain => {
                    let Some(rx) = &mut self.name else {
                        return SniffResult::default();
                    };
                    let found = timeout(
                        QUIC_SNIFF_WAIT,
                        rx.wait_for(|s| !matches!(s, Sniffed::NeedMore)),
                    )
                    .await;
                    let name = match found {
                        Ok(Ok(state)) => sniffed_name(state.clone()),
                        _ => None,
                    };
                    SniffResult {
                        name,
                        protocol: None,
                    }
                }
                Need::Resolve | Need::Process => {
                    unreachable!("lookup is separate from payload inspection")
                }
            }
        })
    }
}

impl Inner {
    pub(crate) async fn dispatch_datagrams(
        self: Arc<Self>,
        inbound: Option<Arc<Instance>>,
        mut ctx: FlowContext,
        offer: Box<dyn DatagramOffer>,
    ) {
        let network_id = self.flows.network_arc();
        let Some(_admission) = self.admit().await else {
            let target = ctx.original_target().clone();
            self.record_rejection(
                &ctx,
                network_id.as_ref(),
                Network::Udp,
                &target,
                self.domain_of(&ctx, &target),
                RejectCause::FlowLimit,
                (
                    FLOW_LIMIT,
                    Reason::route_flow_limit(self.env.options.max_flows),
                ),
                false,
                None,
            );
            offer
                .reject(FlowError::new(FlowErrorKind::Rejected, FLOW_LIMIT))
                .await;
            return;
        };
        let snapshot = self.snapshot.load_full();
        ctx.generation = snapshot.generation;
        let inbound_sniffable = inbound
            .as_ref()
            .is_some_and(|i| i.protocol == crate::tun::TUN_TYPE);
        let reply = AcceptReply::new().with_pending_datagram_route(inbound_sniffable);
        let Ok(session) = offer.accept(reply).await else {
            return;
        };
        let info = RouteInfo {
            summary: RouteSummary {
                adaptations: Vec::new(),
                kernel: None,
                fact_keys: Vec::new(),
                outbound: String::new(),
                reason: "routed per destination".into(),
                selectors: Vec::new(),
            },
            chain: Vec::new(),
            selectors: Vec::new(),
            explain: None,
            resolution: None,
        };
        let session_domain = self.session_domain(&snapshot, ctx.original_target());
        let entry = Arc::new(
            FlowEntry::new(
                ctx.id.get(),
                ctx.generation.0,
                ctx.inbound.clone(),
                ctx.source,
                target_string(ctx.original_target()),
                Network::Udp,
                self.env.root.child_token(),
                info,
                FlowState::Connecting,
            )
            .admitted(&ctx, self.now_ms())
            .with_ends(self.ends(&ctx, ctx.original_target(), session_domain.is_some()))
            .with_domain(session_domain),
        );
        // TUN makes a session per source/destination tuple. Multiplexed UDP
        // inbounds can carry unrelated traffic alongside DNS and stay open.
        let ios = self.env.options.ios_shape;
        let dns = (ios
            && inbound_sniffable
            && matches!(ctx.original_target(), Target::Socket(addr) if addr.port() == 53))
        .then(DnsExchange::default);
        entry.retain_instances(inbound.as_slice());
        entry.set_egress(self.env.network.binding());
        entry.observe_dials(&mut ctx, &self.timeline);
        self.flows.insert_on(entry.clone(), network_id);
        self.attribute_session(&ctx, inbound_sniffable, &entry);
        let process = (snapshot.route_table.has_process()
            && crate::process::Socket::new(&ctx, inbound_sniffable).is_ok())
        .then(Arc::default);
        let relay = Session {
            engine: self.clone(),
            fake_pool: self.fake_pool(&snapshot).clone(),
            snapshot: Some(snapshot),
            ctx,
            entry: entry.clone(),
            routes: Routes::default(),
            routing: JoinSet::new(),
            outbound: HashMap::new(),
            legs: HashMap::new(),
            hinted: false,
            tun_fake: None,
            sniffable: inbound_sniffable,
            process,
            quic: HashMap::new(),
            timed: [false; 2],
        }
        .run(session, ios, dns);
        let end = tokio::select! {
            biased;
            () = entry.cancel.cancelled() => End::Cancelled,
            end = relay => end,
        };
        if ios {
            entry.activity.busy();
        }
        // It ended with no way out: announced now, for its end to be told of.
        // One that was only refused was told of by its refusals.
        if entry.state() == FlowState::Connecting && !self.recent.refused(entry.id) {
            self.flow_opened(&entry);
        }
        self.close_flow(&entry, end);
    }
}

impl Inner {
    /// The host name shown for a datagram session: that of the destination
    /// the inbound gave when it opened the session.
    fn session_domain(&self, snapshot: &Snapshot, original: &Target) -> Option<KnownDomain> {
        let target = match original {
            Target::Socket(addr) if self.fake_pool(snapshot).contains(addr.ip()) => {
                Target::Domain(self.fake_pool(snapshot).lookup(addr.ip())?, addr.port())
            }
            Target::Socket(addr) if addr.ip().is_unspecified() => return None,
            _ => original.clone(),
        };
        Self::known_domain(original, &target, None, |ip| self.reverse_peek(ip))
    }
}

impl Session {
    /// The host name shown for a refused destination `peer` (after FakeIP
    /// translation), reusing the reverse mapping routing looked up.
    fn peer_domain(&self, peer: &Target, facts: &rivulet_route::Facts) -> Option<KnownDomain> {
        let original = self.routes.unfaked.get(peer).unwrap_or(peer);
        Inner::known_domain(original, peer, None, |_| reverse_name(&facts.domain))
    }

    /// The destination `peer` as QUIC evidence: its address or name, and
    /// for a TUN session the name it learned.
    fn quic_destination(&self, peer: &Target) -> Destination {
        match peer {
            Target::Domain(name, _) => Destination {
                ip: None,
                name: Some(name.clone()),
            },
            Target::Socket(address) => Destination {
                ip: Some(address.ip()),
                name: self
                    .sniffable
                    .then(|| self.entry.domain().map(|(name, _)| name.clone()))
                    .flatten(),
            },
        }
    }

    /// Relays until the client ends the session, a client-side operation
    /// fails, the session is idle or it is cancelled.
    async fn run(
        mut self,
        session: DatagramSession,
        track_idle: bool,
        mut dns: Option<DnsExchange>,
    ) -> End {
        let DatagramSession {
            recv: mut client_recv,
            send: mut client_send,
        } = session;
        let (tx, mut rx) = mpsc::channel(REPLY_QUEUE);
        let idle = self.engine.env.options.udp_idle_timeout;
        // Wakes when the least recently used part could have gone idle, not
        // periodically.
        let sweep = tokio::time::sleep(idle);
        tokio::pin!(sweep);
        let mut last = Instant::now();
        let mut dns_completed = false;
        loop {
            if track_idle && self.routing.is_empty() {
                self.entry.activity.since(last);
            }
            let next = tokio::select! {
                reply = rx.recv() => Next::Reply(reply),
                Some(result) = self.routing.join_next(), if !self.routing.is_empty() => {
                    match result {
                        Ok(decision) => Next::Routed(Box::new(decision)),
                        Err(error) => {
                            let error = io::Error::other(error);
                            return End::Failed(Failure::new(Side::Upload, Peer::Remote, &error));
                        }
                    }
                }
                () = &mut sweep => Next::Sweep,
                packet = poll_fn(|cx| client_recv.as_mut().poll_recv(cx)) => Next::Outgoing(packet),
            };
            if track_idle {
                self.entry.activity.busy();
            }
            match next {
                // The session holds a sender, so the queue never closes.
                Next::Reply(None) | Next::Outgoing(Ok(None)) => return End::Completed,
                Next::Outgoing(Err(e)) => {
                    return End::Failed(Failure::new(Side::Client, Peer::App, &e));
                }
                Next::Reply(Some((key, mut packet))) => {
                    if let Some(fake) = self.routes.unfaked.get(&key.1) {
                        packet.peer = fake.clone();
                    }
                    let n = packet.payload.as_slice().len() as u64;
                    dns_completed |= dns
                        .as_mut()
                        .is_some_and(|dns| dns.reply(packet.payload.as_slice()));
                    if !self.timed[1] {
                        self.timed[1] = true;
                        self.entry.timing.mark(Mark::FirstDownload);
                    }
                    if let Err(e) = send_one(&mut client_send, packet, || {}).await {
                        return End::Failed(Failure::new(Side::Client, Peer::App, &e));
                    }
                    if let Some(leg) = self.legs.get(&key.0) {
                        leg.down.fetch_add(n, Ordering::Relaxed);
                    }
                    crate::telemetry::Counter {
                        bytes: &self.entry.traffic.down,
                        pulse: &self.engine.ledger.pulse,
                    }
                    .add(n);
                    last = Instant::now();
                    let at = self.entry.activity.ms(last) as u32;
                    self.entry.moves.moved(crate::transfer::Dir::Down, at);
                    self.entry
                        .moves
                        .turns
                        .moved(crate::transfer::Dir::Down, at, n);
                    if let Some(s) = self.outbound.get_mut(&key) {
                        s.last = last;
                    }
                    if dns_completed {
                        sweep.as_mut().reset(last + DNS_REPLY_GRACE);
                    }
                }
                Next::Outgoing(Ok(Some(packet))) => {
                    dns_completed = false;
                    if dns
                        .as_mut()
                        .is_some_and(|dns| !dns.query(packet.payload.as_slice()))
                    {
                        dns = None;
                    }
                    let hint = AllocHint::new(client_send.headroom(), client_send.tailroom());
                    last = match self.forward(packet, &tx, client_recv.as_mut(), hint).await {
                        Some(sent) => {
                            self.entry.moves.moved(
                                crate::transfer::Dir::Up,
                                self.entry.activity.ms(sent) as u32,
                            );
                            sent
                        }
                        None => Instant::now(),
                    };
                }
                Next::Routed(decided) => {
                    let (peer, routed) = *decided;
                    self.quic.remove(&peer);
                    let waiting = self.routes.take(&peer);
                    let Decided {
                        route: leaf,
                        refusal,
                        shadow,
                    } = self.decided(&peer, routed, &waiting);
                    if self.sniffable {
                        self.snapshot = None;
                        client_recv.as_mut().finish_route(refusal);
                    }
                    self.routes.decided(peer.clone(), leaf.clone());
                    if let Some((path, id, leaf)) = shadow {
                        let ctx = FlowContext::new(
                            rivulet_core::flow::Network::Udp,
                            self.ctx.inbound.clone(),
                            self.ctx.source,
                            peer.clone(),
                            self.ctx.generation,
                        );
                        tokio::spawn(quic_shadow(path, id, leaf, ctx, waiting));
                        continue;
                    }
                    if let Some(leaf) = leaf {
                        let hint = AllocHint::new(client_send.headroom(), client_send.tailroom());
                        for packet in waiting {
                            if let Some(sent) = self
                                .send_via(&leaf, packet, &tx, client_recv.as_mut(), hint, false)
                                .await
                            {
                                self.entry.moves.moved(
                                    crate::transfer::Dir::Up,
                                    self.entry.activity.ms(sent) as u32,
                                );
                                last = sent;
                            } else {
                                break;
                            }
                        }
                    }
                }
                Next::Sweep => {
                    let now = Instant::now();
                    if dns_completed {
                        if now - last >= DNS_REPLY_GRACE {
                            return End::Completed;
                        }
                        sweep.as_mut().reset(last + DNS_REPLY_GRACE);
                        continue;
                    }
                    if now - last >= idle {
                        return End::Idle;
                    }
                    let mut oldest = last;
                    self.outbound.retain(|(_, peer), s| {
                        if now - s.last < idle {
                            oldest = oldest.min(s.last);
                            return true;
                        }
                        if !self.sniffable {
                            self.routes.forget(peer);
                        }
                        false
                    });
                    sweep.as_mut().reset(oldest + idle);
                }
            }
        }
    }

    /// Starts deciding the route of a destination in the background.
    /// `first` is the destination's first datagram: QUIC to port 443 of an
    /// address from a TUN client is sniffed when a rule needs the name.
    fn start_routing(&mut self, snapshot: Arc<Snapshot>, peer: Target, first: Vec<u8>) {
        let engine = self.engine.clone();
        let mut ctx = self.ctx.clone();
        let mut facts = engine.facts(&ctx, RouteNetwork::Udp, peer.clone());
        facts.can_sniff_protocol = snapshot.route_table.has_protocol();
        let mut name = None;
        let mut quic = false;
        let quic_checked =
            self.sniffable && matches!(&peer, Target::Socket(addr) if addr.port() == 443);
        if quic_checked {
            let mut sniffer = QuicSniffer::default();
            let state = sniffer.push(&first);
            if let Some(handshake) = sniffer.take_handshake() {
                self.entry.note_handshake(handshake);
            }
            quic = sniffer.recognized();
            if !matches!(state, Sniffed::Nothing) {
                self.learn(&state);
                let (tx, rx) = watch::channel(state);
                if matches!(*tx.borrow(), Sniffed::NeedMore) {
                    self.quic.insert(peer.clone(), (sniffer, tx));
                }
                facts.can_sniff = true;
                name = Some(rx);
            }
        }
        let mut sniffer = (facts.can_sniff_protocol || name.is_some()).then(|| PacketSniff {
            first: if facts.can_sniff_protocol {
                first
            } else {
                Vec::new()
            },
            quic_checked,
            quic,
            name,
        });
        let process = self.process.clone();
        let via_tun = self.sniffable;
        self.routing.spawn(async move {
            let sniff = sniffer
                .as_mut()
                .map(|source| source as &mut dyn SniffSource);
            let routed = engine
                .route(
                    &snapshot,
                    &mut ctx,
                    facts,
                    sniff,
                    via_tun,
                    process.as_deref(),
                )
                .await;
            (peer, routed)
        });
    }

    /// Feeds a later datagram of a destination being sniffed.
    fn sniff_more(&mut self, peer: &Target, datagram: &[u8]) {
        let Some((sniffer, tx)) = self.quic.get_mut(peer) else {
            return;
        };
        let state = sniffer.push(datagram);
        if let Some(handshake) = sniffer.take_handshake() {
            self.entry.note_handshake(handshake);
        }
        let done = !matches!(state, Sniffed::NeedMore);
        let name = match &state {
            Sniffed::Host(name) => Some(Sniffed::Host(name.clone())),
            _ => None,
        };
        let _ = tx.send(state);
        if done {
            self.quic.remove(peer);
        }
        if let Some(name) = name {
            self.learn(&name);
        }
    }

    /// A sniffed name shows on the session when it has none yet.
    fn learn(&self, state: &Sniffed) {
        if let Sniffed::Host(name) = state
            && self.entry.domain().is_none()
        {
            self.entry
                .learn_domain(name.clone(), rivulet_control::types::DomainSource::Sniff);
        }
    }

    /// Records a routing decision; `waiting` holds the destination's
    /// first datagrams. Returns the outbound to use, if any.
    fn decided(
        &mut self,
        peer: &Target,
        routed: Result<Routed, Refusal>,
        waiting: &[Datagram],
    ) -> Decided {
        let mut shadow = None;
        let route = self.route(peer, routed, waiting, &mut shadow);
        let refusal = match &route {
            Err(Some(kind)) => Some(*kind),
            _ => None,
        };
        Decided {
            route: route.ok(),
            refusal,
            shadow,
        }
    }

    /// The outbound to use for `peer`; or, refused, what a
    /// single-destination inbound is told.
    fn route(
        &mut self,
        peer: &Target,
        routed: Result<Routed, Refusal>,
        waiting: &[Datagram],
        shadow: &mut Option<(Arc<PathState>, u64, Arc<Instance>)>,
    ) -> Result<Arc<OutboundRoute>, Option<FlowErrorKind>> {
        match routed {
            Err(Refusal::Policy(r)) => {
                self.engine.record_rejection(
                    &self.ctx,
                    self.entry.network_arc(),
                    Network::Udp,
                    peer,
                    self.peer_domain(peer, &r.explain.1),
                    r.cause,
                    (&r.reason, r.details.clone()),
                    r.drop,
                    with_owner(Some(&r.explain.1), self.entry.owner()).as_deref(),
                );
                Err(Some(if r.drop {
                    FlowErrorKind::Dropped
                } else {
                    FlowErrorKind::Rejected
                }))
            }
            Err(Refusal::Failed(error)) => {
                if error.kind == FlowErrorKind::Unsupported {
                    self.engine.publish(Event::RoutingProblem(
                        rivulet_control::RoutingProblem::UdpFailed {
                            destination: target_string(peer),
                            category: crate::logs::error_category(&error),
                            error: error.to_string(),
                        },
                    ));
                }
                Err(None)
            }
            Ok(Routed { leaf, info, .. }) if leaf.is_block() => {
                let reason = blocked_reason(&leaf, &info);
                let domain = match &info.explain {
                    Some((_, facts)) => self.peer_domain(peer, facts),
                    None => None,
                };
                self.engine.record_routed_rejection(
                    &self.ctx,
                    self.entry.network_arc(),
                    Network::Udp,
                    peer,
                    domain,
                    RejectCause::Block,
                    (
                        &reason,
                        Reason::route_blocked(leaf.component.tag.to_string()),
                    ),
                    false,
                    with_owner(
                        info.explain.as_ref().map(|(_, facts)| facts),
                        self.entry.owner(),
                    )
                    .as_deref(),
                    Some(info.summary),
                );
                Err(Some(FlowErrorKind::Rejected))
            }
            Ok(Routed {
                leaf,
                instances,
                mut info,
            }) => {
                let udp = leaf
                    .dialer()
                    .is_some_and(|d| d.capabilities().udp != UdpSupport::None);
                if !udp {
                    self.engine.publish(Event::RoutingProblem(
                        rivulet_control::RoutingProblem::UdpUnsupported {
                            outbound: leaf.component.tag.to_string(),
                            destination: target_string(peer),
                        },
                    ));
                    let reason = format!(
                        "outbound '{}' ({}) cannot carry UDP",
                        leaf.component.tag, leaf.protocol
                    );
                    let domain = match &info.explain {
                        Some((_, facts)) => self.peer_domain(peer, facts),
                        None => None,
                    };
                    self.engine.record_routed_rejection(
                        &self.ctx,
                        self.entry.network_arc(),
                        Network::Udp,
                        peer,
                        domain,
                        RejectCause::Unsupported,
                        (&reason, Reason::route_unsupported("UDP".into())),
                        false,
                        with_owner(
                            info.explain.as_ref().map(|(_, facts)| facts),
                            self.entry.owner(),
                        )
                        .as_deref(),
                        Some(info.summary),
                    );
                    return Err(Some(FlowErrorKind::Unsupported));
                }
                let https = matches!(peer, Target::Socket(s) if s.port() == 443)
                    || matches!(peer, Target::Domain(_, 443));
                let path = if https && !self.ctx.to_self {
                    self.engine.observation_path(&leaf)
                } else {
                    None
                };
                // QUIC where it is unreachable is refused at once, so the
                // client falls back to TCP instead of waiting.
                if let Some(path) = &path
                    && let Some(id) = path.quic()
                    && waiting
                        .first()
                        .is_some_and(|p| is_initial(p.payload.as_slice()))
                {
                    let reason = format!(
                        "QUIC is unreachable through '{}' (observation {id})",
                        leaf.component.tag
                    );
                    let details = Reason::route_quic_unreachable(id);
                    info.summary.adaptations.push(details.clone());
                    let domain = match &info.explain {
                        Some((_, facts)) => self.peer_domain(peer, facts),
                        None => None,
                    };
                    self.engine.record_routed_rejection(
                        &self.ctx,
                        self.entry.network_arc(),
                        Network::Udp,
                        peer,
                        domain,
                        RejectCause::Observation,
                        (&reason, details),
                        false,
                        with_owner(
                            info.explain.as_ref().map(|(_, facts)| facts),
                            self.entry.owner(),
                        )
                        .as_deref(),
                        Some(info.summary),
                    );
                    *shadow = path
                        .begin_quic_shadow()
                        .map(|id| (path.clone(), id, leaf.clone()));
                    return Err(Some(FlowErrorKind::Rejected));
                }
                self.entry.retain_instances(&instances);
                let choices = info.selectors.clone();
                self.entry.set_route(info);
                // Announced with its first way out, like a stream.
                if self.entry.state() == FlowState::Connecting {
                    self.entry.set_state(FlowState::Established);
                    self.engine.flow_opened(&self.entry);
                }
                let confirmation = self
                    .snapshot
                    .as_ref()
                    .expect("routing in progress")
                    .dns
                    .confirmation_for(peer, self.routes.unfaked.contains_key(peer));
                let quic = path.map(|path| (path, self.quic_destination(peer)));
                Ok(Arc::new(OutboundRoute {
                    leaf,
                    choices,
                    confirmation,
                    quic,
                }))
            }
        }
    }

    /// Sends a datagram along its destination's route, deciding the route
    /// first if the destination is new. Returns the last send time on success.
    async fn forward(
        &mut self,
        mut packet: Datagram,
        tx: &mpsc::Sender<(Key, Datagram)>,
        client_recv: Pin<&mut (dyn RecvDatagrams + 'static)>,
        client_hint: AllocHint,
    ) -> Option<Instant> {
        if !self.sniffable
            && self.entry.domain().is_some()
            && &packet.peer != self.ctx.original_target()
        {
            self.entry.multi_peer.store(true, Ordering::Relaxed);
        }
        let mut fake_peer = None;
        if let Some((original, name)) = &self.tun_fake
            && *original == packet.peer
        {
            if let Target::Socket(addr) = original {
                self.fake_pool.lookup(addr.ip());
            }
            packet.peer = name.clone();
        } else if self.snapshot.is_some()
            && let Target::Socket(addr) = &packet.peer
            && self.fake_pool.contains(addr.ip())
        {
            let fake = packet.peer.clone();
            let Some(name) = self.fake_pool.lookup(addr.ip()) else {
                // TUN has one destination per session. Record the refusal once.
                if self.sniffable {
                    self.engine.record_rejection(
                        &self.ctx,
                        self.entry.network_arc(),
                        Network::Udp,
                        &fake,
                        None,
                        RejectCause::Rule,
                        (
                            &crate::dispatch::unmapped_fakeip_message(addr.ip()),
                            Reason::route_fakeip_unmapped(),
                        ),
                        true,
                        None,
                    );
                    self.routes.decided(fake, None);
                    self.snapshot = None;
                    client_recv.finish_route(None);
                }
                return None;
            };
            // Observations describe the original flow. A multiplexed
            // association remembers translations by destination, never
            // one observation per datagram.
            if self.ctx.original_target() == &fake
                && !self
                    .ctx
                    .observations()
                    .iter()
                    .any(|o| matches!(o, Observation::FakeIp(_)))
            {
                self.ctx.observe(Observation::FakeIp(name.clone()));
            }
            packet.peer = Target::Domain(name, addr.port());
            if self.sniffable {
                self.tun_fake = Some((fake.clone(), packet.peer.clone()));
            }
            fake_peer = Some(fake);
        }
        if let Some(Route::Ready(route)) = self.routes.entries.get(&packet.peer) {
            let leaf = route.clone()?;
            let drain = fake_peer.is_none() && self.tun_fake.is_none();
            if let Some(fake) = fake_peer {
                self.routes.unfaked.insert(packet.peer.clone(), fake);
            }
            return self
                .send_via(&leaf, packet, tx, client_recv, client_hint, drain)
                .await;
        }

        let sniff = self.snapshot.as_ref()?.route_table.has_protocol();
        if !self.quic.is_empty() {
            self.sniff_more(&packet.peer, packet.payload.as_slice());
        }
        let first = self
            .routes
            .queue(packet, &self.engine.env.pool, sniff, fake_peer)?;
        let peer = first.peer.clone();
        let first = if sniff
            || (self.sniffable && matches!(&peer, Target::Socket(addr) if addr.port() == 443))
        {
            first.payload.as_slice().to_vec()
        } else {
            Vec::new()
        };
        self.start_routing(self.snapshot.clone()?, peer, first);
        None
    }

    /// Sends a datagram through `leaf`, opening the outbound session for
    /// its destination on first use. Shares the send time with the enclosing session.
    async fn send_via(
        &mut self,
        route: &OutboundRoute,
        mut packet: Datagram,
        tx: &mpsc::Sender<(Key, Datagram)>,
        mut client_recv: Pin<&mut (dyn RecvDatagrams + 'static)>,
        client_hint: AllocHint,
        drain_buffered: bool,
    ) -> Option<Instant> {
        let peer = packet.peer.clone();
        let leaf = &route.leaf;
        let key = (leaf.id, peer.clone());
        let mut initial = None;
        let mut entry = match self.outbound.entry(key) {
            Entry::Occupied(entry) => entry,
            Entry::Vacant(entry) => {
                let dialer = leaf.dialer()?;
                let timing = &self.entry.timing;
                let first = !timing.reached(Mark::Handoff);
                if first {
                    timing.dial(leaf.protocol == "direct");
                }
                let opened = timeout(
                    self.engine.env.options.connect_timeout,
                    dialer.open_datagrams(&self.ctx),
                )
                .await
                .unwrap_or_else(|_| {
                    Err(FlowError::new(
                        FlowErrorKind::Timeout,
                        "opening datagrams timed out",
                    ))
                });
                let DatagramSession {
                    recv: mut out_recv,
                    send: out_send,
                } = match opened {
                    Ok(s) => {
                        self.entry.set_egress(self.engine.env.network.binding());
                        if first {
                            self.entry.timing.mark(Mark::Handoff);
                        }
                        s
                    }
                    Err(e) => {
                        self.engine
                            .confirm_negative(route.confirmation.clone(), leaf);
                        self.engine.group_failure(&route.choices, leaf, true, &e);
                        // Only failures: an opened session proves little
                        // for protocols that set up nothing with the node.
                        self.engine.attention_failed(
                            &self.entry,
                            &route.choices,
                            leaf,
                            &e,
                            rivulet_control::types::TimingStage::Connect,
                        );
                        if e.kind != FlowErrorKind::Rejected {
                            self.engine.component_error(
                                &leaf.component.tag,
                                Some(target_string(&peer)),
                                &e,
                            );
                        }
                        self.routes.decided(peer, None);
                        return None;
                    }
                };
                out_recv.as_mut().set_alloc_hint(client_hint);
                if !self.hinted {
                    client_recv
                        .as_mut()
                        .set_alloc_hint(AllocHint::new(out_send.headroom(), out_send.tailroom()));
                    self.hinted = true;
                }
                let (tx, reply_key) = (tx.clone(), entry.key().clone());
                let confirmation = route
                    .confirmation
                    .clone()
                    .map(|candidate| (candidate, Arc::downgrade(&self.engine), leaf.clone()));
                // A QUIC Initial opening the session: whether the
                // destination answers in time, once the packet left (its
                // name may have to be looked up), is evidence for the path.
                let mut watch = route
                    .quic
                    .clone()
                    .filter(|_| is_initial(packet.payload.as_slice()))
                    .map(|(path, destination)| {
                        let (sent, left) = oneshot::channel();
                        initial = Some((path.clone(), sent));
                        (path, destination, left)
                    });
                let reader = tokio::spawn(async move {
                    let mut confirmation = confirmation;
                    loop {
                        let next = poll_fn(|cx| out_recv.as_mut().poll_recv(cx));
                        let received = match &mut watch {
                            Some((_, _, left)) => {
                                tokio::select! {
                                    biased;
                                    received = next => received,
                                    unanswered = unanswered(left) => {
                                        if let Some((path, destination, _)) = watch.take()
                                            && let Some(attempt) = unanswered
                                        {
                                            path.quic_failed(destination, attempt);
                                        }
                                        continue;
                                    }
                                }
                            }
                            None => next.await,
                        };
                        // An error before an answer is the destination's
                        // or the outbound's own, not evidence either way.
                        let Ok(Some(packet)) = received else { break };
                        if let Some((path, _, _)) = watch.take() {
                            path.quic_answered();
                        }
                        confirmation = None;
                        if tx.send((reply_key.clone(), packet)).await.is_err() {
                            return;
                        }
                    }
                    if let Some((candidate, engine, leaf)) = confirmation
                        && let Some(engine) = engine.upgrade()
                    {
                        engine.confirm_negative(Some(candidate), &leaf);
                    }
                });
                entry.insert_entry(OutSession {
                    send: out_send,
                    reader,
                    last: Instant::now(),
                })
            }
        };
        if !self.timed[0] {
            self.timed[0] = true;
            let asks = self
                .entry
                .timing
                .first_upload(packet.payload.as_slice(), true);
            if asks {
                self.entry.moves.turns.moved(
                    crate::transfer::Dir::Up,
                    self.entry.activity.ms(Instant::now()) as u32,
                    packet.payload.as_slice().len() as u64,
                );
            }
        }
        let session = entry.get_mut();
        let counter = crate::telemetry::Counter {
            bytes: &self.entry.traffic.up,
            pulse: &self.engine.ledger.pulse,
        };
        let mut account = |sent: &mut Option<u64>| {
            if let Some(bytes) = sent.take() {
                let leg = self
                    .legs
                    .entry(leaf.id)
                    .or_insert_with(|| self.entry.leg(&leaf.component.tag, leaf.traffic_role()));
                leg.up.fetch_add(bytes, Ordering::Relaxed);
                counter.add(bytes);
            }
        };
        // Reuse the route and outbound for adjacent messages from one socket
        // read. Publish completed sends together, or before waiting on backpressure.
        const MAX_BURST: usize = 8;
        let mut sent = None;
        for index in 1..=MAX_BURST {
            let n = packet.payload.as_slice().len() as u64;
            if send_one(&mut session.send, packet, || account(&mut sent))
                .await
                .is_err()
            {
                account(&mut sent);
                self.engine
                    .confirm_negative(route.confirmation.clone(), leaf);
                entry.remove();
                if !self.sniffable {
                    self.routes.forget(&peer);
                }
                return None;
            }
            if let Some((path, sent)) = initial.take() {
                let _ = sent.send(path.quic_sent());
            }
            sent = Some(sent.unwrap_or_default() + n);
            if !drain_buffered || index == MAX_BURST {
                break;
            }
            let Some(next) = client_recv.as_mut().take_buffered_for(&peer) else {
                break;
            };
            packet = next;
        }
        account(&mut sent);
        let last = Instant::now();
        session.last = last;
        Some(last)
    }
}

/// Runs the QUIC shadow attempt `id` of `path` through `leaf`: sends what
/// a refused client queued for its destination (its own Initial) once and
/// reports whether the destination answered within [`QUIC_REPLY_TIMEOUT`].
/// No QUIC connection is made and nothing of the client's goes further.
async fn quic_shadow(
    path: Arc<PathState>,
    id: u64,
    leaf: Arc<Instance>,
    ctx: FlowContext,
    packets: Vec<Datagram>,
) {
    let attempt = async {
        let dialer = leaf.dialer()?;
        let Ok(DatagramSession {
            mut recv, mut send, ..
        }) = dialer.open_datagrams(&ctx).await
        else {
            return Some(false);
        };
        for packet in packets {
            if send_one(&mut send, packet, || {}).await.is_err() {
                return Some(false);
            }
        }
        Some(matches!(
            poll_fn(|cx| recv.as_mut().poll_recv(cx)).await,
            Ok(Some(_))
        ))
    };
    let end = Instant::now() + QUIC_REPLY_TIMEOUT;
    let answered = timeout(QUIC_REPLY_TIMEOUT, attempt)
        .await
        .unwrap_or(Some(false));
    crate::adaptation::settled(answered, end).await;
    path.end_quic_shadow(id, answered);
}

/// Waits until a QUIC Initial, whose departure `left` tells, has gone
/// unanswered for [`QUIC_REPLY_TIMEOUT`]; `None` if it never leaves.
async fn unanswered(left: &mut oneshot::Receiver<Attempt>) -> Option<Attempt> {
    let attempt = left.await.ok()?;
    tokio::time::sleep(QUIC_REPLY_TIMEOUT).await;
    Some(attempt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(port: usize) -> Target {
        Target::Socket(([192, 0, 2, 1], port as u16).into())
    }

    fn packet(pool: &BufPool, port: usize, size: usize) -> Datagram {
        let mut payload = pool.allocate(0, size, 0);
        payload.commit(size);
        Datagram {
            peer: peer(port),
            payload,
        }
    }

    #[test]
    fn pending_limits_charge_storage_and_release_it_on_decision() {
        let pool = BufPool::new(8 << 20);
        let mut routes = Routes::default();
        // A split prefix still owns the full receive buffer.
        for i in 0..=PENDING_PACKETS {
            let mut p = packet(&pool, i / PENDING_LIMIT + 1, 65536);
            p.payload = p.payload.split_to(1);
            routes.queue(p, &pool, false, None);
        }
        assert_eq!(routes.packets, PENDING_PACKETS);
        assert_eq!(routes.bytes, PENDING_PACKETS);
        assert_eq!(pool.stats().used, PENDING_PACKETS);
        assert_eq!(pool.heap_bytes(), 0);
        for i in 1..=PENDING_PACKETS / PENDING_LIMIT {
            assert_eq!(routes.take(&peer(i)).len(), PENDING_LIMIT);
        }
        assert_eq!((routes.pending, routes.packets, routes.bytes), (0, 0, 0));
        assert_eq!(pool.stats().used, 0);

        // A first packet retained by the protocol sniffer costs two copies.
        let count = PENDING_BYTES / (2 * 32768);
        for i in 1..=count {
            assert!(
                routes
                    .queue(packet(&pool, i, 32768), &pool, true, None)
                    .is_some()
            );
        }
        assert_eq!(routes.bytes, PENDING_BYTES);
        assert!(
            routes
                .queue(packet(&pool, count + 1, 1), &pool, false, None)
                .is_none()
        );
        routes.queue(packet(&pool, 1, 1), &pool, false, None);
        assert_eq!(routes.take(&peer(1)).len(), 1);
        assert!(
            routes
                .queue(packet(&pool, count + 1, 1), &pool, false, None)
                .is_some()
        );
        drop(routes);
        assert_eq!(pool.stats().used, 0);
    }

    #[test]
    fn a_full_table_replaces_only_one_refusal_per_new_lookup() {
        let pool = BufPool::new(1 << 20);
        let mut routes = Routes::default();
        for i in 1..=ROUTE_CACHE {
            routes.decided(peer(i), None);
            routes.unfaked.insert(peer(i), peer(i));
        }
        for i in 1..=2 * ROUTE_CACHE {
            let p = packet(&pool, i + ROUTE_CACHE, 1);
            let admitted = routes.queue(p, &pool, false, Some(peer(i))).is_some();
            assert_eq!(admitted, i <= MAX_ROUTING);
            assert_eq!(routes.entries.len(), ROUTE_CACHE);
            assert_eq!(routes.unfaked.len(), ROUTE_CACHE);
            assert_eq!(routes.refused.len(), ROUTE_CACHE - i.min(MAX_ROUTING));
        }
        assert_eq!(routes.pending, MAX_ROUTING);
        assert_eq!(routes.refused.front(), Some(&peer(MAX_ROUTING + 1)));
        assert_eq!(routes.take(&peer(ROUTE_CACHE + 1)).len(), 1);
        routes.decided(peer(ROUTE_CACHE + 1), None);
        assert!(
            routes
                .queue(packet(&pool, 1, 1), &pool, false, None)
                .is_some()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_initial_goes_unanswered_only_once_it_left() {
        let path = PathState::new(
            rivulet_control::types::ObservationPath::Direct { network: 1 },
            None,
        );
        // Held back by a lookup, it is not waited for.
        let (sent, mut left) = oneshot::channel();
        let mut waiting = Box::pin(unanswered(&mut left));
        assert!(
            timeout(10 * QUIC_REPLY_TIMEOUT, &mut waiting)
                .await
                .is_err()
        );
        let from = Instant::now();
        sent.send(path.quic_sent()).unwrap();
        assert!(waiting.await.is_some());
        assert_eq!(from.elapsed(), QUIC_REPLY_TIMEOUT);
        // One that never leaves says nothing.
        let (sent, mut left) = oneshot::channel();
        drop(sent);
        assert!(unanswered(&mut left).await.is_none());
    }
}
