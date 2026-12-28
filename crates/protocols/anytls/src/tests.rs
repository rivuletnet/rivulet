//! Behaviour against the scripted server in `testing`.
use crate::{
    SYNACK_TIMEOUT,
    padding::{DEFAULT_SCHEME, Scheme},
    testing::{Answer, Event, Harness, app_records},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::Dialer,
    datagram::Datagram,
    error::FlowError,
    flow::{FlowContext, Network},
    generation::Generation,
    stream::{Duplex, RecvStream, SendStream},
    tag::Tag,
};
use serde_json::json;
use std::{future::poll_fn, io, pin::Pin, sync::Arc, time::Duration};

fn flow(network: Network) -> FlowContext {
    FlowContext::new(
        network,
        Tag::new("test").unwrap(),
        "127.0.0.1:1".parse().unwrap(),
        Target::Socket("192.0.2.1:53".parse().unwrap()),
        Generation::default(),
    )
}

fn target() -> Target {
    Target::Socket("192.0.2.1:80".parse().unwrap())
}

async fn open(h: &Harness) -> Duplex {
    h.outbound
        .connect(&flow(Network::Tcp), &target())
        .await
        .unwrap()
}

async fn send(send: &mut Pin<Box<dyn SendStream>>, pool: &BufPool, data: &[u8]) {
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
    let mut buf = pool.allocate(send.headroom(), data.len(), send.tailroom());
    buf.append(data);
    send.as_mut().start_send(buf).unwrap();
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await.unwrap();
}

async fn recv_exact(recv: &mut Pin<Box<dyn RecvStream>>, len: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    while out.len() < len {
        match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? {
            Some(buf) => out.extend_from_slice(buf.as_slice()),
            None => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
    Ok(out)
}

async fn eof(recv: &mut Pin<Box<dyn RecvStream>>) {
    assert!(
        poll_fn(|cx| recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .is_none()
    );
}

/// Echo, then an orderly end by the client; the stream ends cleanly.
async fn round_trip(h: &Harness, stream: Duplex, data: &[u8]) {
    let Duplex {
        mut recv,
        send: mut tx,
    } = stream;
    send(&mut tx, &h.pool, data).await;
    assert_eq!(recv_exact(&mut recv, data.len()).await.unwrap(), data);
    poll_fn(|cx| tx.as_mut().poll_close(cx)).await.unwrap();
    drop((recv, tx));
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn our_end_closes_the_stream_and_ends_it_after_a_quiet_spell() {
    let mut h = Harness::new(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, b"request").await;
    // cmdFIN goes out at once: servers take it as the end of the stream
    // and close the target, so the target learns that we are done.
    poll_fn(|cx| tx.as_mut().poll_close(cx)).await.unwrap();
    h.expect(|e| matches!(e, Event::Fin { sid: 1, .. })).await;
    // What the server sent before it saw the cmdFIN still arrives; then
    // the stream ends although the server answers nothing.
    assert_eq!(recv_exact(&mut recv, 7).await.unwrap(), b"request");
    let started = tokio::time::Instant::now();
    eof(&mut recv).await;
    assert!(
        started.elapsed() < crate::AFTER_FIN.1 * 3,
        "{:?}",
        started.elapsed()
    );
    drop((recv, tx));
    // No second cmdFIN, and the session is reused.
    round_trip(&h, open(&h).await, b"next").await;
    assert_eq!(h.dials(), 1);
    tokio::task::yield_now().await;
    while let Ok(e) = h.events.try_recv() {
        assert!(!matches!(e, Event::Fin { sid: 1, .. }), "{e:?}");
    }
}

#[tokio::test]
async fn the_server_ending_a_stream_is_an_eof() {
    let mut h = Harness::new(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, crate::testing::CLOSE_ME).await;
    eof(&mut recv).await;
    // We may still close our side; no cmdFIN follows the server's.
    poll_fn(|cx| tx.as_mut().poll_close(cx)).await.unwrap();
    drop((recv, tx));
    round_trip(&h, open(&h).await, b"next").await;
    assert_eq!(h.dials(), 1);
    let mut fins = Vec::new();
    while let Ok(e) = h.events.try_recv() {
        if let Event::Fin { sid, .. } = e {
            fins.push(sid);
        }
    }
    tokio::task::yield_now().await;
    while let Ok(e) = h.events.try_recv() {
        if let Event::Fin { sid, .. } = e {
            fins.push(sid);
        }
    }
    assert!(!fins.contains(&1), "{fins:?}");
}

#[tokio::test]
async fn authenticates_sends_settings_and_echoes() {
    let mut h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"hello").await;
    assert_eq!(
        h.expect(|e| matches!(e, Event::Auth { .. })).await,
        Event::Auth {
            conn: 1,
            padding: 30
        }
    );
    let Event::Settings { text, .. } = h.expect(|e| matches!(e, Event::Settings { .. })).await
    else {
        unreachable!()
    };
    let md5 = Scheme::parse(DEFAULT_SCHEME).unwrap().md5().to_owned();
    assert_eq!(text, format!("client=\npadding-md5={md5}\nv=2"));
    assert_eq!(
        h.expect(|e| matches!(e, Event::Open { .. })).await,
        Event::Open {
            conn: 1,
            sid: 1,
            target: target()
        }
    );
    h.expect(|e| matches!(e, Event::Fin { sid: 1, .. })).await;
}

#[tokio::test]
async fn first_writes_follow_the_default_scheme() {
    let h = Harness::new(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, b"hello").await;
    recv_exact(&mut recv, 5).await.unwrap();
    send(&mut tx, &h.pool, &[1; 2000]).await;
    recv_exact(&mut recv, 2000).await.unwrap();
    let tap = h.taps.lock().unwrap()[0].lock().unwrap().clone();
    // TLS 1.3 records: 1 byte of content type and a 16-byte tag. The first
    // is the client's Finished.
    let plain: Vec<usize> = app_records(&tap)[1..].iter().map(|n| n - 17).collect();
    // Packet 0: the password hash, the length and 30 bytes of padding.
    assert_eq!(plain[0], 64);
    // Packet 1: settings, SYN and the target, padded into 100–400 bytes.
    assert!((100..=400).contains(&plain[1]), "{plain:?}");
    // Packet 2: five bytes in 400–500, and the check ends it there.
    assert!((400..=500).contains(&plain[2]), "{plain:?}");
    // Packet 3 "9-9,500-1000": 2007 bytes of frame cut into 9 and 500–1000,
    // then the rest whole.
    assert_eq!(plain[3], 9, "{plain:?}");
    assert!((500..=1000).contains(&plain[4]), "{plain:?}");
    assert_eq!(plain[3..].iter().sum::<usize>(), 2007, "{plain:?}");
}

/// What a flow's outbound reported about reuse and its path.
#[derive(Default)]
struct Told {
    session: std::sync::OnceLock<rivulet_core::flow::SessionFacts>,
    reused: std::sync::Mutex<Vec<Option<Duration>>>,
    rtts: std::sync::Mutex<Vec<Duration>>,
    paths: std::sync::Mutex<Vec<bool>>,
}
impl rivulet_core::flow::TimingObserver for Told {
    fn session(&self, facts: rivulet_core::flow::SessionFacts) {
        self.session.set(facts).unwrap();
    }
    fn reached(&self, _: rivulet_core::flow::Milestone) {}
    fn reused(&self, rtt: Option<Duration>) {
        self.reused.lock().unwrap().push(rtt);
    }
    fn node_rtt(&self, rtt: Duration) {
        self.rtts.lock().unwrap().push(rtt);
    }
    fn path(&self, _: Arc<dyn rivulet_core::path::PathSource>, shared: bool) {
        self.paths.lock().unwrap().push(shared);
    }
}

/// A flow on a reused session is told the round trip the session's socket
/// keeps, and so is the flow that started the session, which saw no
/// connect of its own; every flow gets the session's path, shared.
#[tokio::test]
async fn a_reused_session_reports_its_sockets_round_trip() {
    let h = Harness::new(json!({}));
    let mut told = Vec::new();
    let mut sessions = Vec::new();
    for data in [b"a", b"b"] {
        let observed = Arc::new(Told::default());
        let observer: Arc<dyn rivulet_core::flow::TimingObserver> = observed.clone();
        let mut ctx = flow(Network::Tcp);
        ctx.timing = Some(Arc::downgrade(&observer));
        let stream = h.outbound.connect(&ctx, &target()).await.unwrap();
        round_trip(&h, stream, data).await;
        let facts = observed.session.get().unwrap();
        sessions.push((facts.id, facts.established_ms));
        told.push((
            observed.reused.lock().unwrap().clone(),
            observed.rtts.lock().unwrap().clone(),
            observed.paths.lock().unwrap().clone(),
        ));
    }
    assert_eq!(h.dials(), 1);
    assert_eq!(sessions[0], sessions[1]);
    assert_eq!(
        told,
        [
            (vec![], vec![crate::testing::PATH_RTT], vec![true]),
            (vec![Some(crate::testing::PATH_RTT)], vec![], vec![true])
        ]
    );
}

#[tokio::test]
async fn probes_preserve_borrowed_sessions_and_the_configured_idle_minimum() {
    let mut probe = flow(Network::Tcp);
    probe.latency_probe = true;
    probe.retain_session = false;
    for minimum in [0, 1] {
        let h = Harness::new(json!({"min_idle_session": minimum}));
        let stream = h.outbound.connect(&probe, &target()).await.unwrap();
        round_trip(&h, stream, b"cold").await;
        assert_eq!(h.outbound.pool().idle_count(), minimum);
        round_trip(&h, open(&h).await, b"traffic").await;
        let stream = h.outbound.connect(&probe, &target()).await.unwrap();
        round_trip(&h, stream, b"warm").await;
        assert_eq!(h.outbound.pool().idle_count(), 1);
        assert_eq!(h.dials(), 2 - minimum);
    }
}

#[tokio::test]
async fn sessions_are_reused_serially_newest_first() {
    let mut h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"a").await;
    round_trip(&h, open(&h).await, b"b").await;
    assert_eq!(h.dials(), 1);
    // The second stream on the session has the next ID and no settings.
    h.expect(|e| {
        matches!(
            e,
            Event::Open {
                conn: 1,
                sid: 2,
                ..
            }
        )
    })
    .await;
    // Two at once need two sessions.
    let (a, b) = (open(&h).await, open(&h).await);
    assert_eq!(h.dials(), 2);
    round_trip(&h, a, b"c").await;
    round_trip(&h, b, b"d").await;
    tokio::task::yield_now().await;
    assert_eq!(h.outbound.pool().idle_seqs(), [1, 2]);
    // The newest idle session goes first.
    round_trip(&h, open(&h).await, b"e").await;
    let Event::Open { conn, .. } = h
        .expect(|e| matches!(e, Event::Open { target, .. } if *target == self::target()))
        .await
    else {
        unreachable!()
    };
    let _ = conn;
    assert_eq!(h.dials(), 2);
    let mut last = None;
    while let Ok(e) = h.events.try_recv() {
        if let Event::Open { conn, .. } = e {
            last = Some(conn);
        }
    }
    assert_eq!(last, Some(2));
}

#[tokio::test(start_paused = true)]
async fn idle_sessions_close_except_the_newest() {
    let mut h = Harness::new(json!({
        "idle_session_check_interval": "6s",
        "idle_session_timeout": "6s",
        "min_idle_session": 1,
    }));
    let (a, b) = (open(&h).await, open(&h).await);
    round_trip(&h, a, b"a").await;
    round_trip(&h, b, b"b").await;
    tokio::task::yield_now().await;
    assert_eq!(h.outbound.pool().idle_count(), 2);
    // The older one closes; the newest stays.
    assert_eq!(
        h.expect(|e| matches!(e, Event::Closed { .. })).await,
        Event::Closed { conn: 1 }
    );
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(h.outbound.pool().idle_seqs(), [2]);
}

#[tokio::test]
async fn later_sessions_use_the_servers_scheme() {
    let mut h = Harness::new(json!({}));
    let scheme = "stop=3\n0=10-10\n1=200-200\n2=300-300";
    h.behaviour.lock().unwrap().scheme = Some(scheme.into());
    round_trip(&h, open(&h).await, b"a").await;
    h.expect(|e| matches!(e, Event::Settings { conn: 1, .. }))
        .await;
    // A second outbound of the same factory and server starts with it.
    let other = h.build(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = other.connect(&flow(Network::Tcp), &target()).await.unwrap();
    send(&mut tx, &h.pool, b"x").await;
    recv_exact(&mut recv, 1).await.unwrap();
    assert_eq!(
        h.expect(|e| matches!(e, Event::Auth { conn: 2, .. })).await,
        Event::Auth {
            conn: 2,
            padding: 10
        }
    );
    let Event::Settings { text, .. } = h
        .expect(|e| matches!(e, Event::Settings { conn: 2, .. }))
        .await
    else {
        unreachable!()
    };
    let md5 = Scheme::parse(scheme).unwrap().md5().to_owned();
    assert!(text.contains(&format!("padding-md5={md5}\n")), "{text}");
    let tap = h.taps.lock().unwrap()[1].lock().unwrap().clone();
    let plain: Vec<usize> = app_records(&tap)[1..].iter().map(|n| n - 17).collect();
    assert_eq!(&plain[..3], &[44, 200, 300]);
}

#[tokio::test]
async fn client_metadata_replaces_or_drops_the_name() {
    let mut h = Harness::new(json!({"client_metadata": "custom/1"}));
    round_trip(&h, open(&h).await, b"a").await;
    let Event::Settings { text, .. } = h.expect(|e| matches!(e, Event::Settings { .. })).await
    else {
        unreachable!()
    };
    assert!(text.starts_with("client=custom/1\npadding-md5="), "{text}");
    let other = h.build(json!({"client_metadata": ""}));
    let stream = other.connect(&flow(Network::Tcp), &target()).await.unwrap();
    round_trip(&h, stream, b"b").await;
    let Event::Settings { text, .. } = h.expect(|e| matches!(e, Event::Settings { .. })).await
    else {
        unreachable!()
    };
    assert!(text.starts_with("client=\npadding-md5="), "{text}");
}

#[tokio::test]
async fn refused_open_fails_only_the_stream() {
    let h = Harness::new(json!({}));
    h.behaviour.lock().unwrap().answer = Answer::Refuse("dial tcp: refused".into());
    let Duplex { mut recv, send: tx } = open(&h).await;
    let e = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused);
    assert!(e.to_string().contains("dial tcp: refused"), "{e}");
    // The server's answer is about the target, not the node.
    let reply = e.get_ref().and_then(|e| e.downcast_ref::<FlowError>());
    assert!(reply.is_some_and(FlowError::is_destination_reply), "{e:?}");
    drop((recv, tx));
    // The session stays usable.
    tokio::task::yield_now().await;
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    assert_eq!(h.dials(), 1);
    send(&mut tx, &h.pool, b"x").await;
    assert!(recv_exact(&mut recv, 1).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_missing_synack_closes_the_session_after_the_deadline() {
    let mut h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"a").await;
    tokio::task::yield_now().await;
    // The reused session stops answering anything.
    h.behaviour.lock().unwrap().answer = Answer::Silence;
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    assert_eq!(h.dials(), 1);
    send(&mut tx, &h.pool, b"x").await;
    let started = tokio::time::Instant::now();
    let e = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    assert_eq!(started.elapsed(), SYNACK_TIMEOUT);
    drop((recv, tx));
    // No heartbeats: the official client sends none either.
    while let Ok(e) = h.events.try_recv() {
        assert!(!matches!(e, Event::HeartRequest { .. }), "{e:?}");
    }
    h.behaviour.lock().unwrap().answer = Answer::Ack;
    round_trip(&h, open(&h).await, b"b").await;
    assert_eq!(h.dials(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_first_stream_of_a_session_has_no_synack_deadline() {
    let h = Harness::new(json!({}));
    h.behaviour.lock().unwrap().answer = Answer::Silence;
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, b"x").await;
    // As the official client: the deadline applies from the second stream.
    let waited = tokio::time::timeout(
        SYNACK_TIMEOUT * 3,
        poll_fn(|cx| recv.as_mut().poll_recv(cx)),
    )
    .await;
    assert!(waited.is_err(), "{waited:?}");
}

#[tokio::test(start_paused = true)]
async fn data_without_synack_keeps_the_session() {
    let h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"a").await;
    tokio::task::yield_now().await;
    // No cmdSYNACK, but the stream's data comes back.
    h.behaviour.lock().unwrap().answer = Answer::Nothing;
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, b"x").await;
    recv_exact(&mut recv, 1).await.unwrap();
    tokio::time::sleep(SYNACK_TIMEOUT * 2).await;
    send(&mut tx, &h.pool, b"still").await;
    assert_eq!(recv_exact(&mut recv, 5).await.unwrap(), b"still");
    assert_eq!(h.dials(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_synack_in_time_keeps_the_session() {
    let h = Harness::new(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, b"x").await;
    recv_exact(&mut recv, 1).await.unwrap();
    tokio::time::sleep(SYNACK_TIMEOUT * 2).await;
    send(&mut tx, &h.pool, b"still").await;
    assert_eq!(recv_exact(&mut recv, 5).await.unwrap(), b"still");
    assert_eq!(h.dials(), 1);
}

#[tokio::test]
async fn abandoning_a_stream_aborts_its_session() {
    let mut h = Harness::new(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, b"x").await;
    recv_exact(&mut recv, 1).await.unwrap();
    drop((recv, tx));
    h.expect(|e| matches!(e, Event::Closed { conn: 1 })).await;
    round_trip(&h, open(&h).await, b"y").await;
    assert_eq!(h.dials(), 2);
}

#[tokio::test]
async fn a_full_frame_without_headroom_is_sent_once() {
    let mut h = Harness::new(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, &[]).await;
    let data = vec![42; crate::frame::MAX_DATA];
    poll_fn(|cx| tx.as_mut().poll_ready(cx)).await.unwrap();
    let mut buf = h.pool.allocate(0, data.len(), 0);
    assert!(buf.append(&data));
    tx.as_mut().start_send(buf).unwrap();
    poll_fn(|cx| tx.as_mut().poll_flush(cx)).await.unwrap();
    assert_eq!(recv_exact(&mut recv, data.len()).await.unwrap(), data);
    let lengths: Vec<_> = std::iter::from_fn(|| h.events.try_recv().ok())
        .filter_map(|event| match event {
            Event::Data { len, .. } => Some(len),
            _ => None,
        })
        .collect();
    assert_eq!(lengths, [data.len()]);
}

#[tokio::test]
async fn large_writes_are_split_into_frames() {
    let h = Harness::new(json!({}));
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let reader = tokio::spawn(async move { recv_exact(&mut recv, 300_000).await.unwrap() });
    send(&mut tx, &h.pool, &data).await;
    assert_eq!(reader.await.unwrap(), data);
}

#[tokio::test]
async fn invalidation_retires_every_session() {
    let mut h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"a").await;
    let busy = open(&h).await;
    assert_eq!(h.dials(), 1);
    let second = open(&h).await;
    assert_eq!(h.dials(), 2);
    round_trip(&h, second, b"b").await;
    tokio::task::yield_now().await;
    h.outbound.invalidate();
    h.expect(|e| matches!(e, Event::Closed { conn: 2 })).await;
    // The busy stream still works and its session is not kept.
    round_trip(&h, busy, b"c").await;
    h.expect(|e| matches!(e, Event::Closed { conn: 1 })).await;
    round_trip(&h, open(&h).await, b"d").await;
    assert_eq!(h.dials(), 3);
}

#[tokio::test]
async fn a_retry_and_a_network_change_skip_the_idle_sessions() {
    let mut h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"a").await;
    tokio::task::yield_now().await;
    assert_eq!(h.outbound.pool().idle_count(), 1);
    // The engine's retry after a failed connect does not reuse it.
    let mut retry = flow(Network::Tcp);
    retry.retry = true;
    let stream = h.outbound.connect(&retry, &target()).await.unwrap();
    assert_eq!(h.dials(), 2);
    round_trip(&h, stream, b"b").await;
    tokio::task::yield_now().await;
    assert_eq!(h.outbound.pool().idle_count(), 2);
    // A network change closes the idle sessions.
    h.outbound.network_changed();
    h.expect(|e| matches!(e, Event::Closed { .. })).await;
    h.expect(|e| matches!(e, Event::Closed { .. })).await;
    assert_eq!(h.outbound.pool().idle_count(), 0);
    round_trip(&h, open(&h).await, b"c").await;
    assert_eq!(h.dials(), 3);
}

#[tokio::test]
async fn wrong_password_fails_the_stream() {
    let mut h = Harness::new(json!({"password": "wrong"}));
    let Duplex { mut recv, send: tx } = open(&h).await;
    h.expect(|e| matches!(e, Event::BadAuth { .. })).await;
    let e = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
    drop(tx);
}

#[tokio::test]
async fn udp_over_tcp_carries_addressed_datagrams() {
    let mut h = Harness::new(json!({}));
    let mut session = h
        .outbound
        .open_datagrams(&flow(Network::Udp))
        .await
        .unwrap();
    let Event::Open { target, .. } = h.expect(|e| matches!(e, Event::Open { .. })).await else {
        unreachable!()
    };
    assert_eq!(
        target,
        Target::Domain(DomainName::new(rivulet_transport::uot::MAGIC).unwrap(), 0)
    );
    let peers = [
        Target::Socket("192.0.2.1:53".parse().unwrap()),
        Target::Socket("[2001:db8::1]:443".parse().unwrap()),
        Target::Domain(DomainName::new("dns.example").unwrap(), 853),
    ];
    for (i, peer) in peers.iter().enumerate() {
        let payload = vec![i as u8; 100 * (i + 1)];
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        let mut buf = h.pool.allocate(session.send.headroom(), payload.len(), 0);
        buf.append(&payload);
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: peer.clone(),
                payload: buf,
            })
            .unwrap();
    }
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    for (i, peer) in peers.iter().enumerate() {
        let d = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&d.peer, peer);
        assert_eq!(d.payload.as_slice(), vec![i as u8; 100 * (i + 1)]);
    }
    // An empty datagram goes through too.
    let buf = h.pool.allocate(session.send.headroom(), 0, 0);
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: peers[0].clone(),
            payload: buf,
        })
        .unwrap();
    let d = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert!(d.payload.as_slice().is_empty());
    poll_fn(|cx| session.send.as_mut().poll_close(cx))
        .await
        .unwrap();
    // Ending the session closes its stream.
    drop(session);
    h.expect(|e| matches!(e, Event::Fin { .. })).await;
}

#[tokio::test]
async fn an_ended_stream_frees_its_session_before_its_halves_are_dropped() {
    let h = Harness::new(json!({}));
    // Our end, then the quiet spell: the stream ended in both directions.
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    send(&mut tx, &h.pool, b"one").await;
    recv_exact(&mut recv, 3).await.unwrap();
    poll_fn(|cx| tx.as_mut().poll_close(cx)).await.unwrap();
    eof(&mut recv).await;
    tokio::task::yield_now().await;
    let next = open(&h).await;
    assert_eq!(h.dials(), 1);
    // The server's end, then ours.
    let Duplex {
        mut recv,
        send: mut tx2,
    } = next;
    send(&mut tx2, &h.pool, crate::testing::CLOSE_ME).await;
    eof(&mut recv).await;
    poll_fn(|cx| tx2.as_mut().poll_close(cx)).await.unwrap();
    tokio::task::yield_now().await;
    round_trip(&h, open(&h).await, b"three").await;
    assert_eq!(h.dials(), 1);
    drop((tx, tx2, recv));
}

#[tokio::test(start_paused = true)]
async fn the_open_waits_for_the_first_data_or_the_delay() {
    let mut h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"warm").await;
    while h.events.try_recv().is_ok() {}
    // Data within the delay: the target and the data go out together.
    let Duplex {
        mut recv,
        send: mut tx,
    } = open(&h).await;
    tokio::time::sleep(crate::OPEN_DELAY / 2).await;
    assert!(
        h.events.try_recv().is_err(),
        "nothing goes out before the data"
    );
    send(&mut tx, &h.pool, b"first").await;
    let opened = tokio::time::Instant::now();
    h.expect(|e| matches!(e, Event::Open { sid: 2, .. })).await;
    assert_eq!(
        h.expect(|e| matches!(e, Event::Data { .. })).await,
        Event::Data {
            conn: 1,
            sid: 2,
            len: 5
        }
    );
    assert_eq!(opened.elapsed(), Duration::ZERO);
    recv_exact(&mut recv, 5).await.unwrap();
    poll_fn(|cx| tx.as_mut().poll_close(cx)).await.unwrap();
    drop((recv, tx));
    // A program that only reads: the open goes out after the delay.
    let started = tokio::time::Instant::now();
    let Duplex {
        mut recv,
        send: _tx,
    } = open(&h).await;
    h.expect(|e| matches!(e, Event::Open { sid: 3, .. })).await;
    assert_eq!(started.elapsed(), crate::OPEN_DELAY);
    // The scripted server answers nothing to an open alone; the stream is
    // still open.
    assert!(
        tokio::time::timeout(
            Duration::from_millis(1),
            poll_fn(|cx| recv.as_mut().poll_recv(cx))
        )
        .await
        .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn a_stream_dropped_before_its_open_leaves_no_trace() {
    let mut h = Harness::new(json!({}));
    round_trip(&h, open(&h).await, b"warm").await;
    while h.events.try_recv().is_ok() {}
    drop(open(&h).await);
    tokio::time::sleep(crate::OPEN_DELAY * 2).await;
    // Nothing went out, and the session is still reused.
    round_trip(&h, open(&h).await, b"next").await;
    assert_eq!(h.dials(), 1);
    let mut seen = Vec::new();
    while let Ok(e) = h.events.try_recv() {
        seen.push(e);
    }
    assert!(
        seen.iter()
            .all(|e| !matches!(e, Event::Open { sid: 2, .. } | Event::Fin { sid: 2, .. })),
        "{seen:?}"
    );
}
