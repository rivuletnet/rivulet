//! Behaviour of the outbound against a scripted HTTP/2 server over in-memory
//! TLS connections: the preamble, CONNECT, negotiation, Fast Open, closing,
//! concurrency, GOAWAY and the timers of the cleanup tick.
use crate::{
    NaiveFactory,
    h2::frame::{
        DATA, FLAG_ACK, FLAG_END_STREAM, FLAG_PADDED, GOAWAY, HEADERS, PING, RST_STREAM, SETTINGS,
        SETTINGS_MAX_CONCURRENT_STREAMS, WINDOW_UPDATE,
    },
    testing::{Harness, Peer, Timed, Timings, connect, connect_timed, read, record, write},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, OutboundFactory, ResolveStrategy, Resolver,
        SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone},
    session::{SessionPhase, SessionSignal},
    stream::Duplex,
};
use serde_json::json;
use std::{future::poll_fn, io, sync::Arc, time::Duration};
use tokio::{
    io::AsyncReadExt,
    time::{Instant, sleep, timeout},
};

const VARIANT1: &[(&str, &str)] = &[("padding-type-reply", "1")];

/// Runs a cold tunnel up to the CONNECT response.
async fn open_cold(
    h: &mut Harness,
    reply: &[(&str, &str)],
    status: &str,
) -> (Peer, u32, Result<Duplex, FlowError>) {
    open_observed(h, reply, status, None).await
}

async fn open_observed(
    h: &mut Harness,
    reply: &[(&str, &str)],
    status: &str,
    timing: Option<Arc<Timings>>,
) -> (Peer, u32, Result<Duplex, FlowError>) {
    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect_timed(&outbound, timing.as_ref()).await });
    let mut peer = h.accept().await;
    let settings = peer.frame().await.unwrap();
    assert_eq!((settings.head.kind, settings.head.flags), (SETTINGS, 0));
    peer.settings(&[]).await;
    peer.answer_preamble().await;
    let (id, _, _) = peer.connect().await;
    assert!(!task.is_finished());
    peer.respond(id, status, reply, false).await;
    (peer, id, task.await.unwrap())
}

/// Expects the closing pair: padded empty DATA with END_STREAM, then
/// RST_STREAM(CANCEL), 48 to 72 bytes together.
async fn expect_cancel(peer: &mut Peer, id: u32) {
    let data = peer.next().await.expect("padded DATA");
    assert_eq!(
        (data.head.kind, data.head.flags, data.head.stream),
        (DATA, FLAG_PADDED | FLAG_END_STREAM, id),
        "{data:?}"
    );
    let pad = usize::from(data.payload[0]);
    assert_eq!(data.payload.len(), pad + 1);
    assert!(data.payload[1..].iter().all(|&b| b == 0));
    assert!((25..=49).contains(&pad), "{pad}");
    let rst = peer.next().await.expect("RST_STREAM");
    assert_eq!(
        (rst.head.kind, rst.head.flags, rst.head.stream),
        (RST_STREAM, 0, id)
    );
    assert_eq!(rst.payload, 8u32.to_be_bytes());
    assert!((48..=72).contains(&(9 + data.payload.len() + 9 + 4)));
}

/// Expects one DATA frame carrying a variant-1 record of `payload`.
async fn expect_record(peer: &mut Peer, id: u32, payload: &[u8]) {
    let f = peer.next().await.expect("DATA");
    assert_eq!((f.head.kind, f.head.stream), (DATA, id), "{f:?}");
    let n = usize::from(f.payload[0]) << 8 | usize::from(f.payload[1]);
    let p = usize::from(f.payload[2]);
    assert_eq!(&f.payload[3..3 + n], payload);
    assert_eq!(f.payload.len(), 3 + n + p);
    assert!(f.payload[3 + n..].iter().all(|&b| b == 0));
    if n < 100 {
        assert!(p >= 255 - n, "padding {p} for {n} bytes");
    }
}

async fn close(t: &mut Duplex) {
    poll_fn(|cx| t.send.as_mut().poll_close(cx)).await.unwrap();
}

#[tokio::test]
async fn cold_tunnel_waits_for_the_preamble_and_the_response() {
    let mut h = Harness::new();
    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect(&outbound).await });
    let mut peer = h.accept().await;
    assert_eq!(peer.frame().await.unwrap().head.kind, SETTINGS);
    peer.settings(&[]).await;
    // The browser-like GET: END_STREAM, END_HEADERS, PRIORITY; exclusive on
    // the root with weight 256.
    let get = peer.next().await.unwrap();
    assert_eq!(
        (get.head.kind, get.head.flags, get.head.stream),
        (HEADERS, 0x25, 1)
    );
    assert_eq!(get.payload[..5], [0x80, 0, 0, 0, 0xff]);
    let fields = peer.fields(&get);
    let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names[..4], [":method", ":authority", ":scheme", ":path"]);
    assert_eq!(fields[1].1, "naive.test");
    // The CONNECT waits for the GET to finish.
    assert!(
        timeout(Duration::from_millis(200), peer.next())
            .await
            .is_err()
    );
    peer.respond(1, "200", &[], true).await;
    let (id, fields, f) = peer.connect().await;
    assert_eq!((id, f.head.flags), (3, 0x24));
    assert_eq!(f.payload[..5], [0x80, 0, 0, 0, 0x92]);
    let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            ":method",
            ":authority",
            "padding",
            "padding-type-request",
            "proxy-authorization"
        ]
    );
    assert_eq!(fields[1].1, "203.0.113.7:80");
    assert_eq!(fields[3].1, "1, 0");
    assert_eq!(fields[4].1, "Basic dXNlcjp0ZXN0");
    // Without a cached negotiation the tunnel waits for the 200.
    sleep(Duration::from_millis(100)).await;
    assert!(!task.is_finished());
    peer.respond(id, "200", VARIANT1, false).await;
    let mut t = task.await.unwrap().unwrap();

    // PING is answered with the same payload.
    peer.send(PING, 0, 0, b"rivulet!").await;
    let ack = peer.next().await.unwrap();
    assert_eq!((ack.head.kind, ack.head.flags), (PING, FLAG_ACK));
    assert_eq!(ack.payload, b"rivulet!");

    write(&mut t, &h.pool, b"hello").await.unwrap();
    expect_record(&mut peer, id, b"hello").await;
    peer.data(id, &record(b"world", 10), false).await;
    assert_eq!(read(&mut t).await.unwrap().unwrap(), b"world");
    close(&mut t).await;
    expect_cancel(&mut peer, id).await;
}

#[tokio::test]
async fn warm_session_sends_the_preamble_alongside_and_opens_fast() {
    let mut h = Harness::new();
    let (mut peer, first, t) = open_cold(&mut h, VARIANT1, "200").await;
    let _first = t.unwrap();
    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect(&outbound).await });
    let get = peer.next().await.unwrap();
    assert_eq!((get.head.kind, get.head.stream), (HEADERS, 5));
    assert_eq!(peer.fields(&get)[0].1, "GET");
    // The CONNECT follows at once, depending on the open tunnel.
    let (id, _, f) = peer.connect().await;
    assert_eq!(id, 7);
    assert_eq!(f.payload[..5], [0x80, 0, 0, first as u8, 0x92]);
    // Fast Open: the tunnel is usable before any response.
    let mut t = task.await.unwrap().unwrap();
    write(&mut t, &h.pool, b"x").await.unwrap();
    expect_record(&mut peer, id, b"x").await;
    peer.respond(5, "200", &[], true).await;
    peer.respond(id, "200", VARIANT1, false).await;
    peer.data(id, &record(b"y", 0), false).await;
    assert_eq!(read(&mut t).await.unwrap().unwrap(), b"y");
}

/// The preamble GET is addressed to the proxy itself (`:authority` is the
/// server), which a proxy that ignores `:method` mistakes for a CONNECT to
/// itself. A cold and a warm tunnel must produce exactly one GET and one
/// CONNECT each, on one connection, and nothing else.
#[tokio::test]
async fn tunnels_send_one_preamble_get_and_one_connect_each() {
    let mut h = Harness::new();
    let (mut peer, first, t) = open_cold(&mut h, VARIANT1, "200").await;
    let _first = t.unwrap();
    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect(&outbound).await });
    let mut requests = vec![];
    for _ in 0..2 {
        let f = peer.next().await.unwrap();
        let fields = peer.fields(&f);
        let field = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        requests.push((f.head.stream, field(":method"), field(":authority")));
    }
    let _warm = task.await.unwrap().unwrap();
    assert_eq!(first, 3);
    assert_eq!(
        requests,
        [
            (5, Some("GET".into()), Some("naive.test".into())),
            (7, Some("CONNECT".into()), Some("203.0.113.7:80".into())),
        ]
    );
    assert!(
        timeout(Duration::from_millis(200), peer.next())
            .await
            .is_err(),
        "no further requests"
    );
    assert!(!h.has_pending(), "no second connection");
}

/// Like naive's accept loop, a second tunnel waits while a cold slot's GET
/// is pending instead of racing a connection of its own; it then shares the
/// session.
#[tokio::test]
async fn tunnels_wait_for_a_cold_preamble() {
    let mut h = Harness::new();
    let outbound = h.outbound.clone();
    let first = tokio::spawn(async move { connect(&outbound).await });
    let mut peer = h.accept().await;
    peer.frame().await.unwrap();
    peer.settings(&[]).await;
    let get = peer.next().await.unwrap();
    assert_eq!((get.head.kind, get.head.stream), (HEADERS, 1));
    assert_eq!(peer.fields(&get)[0].1, "GET");
    let outbound = h.outbound.clone();
    let second = tokio::spawn(async move { connect(&outbound).await });
    assert!(
        timeout(Duration::from_millis(200), peer.next())
            .await
            .is_err(),
        "nothing while the GET is pending"
    );
    assert!(!h.has_pending(), "no second connection");
    peer.respond(1, "200", &[], true).await;
    let (id, _, _) = peer.connect().await;
    assert_eq!(id, 3);
    // The second tunnel's GET and CONNECT follow on the same session.
    let get = peer.next().await.unwrap();
    assert_eq!(peer.fields(&get)[0].1, "GET");
    let (next, _, _) = peer.connect().await;
    assert_eq!((get.head.stream, next), (5, 7));
    assert!(!h.has_pending());
    peer.respond(id, "200", VARIANT1, false).await;
    peer.respond(next, "200", VARIANT1, false).await;
    let _first = first.await.unwrap().unwrap();
    let _second = second.await.unwrap().unwrap();
}

#[tokio::test]
async fn negotiation_replies() {
    type Case = (
        &'static [(&'static str, &'static str)],
        &'static str,
        Result<bool, FlowErrorKind>,
    );
    let cases: [Case; 8] = [
        (VARIANT1, "200", Ok(true)),
        (&[("padding-type-reply", "0")], "200", Ok(false)),
        (&[("padding", "x")], "200", Ok(true)),
        (&[], "200", Ok(false)),
        (
            &[("padding", "x"), ("padding-type-reply", "0")],
            "200",
            Ok(false),
        ),
        (
            &[("padding-type-reply", "2")],
            "200",
            Err(FlowErrorKind::Protocol),
        ),
        (VARIANT1, "407", Err(FlowErrorKind::Auth)),
        (VARIANT1, "403", Err(FlowErrorKind::Refused)),
    ];
    for (reply, status, expected) in cases {
        let mut h = Harness::new();
        let (mut peer, id, result) = open_cold(&mut h, reply, status).await;
        match expected {
            Ok(padded) => {
                let mut t = result.unwrap();
                write(&mut t, &h.pool, b"abc").await.unwrap();
                if padded {
                    expect_record(&mut peer, id, b"abc").await;
                    peer.data(id, &record(b"xyz", 3), false).await;
                } else {
                    let f = peer.next().await.unwrap();
                    assert_eq!(
                        (f.head.kind, f.payload.as_slice()),
                        (DATA, b"abc".as_slice())
                    );
                    peer.data(id, b"xyz", false).await;
                }
                assert_eq!(read(&mut t).await.unwrap().unwrap(), b"xyz", "{reply:?}");
                // The result is cached: the next tunnel opens fast with it.
                let outbound = h.outbound.clone();
                let task = tokio::spawn(async move { connect(&outbound).await });
                peer.next().await.unwrap();
                let (id, _, _) = peer.connect().await;
                let mut t = task.await.unwrap().unwrap();
                write(&mut t, &h.pool, b"abc").await.unwrap();
                if padded {
                    expect_record(&mut peer, id, b"abc").await;
                } else {
                    assert_eq!(peer.next().await.unwrap().payload, b"abc");
                }
            }
            Err(kind) => {
                assert_eq!(result.unwrap_err().kind, kind, "{reply:?} {status}");
                expect_cancel(&mut peer, id).await;
            }
        }
    }
}

#[tokio::test]
async fn fast_open_reports_a_late_failure_on_read() {
    let mut h = Harness::new();
    let (_peer, _, t) = open_cold(&mut h, VARIANT1, "200").await;
    let _t = t.unwrap();
    // Same factory and server, so the negotiation is cached; a new instance
    // starts a new slot and session.
    let wrong = h.build("wrong");
    let task = tokio::spawn(async move { connect(&wrong).await });
    let mut peer = h.accept().await;
    peer.frame().await.unwrap();
    peer.settings(&[]).await;
    peer.answer_preamble().await;
    let (id, fields, _) = peer.connect().await;
    assert_eq!(fields[4].1, "Basic dXNlcjp3cm9uZw==");
    let mut t = task.await.unwrap().unwrap();
    peer.respond(id, "407", &[], false).await;
    let e = read(&mut t).await.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    expect_cancel(&mut peer, id).await;
}

#[tokio::test]
async fn fast_open_observes_final_connect_headers_without_an_application_read() {
    #[derive(Debug, Default)]
    struct Evidence(std::sync::Mutex<Vec<bool>>);
    impl rivulet_core::flow::AddressObserver for Evidence {
        fn completed(&self, _: std::net::IpAddr, _: Option<&DomainName>, success: bool) {
            self.0.lock().unwrap().push(success);
        }
    }

    for (status, register_after, expected) in [
        ("200", false, Some(true)),
        ("502", false, Some(false)),
        ("502", true, Some(false)),
        ("407", false, None),
    ] {
        let mut h = Harness::new();
        let (mut peer, _, first) = open_cold(&mut h, VARIANT1, "200").await;
        let _first = first.unwrap();
        let outbound = h.outbound.clone();
        let task = tokio::spawn(async move { connect(&outbound).await });
        peer.answer_preamble().await;
        let (id, _, _) = peer.connect().await;
        let mut tunnel = timeout(Duration::from_secs(2), task)
            .await
            .expect("Fast Open waited for CONNECT")
            .unwrap()
            .unwrap();
        let evidence = Arc::new(Evidence::default());
        let observation = || rivulet_core::flow::ConnectObservation {
            observer: evidence.clone(),
            address: "203.0.113.7".parse().unwrap(),
            name: None,
        };
        if !register_after {
            tunnel.recv.as_mut().observe_connect(observation());
        }
        assert!(evidence.0.lock().unwrap().is_empty());
        peer.respond(id, status, VARIANT1, false).await;
        // The PING ACK proves the reader has processed the preceding HEADERS.
        peer.send(PING, 0, 0, b"observed").await;
        let ack = peer.next().await.unwrap();
        assert_eq!((ack.head.kind, ack.head.flags), (PING, FLAG_ACK));
        if register_after {
            tunnel.recv.as_mut().observe_connect(observation());
        }
        assert_eq!(*evidence.0.lock().unwrap(), expected.as_slice());
        if status != "200" {
            let e = read(&mut tunnel).await.unwrap_err();
            assert_eq!(
                e.kind(),
                if status == "407" {
                    io::ErrorKind::PermissionDenied
                } else {
                    io::ErrorKind::ConnectionRefused
                }
            );
            assert_eq!(*evidence.0.lock().unwrap(), expected.as_slice());
        }
    }
}

#[tokio::test]
async fn streams_queue_at_the_peer_limit() {
    let mut h = Harness::new();
    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect(&outbound).await });
    let mut peer = h.accept().await;
    peer.frame().await.unwrap();
    peer.settings(&[(SETTINGS_MAX_CONCURRENT_STREAMS, 1)]).await;
    peer.answer_preamble().await;
    let (a, _, _) = peer.connect().await;
    peer.respond(a, "200", VARIANT1, false).await;
    let mut ta = task.await.unwrap().unwrap();
    // A second tunnel: its GET waits for the open one to finish.
    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect(&outbound).await });
    assert!(
        timeout(Duration::from_millis(200), peer.next())
            .await
            .is_err()
    );
    close(&mut ta).await;
    expect_cancel(&mut peer, a).await;
    // Then its CONNECT waits for the GET.
    let get = peer.next().await.unwrap();
    assert_eq!((get.head.kind, get.head.stream), (HEADERS, 5));
    assert!(
        timeout(Duration::from_millis(200), peer.next())
            .await
            .is_err()
    );
    peer.respond(5, "200", &[], true).await;
    let (b, _, _) = peer.connect().await;
    assert_eq!(b, 7);
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn goaway_moves_new_tunnels_and_drains_old_ones() {
    let mut h = Harness::new();
    let timing = Arc::new(Timings::default());
    let (mut old, id, t) = open_observed(&mut h, VARIANT1, "200", Some(timing.clone())).await;
    let mut t = t.unwrap();
    old.send(GOAWAY, 0, 0, b"\0\0\0\x03\0\0\0\0private debug bytes")
        .await;
    // The PING answer shows the GOAWAY was read.
    old.send(PING, 0, 0, &[1; 8]).await;
    assert_eq!(old.next().await.unwrap().head.kind, PING);
    let key = timing.keys.lock().unwrap()[0];
    {
        let events = timing.events.lock().unwrap();
        let [(observed, goaway)] = &events[..] else {
            panic!("{events:?}")
        };
        assert_eq!(*observed, key);
        assert_eq!(goaway.phase, SessionPhase::Draining);
        assert_eq!(goaway.signal, SessionSignal::PeerGoaway);
        assert_eq!(
            (goaway.active_streams, goaway.code, goaway.last_stream_id),
            (Some(1), Some(0), Some(id))
        );
        assert!(!serde_json::to_string(goaway).unwrap().contains("private"));
    }

    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect(&outbound).await });
    // A warm slot without a usable session: the GET and the CONNECT each
    // dial, the GET first. Its connection carries both requests.
    let mut peer = h.accept().await;
    peer.frame().await.unwrap();
    peer.settings(&[]).await;
    let get = peer.next().await.unwrap();
    assert_eq!((get.head.kind, get.head.stream), (HEADERS, 1));
    // The CONNECT waits for its own connection, then moves to the session
    // and drops that connection after TLS without a byte of HTTP/2.
    let mut loser = h.accept_tls().await;
    let (new, _, _) = peer.connect().await;
    assert_eq!(new, 3);
    let mut rest = Vec::new();
    loser.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "{rest:?}");
    assert!(!h.has_pending());
    // The cached negotiation still allows Fast Open.
    let mut tn = task.await.unwrap().unwrap();
    write(&mut tn, &h.pool, b"new").await.unwrap();
    expect_record(&mut peer, new, b"new").await;

    // The old tunnel keeps working until it closes, then the session ends.
    old.data(id, &record(b"old", 0), false).await;
    assert_eq!(read(&mut t).await.unwrap().unwrap(), b"old");
    write(&mut t, &h.pool, b"w").await.unwrap();
    expect_record(&mut old, id, b"w").await;
    close(&mut t).await;
    expect_cancel(&mut old, id).await;
    assert!(old.next().await.is_none());
    let events = timing.events.lock().unwrap();
    let [_, (observed, end)] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(*observed, key);
    assert_eq!(
        (end.phase, end.signal, end.active_streams),
        (SessionPhase::Closed, SessionSignal::Drained, Some(0))
    );
}

#[tokio::test]
async fn one_broken_session_reports_once_for_both_tunnels() {
    let mut h = Harness::new();
    let timing = Arc::new(Timings::default());
    let (mut peer, _, t) = open_observed(&mut h, VARIANT1, "200", Some(timing.clone())).await;
    let mut first = t.unwrap();
    let outbound = h.outbound.clone();
    let observed = timing.clone();
    let task = tokio::spawn(async move { connect_timed(&outbound, Some(&observed)).await });
    peer.answer_preamble().await;
    let (id, _, _) = peer.connect().await;
    peer.respond(id, "200", VARIANT1, false).await;
    let mut second = task.await.unwrap().unwrap();
    // Invalid control frame: a session failure, not a stream reset.
    peer.send(PING, 0, 0, b"invalid").await;
    assert!(read(&mut first).await.is_err());
    assert!(read(&mut second).await.is_err());
    drop((first, second, peer));
    tokio::task::yield_now().await;
    let events = timing.events.lock().unwrap();
    let [(key, event)] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(&*timing.keys.lock().unwrap(), &[*key, *key]);
    assert_eq!(event.signal, SessionSignal::ProtocolError);
    assert_eq!(
        (event.phase, event.code, event.active_streams),
        (SessionPhase::Closed, Some(6), Some(2))
    );
}

#[tokio::test(start_paused = true)]
async fn idle_session_closes_on_the_cleanup_tick() {
    let start = Instant::now();
    let mut h = Harness::new();
    let timing = Arc::new(Timings::default());
    let (mut peer, id, t) = open_observed(&mut h, VARIANT1, "200", Some(timing.clone())).await;
    let mut t = t.unwrap();
    close(&mut t).await;
    expect_cancel(&mut peer, id).await;
    // No GOAWAY: the connection just ends at the first tick.
    assert!(peer.next().await.is_none());
    let events = timing.events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1.signal, SessionSignal::Idle);
    assert_eq!(events[0].1.active_streams, Some(0));
    let at = start.elapsed();
    assert!(
        at >= Duration::from_secs(60) && at < Duration::from_secs(61),
        "{at:?}"
    );
    assert!(!h.has_pending());
}

#[tokio::test(start_paused = true)]
async fn tunnel_without_writes_closes_after_ten_minutes() {
    let start = Instant::now();
    let mut h = Harness::new();
    let (mut peer, id, t) = open_cold(&mut h, VARIANT1, "200").await;
    let mut t = t.unwrap();
    write(&mut t, &h.pool, b"a").await.unwrap();
    expect_record(&mut peer, id, b"a").await;
    // Strictly more than 600 s without writes: the eleventh tick.
    expect_cancel(&mut peer, id).await;
    let at = start.elapsed();
    assert!(
        at >= Duration::from_secs(660) && at < Duration::from_secs(661),
        "{at:?}"
    );
    assert!(read(&mut t).await.unwrap().is_none());
    // A write after the idle close is refused, after the read ended: the
    // relay counts such a flow as completed.
    let refused = write(&mut t, &h.pool, b"late").await.unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::TimedOut);
}

/// The server's END_STREAM: the reads still deliver what came before it,
/// then end; writes are refused. The relay counts such a flow as
/// completed.
#[tokio::test]
async fn the_servers_end_of_stream_ends_reads_and_refuses_writes() {
    let mut h = Harness::new();
    let (mut peer, id, t) = open_cold(&mut h, VARIANT1, "200").await;
    let mut t = t.unwrap();
    peer.data(id, &record(b"response", 10), true).await;
    // The tunnel answers with its own END_STREAM.
    let end = peer.next().await.expect("DATA");
    assert_eq!(
        (end.head.kind, end.head.flags, end.head.stream),
        (DATA, FLAG_END_STREAM, id),
        "{end:?}"
    );
    let refused = write(&mut t, &h.pool, b"late").await.unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(read(&mut t).await.unwrap().unwrap(), b"response");
    assert!(read(&mut t).await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn ping_precedes_writes_after_ten_quiet_seconds() {
    let mut h = Harness::new();
    let timing = Arc::new(Timings::default());
    let (mut peer, id, t) = open_observed(&mut h, VARIANT1, "200", Some(timing.clone())).await;
    let mut t = t.unwrap();
    sleep(Duration::from_secs(11)).await;
    write(&mut t, &h.pool, b"a").await.unwrap();
    let ping = peer.next().await.unwrap();
    assert_eq!((ping.head.kind, ping.head.flags), (PING, 0));
    assert_eq!(ping.payload, 1u64.to_be_bytes());
    expect_record(&mut peer, id, b"a").await;
    // No read after the PING. The watchdog wins over task cancellation.
    sleep(Duration::from_secs(11)).await;
    assert!(read(&mut t).await.is_err());
    let events = timing.events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1.signal, SessionSignal::PingTimeout);
    assert_eq!(events[0].1.active_streams, Some(1));
}

/// A tunnel that waits for the CONNECT response reports when the server
/// confirmed it reached the target; a Fast Open one does not, and goes
/// over the session the first opened.
#[tokio::test]
async fn tunnels_report_confirmation_only_while_waiting() {
    let mut h = Harness::new();
    let timing = Arc::new(Timings::default());
    let outbound = h.outbound.clone();
    let observed = timing.clone();
    let task = tokio::spawn(async move { connect_timed(&outbound, Some(&observed)).await });
    let mut peer = h.accept().await;
    assert_eq!(peer.frame().await.unwrap().head.kind, SETTINGS);
    peer.settings(&[]).await;
    peer.answer_preamble().await;
    let (id, _, _) = peer.connect().await;
    assert_eq!(
        timing.taken(),
        [
            Timed::Reached(Milestone::Secured),
            Timed::Session(1),
            Timed::Reached(Milestone::Requested)
        ]
    );
    peer.respond(id, "200", VARIANT1, false).await;
    let _first = task.await.unwrap().unwrap();
    assert_eq!(timing.taken(), [Timed::Reached(Milestone::Confirmed)]);
    // Fast Open on the warm session: reused, with no PING measured yet.
    let outbound = h.outbound.clone();
    let observed = timing.clone();
    let task = tokio::spawn(async move { connect_timed(&outbound, Some(&observed)).await });
    let _get = peer.next().await.unwrap();
    let _connect = peer.connect().await;
    let _second = task.await.unwrap().unwrap();
    // The session already carries the first tunnel.
    assert_eq!(timing.taken(), [Timed::Reused(None), Timed::Session(2)]);
    // The connection is the session's: the flow that dialed it gets its
    // path as shared, like the flow that reused the session.
    assert_eq!(*timing.paths.lock().unwrap(), [true, true]);
}

/// A PING's acknowledgment gives the session's round trip, which a tunnel
/// reusing the session reports.
#[tokio::test(start_paused = true)]
async fn ping_round_trip_reaches_tunnels_on_the_session() {
    let mut h = Harness::new();
    let (mut peer, id, t) = open_cold(&mut h, VARIANT1, "200").await;
    let mut t = t.unwrap();
    sleep(Duration::from_secs(11)).await;
    write(&mut t, &h.pool, b"a").await.unwrap();
    let ping = peer.next().await.unwrap();
    assert_eq!((ping.head.kind, ping.head.flags), (PING, 0));
    expect_record(&mut peer, id, b"a").await;
    sleep(Duration::from_millis(37)).await;
    peer.send(PING, FLAG_ACK, 0, &ping.payload).await;
    // The answer to this PING shows the acknowledgment was read.
    peer.send(PING, 0, 0, b"observed").await;
    assert_eq!(peer.next().await.unwrap().head.flags, FLAG_ACK);
    let timing = Arc::new(Timings::default());
    let outbound = h.outbound.clone();
    let observed = timing.clone();
    let task = tokio::spawn(async move { connect_timed(&outbound, Some(&observed)).await });
    let _get = peer.next().await.unwrap();
    let _connect = peer.connect().await;
    let _second = task.await.unwrap().unwrap();
    assert_eq!(
        timing.taken(),
        [
            Timed::Reused(Some(Duration::from_millis(37))),
            Timed::Session(2)
        ]
    );
}

#[tokio::test]
async fn after_a_network_change_new_tunnels_use_a_new_session() {
    let mut h = Harness::new();
    let timing = Arc::new(Timings::default());
    let (mut old, id, t) = open_observed(&mut h, VARIANT1, "200", Some(timing.clone())).await;
    let mut t = t.unwrap();
    h.outbound.network_changed();
    let outbound = h.outbound.clone();
    let task = tokio::spawn(async move { connect(&outbound).await });
    // As without a usable session: the GET and the CONNECT each dial, and
    // the GET's connection carries both.
    let mut new = h.accept().await;
    new.frame().await.unwrap();
    new.settings(&[]).await;
    let get = new.next().await.unwrap();
    assert_eq!((get.head.kind, get.head.stream), (HEADERS, 1));
    let mut loser = h.accept_tls().await;
    let (nid, _, _) = new.connect().await;
    let mut rest = Vec::new();
    loser.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "{rest:?}");
    let mut tn = task.await.unwrap().unwrap();
    write(&mut tn, &h.pool, b"new").await.unwrap();
    expect_record(&mut new, nid, b"new").await;
    // The tunnel on the old session goes on.
    write(&mut t, &h.pool, b"old").await.unwrap();
    expect_record(&mut old, id, b"old").await;
    let events = timing.events.lock().unwrap();
    let [(_, event)] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(
        (event.phase, event.signal, event.active_streams),
        (SessionPhase::Draining, SessionSignal::Retired, Some(1))
    );
}

#[tokio::test(start_paused = true)]
async fn small_window_updates_wait_five_seconds() {
    let mut h = Harness::new();
    let (mut peer, id, t) = open_cold(&mut h, &[], "200").await;
    let mut t = t.unwrap();
    peer.data(id, b"abcd", false).await;
    assert_eq!(read(&mut t).await.unwrap().unwrap(), b"abcd");
    sleep(Duration::from_secs(5)).await;
    peer.data(id, b"efgh", false).await;
    assert_eq!(read(&mut t).await.unwrap().unwrap(), b"efgh");
    // Connection first, then the stream, each with everything consumed.
    let mut updates = vec![];
    while updates.len() < 2 {
        let f = peer.frame().await.unwrap();
        if f.head.kind == WINDOW_UPDATE && f.payload != [0x07, 0xff, 0x00, 0x01] {
            updates.push((
                f.head.stream,
                u32::from_be_bytes(f.payload.try_into().unwrap()),
            ));
        }
    }
    assert_eq!(updates, [(0, 8), (id, 8)]);
}

#[test]
fn reports_the_server_domain() {
    let factory = NaiveFactory::new();
    let validate = |v| -> ValidatedSettings { factory.validate(&v).unwrap() };
    let domain = validate(json!({"server": "proxy.example.com"}));
    assert_eq!(
        factory.server_name(&domain).map(|n| n.as_str().to_owned()),
        Some("proxy.example.com".to_owned())
    );
    let ip = validate(json!({"server": "203.0.113.1", "tls": {"server_name": "example.com"}}));
    assert!(factory.server_name(&ip).is_none());
    let v6 = validate(json!({"server": "[2001:db8::1]"}));
    assert!(factory.server_name(&v6).is_none());
}

#[tokio::test]
async fn http3_never_falls_back_to_a_tcp_dialer() {
    let h = Harness::new();
    let settings = json!({"server": "proxy.example.com", "quic": true});
    let error = h.build_from(&settings, |ctx| ctx).err().unwrap();
    assert!(error.contains("direct UDP"), "{error}");
    let error = h
        .build_from(&settings, |mut ctx| {
            ctx.detoured = true;
            ctx
        })
        .err()
        .unwrap();
    assert!(error.contains("detour"), "{error}");
    assert!(
        NaiveFactory::new()
            .validate(&json!({"server": "a", "quic": "false"}))
            .is_err()
    );
}

#[tokio::test]
async fn http3_network_changes_release_stalled_handshakes() {
    // A bound UDP socket silently drops the client's handshake.
    let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let settings = json!({
        "server": "127.0.0.1", "server_port": peer.local_addr().unwrap().port(),
        "tls": {"server_name": "naive.test"}, "quic": true
    });
    let h = Harness::new();
    let outbound = h
        .build_from(&settings, |ctx| {
            ctx.with_direct_udp(Arc::new(rivulet_transport::EgressPolicy::default()))
        })
        .unwrap();
    for _ in 0..2 {
        let open = connect(&outbound);
        tokio::pin!(open);
        let mut datagram = [0; 1500];
        tokio::select! {
            // Start this attempt before reading a queued handshake retransmission.
            biased;
            _ = &mut open => panic!("an unresponsive server cannot establish a tunnel"),
            packet = timeout(Duration::from_secs(2), peer.recv_from(&mut datagram)) => { packet.unwrap().unwrap(); }
        }
        outbound.network_changed();
        let error = timeout(Duration::from_secs(1), open)
            .await
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(error.kind, FlowErrorKind::Cancelled);
    }
}

#[tokio::test]
async fn relative_certificate_path_resolves_against_the_base_dir() {
    let mut h = Harness::new();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("certs")).unwrap();
    std::fs::write(dir.path().join("certs/ca.pem"), h.ca()).unwrap();
    let settings = json!({
        "server": "127.0.0.1", "username": "user", "password": "test",
        "tls": {"server_name": "naive.test", "certificate_path": "certs/ca.pem"}
    });
    // Validation leaves a relative path alone: only the build knows the base.
    NaiveFactory::new().validate(&settings).unwrap();
    // The process working directory has no such file.
    let error = h.build_from(&settings, |ctx| ctx).err().unwrap();
    assert!(error.contains("tls.certificate_path"), "{error}");
    let base = dir.path().to_path_buf();
    let outbound = h
        .build_from(&settings, |ctx| ctx.with_base_dir(base))
        .unwrap();
    // The handshake succeeds, so the CA from the file is trusted.
    let task = tokio::spawn(async move { connect(&outbound).await });
    let mut peer = h.accept().await;
    assert_eq!(peer.frame().await.unwrap().head.kind, SETTINGS);
    task.abort();
}

#[test]
fn certificate_files_are_checked_by_content_not_while_validating() {
    let h = Harness::new();
    let factory = NaiveFactory::new();
    let dir = tempfile::tempdir().unwrap();
    // Validation reads nothing, not even an absolute path.
    let missing = dir.path().join("missing.pem");
    let settings = factory
        .validate(&json!({"server": "127.0.0.1", "tls": {"certificate_path": missing}}))
        .unwrap();
    let file = factory.files(&settings).remove(0);
    // The content check accepts PEM certificates only.
    assert_eq!(
        factory.check_file(&settings, &file, b"not a certificate"),
        Err("invalid PEM certificate".to_owned())
    );
    assert_eq!(
        factory.check_file(&settings, &file, h.ca().as_bytes()),
        Ok(())
    );
    let errors = factory
        .validate(&json!({"server": "127.0.0.1", "tls": {"certificate_path": ""}}))
        .err()
        .unwrap();
    assert_eq!(errors[0].path, "/tls/certificate_path");
}

#[test]
fn certificate_path_is_reported_as_configured() {
    let factory = NaiveFactory::new();
    let settings = factory
        .validate(&json!({"server": "127.0.0.1", "tls": {"certificate_path": "certs/ca.pem"}}))
        .unwrap();
    assert_eq!(
        factory.files(&settings),
        [rivulet_core::component::FileRef {
            file: "certs/ca.pem".into(),
            path: "/tls/certificate_path".into(),
        }]
    );
    let inline = factory.validate(&json!({"server": "127.0.0.1"})).unwrap();
    assert!(factory.files(&inline).is_empty());
}

/// Records the strategy of every resolution and answers with fixed addresses.
struct FixedResolver {
    answer: Vec<std::net::IpAddr>,
    strategies: std::sync::Mutex<Vec<ResolveStrategy>>,
}
impl Resolver for FixedResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<std::net::IpAddr>, FlowError>> {
        self.strategies.lock().unwrap().push(strategy);
        let answer = self.answer.clone();
        Box::pin(async move { Ok(answer) })
    }
}

/// Records each dialed address with its time; connections never complete.
#[derive(Default)]
struct StallDialer(std::sync::Mutex<Vec<(Target, Instant)>>);
impl Dialer for StallDialer {
    fn capabilities(&self) -> &Capabilities {
        const CAPS: Capabilities = Capabilities {
            tcp: true,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        };
        &CAPS
    }
    fn connect<'a>(
        &'a self,
        _: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        self.0
            .lock()
            .unwrap()
            .push((target.clone(), Instant::now()));
        Box::pin(std::future::pending())
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "no UDP")) })
    }
}

#[tokio::test(start_paused = true)]
async fn detour_receives_the_naive_server_domain_without_local_resolution() {
    let factory = NaiveFactory::new();
    let settings = factory
        .validate(&json!({"server":"proxy.example.com","server_port":8443}))
        .unwrap();
    let resolver = Arc::new(FixedResolver {
        answer: vec![],
        strategies: Default::default(),
    });
    let dialer = Arc::new(StallDialer::default());
    let mut ctx = BuildContext::new(
        dialer.clone(),
        resolver.clone(),
        BufPool::new(1 << 20),
        CancellationToken::new(),
    );
    ctx.detoured = true;
    let outbound = factory.build(&settings, ctx).unwrap();
    let task = tokio::spawn(async move { connect(&outbound).await });
    sleep(Duration::from_millis(1)).await;
    let attempts = dialer.0.lock().unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(
        attempts[0].0,
        Target::Domain(DomainName::new("proxy.example.com").unwrap(), 8443)
    );
    assert!(resolver.strategies.lock().unwrap().is_empty());
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn server_name_resolves_with_the_strategy_and_attempts_every_250_ms() {
    let factory = NaiveFactory::new();
    let settings = factory
        .validate(&json!({"server": "proxy.example.com", "server_port": 8443}))
        .unwrap();
    let resolver = Arc::new(FixedResolver {
        answer: vec!["192.0.2.1".parse().unwrap(), "2001:db8::1".parse().unwrap()],
        strategies: Default::default(),
    });
    let dialer = Arc::new(StallDialer::default());
    let ctx = BuildContext::new(
        dialer.clone(),
        resolver.clone(),
        BufPool::new(1 << 20),
        CancellationToken::new(),
    )
    .with_strategy(ResolveStrategy::PreferIpv4);
    let outbound = factory.build(&settings, ctx).unwrap();
    let task = tokio::spawn(async move { connect(&outbound).await });
    let start = Instant::now();
    sleep(Duration::from_millis(400)).await;
    assert_eq!(
        *resolver.strategies.lock().unwrap(),
        [ResolveStrategy::PreferIpv4]
    );
    let attempts: Vec<_> = dialer
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|(t, at)| (t.clone(), (*at - start).as_millis()))
        .collect();
    // In the resolver's order, the second 250 ms after the first.
    assert_eq!(
        attempts,
        [
            (Target::Socket("192.0.2.1:8443".parse().unwrap()), 0),
            (Target::Socket("[2001:db8::1]:8443".parse().unwrap()), 250),
        ]
    );
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn node_dial_starts_while_the_preferred_family_is_still_resolving() {
    struct SlowV4;
    impl Resolver for SlowV4 {
        fn resolve<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<std::net::IpAddr>, FlowError>> {
            panic!("the Naive dial must consume address batches")
        }
        fn resolve_batches<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> rivulet_core::component::ResolveBatches<'a> {
            use futures_util::{StreamExt, stream};
            Box::pin(
                stream::iter([Ok(vec!["2001:db8::1".parse().unwrap()])]).chain(stream::once(
                    async {
                        sleep(Duration::from_secs(2)).await;
                        Ok(vec!["192.0.2.1".parse().unwrap()])
                    },
                )),
            )
        }
    }
    let factory = NaiveFactory::new();
    let settings = factory
        .validate(&json!({"server":"proxy.test","server_port":443}))
        .unwrap();
    let dialer = Arc::new(StallDialer::default());
    let ctx = BuildContext::new(
        dialer.clone(),
        Arc::new(SlowV4),
        BufPool::new(1 << 20),
        CancellationToken::new(),
    )
    .with_strategy(ResolveStrategy::PreferIpv4);
    let outbound = factory.build(&settings, ctx).unwrap();
    let start = Instant::now();
    let task = tokio::spawn(async move { connect(&outbound).await });
    sleep(Duration::from_millis(51)).await;
    let attempts = dialer.0.lock().unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(
        attempts[0].0,
        Target::Socket("[2001:db8::1]:443".parse().unwrap())
    );
    assert_eq!(attempts[0].1 - start, rivulet_transport::RESOLUTION_DELAY);
    task.abort();
}

/// UDP over TCP: off by default; when on, a UDP session is a tunnel to
/// `sp.v2.udp-over-tcp.arpa:0` whose first record holds the version 2
/// request and the first datagram, and whose replies come back as
/// datagrams with their source.
#[tokio::test]
async fn udp_over_tcp_tunnels_to_the_special_destination() {
    use rivulet_core::{datagram::Datagram, flow::Network, generation::Generation, tag::Tag};
    use std::net::SocketAddr;

    let mut h = Harness::new();
    assert_eq!(h.outbound.capabilities().udp, UdpSupport::None);
    let udp_flow = |target: &Target| {
        FlowContext::new(
            Network::Udp,
            Tag::new("test").unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 40000)),
            target.clone(),
            Generation::default(),
        )
    };
    let dns = Target::Socket("192.0.2.53:53".parse().unwrap());
    let refused = h.outbound.open_datagrams(&udp_flow(&dns)).await;
    assert_eq!(refused.err().unwrap().kind, FlowErrorKind::Unsupported);

    let settings = json!({
        "server": "127.0.0.1", "username": "user", "password": "test",
        "tls": {"server_name": "naive.test", "certificate": h.ca()},
        "udp_over_tcp": true
    });
    let factory = NaiveFactory::new();
    let validated = factory.validate(&settings).unwrap();
    assert_eq!(factory.capabilities(&validated).udp, UdpSupport::OverStream);
    let outbound = h.build_from(&settings, |ctx| ctx).unwrap();
    assert_eq!(outbound.capabilities().udp, UdpSupport::OverStream);

    let flow = udp_flow(&dns);
    let task = tokio::spawn(async move { outbound.open_datagrams(&flow).await });
    let mut peer = h.accept().await;
    assert_eq!(peer.frame().await.unwrap().head.kind, SETTINGS);
    peer.settings(&[]).await;
    peer.answer_preamble().await;
    let (id, fields, _) = peer.connect().await;
    assert_eq!(fields[0], (":method".into(), "CONNECT".into()));
    assert_eq!(
        fields[1],
        (":authority".into(), "sp.v2.udp-over-tcp.arpa:0".into())
    );
    peer.respond(id, "200", VARIANT1, false).await;
    let mut session: DatagramSession = task.await.unwrap().unwrap();

    let send = |session: &mut DatagramSession, peer: &Target, data: &[u8]| {
        let mut payload =
            h.pool
                .allocate(session.send.headroom(), data.len(), session.send.tailroom());
        payload.append(data);
        session.send.as_mut().start_send(Datagram {
            peer: peer.clone(),
            payload,
        })
    };
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    send(&mut session, &dns, b"query").unwrap();
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    // Request: not connect mode, SOCKS address (type 1 IPv4). Datagram: UoT
    // address (type 0 IPv4), length, payload.
    let mut expected = vec![0, 1, 192, 0, 2, 53, 0, 53];
    expected.extend([0, 192, 0, 2, 53, 0, 53, 0, 5]);
    expected.extend(b"query");
    expect_record(&mut peer, id, &expected).await;

    let mut reply = vec![0, 192, 0, 2, 53, 0, 53, 0, 6];
    reply.extend(b"answer");
    peer.data(id, &record(&reply, 0), false).await;
    let got = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((got.peer, got.payload.as_slice()), (dns, &b"answer"[..]));
}

#[tokio::test]
async fn a_server_that_does_not_read_its_answers_is_not_read_either() {
    let mut h = Harness::new();
    let (mut peer, _, _tunnel) = open_cold(&mut h, VARIANT1, "200").await;
    let mut sent = 0;
    while timeout(Duration::from_millis(500), peer.send(PING, 0, 0, &[7; 8]))
        .await
        .is_ok()
    {
        sent += 1;
        assert!(sent < 200_000);
    }
}
