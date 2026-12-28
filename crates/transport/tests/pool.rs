use rivulet_core::{
    addr::Target,
    buf::{AllocHint, BufPool},
    cancel::CancellationToken,
    compat,
    component::BoxFuture,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    stream::Duplex,
};
use rivulet_transport::pool::*;
use std::{
    future::poll_fn,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Semaphore, watch},
    task::yield_now,
    time::advance,
};

/// Local address every fake session stream reports.
const LOCAL: &str = "192.0.2.7:4567";

struct Fake {
    state: watch::Sender<SessionState>,
    opens: AtomicUsize,
}
impl Session for Fake {
    fn open_stream<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        assert_eq!(*self.state.borrow(), SessionState::Ready);
        self.opens.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            let (io, mut peer) = tokio::io::duplex(256);
            tokio::spawn(async move {
                let (mut read, mut write) = tokio::io::split(&mut peer);
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
            Ok(compat::from_tokio_with_local_addr(
                io,
                BufPool::new(4096),
                Some(LOCAL.parse().unwrap()),
            ))
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        target: &'a Target,
        addressing: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        assert_eq!(*self.state.borrow(), SessionState::Ready);
        self.opens.fetch_add(1, Ordering::SeqCst);
        let echo = Arc::new(Mutex::new(Echo {
            queue: Default::default(),
            waker: None,
            fixed: (addressing == UdpAddressing::Connected).then(|| target.clone()),
        }));
        Box::pin(async move {
            Ok(DatagramSession {
                recv: Box::pin(EchoHalf(echo.clone())),
                send: Box::pin(EchoHalf(echo)),
            })
        })
    }
    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.subscribe()
    }
}
/// Datagrams sent come back, from the stream's target when connected.
struct Echo {
    queue: std::collections::VecDeque<Datagram>,
    waker: Option<std::task::Waker>,
    fixed: Option<Target>,
}
struct EchoHalf(Arc<Mutex<Echo>>);
impl RecvDatagrams for EchoHalf {
    fn poll_recv(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<Option<Datagram>>> {
        let mut echo = self.0.lock().unwrap();
        match echo.queue.pop_front() {
            Some(d) => std::task::Poll::Ready(Ok(Some(d))),
            None => {
                echo.waker = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        }
    }
}
impl SendDatagrams for EchoHalf {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn start_send(self: std::pin::Pin<&mut Self>, mut packet: Datagram) -> std::io::Result<()> {
        let mut echo = self.0.lock().unwrap();
        if let Some(target) = &echo.fixed {
            packet.peer = target.clone();
        }
        echo.queue.push_back(packet);
        if let Some(w) = echo.waker.take() {
            w.wake();
        }
        Ok(())
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_close(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}
struct Factory {
    started: AtomicUsize,
    gate: Semaphore,
    sessions: Arc<Mutex<Vec<Weak<Fake>>>>,
    /// Connections established and dropped before their protocol started.
    discarded: Arc<AtomicUsize>,
    /// The next establish fails after passing the gate.
    fail_next: AtomicBool,
}
/// A connection whose session is created on start, recording a discard.
struct Pending {
    sessions: Arc<Mutex<Vec<Weak<Fake>>>>,
    started: bool,
    discarded: Arc<AtomicUsize>,
}
impl Established for Pending {
    fn start(mut self: Box<Self>) -> Arc<dyn Session> {
        self.started = true;
        let session = Arc::new(Fake {
            state: watch::channel(SessionState::Ready).0,
            opens: AtomicUsize::new(0),
        });
        self.sessions.lock().unwrap().push(Arc::downgrade(&session));
        session
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.started {
            self.discarded.fetch_add(1, Ordering::SeqCst);
        }
    }
}
impl SessionConnector for Factory {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.gate.acquire().await.unwrap().forget();
            let session = Arc::new(Fake {
                state: watch::channel(SessionState::Ready).0,
                opens: AtomicUsize::new(0),
            });
            self.sessions.lock().unwrap().push(Arc::downgrade(&session));
            Ok(session as Arc<dyn Session>)
        })
    }
    fn establish(&self) -> BoxFuture<'_, Result<Box<dyn Established>, FlowError>> {
        Box::pin(async {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.gate.acquire().await.unwrap().forget();
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err(FlowError::new(FlowErrorKind::Refused, "attempt failed"));
            }
            Ok(Box::new(Pending {
                sessions: self.sessions.clone(),
                started: false,
                discarded: self.discarded.clone(),
            }) as Box<dyn Established>)
        })
    }
}
impl Factory {
    fn session(&self, index: usize) -> Arc<Fake> {
        self.sessions.lock().unwrap()[index].upgrade().unwrap()
    }
    fn attempts(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }
}
fn setup(sessions: usize, streams: usize) -> (Arc<Factory>, Arc<SessionPool>, CancellationToken) {
    setup_with(sessions, streams, Strategy::Fill)
}
fn setup_with(
    sessions: usize,
    streams: usize,
    strategy: Strategy,
) -> (Arc<Factory>, Arc<SessionPool>, CancellationToken) {
    setup_policy(sessions, streams, strategy, ConnectPolicy::Shared)
}
fn setup_policy(
    sessions: usize,
    streams: usize,
    strategy: Strategy,
    policy: ConnectPolicy,
) -> (Arc<Factory>, Arc<SessionPool>, CancellationToken) {
    let factory = Arc::new(Factory {
        started: AtomicUsize::new(0),
        gate: Semaphore::new(0),
        sessions: Arc::default(),
        discarded: Arc::default(),
        fail_next: AtomicBool::new(false),
    });
    let opts = PoolOptions {
        max_sessions: sessions.try_into().unwrap(),
        max_streams: streams.try_into().unwrap(),
        idle_timeout: Duration::from_secs(5),
        strategy,
    };
    let token = CancellationToken::new();
    let pool = SessionPool::with_policy(factory.clone(), opts, policy, &token);
    (factory, Arc::new(pool), token)
}
fn request(pool: &Arc<SessionPool>) -> tokio::task::JoinHandle<Result<Duplex, FlowError>> {
    request_to(pool, 80)
}
fn request_to(
    pool: &Arc<SessionPool>,
    port: u16,
) -> tokio::task::JoinHandle<Result<Duplex, FlowError>> {
    let pool = pool.clone();
    tokio::spawn(async move {
        pool.open_stream(None, &Target::Socket(([127, 0, 0, 1], port).into()))
            .await
    })
}
fn per_request(per_target: usize, total: usize) -> ConnectPolicy {
    ConnectPolicy::PerRequest {
        per_target: per_target.try_into().unwrap(),
        total: total.try_into().unwrap(),
    }
}
#[tokio::test(start_paused = true)]
async fn only_probe_exclusive_sessions_leave_after_the_last_stream() {
    let (factory, pool, _) = setup(1, 3);
    factory.gate.add_permits(3);
    let target = Target::Socket(([127, 0, 0, 1], 80).into());
    let mut probe = rivulet_core::flow::FlowContext::new(
        rivulet_core::flow::Network::Tcp,
        rivulet_core::tag::Tag::new("test").unwrap(),
        ([127, 0, 0, 1], 9).into(),
        target.clone(),
        rivulet_core::generation::Generation::default(),
    );
    probe.latency_probe = true;
    probe.retain_session = false;
    let open = || pool.open_stream(Some(&probe), &target);
    let first = open().await.unwrap();
    let second = open().await.unwrap();
    drop(first);
    assert_eq!(factory.attempts(), 1);
    drop(second);

    let third = open().await.unwrap();
    assert_eq!(factory.attempts(), 2);
    // Ordinary traffic joins while the probe is active and ends first.
    drop(pool.open_stream(None, &target).await.unwrap());
    drop(third);
    // A probe borrowing that idle session must also leave it reusable.
    drop(open().await.unwrap());
    drop(pool.open_stream(None, &target).await.unwrap());
    assert_eq!(factory.attempts(), 2);
}

#[tokio::test(start_paused = true)]
async fn single_connect_limits_and_idle_expiry() {
    let (factory, pool, _) = setup(2, 2);
    let requests: Vec<_> = (0..5).map(|_| request(&pool)).collect();
    yield_now().await;
    assert_eq!(factory.attempts(), 1);
    factory.gate.add_permits(2);
    yield_now().await;
    assert_eq!(factory.attempts(), 2);
    assert_eq!(factory.session(0).opens.load(Ordering::SeqCst), 2);
    assert_eq!(factory.session(1).opens.load(Ordering::SeqCst), 2);
    let (mut ready, mut waiting): (Vec<_>, _) = requests.into_iter().partition(|h| h.is_finished());
    assert_eq!(waiting.len(), 1);
    let Duplex { recv, send } = ready.pop().unwrap().await.unwrap().unwrap();
    drop(send);
    yield_now().await;
    assert!(!waiting[0].is_finished());
    drop(recv);
    drop(waiting.pop().unwrap().await.unwrap().unwrap());
    for handle in ready {
        drop(handle.await.unwrap().unwrap());
    }
    advance(Duration::from_secs(4)).await;
    assert!(
        factory
            .sessions
            .lock()
            .unwrap()
            .iter()
            .all(|s| s.upgrade().is_some())
    );
    advance(Duration::from_secs(1)).await;
    yield_now().await;
    assert!(
        factory
            .sessions
            .lock()
            .unwrap()
            .iter()
            .all(|s| s.upgrade().is_none())
    );
}

#[tokio::test(start_paused = true)]
async fn goaway_and_remote_capacity_changes() {
    let (factory, pool, _) = setup(2, 4);
    factory.gate.add_permits(2);
    let old = request(&pool).await.unwrap().unwrap();
    let first = factory.session(0);
    first.state.send_replace(SessionState::Draining);
    let live = request(&pool).await.unwrap().unwrap();
    let second = factory.session(1);
    second.state.send_replace(SessionState::Full);
    let waiting = request(&pool);
    yield_now().await;
    assert!(!waiting.is_finished());
    second.state.send_replace(SessionState::Ready);
    drop(waiting.await.unwrap().unwrap());
    assert_eq!(first.opens.load(Ordering::SeqCst), 1);
    assert_eq!(second.opens.load(Ordering::SeqCst), 2);
    drop(first);
    second.state.send_replace(SessionState::Closed);
    drop(live);
    drop(old);
    yield_now().await;
    assert!(factory.sessions.lock().unwrap()[0].upgrade().is_none());
}
#[tokio::test(start_paused = true)]
async fn cancellation_releases_connect_and_preserves_streams() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (factory, pool, token) = setup(2, 1);
    let abandoned = request(&pool);
    let surviving = request(&pool);
    yield_now().await;
    abandoned.abort();
    yield_now().await;
    assert_eq!(factory.attempts(), 2);
    factory.gate.add_permits(1);
    let live = surviving.await.unwrap().unwrap();
    let next = request(&pool);
    let waiter = request(&pool);
    yield_now().await;
    assert_eq!(factory.attempts(), 3);
    token.cancel();
    for job in [next, waiter, request(&pool)] {
        assert_eq!(
            job.await.unwrap().unwrap_err().kind,
            FlowErrorKind::Cancelled
        );
    }
    assert_eq!(factory.attempts(), 3);
    let mut io = compat::into_tokio(live, BufPool::new(128));
    io.write_all(b"ok").await.unwrap();
    io.flush().await.unwrap();
    let mut reply = [0; 2];
    io.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ok");
}

#[tokio::test(start_paused = true)]
async fn replaces_disconnected_session_with_outstanding_handles() {
    let (factory, pool, _) = setup(1, 1);
    factory.gate.add_permits(2);
    let old = request(&pool).await.unwrap().unwrap();
    let waiting = request(&pool);
    yield_now().await;
    assert_eq!(factory.attempts(), 1);
    factory.session(0).state.send_replace(SessionState::Closed);
    let new = waiting.await.unwrap().unwrap();
    assert_eq!(factory.attempts(), 2);
    drop((old, new));
}
#[tokio::test(start_paused = true)]
async fn pooled_streams_forward_alloc_hints() {
    let (factory, pool, _) = setup(1, 1);
    factory.gate.add_permits(1);
    let mut stream = request(&pool).await.unwrap().unwrap();
    assert_eq!(stream.send.local_addr(), Some(LOCAL.parse().unwrap()));
    stream.recv.as_mut().set_alloc_hint(AllocHint::new(12, 6));
    let mut chunk = BufPool::new(64).allocate(0, 4, 0);
    chunk.append(b"echo");
    poll_fn(|cx| stream.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    stream.send.as_mut().start_send(chunk).unwrap();
    poll_fn(|cx| stream.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    let buf = poll_fn(|cx| stream.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(buf.as_slice(), b"echo");
    assert!(buf.headroom() >= 12 && buf.tailroom() >= 6, "{buf:?}");
}

fn balanced(min_streams: usize) -> Strategy {
    Strategy::Balanced {
        min_streams: min_streams.try_into().unwrap(),
    }
}
fn opens(factory: &Factory) -> Vec<usize> {
    let sessions = factory.sessions.lock().unwrap();
    sessions
        .iter()
        .map(|s| s.upgrade().map_or(0, |s| s.opens.load(Ordering::SeqCst)))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn fill_uses_the_oldest_session_with_room() {
    let (factory, pool, _) = setup(3, 2);
    factory.gate.add_permits(3);
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(request(&pool).await.unwrap().unwrap());
    }
    assert_eq!(opens(&factory), [2, 2]);
    // Freeing a slot on the first session sends the next stream there.
    held.remove(0);
    yield_now().await;
    held.push(request(&pool).await.unwrap().unwrap());
    assert_eq!(opens(&factory), [3, 2]);
}

#[tokio::test(start_paused = true)]
async fn balanced_spreads_streams_and_opens_at_min_streams() {
    let (factory, pool, _) = setup_with(3, 100, balanced(2));
    factory.gate.add_permits(3);
    let mut held = Vec::new();
    for _ in 0..2 {
        held.push(request(&pool).await.unwrap().unwrap());
    }
    // The only session carries min_streams, so the next stream opens another.
    assert_eq!(opens(&factory), [2]);
    held.push(request(&pool).await.unwrap().unwrap());
    assert_eq!(opens(&factory), [2, 1]);
    // The second session is the least busy until it also reaches 2.
    held.push(request(&pool).await.unwrap().unwrap());
    assert_eq!(opens(&factory), [2, 2]);
    held.push(request(&pool).await.unwrap().unwrap());
    held.push(request(&pool).await.unwrap().unwrap());
    assert_eq!(opens(&factory), [2, 2, 2]);
    // At the session limit the least busy (oldest on a tie) takes more.
    held.push(request(&pool).await.unwrap().unwrap());
    held.push(request(&pool).await.unwrap().unwrap());
    assert_eq!(opens(&factory), [3, 3, 2]);
    // Releasing streams of the second session makes it the least busy.
    let second: Vec<_> = [3, 2].into_iter().map(|i| held.remove(i)).collect();
    drop(second);
    yield_now().await;
    held.push(request(&pool).await.unwrap().unwrap());
    assert_eq!(opens(&factory), [3, 4, 2]);
    assert_eq!(factory.attempts(), 3);
}

#[tokio::test(start_paused = true)]
async fn balanced_reuses_while_another_session_connects() {
    let (factory, pool, _) = setup_with(2, 3, balanced(1));
    factory.gate.add_permits(1);
    let first = request(&pool).await.unwrap().unwrap();
    // The next stream starts a connect (the session reached min_streams);
    // streams arriving meanwhile use the existing session up to max_streams.
    let connecting = request(&pool);
    yield_now().await;
    assert_eq!(factory.attempts(), 2);
    let a = request(&pool).await.unwrap().unwrap();
    let b = request(&pool).await.unwrap().unwrap();
    assert_eq!(opens(&factory), [3]);
    let waiting = request(&pool);
    yield_now().await;
    assert!(!waiting.is_finished() && !connecting.is_finished());
    factory.gate.add_permits(1);
    drop(connecting.await.unwrap().unwrap());
    drop(waiting.await.unwrap().unwrap());
    assert_eq!(opens(&factory), [3, 2]);
    drop((first, a, b));
}

#[tokio::test(start_paused = true)]
async fn udp_streams_share_sessions_and_hold_slots() {
    let (factory, pool, _) = setup(1, 2);
    factory.gate.add_permits(1);
    let target = Target::Socket(([192, 0, 2, 1], 53).into());
    let other = Target::Socket(([192, 0, 2, 2], 53).into());
    let mut connected = pool
        .open_datagrams(None, &target, UdpAddressing::Connected)
        .await
        .unwrap();
    let mut cone = pool
        .open_datagrams(None, &target, UdpAddressing::PerPacket)
        .await
        .unwrap();
    assert_eq!(opens(&factory), [2]);
    // Both slots are taken: a TCP stream waits for one.
    let waiting = request(&pool);
    yield_now().await;
    assert!(!waiting.is_finished());
    let pool_bufs = BufPool::new(1024);
    for (session, expected) in [(&mut connected, &target), (&mut cone, &other)] {
        let mut payload = pool_bufs.allocate(0, 2, 0);
        payload.append(b"hi");
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: other.clone(),
                payload,
            })
            .unwrap();
        let back = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (&back.peer, back.payload.as_slice()),
            (expected, b"hi".as_slice())
        );
    }
    drop(connected);
    drop(waiting.await.unwrap().unwrap());
    drop(cone);
}

#[tokio::test(start_paused = true)]
async fn udp_unsupported_by_default() {
    struct TcpOnly(watch::Sender<SessionState>);
    impl Session for TcpOnly {
        fn open_stream<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
            unreachable!()
        }
        fn state(&self) -> watch::Receiver<SessionState> {
            self.0.subscribe()
        }
    }
    struct Connector;
    impl SessionConnector for Connector {
        fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
            Box::pin(async {
                Ok(Arc::new(TcpOnly(watch::channel(SessionState::Ready).0)) as Arc<dyn Session>)
            })
        }
    }
    let pool = SessionPool::new(
        Arc::new(Connector),
        PoolOptions {
            max_sessions: 1.try_into().unwrap(),
            max_streams: 1.try_into().unwrap(),
            idle_timeout: Duration::from_secs(5),
            strategy: Strategy::Fill,
        },
        &CancellationToken::new(),
    );
    let target = Target::Socket(([192, 0, 2, 1], 53).into());
    let error = pool
        .open_datagrams(None, &target, UdpAddressing::Connected)
        .await
        .unwrap_err();
    assert_eq!(error.kind, FlowErrorKind::Unsupported);
    // The failed open released its slot.
    let again = pool
        .open_datagrams(None, &target, UdpAddressing::Connected)
        .await;
    assert_eq!(again.unwrap_err().kind, FlowErrorKind::Unsupported);
}

#[tokio::test(start_paused = true)]
async fn invalidate_retires_sessions() {
    let (factory, pool, _) = setup(1, 4);
    factory.gate.add_permits(3);
    let old = request(&pool).await.unwrap().unwrap();
    let idle = request(&pool).await.unwrap().unwrap();
    drop(idle);
    pool.invalidate();
    // A new stream goes to a new session even though the old one has room,
    // and retired sessions do not count toward max_sessions.
    let new = request(&pool).await.unwrap().unwrap();
    assert_eq!(factory.attempts(), 2);
    assert_eq!(opens(&factory), [2, 1]);
    // The old session's stream keeps working; the session goes once it ends.
    let mut io = compat::into_tokio(old, BufPool::new(128));
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        io.write_all(b"ok").await.unwrap();
        io.flush().await.unwrap();
        let mut reply = [0; 2];
        io.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"ok");
    }
    assert!(factory.sessions.lock().unwrap()[0].upgrade().is_some());
    drop(io);
    yield_now().await;
    assert!(factory.sessions.lock().unwrap()[0].upgrade().is_none());
    // An idle session is released at once.
    drop(new);
    yield_now().await;
    pool.invalidate();
    yield_now().await;
    assert!(factory.sessions.lock().unwrap()[1].upgrade().is_none());
    drop(request(&pool).await.unwrap().unwrap());
    assert_eq!(factory.attempts(), 3);
}

#[tokio::test(start_paused = true)]
async fn session_connected_across_invalidation_serves_only_its_request() {
    let (factory, pool, _) = setup(2, 4);
    let first = request(&pool);
    yield_now().await;
    pool.invalidate();
    factory.gate.add_permits(2);
    drop(first.await.unwrap().unwrap());
    assert_eq!(factory.attempts(), 1);
    drop(request(&pool).await.unwrap().unwrap());
    assert_eq!(factory.attempts(), 2);
}

/// What was sent before a network change may have had nowhere to go: the
/// requests do not wait for that attempt's timeout.
#[tokio::test(start_paused = true)]
async fn attempts_start_over_when_the_network_changes() {
    for (policy, each) in [(ConnectPolicy::Shared, 1), (per_request(8, 8), 2)] {
        let (factory, pool, _) = setup_policy(1, 8, Strategy::Fill, policy);
        let requests = [request(&pool), request(&pool)];
        yield_now().await;
        assert_eq!(factory.attempts(), each);
        pool.network_changed();
        for _ in 0..3 {
            yield_now().await;
        }
        assert_eq!(factory.attempts(), 2 * each, "{policy:?}");
        factory.gate.add_permits(each);
        for request in requests {
            drop(request.await.unwrap().unwrap());
        }
        assert_eq!(factory.attempts(), 2 * each);
    }
}

/// Two requests that find no session each establish a connection; the
/// second uses the session the first started and drops its own unstarted
/// connection, but only once that connection is up.
#[tokio::test(start_paused = true)]
async fn per_request_connects_race_and_the_loser_is_dropped_unstarted() {
    let (factory, pool, _) = setup_policy(1, 8, Strategy::Fill, per_request(8, 8));
    let first = request(&pool);
    let second = request(&pool);
    yield_now().await;
    assert_eq!(factory.attempts(), 2, "the session limit does not apply");
    factory.gate.add_permits(1);
    let first = first.await.unwrap().unwrap();
    assert_eq!(factory.sessions.lock().unwrap().len(), 1);
    yield_now().await;
    assert!(!second.is_finished(), "waits for its own connection");
    factory.gate.add_permits(1);
    let second = second.await.unwrap().unwrap();
    assert_eq!(factory.sessions.lock().unwrap().len(), 1);
    assert_eq!(factory.discarded.load(Ordering::SeqCst), 1);
    assert_eq!(factory.session(0).opens.load(Ordering::SeqCst), 2);
    // With a usable session nothing is dialed.
    drop(request(&pool).await.unwrap().unwrap());
    assert_eq!(factory.attempts(), 2);
    drop((first, second));
}

/// Admission is per target and in all, counting requests that connect or
/// hold a stream; a failed attempt fails only its own request and frees
/// its admission.
#[tokio::test(start_paused = true)]
async fn per_request_admission_and_failures() {
    let (factory, pool, _) = setup_policy(1, 8, Strategy::Fill, per_request(2, 3));
    let a = request_to(&pool, 80);
    let b = request_to(&pool, 80);
    let c = request_to(&pool, 80);
    let d = request_to(&pool, 81);
    let e = request_to(&pool, 82);
    yield_now().await;
    assert_eq!(factory.attempts(), 3, "two for port 80, one for 81");
    factory.fail_next.store(true, Ordering::SeqCst);
    factory.gate.add_permits(1);
    assert_eq!(a.await.unwrap().unwrap_err().kind, FlowErrorKind::Refused);
    yield_now().await;
    assert_eq!(
        factory.attempts(),
        4,
        "the freed admission goes to a waiter"
    );
    factory.gate.add_permits(3);
    let (b, d) = (b.await.unwrap().unwrap(), d.await.unwrap().unwrap());
    let next = if c.is_finished() { c } else { e };
    let next = next.await.unwrap().unwrap();
    assert_eq!(factory.sessions.lock().unwrap().len(), 1);
    assert_eq!(factory.discarded.load(Ordering::SeqCst), 2);
    // Releasing a stream admits the last waiter.
    drop(b);
    yield_now().await;
    drop((d, next));
}

#[tokio::test(start_paused = true)]
async fn a_retry_gets_a_session_of_its_own() {
    let (factory, pool, _) = setup(4, 8);
    factory.gate.add_permits(2);
    let first = request(&pool).await.unwrap().unwrap();
    assert_eq!(factory.attempts(), 1);
    // A second stream shares the session; a retry does not.
    let shared = request(&pool).await.unwrap().unwrap();
    assert_eq!(factory.attempts(), 1);
    let target = Target::Socket(([127, 0, 0, 1], 80).into());
    let retried = pool
        .open_stream_on_new_session(None, &target)
        .await
        .unwrap();
    assert_eq!(factory.attempts(), 2);
    assert_eq!(factory.session(0).opens.load(Ordering::SeqCst), 2);
    assert_eq!(factory.session(1).opens.load(Ordering::SeqCst), 1);
    drop((first, shared, retried));
}

/// A request whose own connection has stalled (the server was out of
/// reach) moves to the first session another request gets, and its
/// attempt is dropped; a young attempt waits for its own connection.
#[tokio::test(start_paused = true)]
async fn a_stalled_per_request_connect_gives_way_to_a_new_session() {
    /// The first attempt never connects; later ones connect at once.
    struct StallFirst {
        attempts: AtomicUsize,
        sessions: Arc<Mutex<Vec<Weak<Fake>>>>,
        discarded: Arc<AtomicUsize>,
    }
    impl SessionConnector for StallFirst {
        fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
            unreachable!("per-request pools establish")
        }
        fn establish(&self) -> BoxFuture<'_, Result<Box<dyn Established>, FlowError>> {
            let first = self.attempts.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move {
                if first {
                    std::future::pending::<()>().await;
                }
                Ok(Box::new(Pending {
                    sessions: self.sessions.clone(),
                    started: false,
                    discarded: self.discarded.clone(),
                }) as Box<dyn Established>)
            })
        }
    }
    let connector = Arc::new(StallFirst {
        attempts: AtomicUsize::new(0),
        sessions: Arc::default(),
        discarded: Arc::default(),
    });
    let opts = PoolOptions {
        max_sessions: 1.try_into().unwrap(),
        max_streams: 8.try_into().unwrap(),
        idle_timeout: Duration::from_secs(5),
        strategy: Strategy::Fill,
    };
    let pool = Arc::new(SessionPool::with_policy(
        connector.clone(),
        opts,
        per_request(8, 8),
        &CancellationToken::new(),
    ));
    let stalled = request(&pool);
    yield_now().await;
    advance(rivulet_transport::pool::STALLED_CONNECT).await;
    // Once the path is back another request's attempt connects at once,
    // and the stalled request takes the same session.
    let fresh = request(&pool).await.unwrap().unwrap();
    let stalled = tokio::time::timeout(Duration::from_millis(1), stalled)
        .await
        .expect("moved to the new session")
        .unwrap()
        .unwrap();
    assert_eq!(connector.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(connector.sessions.lock().unwrap().len(), 1);
    drop((fresh, stalled));
}

/// A path that knows only its round trip.
#[derive(Debug)]
struct RttOnly(Duration);
impl rivulet_core::path::PathSource for RttOnly {
    fn read(&self) -> Option<rivulet_core::path::PathReading> {
        None
    }
    fn rtt(&self) -> Option<Duration> {
        Some(self.0)
    }
}
/// A session that may have measured its own round trip and runs over a
/// path that keeps one.
struct Measured {
    inner: Fake,
    rtt: Option<Duration>,
    path: Arc<dyn rivulet_core::path::PathSource>,
}
impl Session for Measured {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        self.inner.open_stream(target)
    }
    fn state(&self) -> watch::Receiver<SessionState> {
        self.inner.state()
    }
    fn rtt(&self) -> Option<Duration> {
        self.rtt
    }
    fn path(&self) -> Option<Arc<dyn rivulet_core::path::PathSource>> {
        Some(self.path.clone())
    }
}
struct MeasuredFactory(Option<Duration>);
impl SessionConnector for MeasuredFactory {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async {
            Ok(Arc::new(Measured {
                inner: Fake {
                    state: watch::channel(SessionState::Ready).0,
                    opens: AtomicUsize::new(0),
                },
                rtt: self.0,
                path: Arc::new(RttOnly(Duration::from_millis(42))),
            }) as Arc<dyn Session>)
        })
    }
}
/// The round trips a flow was told on reuse.
#[derive(Default)]
struct Reuses {
    rtts: Mutex<Vec<Option<Duration>>>,
    session: std::sync::OnceLock<rivulet_core::flow::SessionFacts>,
}
impl rivulet_core::flow::TimingObserver for Reuses {
    fn reached(&self, _: rivulet_core::flow::Milestone) {}
    fn reused(&self, rtt: Option<Duration>) {
        self.rtts.lock().unwrap().push(rtt);
    }
    fn session(&self, facts: rivulet_core::flow::SessionFacts) {
        self.session.set(facts).unwrap();
    }
    fn node_rtt(&self, _: Duration) {}
}

/// A flow reusing a session is told the session's own round trip, or the
/// one its connection's socket keeps when the session measured none.
#[tokio::test]
async fn a_reused_session_reports_its_round_trip_or_its_paths() {
    for (own, expected) in [
        (Some(Duration::from_millis(7)), Duration::from_millis(7)),
        (None, Duration::from_millis(42)),
    ] {
        let opts = PoolOptions {
            max_sessions: 1.try_into().unwrap(),
            max_streams: 4.try_into().unwrap(),
            idle_timeout: Duration::from_secs(5),
            strategy: Strategy::Fill,
        };
        let token = CancellationToken::new();
        let pool = SessionPool::new(Arc::new(MeasuredFactory(own)), opts, &token);
        let target = Target::Socket(([127, 0, 0, 1], 80).into());
        let mut streams = Vec::new();
        let mut told = Vec::new();
        let mut sessions = Vec::new();
        for n in 1..=2 {
            let reuses = Arc::new(Reuses::default());
            let observer: Arc<dyn rivulet_core::flow::TimingObserver> = reuses.clone();
            let mut flow = rivulet_core::flow::FlowContext::new(
                rivulet_core::flow::Network::Tcp,
                rivulet_core::tag::Tag::new("test").unwrap(),
                ([127, 0, 0, 1], 9).into(),
                target.clone(),
                rivulet_core::generation::Generation::default(),
            );
            flow.timing = Some(Arc::downgrade(&observer));
            streams.push(pool.open_stream(Some(&flow), &target).await.unwrap());
            told.push(reuses.rtts.lock().unwrap().clone());
            let facts = reuses.session.get().unwrap();
            assert_eq!(facts.flows, n);
            sessions.push((facts.id, facts.established_ms));
        }
        assert_eq!(sessions[0], sessions[1]);
        assert_eq!(told, [vec![], vec![Some(expected)]]);
    }
}
