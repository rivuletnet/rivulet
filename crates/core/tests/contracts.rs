//! Engine-facing contracts: pending offers, allocation hints and handoff.
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{AllocHint, Buf, BufPool},
    cancel::CancellationToken,
    compat,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FlowSink, Handoff,
        Inbound, InboundFactory, ResolveStrategy, Resolver, SettingsError, SettingsFactory,
        UdpSupport, ValidatedSettings,
    },
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{AcceptReply, DatagramOffer, StreamOffer},
    stream::Duplex,
    tag::Tag,
};
use std::{
    future::{Future, poll_fn},
    io,
    net::{IpAddr, SocketAddr},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};
use tokio::io::AsyncWriteExt;

/// Polls a future that must complete without waiting.
fn now<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("future was expected to be ready"),
    }
}

fn context(network: Network) -> FlowContext {
    FlowContext::new(
        network,
        Tag::new("in").unwrap(),
        "127.0.0.1:1000".parse().unwrap(),
        Target::Domain(DomainName::new("example.com").unwrap(), 443),
        Generation(1),
    )
}

/// What the inbound side observed for one offer.
#[derive(Debug, PartialEq)]
enum Outcome {
    Accepted(AcceptReply),
    Rejected(FlowErrorKind),
}
type Log = Arc<Mutex<Vec<Outcome>>>;

/// Inbound-side state shared by both fake offers: records the answer, and
/// treats a drop without one as a rejection, as the offer contract requires.
struct Pending {
    log: Log,
    answered: bool,
}
impl Pending {
    fn answer(&mut self, outcome: Outcome) {
        self.answered = true;
        self.log.lock().unwrap().push(outcome);
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.answered {
            self.log
                .lock()
                .unwrap()
                .push(Outcome::Rejected(FlowErrorKind::Io));
        }
    }
}

struct FakeStreamOffer {
    pending: Pending,
    pool: BufPool,
}
impl StreamOffer for FakeStreamOffer {
    fn accept(
        mut self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<Duplex, FlowError>> {
        self.pending.answer(Outcome::Accepted(reply));
        let (local, mut client) = tokio::io::duplex(64);
        let mut stream = compat::from_tokio(local, self.pool.clone());
        stream.recv.as_mut().set_alloc_hint(reply.alloc);
        Box::pin(async move {
            client.write_all(b"hello").await.unwrap();
            Ok(stream)
        })
    }
    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        self.pending.answer(Outcome::Rejected(reason.kind));
        Box::pin(async {})
    }
}

/// A datagram session that never delivers and accepts everything.
struct Silent;
impl RecvDatagrams for Silent {
    fn poll_recv(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<Option<Datagram>>> {
        Poll::Ready(Ok(None))
    }
}
impl SendDatagrams for Silent {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn start_send(self: Pin<&mut Self>, _: Datagram) -> io::Result<()> {
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
struct FakeDatagramOffer(Pending);
impl DatagramOffer for FakeDatagramOffer {
    fn accept(
        mut self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>> {
        self.0.answer(Outcome::Accepted(reply));
        Box::pin(async {
            Ok(DatagramSession {
                recv: Box::pin(Silent),
                send: Box::pin(Silent),
            })
        })
    }
    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        self.0.answer(Outcome::Rejected(reason.kind));
        Box::pin(async {})
    }
}

/// How the fake engine answers.
#[derive(Clone, Copy)]
enum Decision {
    Accept,
    Reject,
    Drop,
}
fn reply() -> AcceptReply {
    AcceptReply::new()
        .with_bound("10.0.0.2:5555".parse().unwrap())
        .with_alloc(AllocHint::new(16, 8))
}
/// Engine side: answers every offer per its decision and keeps accepted flows.
struct Engine {
    decision: Decision,
    streams: Mutex<Vec<Duplex>>,
    sessions: Mutex<Vec<DatagramSession>>,
}
impl Engine {
    fn new(decision: Decision) -> Arc<Self> {
        Arc::new(Self {
            decision,
            streams: Mutex::default(),
            sessions: Mutex::default(),
        })
    }
}
impl FlowSink for Engine {
    fn accept_stream(&self, _: FlowContext, offer: Box<dyn StreamOffer>) {
        match self.decision {
            Decision::Accept => {
                let stream = now(offer.accept(reply())).unwrap();
                self.streams.lock().unwrap().push(stream);
            }
            Decision::Reject => now(offer.reject(FlowError::new(FlowErrorKind::Refused, "no"))),
            Decision::Drop => drop(offer),
        }
    }
    fn accept_datagrams(&self, _: FlowContext, offer: Box<dyn DatagramOffer>) {
        match self.decision {
            Decision::Accept => {
                let session = now(offer.accept(AcceptReply::default())).unwrap();
                self.sessions.lock().unwrap().push(session);
            }
            Decision::Reject => now(offer.reject(FlowError::new(FlowErrorKind::Rejected, "no"))),
            Decision::Drop => drop(offer),
        }
    }
}

#[test]
fn stream_offers_report_accept_reject_and_drop() {
    let pool = BufPool::new(1 << 16);
    for (decision, expected) in [
        (Decision::Accept, Outcome::Accepted(reply())),
        (Decision::Reject, Outcome::Rejected(FlowErrorKind::Refused)),
        (Decision::Drop, Outcome::Rejected(FlowErrorKind::Io)),
    ] {
        let log = Log::default();
        let engine = Engine::new(decision);
        let sink: Arc<dyn FlowSink> = engine.clone();
        let offer = FakeStreamOffer {
            pending: Pending {
                log: log.clone(),
                answered: false,
            },
            pool: pool.clone(),
        };
        sink.accept_stream(context(Network::Tcp), Box::new(offer));
        assert_eq!(*log.lock().unwrap(), [expected]);
        let accepted = engine.streams.lock().unwrap().len();
        assert_eq!(accepted, usize::from(matches!(decision, Decision::Accept)));
    }
}

#[test]
fn accepted_stream_reads_honor_the_replys_hint() {
    let pool = BufPool::new(1 << 16);
    let engine = Engine::new(Decision::Accept);
    let offer = FakeStreamOffer {
        pending: Pending {
            log: Log::default(),
            answered: false,
        },
        pool,
    };
    engine.accept_stream(context(Network::Tcp), Box::new(offer));
    let mut stream = engine.streams.lock().unwrap().pop().unwrap();
    let buf = now(poll_fn(|cx| stream.recv.as_mut().poll_recv(cx)))
        .unwrap()
        .unwrap();
    assert_eq!(buf.as_slice(), b"hello");
    assert!(buf.headroom() >= 16);
    assert!(buf.tailroom() >= 8);
}

#[test]
fn datagram_offers_report_accept_reject_and_drop() {
    for (decision, expected) in [
        (Decision::Accept, Outcome::Accepted(AcceptReply::new())),
        (Decision::Reject, Outcome::Rejected(FlowErrorKind::Rejected)),
        (Decision::Drop, Outcome::Rejected(FlowErrorKind::Io)),
    ] {
        let log = Log::default();
        let engine = Engine::new(decision);
        let offer = FakeDatagramOffer(Pending {
            log: log.clone(),
            answered: false,
        });
        engine.accept_datagrams(context(Network::Udp), Box::new(offer));
        assert_eq!(*log.lock().unwrap(), [expected]);
        let accepted = engine.sessions.lock().unwrap().len();
        assert_eq!(accepted, usize::from(matches!(decision, Decision::Accept)));
    }
}

#[test]
fn compat_reader_reserves_hinted_space_only_after_the_hint() {
    let pool = BufPool::new(1 << 16);
    let (local, mut peer) = tokio::io::duplex(64);
    let mut stream = compat::from_tokio(local, pool);
    let recv = |stream: &mut Duplex| -> Buf {
        now(poll_fn(|cx| stream.recv.as_mut().poll_recv(cx)))
            .unwrap()
            .unwrap()
    };
    now(peer.write_all(b"ab")).unwrap();
    let plain = recv(&mut stream);
    assert_eq!((plain.as_slice(), plain.headroom()), (&b"ab"[..], 0));
    stream.recv.as_mut().set_alloc_hint(AllocHint::new(24, 12));
    now(peer.write_all(b"cd")).unwrap();
    let mut hinted = recv(&mut stream);
    assert_eq!(hinted.as_slice(), b"cd");
    assert!(hinted.headroom() >= 24 && hinted.tailroom() >= 12);
    assert!(hinted.prepend(&[0; 24]) && hinted.append(&[0; 12]));
}

#[test]
fn default_alloc_hint_is_a_no_op() {
    struct Plain;
    impl RecvDatagrams for Plain {
        fn poll_recv(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<io::Result<Option<Datagram>>> {
            Poll::Ready(Ok(None))
        }
    }
    let mut recv: Pin<Box<dyn RecvDatagrams>> = Box::pin(Plain);
    recv.as_mut().set_alloc_hint(AllocHint::new(1, 1));
    assert!(matches!(
        now(poll_fn(|cx| recv.as_mut().poll_recv(cx))),
        Ok(None)
    ));
    assert_eq!(AllocHint::default(), AllocHint::new(0, 0));
}

struct NoDialer(Capabilities);
impl Dialer for NoDialer {
    fn capabilities(&self) -> &Capabilities {
        &self.0
    }
    fn connect<'a>(
        &'a self,
        _: &'a FlowContext,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "test")) })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "test")) })
    }
}
struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "test")) })
    }
}
fn build_context() -> BuildContext {
    BuildContext::new(
        Arc::new(NoDialer(Capabilities {
            tcp: false,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        })),
        Arc::new(NoResolver),
        BufPool::new(0),
        CancellationToken::new(),
    )
}

/// Stand-in for a bound listening socket.
#[derive(Debug)]
struct Listener {
    addr: SocketAddr,
    closed: Arc<AtomicBool>,
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}
struct ListenInbound {
    listener: Arc<Listener>,
}
impl Inbound for ListenInbound {
    fn run(&self, _: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        Box::pin(async { Ok(()) })
    }
    fn handoff(&self) -> Option<Handoff> {
        Some(self.listener.clone())
    }
}
/// Builds listeners from a socket address; counts fresh binds through `closed`.
struct ListenFactory {
    binds: Mutex<Vec<Arc<AtomicBool>>>,
}
impl SettingsFactory for ListenFactory {
    fn type_name(&self) -> &'static str {
        "listen"
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        let addr: SocketAddr = settings.as_str().unwrap().parse().unwrap();
        Ok(Box::new(addr))
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}
impl InboundFactory for ListenFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Inbound>, BuildError> {
        let addr = *settings.downcast_ref::<SocketAddr>().unwrap();
        let inherited = ctx
            .inherited
            .and_then(|resource| resource.downcast::<Listener>().ok())
            .filter(|listener| listener.addr == addr);
        let listener = inherited.unwrap_or_else(|| {
            let closed = Arc::new(AtomicBool::new(false));
            self.binds.lock().unwrap().push(closed.clone());
            Arc::new(Listener { addr, closed })
        });
        Ok(Arc::new(ListenInbound { listener }))
    }
}

#[test]
fn handoff_reaches_the_replacement_and_outlives_the_old_instance() {
    let factory = ListenFactory {
        binds: Mutex::default(),
    };
    let same = factory.validate(&"127.0.0.1:1080".into()).unwrap();
    let old = factory.build(&same, build_context()).unwrap();
    assert!(build_context().inherited.is_none());

    // The old instance is still running while its replacement is prepared.
    let ctx = build_context().with_inherited(old.handoff().unwrap());
    let new = factory.build(&same, ctx).unwrap();
    assert_eq!(factory.binds.lock().unwrap().len(), 1);
    let (old_resource, new_resource) = (old.handoff().unwrap(), new.handoff().unwrap());
    assert!(Arc::ptr_eq(&old_resource, &new_resource));
    drop((old_resource, new_resource));

    drop(old);
    let closed = factory.binds.lock().unwrap()[0].clone();
    assert!(!closed.load(Ordering::SeqCst));
    drop(new);
    assert!(closed.load(Ordering::SeqCst));
}

#[test]
fn unfit_handoff_is_ignored() {
    let factory = ListenFactory {
        binds: Mutex::default(),
    };
    let old = factory
        .build(
            &factory.validate(&"127.0.0.1:1080".into()).unwrap(),
            build_context(),
        )
        .unwrap();
    let moved = factory.validate(&"127.0.0.1:1081".into()).unwrap();
    let ctx = build_context().with_inherited(old.handoff().unwrap());
    let new = factory.build(&moved, ctx).unwrap();
    assert_eq!(factory.binds.lock().unwrap().len(), 2);
    // A foreign resource type is ignored too.
    let foreign: Handoff = Arc::new(42_u32);
    factory
        .build(&moved, build_context().with_inherited(foreign))
        .unwrap();
    assert_eq!(factory.binds.lock().unwrap().len(), 3);
    drop(old);
    assert!(factory.binds.lock().unwrap()[0].load(Ordering::SeqCst));
    assert!(!factory.binds.lock().unwrap()[1].load(Ordering::SeqCst));
    drop(new);
}

#[test]
fn inbounds_offer_no_handoff_by_default() {
    struct Bare;
    impl Inbound for Bare {
        fn run(&self, _: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
            Box::pin(async { Ok(()) })
        }
    }
    assert!(Bare.handoff().is_none());
}

#[test]
fn default_resolve_batches_delivers_one_item() {
    let name = DomainName::new("example.test").unwrap();
    let mut batches = NoResolver.resolve_batches(&name, ResolveStrategy::PreferIpv4);
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(Some(Err(e))) = batches.as_mut().poll_next(&mut cx) else {
        panic!("expected one failed item");
    };
    assert_eq!(e.kind, FlowErrorKind::Dns);
    assert!(matches!(
        batches.as_mut().poll_next(&mut cx),
        Poll::Ready(None)
    ));
}

#[test]
fn flows_record_the_authenticated_user() {
    let mut ctx = context(Network::Tcp);
    assert_eq!(ctx.auth_user(), None, "anonymous by default");
    ctx.set_auth_user(Some("alice".into()));
    assert_eq!(ctx.auth_user(), Some("alice"));
    assert_eq!(ctx.clone().auth_user(), Some("alice"));
    ctx.set_auth_user(None);
    assert_eq!(ctx.auth_user(), None);
}

#[test]
fn build_context_names_the_component() {
    assert!(build_context().tag.is_none());
    let ctx = build_context().with_tag(Tag::new("socks-in").unwrap());
    assert_eq!(ctx.tag.as_ref().map(Tag::as_str), Some("socks-in"));
}

#[test]
fn copied_streams_report_the_given_local_address() {
    let (io, _peer) = tokio::io::duplex(64);
    assert_eq!(
        compat::from_tokio(io, BufPool::new(0)).send.local_addr(),
        None
    );
    let local: SocketAddr = "192.0.2.1:4000".parse().unwrap();
    let (io, _peer) = tokio::io::duplex(64);
    let stream = compat::from_tokio_with_local_addr(io, BufPool::new(0), Some(local));
    assert_eq!(stream.send.local_addr(), Some(local));
}

#[test]
fn build_context_defaults_and_path_resolution() {
    let ctx = build_context();
    assert_eq!(ctx.strategy, ResolveStrategy::PreferIpv4);
    assert!(ctx.base_dir.is_none());
    assert_eq!(
        ctx.resolve_path("certs/ca.pem"),
        std::path::Path::new("certs/ca.pem")
    );
    let ctx = build_context()
        .with_strategy(ResolveStrategy::Ipv6Only)
        .with_base_dir("/etc/rivulet");
    assert_eq!(ctx.strategy, ResolveStrategy::Ipv6Only);
    assert_eq!(
        ctx.resolve_path("certs/ca.pem"),
        std::path::Path::new("/etc/rivulet/certs/ca.pem")
    );
    assert_eq!(
        ctx.resolve_path("/opt/ca.pem"),
        std::path::Path::new("/opt/ca.pem")
    );
}
