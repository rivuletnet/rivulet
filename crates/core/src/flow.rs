//! Original flow facts and append-only observations.
use crate::{
    addr::{DomainName, Target},
    generation::Generation,
    tag::Tag,
};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::atomic::{AtomicU64, Ordering},
    task::{Context, Poll},
    time::{Duration, Instant},
};

/// A process-wide identifier allocated once per flow.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FlowId(u64);
impl FlowId {
    /// Issues the next id. Panics on exhaustion before any id is reused.
    pub fn allocate() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("flow ids exhausted"),
        )
    }
    /// Returns the identifier used in events.
    pub fn get(self) -> u64 {
        self.0
    }
}
/// Issues a number for a session that carries several flows, unique
/// within the process, so flows on one session can be told apart from
/// flows on another.
pub fn next_session_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
/// A session an outbound put a flow on, including its first flow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionFacts {
    /// From [`next_session_id`].
    pub id: u64,
    /// When the session was established (Unix milliseconds).
    pub established_ms: u64,
    /// Flows on the session as this one starts, this one included.
    pub flows: u32,
    /// The address the session's connection reached, when the session
    /// knows it and hands no path over ([`TimingObserver::path`]).
    pub remote: Option<SocketAddr>,
}
/// One lookup of a destination's name: an answer for one record type.
#[derive(Clone, Debug, PartialEq)]
pub struct LookupFacts {
    /// `A` or `AAAA`.
    pub query_type: &'static str,
    /// The server that answered; none for a fixed answer.
    pub server: Option<Tag>,
    /// Outbound carrying a destination lookup through an implicit resolver.
    pub via: Option<Tag>,
    /// The answer's addresses.
    pub addresses: Vec<IpAddr>,
    /// The smallest TTL of the answer.
    pub ttl: Option<u32>,
    /// How long the lookup took.
    pub elapsed: Duration,
    /// Answered from the cache.
    pub cached: bool,
}
/// Told about each lookup made for a flow's destination
/// ([`FlowContext::lookup_trace`]).
pub type LookupTrace = std::sync::Arc<dyn Fn(LookupFacts) + Send + Sync>;
/// Transport used by the original flow.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Network {
    /// Connection-oriented byte stream.
    Tcp,
    /// Datagram session.
    Udp,
    /// ICMP or ICMPv6 echo: a datagram session whose messages are echo
    /// requests and replies to one destination (see
    /// [`crate::datagram`]).
    Icmp,
    /// Another IP protocol (GRE, ESP, SCTP, ...), by its number: a datagram
    /// session whose messages are the IP payloads exchanged with one
    /// destination. Addresses have port 0, like those of ICMP.
    Ip(u8),
}
impl Network {
    /// The IP protocol number of the flow's packets; ICMP's depends on the
    /// address family.
    pub fn ip_protocol(self, ipv6: bool) -> u8 {
        match self {
            Network::Tcp => 6,
            Network::Udp => 17,
            Network::Icmp if ipv6 => 58,
            Network::Icmp => 1,
            Network::Ip(protocol) => protocol,
        }
    }
}
/// Information discovered after admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Observation {
    /// DNS answer for a queried name.
    Resolved(DomainName, Vec<IpAddr>),
    /// Domain recovered from a synthetic IP address.
    FakeIp(DomainName),
    /// Host name observed in application traffic.
    Sniffed(DomainName),
}
/// Why the local dialer needs a destination address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResolvePurpose {
    /// A destination governed by the ordinary DNS policy.
    #[default]
    Destination,
    /// The transport address of a proxy node or WireGuard peer.
    NodeServer,
    /// Resolve a DNS transport address using current-network DNS.
    DnsBootstrap,
}
/// Records the configuration address actually used by a lower transport.
pub trait DialObserver: Send + Sync {
    /// The outbound or endpoint used this server address for the flow.
    fn server_address(&self, kind: crate::component::ComponentKind, tag: &Tag, field: &str);
}
/// Told when a connection made for the flow looks stalled by a path that
/// loses large packets: the TCP handshake passed, then the first flight of
/// TLS got no answer (see `rivulet_transport::mtu`). The connection goes
/// on; whoever set the observer may race a clamped one against it.
pub trait StallObserver: std::fmt::Debug + Send + Sync {
    /// The stall showed both that large packets are lost and that small
    /// ones pass (`conclusive`), or only that nothing came back.
    fn stalled(&self, conclusive: bool);
}
/// A point an outbound reaches while it sets up a flow's connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Milestone {
    /// A name of the node or direct destination is being looked up. Not
    /// reached for an address or for an answer the resolver had at hand.
    Resolving,
    /// A name of the node or direct destination was resolved. Not reached
    /// for an address or for an answer the resolver had at hand.
    Resolved,
    /// The TCP connection or QUIC handshake to the node (or the direct
    /// destination) completed.
    Connected,
    /// TLS to the node completed.
    Secured,
    /// The request asking the node to reach the destination went out.
    /// Reported by outbounds that send it later than the connection is
    /// ready, such as SOCKS5 negotiating first or Naive waiting for its
    /// preamble, and by those that may follow one in a chain.
    Requested,
    /// The node reported that it reached the destination.
    Confirmed,
}
/// Records when a flow's outbound reaches each [`Milestone`]. Every report
/// may be missing; the first report of a milestone counts.
pub trait TimingObserver: Send + Sync {
    /// The flow reached `milestone` now.
    fn reached(&self, milestone: Milestone);
    /// The flow goes over an existing connection or session to the node;
    /// `rtt` is that connection's latest round trip, when it measures one.
    /// Connection milestones reported for this attempt no longer count.
    fn reused(&self, rtt: Option<Duration>);
    /// The round trip to the node as the connection itself measures it.
    fn node_rtt(&self, rtt: Duration);
    /// A direct connection reached the destination at `address`.
    fn destination_address(&self, address: IpAddr) {
        let _ = address;
    }
    /// The flow runs over the path of `source`: its own connection, or a
    /// connection it shares with other flows (`shared`). A later report
    /// replaces it.
    fn path(&self, source: std::sync::Arc<dyn crate::path::PathSource>, shared: bool) {
        let _ = (source, shared);
    }
    /// The flow goes over the session `session`.
    fn session(&self, session: SessionFacts) {
        let _ = session;
    }
    /// The flow's connection reached `address`, for a connection that
    /// hands no path over ([`TimingObserver::path`]), such as one inside
    /// an endpoint's tunnel.
    fn remote(&self, address: SocketAddr) {
        let _ = address;
    }
    /// The flow's destination name was looked up.
    fn looked_up(&self, lookup: LookupFacts) {
        let _ = lookup;
    }
}

/// Hands a flow's milestones on to its observer and keeps the
/// [`PathSource`](crate::path::PathSource) of the connection dialed with
/// it, for a session that gives that source to each flow it carries
/// ([`FlowContext::capturing_path`]).
pub struct SessionDial {
    inner: Option<std::sync::Weak<dyn TimingObserver>>,
    /// The source the dial handed over.
    pub path: crate::path::PathCapture,
}

impl SessionDial {
    fn inner(&self) -> Option<std::sync::Arc<dyn TimingObserver>> {
        self.inner.as_ref()?.upgrade()
    }
}

impl std::fmt::Debug for SessionDial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionDial").finish_non_exhaustive()
    }
}

impl TimingObserver for SessionDial {
    fn reached(&self, milestone: Milestone) {
        if let Some(inner) = self.inner() {
            inner.reached(milestone);
        }
    }
    fn reused(&self, rtt: Option<Duration>) {
        if let Some(inner) = self.inner() {
            inner.reused(rtt);
        }
    }
    fn node_rtt(&self, rtt: Duration) {
        if let Some(inner) = self.inner() {
            inner.node_rtt(rtt);
        }
    }
    fn destination_address(&self, address: IpAddr) {
        if let Some(inner) = self.inner() {
            inner.destination_address(address);
        }
    }
    fn path(&self, source: std::sync::Arc<dyn crate::path::PathSource>, _: bool) {
        self.path.set(source);
    }
    fn session(&self, session: SessionFacts) {
        if let Some(inner) = self.inner() {
            inner.session(session);
        }
    }
    fn remote(&self, address: SocketAddr) {
        if let Some(inner) = self.inner() {
            inner.remote(address);
        }
    }
    fn looked_up(&self, lookup: LookupFacts) {
        if let Some(inner) = self.inner() {
            inner.looked_up(lookup);
        }
    }
}
/// Records TCP attempts with a known destination outcome, excluding cancelled races.
pub trait AddressObserver: std::fmt::Debug + Send + Sync {
    /// A socket reached the address or failed to connect to it.
    fn completed(&self, address: IpAddr, name: Option<&DomainName>, success: bool);
}
/// Where to report the eventual outcome of one numeric proxy destination.
#[derive(Debug)]
pub struct ConnectObservation {
    /// Path on which the tunnel was opened.
    pub observer: std::sync::Arc<dyn AddressObserver>,
    /// Address sent to the proxy.
    pub address: IpAddr,
    /// Original destination name, when known.
    pub name: Option<DomainName>,
}

impl ConnectObservation {
    /// Records the result once the transport knows it.
    pub fn complete(self, success: bool) {
        self.observer
            .completed(self.address, self.name.as_ref(), success);
    }
}

/// Ingress facts and observations attached to a flow.
#[derive(Clone, Debug)]
pub struct FlowContext {
    /// This system dial is the user's direct destination, so socket connection errors
    /// describe that target and may be used as evidence by routing.
    pub direct_destination: bool,
    /// Direct target address evidence for this flow.
    pub address_observer: Option<std::sync::Arc<dyn AddressObserver>>,
    /// Use only IPv4 when the engine retries or adapts a direct connection.
    pub ipv4_only: bool,
    /// The segment size of system TCP sockets: `Some(true)` fits a path MTU
    /// of 1280 (the path is known to lose large packets), `Some(false)`
    /// undoes a clamp that applies to the destination as a whole (a macOS
    /// host route) for an attempt that tests the full size, `None` leaves
    /// it to the system.
    pub mtu_clamp: Option<bool>,
    /// Told when a TLS handshake of the flow's setup stalls.
    pub stall_observer: Option<std::sync::Arc<dyn StallObserver>>,
    /// Observer of the tracked flow, shared through nested transport dials.
    pub dial_observer: Option<std::sync::Weak<dyn DialObserver>>,
    /// Observer of the tracked flow's setup milestones, shared like
    /// [`FlowContext::dial_observer`].
    pub timing: Option<std::sync::Weak<dyn TimingObserver>>,
    /// Session-wide signals are independent of this flow's lifetime.
    pub session_observer: Option<std::sync::Weak<dyn crate::session::SessionObserver>>,
    /// Purpose of address resolution for this dial.
    pub resolve_purpose: ResolvePurpose,
    /// Transport at admission.
    pub network: Network,
    /// Identifier retained across layers.
    pub id: FlowId,
    /// Admitting inbound.
    pub inbound: Tag,
    /// Original source socket.
    pub source: SocketAddr,
    /// Local end of a loopback proxy client's transport socket.
    /// For a SOCKS5 UDP association this is its TCP control socket.
    pub proxy_client_endpoint: Option<SocketAddr>,
    /// Snapshot used at admission.
    pub generation: Generation,
    /// Monotonic admission time.
    pub created: Instant,
    /// Set on the engine's one retry of a connect that failed before any of
    /// the flow's data was sent: a dialer that reuses connections must use a
    /// new one for it.
    pub retry: bool,
    /// A latency measurement must not activate or trigger probes on groups.
    pub latency_probe: bool,
    /// Whether this flow wants the session kept for future reuse. A
    /// transient flow does not evict a session used by ordinary traffic.
    pub retain_session: bool,
    /// A connection-only probe needs any explicit proxy acknowledgment
    /// before the dialer hands off a stream.
    pub confirm_connect: bool,
    /// The flow is for the inbound's own host (a connection from a tailnet
    /// to this node's address there): the engine skips the routing rules
    /// and hands it back to the inbound's own dialer, which delivers it
    /// locally. It still shows among the flows and in the traffic counts.
    pub to_self: bool,
    original: Target,
    observations: Vec<Observation>,
    auth_user: Option<String>,
}
impl FlowContext {
    /// Records the original destination and allocates an id.
    pub fn new(
        network: Network,
        inbound: Tag,
        source: SocketAddr,
        original: Target,
        generation: Generation,
    ) -> Self {
        Self {
            direct_destination: false,
            address_observer: None,
            ipv4_only: false,
            mtu_clamp: None,
            stall_observer: None,
            dial_observer: None,
            timing: None,
            session_observer: None,
            resolve_purpose: ResolvePurpose::Destination,
            network,
            id: FlowId::allocate(),
            inbound,
            source,
            proxy_client_endpoint: None,
            generation,
            created: Instant::now(),
            retry: false,
            latency_probe: false,
            retain_session: true,
            confirm_connect: false,
            to_self: false,
            original,
            observations: Vec::new(),
            auth_user: None,
        }
    }
    /// Returns the destination supplied by the inbound.
    pub fn original_target(&self) -> &Target {
        &self.original
    }
    /// Appends a discovery without replacing earlier evidence.
    pub fn observe(&mut self, value: Observation) {
        self.observations.push(value);
    }
    /// Returns discoveries in arrival order.
    pub fn observations(&self) -> &[Observation] {
        &self.observations
    }
    /// Records the user name the inbound authenticated, or `None` for an
    /// anonymous client. Routing matches it against `auth_user` rules.
    pub fn set_auth_user(&mut self, user: Option<String>) {
        self.auth_user = user;
    }
    /// Returns the user name the inbound authenticated, if any.
    pub fn auth_user(&self) -> Option<&str> {
        self.auth_user.as_deref()
    }
    fn timing(&self) -> Option<std::sync::Arc<dyn TimingObserver>> {
        self.timing.as_ref()?.upgrade()
    }
    /// Reports that the flow reached `milestone` now.
    pub fn reached(&self, milestone: Milestone) {
        if let Some(observer) = self.timing() {
            observer.reached(milestone);
        }
    }
    /// Reports that the flow goes over an existing connection to the node.
    pub fn reused(&self, rtt: Option<Duration>) {
        if let Some(observer) = self.timing() {
            observer.reused(rtt);
        }
    }
    /// Reports the round trip to the node the connection measured.
    pub fn node_rtt(&self, rtt: Duration) {
        if let Some(observer) = self.timing() {
            observer.node_rtt(rtt);
        }
    }
    /// Hands the flow the path its connection runs over (see
    /// [`TimingObserver::path`]).
    pub fn path(&self, source: std::sync::Arc<dyn crate::path::PathSource>, shared: bool) {
        if let Some(observer) = self.timing() {
            observer.path(source, shared);
        }
    }
    /// A copy of this context for dialing a session's connection: milestones
    /// still reach the flow, and the connection's path source is kept in
    /// the returned [`SessionDial`] instead of going to the flow. Keep it
    /// for as long as the dial runs.
    pub fn capturing_path(&self) -> (FlowContext, std::sync::Arc<SessionDial>) {
        let dial = std::sync::Arc::new(SessionDial {
            inner: self.timing.clone(),
            path: crate::path::PathCapture::default(),
        });
        let mut ctx = self.clone();
        let observer: std::sync::Arc<dyn TimingObserver> = dial.clone();
        ctx.timing = Some(std::sync::Arc::downgrade(&observer));
        (ctx, dial)
    }
    /// Reports that the flow goes over the session `session`.
    pub fn session(&self, session: SessionFacts) {
        if let Some(observer) = self.timing() {
            observer.session(session);
        }
    }
    /// Reports the address the flow's connection reached
    /// ([`TimingObserver::remote`]).
    pub fn remote(&self, address: SocketAddr) {
        if let Some(observer) = self.timing() {
            observer.remote(address);
        }
    }
    /// Where to report the lookups made for the flow's destination, when
    /// anyone listens.
    pub fn lookup_trace(&self) -> Option<LookupTrace> {
        let observer = self.timing.clone()?;
        Some(std::sync::Arc::new(move |lookup| {
            if let Some(observer) = observer.upgrade() {
                observer.looked_up(lookup);
            }
        }))
    }
    /// Reports the address a direct connection reached the destination at.
    pub fn destination_address(&self, address: IpAddr) {
        if let Some(observer) = self.timing() {
            observer.destination_address(address);
        }
    }
    /// Wraps a name resolution so that the flow reaches
    /// [`Milestone::Resolving`] when it has to wait and
    /// [`Milestone::Resolved`] when it answers, and neither when it answered
    /// on its first poll (an answer the resolver had at hand). A failed
    /// resolution is not resolved.
    /// The same wrapper over a stream of address batches reports it at the
    /// first batch that answers.
    pub fn resolving<F: Unpin>(&self, future: F) -> Resolving<'_, F> {
        Resolving {
            flow: self,
            future,
            state: ResolvingState::Unpolled,
        }
    }
}

/// See [`FlowContext::resolving`]. As a stream (of address batches), it
/// reports the milestone at the first item that is an answer.
pub struct Resolving<'a, F> {
    flow: &'a FlowContext,
    future: F,
    state: ResolvingState,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResolvingState {
    Unpolled,
    Waited,
    Done,
}
impl<F> Resolving<'_, F> {
    // Called with whether an answer just arrived; a failure or nothing yet
    // leaves the resolution waiting for one.
    fn advance(&mut self, answered: bool) {
        match (self.state, answered) {
            (ResolvingState::Done, _) => {}
            (ResolvingState::Waited, true) => {
                self.flow.reached(Milestone::Resolved);
                self.state = ResolvingState::Done;
            }
            (ResolvingState::Unpolled, true) => self.state = ResolvingState::Done,
            (ResolvingState::Unpolled, false) => {
                self.flow.reached(Milestone::Resolving);
                self.state = ResolvingState::Waited;
            }
            (ResolvingState::Waited, false) => {}
        }
    }
}
impl<F> std::fmt::Debug for Resolving<'_, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolving").finish_non_exhaustive()
    }
}
impl<T, E, F: Future<Output = Result<T, E>> + Unpin> Future for Resolving<'_, F> {
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let output = Pin::new(&mut self.future).poll(cx);
        self.advance(matches!(output, Poll::Ready(Ok(_))));
        output
    }
}
impl<T, E, S: futures_core::Stream<Item = Result<T, E>> + Unpin> futures_core::Stream
    for Resolving<'_, S>
{
    type Item = S::Item;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        let item = Pin::new(&mut self.future).poll_next(cx);
        self.advance(matches!(item, Poll::Ready(Some(Ok(_)))));
        item
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Reached(Mutex<Vec<Milestone>>);
    impl TimingObserver for Reached {
        fn reached(&self, milestone: Milestone) {
            self.0.lock().unwrap().push(milestone);
        }
        fn reused(&self, _: Option<Duration>) {}
        fn node_rtt(&self, _: Duration) {}
    }

    fn flow() -> (FlowContext, Arc<Reached>, Arc<dyn TimingObserver>) {
        let reached = Arc::new(Reached::default());
        let observer: Arc<dyn TimingObserver> = reached.clone();
        let mut flow = FlowContext::new(
            Network::Tcp,
            Tag::new("test").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 9)),
            Target::Socket(SocketAddr::from(([127, 0, 0, 1], 80))),
            Generation::default(),
        );
        flow.timing = Some(Arc::downgrade(&observer));
        (flow, reached, observer)
    }

    /// Polls `resolving` `polls` times.
    fn poll_all<S>(resolving: &mut S, polls: usize)
    where
        S: futures_core::Stream + Unpin,
    {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        for _ in 0..polls {
            let _ = Pin::new(&mut *resolving).poll_next(&mut cx);
        }
    }

    /// A stream that yields `items` in order, `None` meaning not ready yet.
    struct Script(std::collections::VecDeque<Option<Result<u8, ()>>>);
    impl futures_core::Stream for Script {
        type Item = Result<u8, ()>;
        fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.0.pop_front() {
                Some(Some(item)) => Poll::Ready(Some(item)),
                Some(None) => Poll::Pending,
                None => Poll::Ready(None),
            }
        }
    }

    /// A resolution that was waited for reaches `Resolved` at its first
    /// answer; a failure reaches nothing.
    #[test]
    fn only_an_answer_resolves() {
        for (script, expected) in [
            (
                vec![None, Some(Ok(1))],
                vec![Milestone::Resolving, Milestone::Resolved],
            ),
            (vec![None, Some(Err(()))], vec![Milestone::Resolving]),
            (
                vec![None, Some(Err(())), Some(Ok(1))],
                vec![Milestone::Resolving, Milestone::Resolved],
            ),
            // An answer at hand on the first poll took no time.
            (vec![Some(Ok(1))], vec![]),
        ] {
            let (flow, reached, _observer) = flow();
            let polls = script.len();
            let mut resolving = flow.resolving(Script(script.into_iter().collect()));
            poll_all(&mut resolving, polls);
            assert_eq!(*reached.0.lock().unwrap(), expected);
        }
        // The same for a single resolution.
        let (flow, reached, _observer) = flow();
        let mut first = true;
        let mut resolving = flow.resolving(std::future::poll_fn(|_| {
            if std::mem::take(&mut first) {
                Poll::Pending
            } else {
                Poll::Ready(Err::<u8, ()>(()))
            }
        }));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(Pin::new(&mut resolving).poll(&mut cx).is_pending());
        assert!(Pin::new(&mut resolving).poll(&mut cx).is_ready());
        assert_eq!(*reached.0.lock().unwrap(), [Milestone::Resolving]);
    }
}
