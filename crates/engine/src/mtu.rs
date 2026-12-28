//! MTU black holes on the kernel's own TCP connections: recognising a TLS
//! handshake stalled by a path that loses large packets, rescuing it with a
//! clamped connection, and the shadow attempts that test whether the path
//! still loses them. The evidence and conclusions live in
//! [`crate::adaptation`]; reading sockets and clamping them in
//! [`rivulet_transport::mtu`].
//!
//! Evidence comes only from TLS: the server answers a ClientHello within a
//! round trip with more than a segment, and replaying a ClientHello has no
//! effect. A node's handshake is the kernel's own
//! ([`connect_node`]); a direct flow's is the application's, watched before
//! the relay starts ([`guard`]).
use crate::{
    adaptation::{PathState, SHADOW_TIMEOUT},
    insight::Destination,
    relay::{Failure, Peer, Side},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{Buf, BufPool},
    cancel::CancellationToken,
    component::Dialer,
    error::FlowError,
    fd::{AsFd, OwnedFd},
    flow::{FlowContext, StallObserver},
    reason::Reason,
    stream::Duplex,
};
use rivulet_transport::mtu::{STALL_AFTER, clamp_available, tcp_stats};
use std::{
    future::poll_fn,
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

/// How long a rescue may take after the stall: a clamped connection, the
/// replayed ClientHello and the server's answer.
const RESCUE_FOR: Duration = Duration::from_secs(6);
/// A ClientHello longer than this is not waited for.
const MAX_HELLO: usize = 16 * 1024 + 5;
/// How long the rest of a ClientHello may take to arrive.
const HELLO_REST: Duration = Duration::from_secs(1);
/// More than one full-size segment at the usual MTU of 1500: an unclamped
/// attempt that receives this much in order got large packets through.
const FULL_SEGMENT: usize = 1460;

/// Whether the connections of a flow are clamped because a path is known
/// to lose large packets: the direct path's conclusion covers direct
/// connections and those to proxy nodes on the network, a node's only its
/// own. Sets the flow's context and returns the conclusion, where
/// connections can be clamped.
pub(crate) fn prepare(
    ctx: &mut FlowContext,
    direct: &PathState,
    node: Option<&PathState>,
) -> Option<u64> {
    ctx.mtu_clamp = None;
    if !clamp_available() {
        return None;
    }
    let id = direct.mtu().or_else(|| node.and_then(PathState::mtu))?;
    ctx.mtu_clamp = Some(true);
    Some(id)
}

/// The reason a clamped flow records: the conclusion that clamps it, or
/// none for a connection rescued on its own.
pub(crate) fn reason(conclusion: Option<u64>) -> Reason {
    Reason::route_mtu_clamped(conclusion)
}

/// A flow's context for an attempt of the kernel's own: nothing it does
/// counts toward the flow.
fn detached(ctx: &FlowContext) -> FlowContext {
    let mut ctx = ctx.clone();
    ctx.timing = None;
    ctx.dial_observer = None;
    ctx.address_observer = None;
    ctx
}

/// Remembers that a TLS handshake of the flow stalled.
#[derive(Debug, Default)]
struct StallFlag {
    /// 0: not stalled; 1: stalled; 2: stalled conclusively.
    state: AtomicU8,
    notify: tokio::sync::Notify,
}

impl StallObserver for StallFlag {
    fn stalled(&self, conclusive: bool) {
        self.state
            .fetch_max(if conclusive { 2 } else { 1 }, Ordering::Relaxed);
        self.notify.notify_one();
    }
}

impl StallFlag {
    /// Waits for a stall; whether it was conclusive.
    async fn wait(&self) -> bool {
        self.notify.notified().await;
        self.state.load(Ordering::Relaxed) == 2
    }
}

/// How a connect to a proxy node went for the MTU evidence.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    /// Nothing to note.
    Plain,
    /// The TLS handshake stalled and a clamped connection got through.
    Rescued,
    /// The TLS handshake stalled conclusively where connections cannot be
    /// clamped.
    Detected,
}

/// Connects through `dialer`, a proxy node's outbound, watching its TLS
/// handshake: once it stalls, it is given up for a clamped connection.
/// The two do not race as a direct flow's do: an outbound may set up one
/// connection at a time (Naive does, as Chromium), so the clamped one
/// would wait for the stalled one. Instead the clamped connection counts
/// as a rescue only if it is up within as long as the stall took to tell:
/// a server that is merely slow is as slow to it. Where connections cannot
/// be clamped (`!can_clamp`), a conclusive stall is only reported.
pub(crate) async fn connect_node(
    dialer: &dyn Dialer,
    ctx: &FlowContext,
    target: &Target,
    can_clamp: bool,
) -> (Result<Duplex, FlowError>, Outcome) {
    if ctx.mtu_clamp == Some(true) {
        return (dialer.connect(ctx, target).await, Outcome::Plain);
    }
    let flag = Arc::new(StallFlag::default());
    let mut watched = ctx.clone();
    watched.stall_observer = Some(flag.clone());
    let started = Instant::now();
    // Boxed so that giving it up drops it, with whatever it holds (Naive
    // connects one at a time).
    let mut original = Box::pin(dialer.connect(&watched, target));
    let conclusive = tokio::select! {
        biased;
        result = &mut original => return (result, Outcome::Plain),
        conclusive = flag.wait() => conclusive,
    };
    if !can_clamp {
        let outcome = if conclusive {
            Outcome::Detected
        } else {
            Outcome::Plain
        };
        return (original.await, outcome);
    }
    let window = started.elapsed();
    drop(original);
    let mut clamped = ctx.clone();
    clamped.mtu_clamp = Some(true);
    // A new connection, not a session the original started.
    clamped.retry = true;
    let rescued = Instant::now();
    match dialer.connect(&clamped, target).await {
        Ok(stream) if rescued.elapsed() <= window => (Ok(stream), Outcome::Rescued),
        result => (result, Outcome::Plain),
    }
}

/// Runs the shadow attempt `id` of a node path's conclusion: the flow's
/// connect again, unclamped and on a new connection, given its TLS
/// handshake. A handshake that completes got the server's large first
/// flight through; one that stalls failed.
pub(crate) async fn shadow_node(
    path: Arc<PathState>,
    id: u64,
    dialer: Arc<dyn Dialer>,
    ctx: FlowContext,
    target: Target,
) {
    let flag = Arc::new(StallFlag::default());
    let mut ctx = detached(&ctx);
    ctx.mtu_clamp = Some(false);
    ctx.retry = true;
    ctx.stall_observer = Some(flag.clone());
    let passed = tokio::select! {
        result = timeout(SHADOW_TIMEOUT * 2, dialer.connect(&ctx, &target)) => match result {
            Ok(Ok(_)) => Some(true),
            _ => None,
        },
        _ = flag.wait() => Some(false),
    };
    path.end_mtu_shadow(id, passed);
}

/// What watching a direct flow needs, set up when it connected.
pub(crate) struct DirectGuard {
    pub path: Arc<PathState>,
    pub dialer: Arc<dyn Dialer>,
    pub ctx: FlowContext,
    pub name: Option<DomainName>,
    /// The conclusion that clamps the flow, if one does.
    pub clamped: Option<u64>,
    /// What sniffing read, already sent to the server.
    pub prefix: Vec<u8>,
    pub pool: BufPool,
    pub idle: Duration,
    /// Whether connections can be clamped here ([`clamp_available`]).
    pub can_clamp: bool,
}

/// What watching a direct flow did before the relay.
#[derive(Default)]
pub(crate) struct Guarded {
    /// The client's bytes it sent to the server, for the first upload's
    /// observers; none when it read nothing of the client.
    pub uploaded: Vec<u8>,
    /// The server's first chunk, not yet delivered to the client.
    pub download: Option<Buf>,
    /// The connection was replaced by a clamped one.
    pub rescued: bool,
    /// How the flow failed. A socket may tell its error only once, and then
    /// says that it ended: the relay could not learn it any more.
    pub failed: Option<Failure>,
}

/// Whether `bytes` start a TLS ClientHello record; its length with the
/// record header.
fn client_hello(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 6 || bytes[0] != 0x16 || bytes[1] != 3 || bytes[5] != 1 {
        return None;
    }
    Some(5 + usize::from(u16::from_be_bytes([bytes[3], bytes[4]])))
}

async fn recv(stream: &mut Duplex) -> io::Result<Option<Buf>> {
    poll_fn(|cx| stream.recv.as_mut().poll_recv(cx)).await
}

async fn send(stream: &mut Duplex, pool: &BufPool, bytes: &[u8]) -> io::Result<()> {
    let mut buf = pool.allocate(stream.send.headroom(), bytes.len(), stream.send.tailroom());
    buf.append(bytes);
    crate::tun::send_stream(stream.send.as_mut(), buf).await
}

/// The server's next chunk on a watched flow.
async fn answer(server: &mut Duplex) -> Result<Option<Buf>, Failure> {
    recv(server)
        .await
        .map_err(|e| Failure::new(Side::Download, Peer::Remote, &e))
}

/// The client's next chunk on a watched flow.
async fn request(client: &mut Duplex) -> Result<Option<Buf>, Failure> {
    recv(client)
        .await
        .map_err(|e| Failure::new(Side::Upload, Peer::App, &e))
}

/// Watches a direct flow until the server answers its first flight: when
/// the client starts with a TLS ClientHello and the server stays silent in
/// the way a lost large packet makes it (see
/// [`rivulet_transport::mtu::TcpStats::stall`]), a clamped connection to
/// the same address replays the ClientHello and races the original; the
/// first to answer carries the flow. Where connections cannot be clamped, a
/// conclusive stall is only recorded. A flow the path's conclusion clamps
/// is shadowed instead, when an attempt is due. `sent` is told of what the
/// client says as it goes out.
pub(crate) async fn guard(
    g: DirectGuard,
    client: &mut Duplex,
    server: &mut Duplex,
    cancel: &CancellationToken,
    sent: &(dyn Fn(&[u8]) + Sync),
) -> Guarded {
    let mut out = Guarded::default();
    tokio::select! {
        biased;
        () = cancel.cancelled() => {}
        watched = watch(&g, client, server, sent, &mut out) => out.failed = watched.err(),
    }
    out
}

/// The server's first chunk on a flow the path did not clamp: more than a
/// full-size segment in order shows that large packets pass, which
/// overturns a conclusion that they do not (one reached after the flow
/// connected).
fn passed(g: &DirectGuard, chunk: Option<&Buf>) {
    if g.can_clamp
        && g.clamped.is_none()
        && chunk.is_some_and(|c| c.as_slice().len() > FULL_SEGMENT)
    {
        g.path.mtu_passed();
    }
}

/// Sends the client's `bytes` to the server; whether there is a connection
/// to go on watching. Of a reset, one system tells only the write and
/// another only the read, which has what the server said before it too: so
/// a write that failed asks the read as well.
async fn forward(
    g: &DirectGuard,
    server: &mut Duplex,
    bytes: &[u8],
    out: &mut Guarded,
) -> Result<bool, Failure> {
    let Err(error) = send(server, &g.pool, bytes).await else {
        return Ok(true);
    };
    match timeout(g.idle, answer(server)).await {
        Ok(answered) => out.download = answered?,
        Err(_) => return Err(Failure::new(Side::Upload, Peer::Remote, &error)),
    }
    if out.download.is_none() && error.kind() != io::ErrorKind::BrokenPipe {
        // It ended both directions, and not in order.
        return Err(Failure::new(Side::Download, Peer::Remote, &error));
    }
    Ok(false)
}

async fn watch(
    g: &DirectGuard,
    client: &mut Duplex,
    server: &mut Duplex,
    sent: &(dyn Fn(&[u8]) + Sync),
    out: &mut Guarded,
) -> Result<(), Failure> {
    let Some(fd) = server
        .recv
        .raw_socket()
        .and_then(|raw| raw.as_fd().try_clone_to_owned().ok())
    else {
        return Ok(());
    };
    let mut hello = g.prefix.clone();
    if hello.is_empty() {
        // The first flight, from whichever side sends one.
        let first = tokio::select! {
            biased;
            chunk = answer(server) => {
                out.download = chunk?;
                passed(g, out.download.as_ref());
                return Ok(());
            }
            chunk = timeout(g.idle, request(client)) => chunk,
        };
        let Ok(chunk) = first else { return Ok(()) };
        let Some(chunk) = chunk? else { return Ok(()) };
        out.uploaded.extend_from_slice(chunk.as_slice());
        if !forward(g, server, chunk.as_slice(), out).await? {
            return Ok(());
        }
        sent(chunk.as_slice());
        hello.extend_from_slice(chunk.as_slice());
    }
    let Some(len) = client_hello(&hello).filter(|&len| len <= MAX_HELLO) else {
        return Ok(());
    };
    // The rest of a ClientHello that came in pieces.
    let deadline = Instant::now() + HELLO_REST;
    while hello.len() < len {
        let Ok(chunk) = timeout_at(deadline, request(client)).await else {
            return Ok(());
        };
        let Some(chunk) = chunk? else { return Ok(()) };
        out.uploaded.extend_from_slice(chunk.as_slice());
        if !forward(g, server, chunk.as_slice(), out).await? {
            return Ok(());
        }
        sent(chunk.as_slice());
        hello.extend_from_slice(chunk.as_slice());
    }
    let Ok(peer) = socket2::SockRef::from(&fd).peer_addr() else {
        return Ok(());
    };
    let Some(peer) = peer.as_socket() else {
        return Ok(());
    };
    if let Some(conclusion) = g.clamped {
        if let Some(id) = g.path.begin_mtu_shadow() {
            debug_assert_eq!(id, conclusion);
            tokio::spawn(shadow_direct(
                g.path.clone(),
                id,
                g.dialer.clone(),
                g.ctx.clone(),
                peer,
                hello,
                g.pool.clone(),
            ));
        }
        return Ok(());
    }
    let sent = Instant::now();
    let mut check = sent + STALL_AFTER;
    let stall = loop {
        tokio::select! {
            biased;
            chunk = answer(server) => {
                out.download = chunk?;
                passed(g, out.download.as_ref());
                return Ok(());
            }
            () = sleep_until(check) => {}
        }
        let Ok(stats) = tcp_stats(fd.as_fd()) else {
            return Ok(());
        };
        if let Some(rtt) = stats.rtt
            && sent + rtt * 4 > check
        {
            check = sent + rtt * 4;
            continue;
        }
        match stats.stall() {
            Some(stall) => break stall,
            None => return Ok(()),
        }
    };
    let destination = Destination {
        ip: Some(peer.ip()),
        name: g.name.clone(),
    };
    if !g.can_clamp {
        if stall.conclusive() {
            g.path.mtu_stalled();
        }
        return Ok(());
    }
    let mut ctx = g.ctx.clone();
    ctx.mtu_clamp = Some(true);
    ctx.address_observer = None;
    ctx.timing = None;
    // The flow moves to the rescue's connection, and so does its path.
    let (ctx, dial) = ctx.capturing_path();
    let rescue = async {
        let mut stream = g.dialer.connect(&ctx, &Target::Socket(peer)).await.ok()?;
        send(&mut stream, &g.pool, &hello).await.ok()?;
        let chunk = recv(&mut stream).await.ok()??;
        Some((stream, chunk))
    };
    tokio::pin!(rescue);
    let deadline = Instant::now() + RESCUE_FOR;
    tokio::select! {
        biased;
        chunk = answer(server) => out.download = chunk?,
        rescued = timeout_at(deadline, &mut rescue) => {
            if let Ok(Some((stream, chunk))) = rescued {
                *server = stream;
                if let Some(path) = dial.path.get() {
                    g.ctx.path(path, false);
                }
                out.download = Some(chunk);
                out.rescued = true;
                g.path.mtu_rescued(destination);
            }
        }
    }
    Ok(())
}

/// Runs the shadow attempt `id` of the direct path's conclusion: an
/// unclamped connection to `peer` replaying `hello`, given
/// [`SHADOW_TIMEOUT`]. More than a full-size segment in order passes it;
/// a stall fails it; too short an answer tells nothing.
async fn shadow_direct(
    path: Arc<PathState>,
    id: u64,
    dialer: Arc<dyn Dialer>,
    ctx: FlowContext,
    peer: SocketAddr,
    hello: Vec<u8>,
    pool: BufPool,
) {
    let mut ctx = detached(&ctx);
    ctx.mtu_clamp = Some(false);
    let deadline = Instant::now() + SHADOW_TIMEOUT;
    let attempt = async {
        let mut stream = timeout_at(deadline, dialer.connect(&ctx, &Target::Socket(peer)))
            .await
            .ok()?
            .ok()?;
        let fd: Option<OwnedFd> = stream
            .recv
            .raw_socket()
            .and_then(|raw| raw.as_fd().try_clone_to_owned().ok());
        send(&mut stream, &pool, &hello).await.ok()?;
        let sent = Instant::now();
        let mut received = 0;
        let mut checked = false;
        loop {
            let wake = if checked {
                deadline
            } else {
                (sent + STALL_AFTER).min(deadline)
            };
            match timeout_at(wake, recv(&mut stream)).await {
                Ok(Ok(Some(chunk))) => {
                    received += chunk.as_slice().len();
                    if received > FULL_SEGMENT {
                        return Some(true);
                    }
                }
                Ok(_) => return None,
                Err(_) if !checked && wake < deadline => {
                    checked = true;
                    if received == 0
                        && let Some(fd) = &fd
                        && let Ok(stats) = tcp_stats(fd.as_fd())
                        && stats.stall().is_some()
                    {
                        return Some(false);
                    }
                }
                Err(_) => return None,
            }
        }
    };
    let passed = attempt.await;
    path.end_mtu_shadow(id, passed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_control::types::ObservationPath;
    use rivulet_core::{
        component::{BoxFuture, Capabilities, UdpSupport},
        datagram::DatagramSession,
        error::FlowErrorKind,
    };

    /// Connections can be clamped here, as on Linux (on macOS, as if the
    /// host routes were available).
    fn clampable() {
        rivulet_transport::mtu::set_clamp_routes(true);
        assert!(clamp_available());
    }

    fn ctx() -> FlowContext {
        FlowContext::new(
            rivulet_core::flow::Network::Tcp,
            rivulet_core::tag::Tag::new("in").unwrap(),
            "127.0.0.1:1".parse().unwrap(),
            Target::Socket("192.0.2.1:443".parse().unwrap()),
            rivulet_core::generation::Generation::default(),
        )
    }

    fn duplex() -> Duplex {
        rivulet_core::compat::from_tokio(tokio::io::duplex(64).0, BufPool::new(1 << 16))
    }

    /// A node whose unclamped handshakes stall (conclusively or not) and
    /// then take `original` to finish, if ever, while clamped ones finish
    /// after `clamped`. It connects one at a time, as Naive does.
    struct Node {
        caps: Capabilities,
        gate: tokio::sync::Mutex<()>,
        conclusive: bool,
        original: Option<Duration>,
        clamped: Option<Duration>,
    }

    impl Node {
        fn new(conclusive: bool, original: Option<Duration>, clamped: Option<Duration>) -> Self {
            Self {
                caps: Capabilities {
                    tcp: true,
                    udp: UdpSupport::None,
                    multiplexed: false,
                    requires_privilege: false,
                },
                gate: tokio::sync::Mutex::new(()),
                conclusive,
                original,
                clamped,
            }
        }
    }

    impl Dialer for Node {
        fn capabilities(&self) -> &Capabilities {
            &self.caps
        }
        fn connect<'a>(
            &'a self,
            ctx: &'a FlowContext,
            _: &'a Target,
        ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
            Box::pin(async move {
                let _held = self.gate.lock().await;
                let after = if ctx.mtu_clamp == Some(true) {
                    assert!(ctx.retry, "a clamped rescue goes on a new connection");
                    self.clamped
                } else {
                    tokio::time::sleep(STALL_AFTER).await;
                    if let Some(observer) = &ctx.stall_observer {
                        observer.stalled(self.conclusive);
                    }
                    self.original
                };
                match after {
                    Some(after) => {
                        tokio::time::sleep(after).await;
                        Ok(duplex())
                    }
                    None => {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        Err(FlowError::new(
                            FlowErrorKind::Timeout,
                            "handshake timed out",
                        ))
                    }
                }
            })
        }
        fn open_datagrams<'a>(
            &'a self,
            _: &'a FlowContext,
        ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
            unimplemented!()
        }
    }

    async fn race(node: Node) -> (bool, Outcome) {
        let target = Target::Socket("192.0.2.1:443".parse().unwrap());
        let (result, outcome) = connect_node(&node, &ctx(), &target, true).await;
        (result.is_ok(), outcome)
    }

    #[tokio::test(start_paused = true)]
    async fn where_nothing_clamps_a_conclusive_stall_is_only_reported() {
        let target = Target::Socket("192.0.2.1:443".parse().unwrap());
        let s = Duration::from_secs;
        let node = Node::new(true, Some(s(1)), Some(Duration::ZERO));
        let (result, outcome) = connect_node(&node, &ctx(), &target, false).await;
        assert!(result.is_ok());
        assert_eq!(outcome, Outcome::Detected);
        // A stall that does not show small packets passing tells nothing.
        let node = Node::new(false, Some(s(1)), Some(Duration::ZERO));
        let (_, outcome) = connect_node(&node, &ctx(), &target, false).await;
        assert_eq!(outcome, Outcome::Plain);
    }

    #[tokio::test(start_paused = true)]
    #[cfg_attr(windows, ignore = "nothing clamps connections on Windows")]
    async fn a_stalled_node_handshake_is_given_up_for_a_clamped_one() {
        clampable();
        let s = Duration::from_secs;
        // The clamped connection is up within the stall's time: rescued.
        assert_eq!(
            race(Node::new(false, None, Some(s(1)))).await,
            (true, Outcome::Rescued)
        );
        assert_eq!(
            race(Node::new(true, None, Some(s(2)))).await,
            (true, Outcome::Rescued)
        );
        // As slow as a slow server would be: used, but no evidence.
        assert_eq!(
            race(Node::new(true, None, Some(s(3)))).await,
            (true, Outcome::Plain)
        );
        // The original is not waited for once it stalled.
        assert_eq!(
            race(Node::new(true, Some(s(1)), Some(Duration::ZERO))).await,
            (true, Outcome::Rescued)
        );
    }

    #[tokio::test(start_paused = true)]
    #[cfg_attr(windows, ignore = "nothing clamps connections on Windows")]
    async fn the_direct_conclusion_clamps_node_connections_too() {
        clampable();
        let direct = PathState::new(ObservationPath::Direct { network: 1 }, None);
        let node = PathState::new(
            ObservationPath::Node {
                tag: "n".into(),
                instance: 1,
            },
            None,
        );
        let mut c = ctx();
        assert_eq!(prepare(&mut c, &direct, Some(&node)), None);
        assert_eq!(c.mtu_clamp, None);
        node.mtu_rescued(Destination::default());
        node.mtu_rescued(Destination::default());
        let on_node = node.mtu().unwrap();
        // A node's conclusion clamps only its own connections.
        assert_eq!(prepare(&mut c, &direct, Some(&node)), Some(on_node));
        assert_eq!(c.mtu_clamp, Some(true));
        assert_eq!(prepare(&mut c, &direct, None), None);
        assert_eq!(c.mtu_clamp, None);
        // The direct path's clamps direct connections and those to nodes.
        for ip in ["192.0.2.1", "192.0.2.2"] {
            direct.mtu_rescued(Destination {
                ip: Some(ip.parse().unwrap()),
                name: None,
            });
        }
        let on_direct = direct.mtu().unwrap();
        assert_eq!(prepare(&mut c, &direct, None), Some(on_direct));
        assert_eq!(prepare(&mut c, &direct, Some(&node)), Some(on_direct));
        // A clamped connection is not watched again.
        let node_dialer = Node::new(true, None, Some(Duration::ZERO));
        let target = Target::Socket("192.0.2.1:443".parse().unwrap());
        let mut clamped = c.clone();
        clamped.retry = true;
        let (result, outcome) = connect_node(&node_dialer, &clamped, &target, true).await;
        assert!(result.is_ok() && outcome == Outcome::Plain);
    }

    #[test]
    fn a_client_hello_is_recognised_with_its_length() {
        let mut hello = vec![0x16, 3, 1, 0x02, 0x00, 1, 0, 1, 0xfc];
        assert_eq!(client_hello(&hello), Some(5 + 512));
        hello[5] = 2;
        assert_eq!(client_hello(&hello), None, "a ServerHello");
        assert_eq!(client_hello(b"GET / HTTP/1.1\r\n"), None);
        assert_eq!(client_hello(&[0x16, 3, 1]), None, "too short to tell");
    }
}
