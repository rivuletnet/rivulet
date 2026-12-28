//! Sessions between this crate's client and server over in-memory pipes,
//! and frames checked byte for byte against what sing-box's libraries
//! write.
use super::{
    server::{Handler, Incoming, ServerOptions, serve},
    *,
};
use crate::lazy::is_rejection;
use rivulet_core::{
    buf::{AllocHint, Buf},
    compat,
    datagram::Datagram,
    stream::{RecvStream, SendStream},
};
use std::{
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::atomic::AtomicUsize,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};

const PROTOCOLS: [MultiplexProtocol; 3] = [
    MultiplexProtocol::Smux,
    MultiplexProtocol::Yamux,
    MultiplexProtocol::H2mux,
];

fn pool() -> BufPool {
    BufPool::new(64 << 20)
}

fn domain(name: &str, port: u16) -> Target {
    Target::Domain(DomainName::new(name).unwrap(), port)
}

/// Splits every received chunk into pieces of 1 to 13 bytes, so parsers
/// see headers and payloads cut at every position.
struct Chop {
    inner: Pin<Box<dyn RecvStream>>,
    held: Option<Buf>,
    next: usize,
}

impl RecvStream for Chop {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        let mut buf = match this.held.take() {
            Some(buf) => buf,
            None => match std::task::ready!(this.inner.as_mut().poll_recv(cx))? {
                Some(buf) => buf,
                None => return Poll::Ready(Ok(None)),
            },
        };
        this.next = this.next % 13 + 1;
        if buf.as_slice().len() > this.next {
            let piece = buf.split_to(this.next);
            this.held = Some(buf);
            return Poll::Ready(Ok(Some(piece)));
        }
        Poll::Ready(Ok(Some(buf)))
    }
}

fn chop(stream: Duplex) -> Duplex {
    Duplex {
        recv: Box::pin(Chop {
            inner: stream.recv,
            held: None,
            next: 0,
        }),
        send: stream.send,
    }
}

/// An in-memory connection.
fn pipe() -> (Duplex, Duplex) {
    let (a, b) = tokio::io::duplex(256 << 10);
    (compat::from_tokio(a, pool()), compat::from_tokio(b, pool()))
}

async fn send_all(send: &mut Pin<Box<dyn SendStream>>, data: &[u8]) -> io::Result<()> {
    for piece in data.chunks(40_000) {
        poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
        let mut buf = pool().allocate(send.headroom(), piece.len(), send.tailroom());
        buf.append(piece);
        send.as_mut().start_send(buf)?;
    }
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await
}

async fn close(send: &mut Pin<Box<dyn SendStream>>) -> io::Result<()> {
    poll_fn(|cx| send.as_mut().poll_close(cx)).await
}

async fn recv_some(recv: &mut Pin<Box<dyn RecvStream>>) -> io::Result<Option<Vec<u8>>> {
    Ok(poll_fn(|cx| recv.as_mut().poll_recv(cx))
        .await?
        .map(|b| b.as_slice().to_vec()))
}

async fn recv_exact(recv: &mut Pin<Box<dyn RecvStream>>, n: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while out.len() < n {
        match recv_some(recv).await? {
            Some(chunk) => out.extend_from_slice(&chunk),
            None => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
    Ok(out)
}

async fn recv_to_end(recv: &mut Pin<Box<dyn RecvStream>>) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = recv_some(recv).await? {
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn pattern(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

/// The test server's behaviour, chosen by the target's name.
struct TestHandler;

impl Handler for TestHandler {
    fn stream(&self, incoming: Incoming) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let request = incoming.request().clone();
            let name = match &request.target {
                Target::Domain(name, _) => name.as_str().to_owned(),
                Target::Socket(_) => String::new(),
            };
            if request.udp.is_some() {
                let mut session = incoming.accept_datagrams();
                while let Ok(Some(packet)) = poll_fn(|cx| session.recv.as_mut().poll_recv(cx)).await
                {
                    if poll_fn(|cx| session.send.as_mut().poll_ready(cx))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let mut payload = pool().allocate(
                        session.send.headroom(),
                        packet.payload.as_slice().len() + 1,
                        0,
                    );
                    payload.append(packet.payload.as_slice());
                    payload.append(b"!");
                    let reply = Datagram {
                        peer: packet.peer,
                        payload,
                    };
                    if session.send.as_mut().start_send(reply).is_err() {
                        return;
                    }
                }
                return;
            }
            match name.as_str() {
                "reject.test" => {
                    let _ = incoming.reject("not allowed here").await;
                }
                "banner.test" => {
                    let mut stream = incoming.accept_stream();
                    let _ = send_all(&mut stream.send, b"220 banner").await;
                    if let Ok(rest) = recv_to_end(&mut stream.recv).await {
                        let _ = send_all(&mut stream.send, &rest).await;
                    }
                    let _ = close(&mut stream.send).await;
                }
                "flood.test" => {
                    let mut stream = incoming.accept_stream();
                    let _ = send_all(&mut stream.send, &pattern(6 << 20, 7)).await;
                    let _ = close(&mut stream.send).await;
                    let _ = recv_to_end(&mut stream.recv).await;
                }
                "hello.test" => {
                    let mut stream = incoming.accept_stream();
                    let _ = send_all(&mut stream.send, b"hello").await;
                    let _ = close(&mut stream.send).await;
                    let _ = recv_to_end(&mut stream.recv).await;
                }
                "silent.test" => {
                    // Reads until the end or a failure, then reports it.
                    let mut stream = incoming.accept_stream();
                    let result = recv_to_end(&mut stream.recv).await;
                    let report: &[u8] = match result {
                        Ok(_) => b"end",
                        Err(_) => b"error",
                    };
                    let _ = send_all(&mut stream.send, report).await;
                    let _ = close(&mut stream.send).await;
                }
                _ => {
                    // Echo, keeping the half-close: answer everything,
                    // then end.
                    let mut stream = incoming.accept_stream();
                    while let Ok(Some(chunk)) = recv_some(&mut stream.recv).await {
                        if send_all(&mut stream.send, &chunk).await.is_err() {
                            return;
                        }
                    }
                    let _ = close(&mut stream.send).await;
                }
            }
        })
    }
}

struct Pair {
    session: MuxSession,
    server: tokio::task::JoinHandle<io::Result<()>>,
}

async fn pair(protocol: MultiplexProtocol, padding: bool, chopped: bool) -> Pair {
    let (client, server) = pipe();
    let (client, server) = if chopped {
        (chop(client), chop(server))
    } else {
        (client, server)
    };
    let server = tokio::spawn(serve(
        server,
        ServerOptions {
            pool: pool(),
            padding,
        },
        Arc::new(TestHandler),
    ));
    let session = client_session(client, protocol, padding, pool())
        .await
        .unwrap();
    Pair { session, server }
}

async fn echo(session: &MuxSession, size: usize, seed: u8) {
    let mut stream = session.open_stream(&domain("echo.test", 80)).await.unwrap();
    let data = pattern(size, seed);
    let (send, recv) = (&mut stream.send, &mut stream.recv);
    let (sent, received) = tokio::join!(
        async {
            send_all(send, &data).await?;
            close(send).await
        },
        recv_to_end(recv)
    );
    sent.unwrap();
    assert_eq!(received.unwrap(), data);
}

#[tokio::test]
async fn streams_on_every_protocol() {
    for protocol in PROTOCOLS {
        for padding in [false, true] {
            for chopped in [false, true] {
                let pair = pair(protocol, padding, chopped).await;
                let size = if chopped { 50_000 } else { 3 << 20 };
                let session = &pair.session;
                // Concurrent streams, each larger than a window.
                futures_util::future::join_all((0..4).map(|i| echo(session, size, i))).await;
                // An empty stream: the request alone, then the end.
                echo(session, 0, 9).await;
                // Finished streams leave the table.
                if let Backend::Engine(engine) = &session.backend {
                    timeout(Duration::from_secs(2), async {
                        while engine.streams() > 0 {
                            sleep(Duration::from_millis(5)).await;
                        }
                    })
                    .await
                    .unwrap_or_else(|_| panic!("{protocol:?}: streams left"));
                }
                drop(pair.session);
                timeout(Duration::from_secs(5), pair.server)
                    .await
                    .unwrap_or_else(|_| panic!("{protocol:?} session did not close"))
                    .unwrap()
                    .unwrap();
            }
        }
    }
}

#[tokio::test]
async fn half_close_keeps_the_other_direction() {
    // smux has no half-close: its FIN ends both directions at the peer.
    for protocol in [MultiplexProtocol::Yamux, MultiplexProtocol::H2mux] {
        let pair = pair(protocol, false, false).await;
        let mut stream = pair
            .session
            .open_stream(&domain("banner.test", 25))
            .await
            .unwrap();
        assert_eq!(
            recv_exact(&mut stream.recv, 10).await.unwrap(),
            b"220 banner"
        );
        send_all(&mut stream.send, b"after").await.unwrap();
        close(&mut stream.send).await.unwrap();
        assert_eq!(recv_to_end(&mut stream.recv).await.unwrap(), b"after");
    }
}

#[tokio::test]
async fn server_speaks_first() {
    // The client reads before writing: the request goes out alone after
    // the lazy delay.
    for protocol in PROTOCOLS {
        let pair = pair(protocol, false, false).await;
        let mut stream = pair
            .session
            .open_stream(&domain("banner.test", 25))
            .await
            .unwrap();
        let banner = timeout(Duration::from_secs(2), recv_exact(&mut stream.recv, 10))
            .await
            .unwrap_or_else(|_| panic!("{protocol:?}: no banner"))
            .unwrap();
        assert_eq!(banner, b"220 banner");
    }
}

#[tokio::test]
async fn refused_streams() {
    for protocol in PROTOCOLS {
        let pair = pair(protocol, false, true).await;
        let mut stream = pair
            .session
            .open_stream(&domain("reject.test", 80))
            .await
            .unwrap();
        // The server may reset the stream before the flush completes.
        let _ = send_all(&mut stream.send, b"data").await;
        let error = recv_some(&mut stream.recv).await.unwrap_err();
        assert!(is_rejection(&error), "{protocol:?}: {error}");
        assert!(error.to_string().contains("not allowed here"), "{error}");
        // The refusal is the server's answer about the target.
        let reply = error
            .get_ref()
            .and_then(|e| e.source())
            .and_then(|e| e.downcast_ref::<io::Error>())
            .and_then(|e| e.get_ref())
            .and_then(|e| e.downcast_ref::<rivulet_core::error::FlowError>());
        assert!(
            reply.is_some_and(rivulet_core::error::FlowError::is_destination_reply),
            "{protocol:?}: {error:?}"
        );
        // The session still serves other streams.
        echo(&pair.session, 1000, 1).await;
    }
}

#[tokio::test]
async fn udp_streams() {
    for protocol in PROTOCOLS {
        for chopped in [false, true] {
            let pair = pair(protocol, true, chopped).await;
            for addressing in [UdpAddressing::Connected, UdpAddressing::PerPacket] {
                let target = domain("dns.test", 53);
                let mut session = pair
                    .session
                    .open_datagrams(&target, addressing)
                    .await
                    .unwrap();
                let peers = [
                    Target::Socket("192.0.2.1:53".parse().unwrap()),
                    Target::Socket("[2001:db8::2]:443".parse().unwrap()),
                ];
                for (i, size) in [0usize, 1, 1400, 9000, 65534].into_iter().enumerate() {
                    let peer = peers[i % 2].clone();
                    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
                        .await
                        .unwrap();
                    let data = pattern(size, i as u8);
                    let mut payload = pool().allocate(session.send.headroom(), size, 0);
                    payload.append(&data);
                    session
                        .send
                        .as_mut()
                        .start_send(Datagram {
                            peer: peer.clone(),
                            payload,
                        })
                        .unwrap();
                    let reply = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
                        .await
                        .unwrap()
                        .unwrap();
                    let expected_peer = match addressing {
                        UdpAddressing::PerPacket => peer,
                        UdpAddressing::Connected => target.clone(),
                    };
                    assert_eq!(reply.peer, expected_peer, "{protocol:?} {addressing:?}");
                    let mut expected = data;
                    expected.push(b'!');
                    assert_eq!(reply.payload.as_slice(), expected);
                }
            }
        }
    }
}

/// smux v1 has no per-stream flow control: a stream nobody reads holds up
/// the whole session once its data fills the session's receive buffer.
/// yamux and h2mux streams have their own windows, so the others go on.
#[tokio::test]
async fn slow_stream_holds_up_smux_only() {
    for protocol in PROTOCOLS {
        let pair = pair(protocol, false, false).await;
        let mut flood = pair
            .session
            .open_stream(&domain("flood.test", 80))
            .await
            .unwrap();
        send_all(&mut flood.send, b"go").await.unwrap();
        // Let the flood fill whatever buffers it can.
        sleep(Duration::from_millis(300)).await;
        let mut hello = pair
            .session
            .open_stream(&domain("hello.test", 80))
            .await
            .unwrap();
        send_all(&mut hello.send, b"hi").await.unwrap();
        let quick = timeout(Duration::from_millis(500), recv_exact(&mut hello.recv, 5)).await;
        match protocol {
            MultiplexProtocol::Smux => {
                assert!(quick.is_err(), "smux: the second stream was not held up");
                // Reading the flood frees the session.
                let flooded = recv_to_end(&mut flood.recv).await.unwrap();
                assert_eq!(flooded.len(), 6 << 20);
                assert_eq!(recv_exact(&mut hello.recv, 5).await.unwrap(), b"hello");
            }
            _ => {
                assert_eq!(quick.unwrap().unwrap(), b"hello", "{protocol:?}");
                let flooded = recv_to_end(&mut flood.recv).await.unwrap();
                assert_eq!(flooded, pattern(6 << 20, 7));
            }
        }
    }
}

#[tokio::test]
async fn aborts_reach_the_peer() {
    for protocol in PROTOCOLS {
        let pair = pair(protocol, false, false).await;
        let mut stream = pair
            .session
            .open_stream(&domain("silent.test", 80))
            .await
            .unwrap();
        send_all(&mut stream.send, b"partial").await.unwrap();
        let Duplex { mut recv, send } = stream;
        drop(send);
        let report = timeout(Duration::from_secs(2), recv_to_end(&mut recv)).await;
        match protocol {
            // smux can only end a stream with FIN, which the server reads
            // as the end; the local receive half fails either way.
            MultiplexProtocol::Smux => assert!(report.unwrap().is_err()),
            _ => assert!(report.unwrap().is_err(), "{protocol:?}"),
        }
        drop(recv);
        // An orderly close is reported as the end.
        let mut stream = pair
            .session
            .open_stream(&domain("silent.test", 80))
            .await
            .unwrap();
        send_all(&mut stream.send, b"all").await.unwrap();
        close(&mut stream.send).await.unwrap();
        match protocol {
            MultiplexProtocol::Smux => {
                // FIN ended both directions at the server: its answer is
                // discarded, and the stream reports the end.
                let _ = recv_to_end(&mut stream.recv).await;
            }
            _ => assert_eq!(recv_to_end(&mut stream.recv).await.unwrap(), b"end"),
        }
    }
}

/// Reads exactly `n` bytes from a raw pipe end.
async fn read_n(io: &mut tokio::io::DuplexStream, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    io.read_exact(&mut out).await.unwrap();
    out
}

fn raw_client(
    protocol: MultiplexProtocol,
) -> (tokio::io::DuplexStream, impl Future<Output = MuxSession>) {
    let (a, b) = tokio::io::duplex(1 << 20);
    let session = client_session(compat::from_tokio(a, pool()), protocol, false, pool());
    (b, async move { session.await.unwrap() })
}

#[tokio::test]
async fn smux_frames() {
    let (mut peer, session) = raw_client(MultiplexProtocol::Smux);
    let session = session.await;
    let target = domain("example.com", 443);
    let mut stream = session.open_stream(&target).await.unwrap();
    send_all(&mut stream.send, b"hello").await.unwrap();
    // Preface: version 0, smux.
    assert_eq!(read_n(&mut peer, 2).await, [0, 0]);
    // SYN for stream 3 (xtaci/smux's first client ID), little endian.
    assert_eq!(read_n(&mut peer, 8).await, [1, 0, 0, 0, 3, 0, 0, 0]);
    let request = sing::stream_request(&target, None);
    let len = (request.len() + 5) as u16;
    let mut psh = vec![1, 2];
    psh.extend_from_slice(&len.to_le_bytes());
    psh.extend_from_slice(&[3, 0, 0, 0]);
    assert_eq!(read_n(&mut peer, 8).await, psh);
    let mut payload = request.clone();
    payload.extend_from_slice(b"hello");
    assert_eq!(read_n(&mut peer, payload.len()).await, payload);
    // The second stream is 5.
    let mut second = session.open_stream(&target).await.unwrap();
    close(&mut second.send).await.unwrap();
    assert_eq!(read_n(&mut peer, 8).await, [1, 0, 0, 0, 5, 0, 0, 0]);
    let len = request.len() as u16;
    let mut psh = vec![1, 2];
    psh.extend_from_slice(&len.to_le_bytes());
    psh.extend_from_slice(&[5, 0, 0, 0]);
    assert_eq!(read_n(&mut peer, 8).await, psh);
    assert_eq!(read_n(&mut peer, request.len()).await, request);
    assert_eq!(read_n(&mut peer, 8).await, [1, 1, 0, 0, 5, 0, 0, 0]);
    // The server's status and data, then its FIN.
    let mut reply = vec![1, 2, 6, 0, 3, 0, 0, 0, 0];
    reply.extend_from_slice(b"world");
    reply.extend_from_slice(&[1, 1, 0, 0, 3, 0, 0, 0]);
    peer.write_all(&reply).await.unwrap();
    assert_eq!(recv_to_end(&mut stream.recv).await.unwrap(), b"world");
    // A chunk over 65535 bytes is split into frames.
    let big = pattern(70_000, 3);
    send_all(&mut stream.send, &big).await.unwrap();
    let mut got = Vec::new();
    while got.len() < big.len() {
        let header = read_n(&mut peer, 8).await;
        assert_eq!(header[..2], [1, 2]);
        let len = usize::from(u16::from_le_bytes([header[2], header[3]]));
        got.extend_from_slice(&read_n(&mut peer, len).await);
    }
    assert_eq!(got, big);
}

#[tokio::test]
async fn yamux_frames_and_windows() {
    let (mut peer, session) = raw_client(MultiplexProtocol::Yamux);
    let session = session.await;
    let target = domain("example.com", 443);
    let mut stream = session.open_stream(&target).await.unwrap();
    let request = sing::stream_request(&target, None);
    // More than the initial 256 KiB window.
    let data = pattern(300 << 10, 5);
    let sending = tokio::spawn(async move {
        send_all(&mut stream.send, &data).await.unwrap();
        stream
    });
    assert_eq!(read_n(&mut peer, 2).await, [0, 1]);
    // Window update with SYN for stream 1, granting 4 MiB in all.
    let delta = (4u32 << 20) - (256 << 10);
    let mut syn = vec![0, 1, 0, 1, 0, 0, 0, 1];
    syn.extend_from_slice(&delta.to_be_bytes());
    assert_eq!(read_n(&mut peer, 12).await, syn);
    // Data frames up to the 256 KiB window, big endian lengths.
    let mut got = 0usize;
    while got < 256 << 10 {
        let header = read_n(&mut peer, 12).await;
        assert_eq!(header[..8], [0, 0, 0, 0, 0, 0, 0, 1]);
        let len = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
        read_n(&mut peer, len).await;
        got += len;
    }
    assert_eq!(got, 256 << 10);
    // Nothing more until the peer grants more window; a ping is answered.
    let mut ping = vec![0, 2, 0, 1, 0, 0, 0, 0];
    ping.extend_from_slice(&7u32.to_be_bytes());
    peer.write_all(&ping).await.unwrap();
    let mut pong = vec![0, 2, 0, 2, 0, 0, 0, 0];
    pong.extend_from_slice(&7u32.to_be_bytes());
    assert_eq!(read_n(&mut peer, 12).await, pong);
    let mut update = vec![0, 1, 0, 2, 0, 0, 0, 1];
    update.extend_from_slice(&(1u32 << 20).to_be_bytes());
    peer.write_all(&update).await.unwrap();
    let rest = request.len() + (300 << 10) - got;
    let mut more = 0;
    while more < rest {
        let header = read_n(&mut peer, 12).await;
        let len = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
        read_n(&mut peer, len).await;
        more += len;
    }
    assert_eq!(more, rest);
    let stream = sending.await.unwrap();
    // Dropping the send half without closing resets the stream.
    let Duplex { recv, send } = stream;
    drop(send);
    let mut rst = vec![0, 1, 0, 8, 0, 0, 0, 1];
    rst.extend_from_slice(&0u32.to_be_bytes());
    assert_eq!(read_n(&mut peer, 12).await, rst);
    drop(recv);
    // A protocol error (wrong version) ends the session with GoAway.
    peer.write_all(&[9; 12]).await.unwrap();
    let mut go_away = vec![0, 3, 0, 0, 0, 0, 0, 0];
    go_away.extend_from_slice(&1u32.to_be_bytes());
    assert_eq!(read_n(&mut peer, 12).await, go_away);
    let mut state = session.state();
    timeout(
        Duration::from_secs(1),
        state.wait_for(|s| *s == SessionState::Closed),
    )
    .await
    .unwrap()
    .unwrap();
    // A failed session opens no streams.
    assert!(session.open_stream(&target).await.is_err());
}

/// A peer that asks and does not take the answers is not read any further.
#[tokio::test]
async fn yamux_pings_wait_for_their_answers() {
    let (peer, session) = raw_client(MultiplexProtocol::Yamux);
    let _session = session.await;
    let (mut answers, mut out) = tokio::io::split(peer);
    let pings = [0, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 7].repeat(400_000);
    let mut asking = std::pin::pin!(out.write_all(&pings));
    assert!(
        timeout(Duration::from_millis(500), &mut asking)
            .await
            .is_err()
    );
    // The preface, and an answer to each.
    let mut got = vec![0; 2 + pings.len()];
    let (asked, answered) = tokio::join!(asking, answers.read_exact(&mut got));
    asked.unwrap();
    answered.unwrap();
}

/// A frame for a stream that is only opened while it arrives has no window.
#[tokio::test]
async fn yamux_data_ahead_of_its_stream() {
    let (mut peer, session) = raw_client(MultiplexProtocol::Yamux);
    let session = session.await;
    let mut header = vec![0, 0, 0, 0, 0, 0, 0, 1];
    header.extend_from_slice(&(100u32 << 20).to_be_bytes());
    peer.write_all(&header).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _stream = session
        .open_stream(&domain("example.com", 443))
        .await
        .unwrap();
    let sending = async {
        let piece = [0; 64 << 10];
        for _ in 0..100 << 4 {
            if peer.write_all(&piece).await.is_err() {
                break;
            }
        }
    };
    let mut state = session.state();
    let ended = state.wait_for(|s| *s == SessionState::Closed);
    timeout(Duration::from_secs(5), async {
        tokio::join!(sending, ended).1.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn padding_records() {
    let (mut peer, session) = {
        let (a, b) = tokio::io::duplex(1 << 20);
        let session = client_session(
            compat::from_tokio(a, pool()),
            MultiplexProtocol::Smux,
            true,
            pool(),
        );
        (b, session.await.unwrap())
    };
    let target = domain("example.com", 443);
    let mut stream = session.open_stream(&target).await.unwrap();
    for _ in 0..20 {
        send_all(&mut stream.send, b"x").await.unwrap();
    }
    // Version 1 preface with padding.
    let head = read_n(&mut peer, 5).await;
    assert_eq!(head[..3], [1, 0, 1]);
    let n = usize::from(u16::from_be_bytes([head[3], head[4]]));
    assert!((256..768).contains(&n));
    read_n(&mut peer, n).await;
    // Sixteen padded records, then bare frames.
    for i in 0..16 {
        let header = read_n(&mut peer, 4).await;
        let data = usize::from(u16::from_be_bytes([header[0], header[1]]));
        let pad = usize::from(u16::from_be_bytes([header[2], header[3]]));
        assert!((256..768).contains(&pad), "record {i}");
        let body = read_n(&mut peer, data).await;
        assert_eq!(body[..2], [1, if i == 0 { 0 } else { 2 }], "record {i}");
        read_n(&mut peer, pad).await;
    }
    let header = read_n(&mut peer, 8).await;
    assert_eq!(header[..4], [1, 2, 1, 0]);
}

#[tokio::test]
async fn refuses_unpadded_sessions_when_required() {
    let (client, server) = pipe();
    let server = tokio::spawn(serve(
        server,
        ServerOptions {
            pool: pool(),
            padding: true,
        },
        Arc::new(TestHandler),
    ));
    let session = client_session(client, MultiplexProtocol::Yamux, false, pool())
        .await
        .unwrap();
    let mut stream = session.open_stream(&domain("echo.test", 80)).await.unwrap();
    let _ = send_all(&mut stream.send, b"x").await;
    assert!(server.await.unwrap().is_err());
    assert!(recv_some(&mut stream.recv).await.is_err());
}

/// Counts the sessions it connects, to an in-memory test server.
struct CountingConnect(AtomicUsize);

impl Connect for CountingConnect {
    fn connect(&self) -> BoxFuture<'_, Result<Connected, FlowError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            let (client, server) = pipe();
            tokio::spawn(serve(
                server,
                ServerOptions {
                    pool: pool(),
                    padding: false,
                },
                Arc::new(TestHandler),
            ));
            Ok(Connected {
                stream: client,
                path: Some(Arc::new(RttOnly)),
            })
        })
    }
}

/// The round trip the connections' paths keep.
const PATH_RTT: std::time::Duration = std::time::Duration::from_millis(23);

/// A path that keeps only a round trip.
#[derive(Debug)]
struct RttOnly;
impl PathSource for RttOnly {
    fn read(&self) -> Option<rivulet_core::path::PathReading> {
        None
    }
    fn rtt(&self) -> Option<std::time::Duration> {
        Some(PATH_RTT)
    }
}

/// What a flow was told on reuse and of its path.
#[derive(Default)]
struct Told(
    std::sync::Mutex<Vec<Option<std::time::Duration>>>,
    std::sync::Mutex<Vec<bool>>,
);
impl rivulet_core::flow::TimingObserver for Told {
    fn reached(&self, _: rivulet_core::flow::Milestone) {}
    fn reused(&self, rtt: Option<std::time::Duration>) {
        self.0.lock().unwrap().push(rtt);
    }
    fn node_rtt(&self, _: std::time::Duration) {}
    fn path(&self, _: Arc<dyn PathSource>, shared: bool) {
        self.1.lock().unwrap().push(shared);
    }
}

/// Every stream gets its session's path, shared; one on a reused session
/// is told the round trip the session's connection keeps.
#[tokio::test]
async fn streams_get_their_sessions_path_and_round_trip() {
    let mut errors = Vec::new();
    let settings = Multiplex::parse(
        &serde_json::json!({"enabled": true, "protocol": "smux"}),
        "/multiplex",
        &mut errors,
    )
    .unwrap();
    let client = MuxClient::new(
        &settings,
        Arc::new(CountingConnect(AtomicUsize::new(0))),
        pool(),
        None,
        &CancellationToken::new(),
    );
    let mut told = Vec::new();
    let mut streams = Vec::new();
    for _ in 0..2 {
        let observed = Arc::new(Told::default());
        let observer: Arc<dyn rivulet_core::flow::TimingObserver> = observed.clone();
        let mut ctx = flow();
        ctx.timing = Some(Arc::downgrade(&observer));
        streams.push(
            client
                .connect(&ctx, &domain("echo.test", 80))
                .await
                .unwrap(),
        );
        told.push((
            observed.0.lock().unwrap().clone(),
            observed.1.lock().unwrap().clone(),
        ));
    }
    assert_eq!(
        told,
        [(vec![], vec![true]), (vec![Some(PATH_RTT)], vec![true])]
    );
}

/// A network whose generation the test advances.
struct Network(AtomicU64);

impl DirectUdp for Network {
    fn bind(&self, _: bool, _: u16) -> io::Result<Option<rivulet_core::component::DirectSocket>> {
        Ok(None)
    }
    fn generation(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn client_pools_sessions_and_follows_the_network() {
    for protocol in PROTOCOLS {
        let mut errors = Vec::new();
        let settings = Multiplex::parse(
            &serde_json::json!({"enabled": true, "protocol": protocol_name(protocol)}),
            "/multiplex",
            &mut errors,
        )
        .unwrap();
        let connect = Arc::new(CountingConnect(AtomicUsize::new(0)));
        let network = Arc::new(Network(AtomicU64::new(1)));
        let client = MuxClient::new(
            &settings,
            connect.clone(),
            pool(),
            Some(network.clone()),
            &CancellationToken::new(),
        );
        let target = domain("echo.test", 80);
        // Concurrent streams share one session (min_streams 8).
        let mut streams = Vec::new();
        for _ in 0..3 {
            streams.push(client.connect(&flow(), &target).await.unwrap());
        }
        assert_eq!(connect.0.load(Ordering::SeqCst), 1, "{protocol:?}");
        for stream in &mut streams {
            send_all(&mut stream.send, b"ping").await.unwrap();
            assert_eq!(recv_exact(&mut stream.recv, 4).await.unwrap(), b"ping");
        }
        let mut udp = client
            .open_datagrams(&flow(), &domain("dns.test", 53), UdpAddressing::PerPacket)
            .await
            .unwrap();
        assert_eq!(connect.0.load(Ordering::SeqCst), 1);
        poll_fn(|cx| udp.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        let mut payload = pool().allocate(udp.send.headroom(), 3, 0);
        payload.append(b"abc");
        let peer = Target::Socket(SocketAddr::from(([192, 0, 2, 9], 53)));
        udp.send
            .as_mut()
            .start_send(Datagram {
                peer: peer.clone(),
                payload,
            })
            .unwrap();
        let reply = poll_fn(|cx| udp.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((reply.peer, reply.payload.as_slice()), (peer, &b"abc!"[..]));
        // After a network change new streams go to a new session, and the
        // old streams keep working.
        network.0.store(2, Ordering::SeqCst);
        let mut fresh = client.connect(&flow(), &target).await.unwrap();
        assert_eq!(connect.0.load(Ordering::SeqCst), 2, "{protocol:?}");
        send_all(&mut fresh.send, b"new").await.unwrap();
        assert_eq!(recv_exact(&mut fresh.recv, 3).await.unwrap(), b"new");
        send_all(&mut streams[0].send, b"old").await.unwrap();
        assert_eq!(recv_exact(&mut streams[0].recv, 3).await.unwrap(), b"old");
        client.network_changed();
        let _third = client.connect(&flow(), &target).await.unwrap();
        assert_eq!(connect.0.load(Ordering::SeqCst), 3);
        // The engine's retry gets a session of its own; later streams go
        // on sharing.
        let mut retried = client
            .connect_on_new_session(&flow(), &target)
            .await
            .unwrap();
        assert_eq!(connect.0.load(Ordering::SeqCst), 4, "{protocol:?}");
        send_all(&mut retried.send, b"again").await.unwrap();
        assert_eq!(recv_exact(&mut retried.recv, 5).await.unwrap(), b"again");
        let _shared = client.connect(&flow(), &target).await.unwrap();
        assert_eq!(connect.0.load(Ordering::SeqCst), 4);
    }
}

fn flow() -> rivulet_core::flow::FlowContext {
    rivulet_core::flow::FlowContext::new(
        rivulet_core::flow::Network::Tcp,
        rivulet_core::tag::Tag::new("test").unwrap(),
        SocketAddr::from(([127, 0, 0, 1], 1)),
        domain("echo.test", 80),
        rivulet_core::generation::Generation::default(),
    )
}

fn protocol_name(protocol: MultiplexProtocol) -> &'static str {
    match protocol {
        MultiplexProtocol::Smux => "smux",
        MultiplexProtocol::Yamux => "yamux",
        MultiplexProtocol::H2mux => "h2mux",
    }
}

#[test]
fn destinations() {
    assert!(is_destination(&destination()));
    assert!(!is_destination(&domain("sp.mux.sing-box.arpa", 443)));
    assert_eq!(MAX_PREFIX, 261);
    let _ = AllocHint::default();
}
