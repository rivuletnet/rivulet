//! The outbound against a scripted server built on the crate's own record
//! layer, over in-memory connections.
use crate::{
    Mode, REQUEST_DELAY, Settings, SnellOutbound, Version,
    profile::Profile,
    record::{Decoder, Encoder, Input, Unit, Wire},
    request,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    compat::from_tokio,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, ResolveStrategy, Resolver, UdpSupport,
    },
    datagram::{Datagram, DatagramSession},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network, TimingObserver},
    generation::Generation,
    stream::Duplex,
    tag::Tag,
};
use std::{
    future::poll_fn,
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::mpsc,
    time::timeout,
};

const PSK: &str = "placeholder-psk";

struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "no resolver")) })
    }
}

/// The round trip every dialed connection's path keeps.
const PATH_RTT: Duration = Duration::from_millis(23);

/// A dialed connection's path, which keeps only a round trip.
#[derive(Debug)]
struct MemPath;
impl rivulet_core::path::PathSource for MemPath {
    fn read(&self) -> Option<rivulet_core::path::PathReading> {
        None
    }
    fn rtt(&self) -> Option<Duration> {
        Some(PATH_RTT)
    }
}

/// Hands the server side of every dialed connection to the test.
struct MemDialer {
    accepted: mpsc::UnboundedSender<DuplexStream>,
    dials: AtomicUsize,
    pool: BufPool,
    caps: Capabilities,
}

impl Dialer for MemDialer {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async {
            self.dials.fetch_add(1, Ordering::SeqCst);
            ctx.path(Arc::new(MemPath), false);
            let (client, server) = tokio::io::duplex(1 << 20);
            self.accepted
                .send(server)
                .map_err(|_| FlowError::new(FlowErrorKind::Refused, "no server"))?;
            Ok(from_tokio(client, self.pool.clone()))
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "no UDP")) })
    }
}

struct Harness {
    outbound: SnellOutbound,
    dialer: Arc<MemDialer>,
    accepted: mpsc::UnboundedReceiver<DuplexStream>,
    pool: BufPool,
    wire: Wire,
    peer: Option<Peer>,
}

fn wire_of(version: Version) -> Wire {
    match version {
        Version::V4 => Wire::Legacy,
        Version::V6(Mode::Default) => Wire::Default(Arc::new(Profile::derive(PSK.as_bytes()))),
        Version::V6(Mode::Unshaped) => Wire::Unshaped,
        Version::V6(Mode::UnsafeRaw) => Wire::UnsafeRaw,
    }
}

const VERSIONS: [Version; 4] = [
    Version::V4,
    Version::V6(Mode::Default),
    Version::V6(Mode::Unshaped),
    Version::V6(Mode::UnsafeRaw),
];

fn harness(version: Version, reuse: bool) -> Harness {
    let pool = BufPool::new(64 << 20);
    let (tx, rx) = mpsc::unbounded_channel();
    let dialer = Arc::new(MemDialer {
        accepted: tx,
        dials: AtomicUsize::new(0),
        pool: pool.clone(),
        caps: Capabilities {
            tcp: true,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        },
    });
    let ctx = BuildContext::new(
        dialer.clone(),
        Arc::new(NoResolver),
        pool.clone(),
        CancellationToken::new(),
    );
    let settings = Settings {
        server: crate::Server::Ip("127.0.0.1".parse().unwrap()),
        server_port: 1,
        psk: PSK.into(),
        version,
        reuse,
    };
    Harness {
        outbound: SnellOutbound::new(settings, ctx),
        dialer,
        accepted: rx,
        pool,
        wire: wire_of(version),
        peer: None,
    }
}

fn flow() -> FlowContext {
    FlowContext::new(
        Network::Tcp,
        Tag::new("test").unwrap(),
        SocketAddr::from(([127, 0, 0, 1], 9)),
        Target::Socket(SocketAddr::from(([127, 0, 0, 1], 80))),
        Generation::default(),
    )
}

/// The reuses a flow's outbound reported.
#[derive(Default)]
struct Reuses(
    std::sync::Mutex<Vec<Option<Duration>>>,
    std::sync::Mutex<Vec<rivulet_core::flow::SessionFacts>>,
);
impl TimingObserver for Reuses {
    fn reached(&self, _: rivulet_core::flow::Milestone) {}
    fn reused(&self, rtt: Option<Duration>) {
        self.0.lock().unwrap().push(rtt);
    }
    fn node_rtt(&self, _: Duration) {}
    fn session(&self, session: rivulet_core::flow::SessionFacts) {
        self.1.lock().unwrap().push(session);
    }
}

fn target() -> Target {
    Target::Domain(DomainName::new("example.com").unwrap(), 443)
}

/// The server side of one connection, speaking the record layer by hand.
struct Peer {
    io: DuplexStream,
    encoder: Encoder,
    decoder: Decoder,
    input: Input,
}

impl Peer {
    fn new(io: DuplexStream, wire: &Wire) -> Self {
        let psk: Arc<[u8]> = Arc::from(PSK.as_bytes());
        Self {
            io,
            encoder: Encoder::new(wire.clone(), psk.clone()),
            decoder: Decoder::new(wire.clone(), psk),
            input: Input::default(),
        }
    }
    /// The next record's payload, or `None` at EOF.
    async fn record(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some((_, data)) = self.decoder.decode(&mut self.input).expect("valid records") {
                return Some(data);
            }
            let mut buf = vec![0; 65536];
            let n = self.io.read(&mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            self.input.push(&buf[..n]);
        }
    }
    async fn send(&mut self, payload: &[u8], unit: Unit) {
        let bytes = self.encoder.encode(payload, unit, 0);
        self.io.write_all(&bytes).await.unwrap();
    }
    /// Reads stream records until `len` bytes or the end record arrived.
    async fn read_stream(&mut self, len: usize) -> Vec<u8> {
        let mut out = vec![];
        while out.len() < len {
            let record = self.record().await.expect("data");
            assert!(!record.is_empty(), "early end");
            out.extend(record);
        }
        out
    }
}

async fn send_all(t: &mut Duplex, pool: &BufPool, data: &[u8]) {
    for chunk in data.chunks(32 << 10) {
        poll_fn(|cx| t.send.as_mut().poll_ready(cx)).await.unwrap();
        let mut buf = pool.allocate(0, chunk.len(), 0);
        buf.append(chunk);
        t.send.as_mut().start_send(buf).unwrap();
    }
    poll_fn(|cx| t.send.as_mut().poll_flush(cx)).await.unwrap();
}

async fn recv_some(t: &mut Duplex) -> io::Result<Option<Vec<u8>>> {
    poll_fn(|cx| t.recv.as_mut().poll_recv(cx))
        .await
        .map(|b| b.map(|b| b.as_slice().to_vec()))
}

async fn recv_exact(t: &mut Duplex, len: usize) -> Vec<u8> {
    let mut out = vec![];
    while out.len() < len {
        out.extend(recv_some(t).await.unwrap().expect("data before EOF"));
    }
    out
}

async fn close(t: &mut Duplex) {
    poll_fn(|cx| t.send.as_mut().poll_close(cx)).await.unwrap();
}

fn connect_request() -> Vec<u8> {
    request::connect(&target())
}

#[tokio::test]
async fn tunnel_round_trip_and_reuse() {
    for version in VERSIONS {
        let mut h = harness(version, true);
        let mut sessions = Vec::new();
        for round in 0..3u8 {
            let reuses = Arc::new(Reuses::default());
            let mut ctx = flow();
            let observer: Arc<dyn TimingObserver> = reuses.clone();
            ctx.timing = Some(Arc::downgrade(&observer));
            let mut t = h.outbound.connect(&ctx, &target()).await.unwrap();
            // A pooled connection is reported as reused, with the round
            // trip its socket keeps.
            let expected: &[Option<Duration>] = if round == 0 { &[] } else { &[Some(PATH_RTT)] };
            assert_eq!(*reuses.0.lock().unwrap(), expected, "{version:?}");
            sessions.extend(reuses.1.lock().unwrap().iter().map(|s| (s.id, s.flows)));
            let data: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8 ^ round).collect();
            send_all(&mut t, &h.pool, &data[..10]).await;
            let mut peer = match round {
                0 => Peer::new(h.accepted.recv().await.unwrap(), &h.wire),
                // Reused: the same server connection carries the next request.
                _ => h.peer.take().unwrap(),
            };
            let mut first = connect_request();
            first.extend(&data[..10]);
            // The request and the first data share one record (0-RTT).
            assert_eq!(peer.record().await.unwrap(), first, "{version:?}");
            send_all(&mut t, &h.pool, &data[10..]).await;
            assert_eq!(peer.read_stream(data.len() - 10).await, &data[10..]);
            let mut answer = vec![0];
            answer.extend(&data[..5]);
            peer.send(&answer, Unit::Stream).await;
            peer.send(&data[5..], Unit::Stream).await;
            assert_eq!(recv_exact(&mut t, data.len()).await, data);
            // Half-close: our end reaches the server, which keeps sending.
            close(&mut t).await;
            assert_eq!(peer.record().await.unwrap(), b"");
            peer.send(b"after", Unit::Stream).await;
            assert_eq!(recv_exact(&mut t, 5).await, b"after");
            peer.send(&[], Unit::End).await;
            assert_eq!(recv_some(&mut t).await.unwrap(), None);
            drop(t);
            h.peer = Some(peer);
            tokio::task::yield_now().await;
            // One idle socket, no watchers left from earlier uses.
            assert_eq!(
                tokio::runtime::Handle::current()
                    .metrics()
                    .num_alive_tasks(),
                1
            );
        }
        assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 1, "{version:?}");
        // The opener and both reuses name the same pooled connection.
        assert_eq!(sessions.len(), 3, "{version:?}");
        assert!(sessions.iter().all(|s| *s == sessions[0]), "{version:?}");
        assert_eq!(sessions[0].1, 1, "{version:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn server_first_gets_the_request_alone() {
    let mut h = harness(Version::V6(Mode::Default), true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    let server = tokio::spawn({
        let io = h.accepted.recv().await.unwrap();
        let wire = h.wire.clone();
        async move {
            let mut peer = Peer::new(io, &wire);
            let started = tokio::time::Instant::now();
            assert_eq!(peer.record().await.unwrap(), connect_request());
            assert!(started.elapsed() >= REQUEST_DELAY);
            peer.send(b"\0greeting", Unit::Stream).await;
            peer
        }
    });
    assert_eq!(recv_exact(&mut t, 8).await, b"greeting");
    let mut peer = server.await.unwrap();
    send_all(&mut t, &h.pool, b"reply").await;
    assert_eq!(peer.record().await.unwrap(), b"reply");
}

#[tokio::test]
async fn close_without_data_sends_the_request_then_the_end() {
    let mut h = harness(Version::V4, true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    close(&mut t).await;
    let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
    assert_eq!(peer.record().await.unwrap(), connect_request());
    assert_eq!(peer.record().await.unwrap(), b"");
}

#[tokio::test]
async fn error_answers() {
    for (code, message, kind) in [
        (
            6u8,
            &b"connection refused"[..],
            Some(io::ErrorKind::ConnectionRefused),
        ),
        (5, b"connection timed out", Some(io::ErrorKind::TimedOut)),
        (0xff, b"other", Some(io::ErrorKind::Other)),
        (0x65, b"Remote EOF", None),
    ] {
        let mut h = harness(Version::V6(Mode::Unshaped), true);
        let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
        send_all(&mut t, &h.pool, b"x").await;
        let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
        peer.record().await.unwrap();
        let mut answer = vec![2, code, message.len() as u8];
        answer.extend(message);
        peer.send(&answer, Unit::Stream).await;
        drop(peer);
        match (recv_some(&mut t).await, kind) {
            (Err(e), Some(kind)) => {
                assert_eq!(e.kind(), kind);
                // The answer is about the target, not the node.
                let reply = e
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<rivulet_core::error::FlowError>());
                assert!(
                    reply.is_some_and(rivulet_core::error::FlowError::is_destination_reply),
                    "{e:?}"
                );
            }
            (Ok(None), None) => {}
            (other, _) => panic!("code {code:#x}: {other:?}"),
        }
        // The connection is not reused after an error answer.
        drop(t);
        let _t = h.outbound.connect(&flow(), &target()).await.unwrap();
        assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test]
async fn early_receive_drop_drains_then_reuses() {
    let mut h = harness(Version::V6(Mode::Default), true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"q").await;
    let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
    peer.record().await.unwrap();
    peer.send(b"\0first", Unit::Stream).await;
    assert_eq!(recv_exact(&mut t, 5).await, b"first");
    // The application stops reading and closes; the server still sends.
    let Duplex { recv, mut send } = t;
    drop(recv);
    poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
    drop(send);
    assert_eq!(peer.record().await.unwrap(), b"");
    peer.send(&vec![7; 100_000], Unit::Stream).await;
    peer.send(&[], Unit::End).await;
    // Once drained, the connection carries the next tunnel.
    let mut reused = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if h.outbound.reuse.as_ref().unwrap().idle_count() == 1 {
            reused = true;
            break;
        }
    }
    assert!(reused);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"again").await;
    let mut want = connect_request();
    want.extend(b"again");
    assert_eq!(peer.record().await.unwrap(), want);
    assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn dropping_the_send_half_aborts() {
    let mut h = harness(Version::V4, true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"q").await;
    let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
    peer.record().await.unwrap();
    let Duplex { mut recv, send } = t;
    drop(send);
    let e = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::ConnectionAborted);
    // The server sees the TCP connection end without our end record.
    assert_eq!(peer.record().await, None);
    drop(recv);
    let _t = h.outbound.connect(&flow(), &target()).await.unwrap();
    assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn wrong_psk_and_server_eof_are_errors() {
    let mut h = harness(Version::V6(Mode::Unshaped), true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"q").await;
    let io = h.accepted.recv().await.unwrap();
    let mut peer = Peer {
        encoder: Encoder::new(Wire::Unshaped, Arc::from(&b"wrong"[..])),
        ..Peer::new(io, &h.wire)
    };
    peer.record().await.unwrap();
    peer.send(b"\0x", Unit::Stream).await;
    let e = recv_some(&mut t).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    // The send half fails too.
    let ready = poll_fn(|cx| t.send.as_mut().poll_ready(cx)).await;
    assert!(ready.is_err());

    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"q").await;
    let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
    peer.record().await.unwrap();
    drop(peer);
    let e = recv_some(&mut t).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
}

#[tokio::test]
async fn idle_connection_closed_by_the_server_is_not_reused() {
    let mut h = harness(Version::V6(Mode::UnsafeRaw), true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"q").await;
    let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
    peer.record().await.unwrap();
    peer.send(b"\0", Unit::Stream).await;
    close(&mut t).await;
    peer.send(&[], Unit::End).await;
    assert_eq!(recv_some(&mut t).await.unwrap(), None);
    drop(t);
    assert_eq!(h.outbound.reuse.as_ref().unwrap().idle_count(), 1);
    drop(peer);
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(h.outbound.reuse.as_ref().unwrap().idle_count(), 0);
    let _t = h.outbound.connect(&flow(), &target()).await.unwrap();
    assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn without_reuse_every_tunnel_dials() {
    let mut h = harness(Version::V4, false);
    for _ in 0..2 {
        let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
        send_all(&mut t, &h.pool, b"q").await;
        let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
        peer.record().await.unwrap();
        peer.send(b"\0", Unit::Stream).await;
        close(&mut t).await;
        peer.send(&[], Unit::End).await;
        assert_eq!(recv_some(&mut t).await.unwrap(), None);
        // The server sees the connection close.
        assert_eq!(peer.record().await.unwrap(), b"");
        drop(t);
        assert_eq!(peer.record().await, None);
    }
    assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn udp_sessions() {
    for version in VERSIONS {
        let mut h = harness(version, true);
        let opening = tokio::spawn({
            let wire = h.wire.clone();
            let mut accepted = std::mem::replace(&mut h.accepted, mpsc::unbounded_channel().1);
            async move {
                let mut peer = Peer::new(accepted.recv().await.unwrap(), &wire);
                // The request arrives alone, before any datagram.
                assert_eq!(peer.record().await.unwrap(), [1, 6, 0]);
                peer.send(&[0], Unit::Datagram).await;
                peer
            }
        });
        let mut session = timeout(Duration::from_secs(5), h.outbound.open_datagrams(&flow()))
            .await
            .unwrap()
            .unwrap();
        let mut peer = opening.await.unwrap();
        for (dest, header) in [
            (
                Target::Socket("10.0.0.1:53".parse().unwrap()),
                vec![1, 0, 4, 10, 0, 0, 1, 0, 53],
            ),
            (target(), {
                let mut v = vec![1, 11];
                v.extend(b"example.com");
                v.extend([1, 0xbb]);
                v
            }),
        ] {
            poll_fn(|cx| session.send.as_mut().poll_ready(cx))
                .await
                .unwrap();
            let mut payload = h.pool.allocate(0, 4, 0);
            payload.append(b"ping");
            session
                .send
                .as_mut()
                .start_send(Datagram {
                    peer: dest,
                    payload,
                })
                .unwrap();
            poll_fn(|cx| session.send.as_mut().poll_flush(cx))
                .await
                .unwrap();
            let mut want = header;
            want.extend(b"ping");
            assert_eq!(peer.record().await.unwrap(), want);
        }
        // An unknown record type is skipped; a reply arrives with its source.
        peer.send(&[9, 9, 9, 9, 9, 9, 9, 9], Unit::Datagram).await;
        peer.send(
            &[4, 10, 0, 0, 1, 0, 53, b'p', b'o', b'n', b'g'],
            Unit::Datagram,
        )
        .await;
        let got = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.peer, Target::Socket("10.0.0.1:53".parse().unwrap()));
        assert_eq!(got.payload.as_slice(), b"pong");
        // Too large for one record: dropped.
        let max = h.wire.max_payload();
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        let mut payload = h.pool.allocate(0, max, 0);
        payload.append(&vec![0; max]);
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: target(),
                payload,
            })
            .unwrap();
        poll_fn(|cx| session.send.as_mut().poll_close(cx))
            .await
            .unwrap();
        assert_eq!(peer.record().await.unwrap(), b"", "{version:?}");
        peer.send(&[], Unit::End).await;
        assert!(
            poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn udp_error_answer() {
    let mut h = harness(Version::V4, true);
    let server = tokio::spawn({
        let wire = h.wire.clone();
        let mut accepted = std::mem::replace(&mut h.accepted, mpsc::unbounded_channel().1);
        async move {
            let mut peer = Peer::new(accepted.recv().await.unwrap(), &wire);
            peer.record().await.unwrap();
            peer.send(&[2, 0xff, 2, b'n', b'o'], Unit::Datagram).await;
        }
    });
    let e = h.outbound.open_datagrams(&flow()).await.unwrap_err();
    assert_eq!(e.kind, FlowErrorKind::Rejected);
    server.await.unwrap();
}

#[tokio::test]
async fn a_network_change_forgets_idle_connections() {
    let mut h = harness(Version::V6(Mode::UnsafeRaw), true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"q").await;
    let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
    peer.record().await.unwrap();
    peer.send(b"\0", Unit::Stream).await;
    close(&mut t).await;
    peer.send(&[], Unit::End).await;
    assert_eq!(recv_some(&mut t).await.unwrap(), None);
    drop(t);
    assert_eq!(h.outbound.reuse.as_ref().unwrap().idle_count(), 1);
    assert_eq!(peer.record().await.unwrap(), b"");
    tokio::task::yield_now().await;
    h.outbound.network_changed();
    assert_eq!(h.outbound.reuse.as_ref().unwrap().idle_count(), 0);
    // Even a socket already watched for readability closes promptly.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), peer.record())
            .await
            .unwrap(),
        None
    );
    let _t = h.outbound.connect(&flow(), &target()).await.unwrap();
    assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_retry_does_not_reuse() {
    let mut h = harness(Version::V6(Mode::UnsafeRaw), true);
    let mut t = h.outbound.connect(&flow(), &target()).await.unwrap();
    send_all(&mut t, &h.pool, b"q").await;
    let mut peer = Peer::new(h.accepted.recv().await.unwrap(), &h.wire);
    peer.record().await.unwrap();
    peer.send(b"\0", Unit::Stream).await;
    close(&mut t).await;
    peer.send(&[], Unit::End).await;
    assert_eq!(recv_some(&mut t).await.unwrap(), None);
    drop(t);
    assert_eq!(h.outbound.reuse.as_ref().unwrap().idle_count(), 1);
    let mut retry = flow();
    retry.retry = true;
    let _t = h.outbound.connect(&retry, &target()).await.unwrap();
    assert_eq!(h.dialer.dials.load(Ordering::SeqCst), 2);
    assert_eq!(h.outbound.reuse.as_ref().unwrap().idle_count(), 1);
}

#[tokio::test]
async fn udp_answer_under_another_psk_is_an_auth_error() {
    let mut h = harness(Version::V6(Mode::Unshaped), true);
    let server = tokio::spawn({
        let wire = h.wire.clone();
        let mut accepted = std::mem::replace(&mut h.accepted, mpsc::unbounded_channel().1);
        async move {
            let io = accepted.recv().await.unwrap();
            let mut peer = Peer {
                encoder: Encoder::new(Wire::Unshaped, Arc::from(&b"wrong"[..])),
                ..Peer::new(io, &wire)
            };
            peer.record().await.unwrap();
            peer.send(&[0], Unit::Datagram).await;
            peer
        }
    });
    let e = h.outbound.open_datagrams(&flow()).await.unwrap_err();
    assert_eq!(e.kind, FlowErrorKind::Auth, "{e}");
    drop(server.await.unwrap());
}
