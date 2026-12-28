//! The stages of setting up a flow, from the points a fake outbound
//! reports after set delays.
mod support;
use rivulet_control::{
    EventKind, EventSource, EventSubscription, FlowEnd, FlowEndReason, Handler,
    methods::{Reply, Request},
    types::{ClosedBy, Flow, FlowFilter, FlowPage, FlowScope, FlowTiming, TimingStage},
};
use serde_json::{Value, json};
use std::{
    io,
    time::{Duration, Instant},
};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn config(milestones: Value, mode: &str) -> String {
    json!({
        "nodes": [{
            "type": "fake", "name": "a", "label": "a",
            "milestones": milestones, "mode": mode,
        }],
        "final": "a",
    })
    .to_string()
}

/// Real timers run late, never early: a stage takes at least its delay. How
/// much longer is up to the machine, so the other bound is what the test
/// measured itself ([`no_longer_than`]) and that the stages fit in the whole
/// ([`stages_fit`]).
fn at_least(value: Option<f64>, delay: f64) -> f64 {
    let value = value.expect("stage present");
    assert!(value >= delay - 1.0, "{value} ms, expected {delay} or more");
    value
}

/// `value` was measured within the time since `started`.
fn no_longer_than(started: Instant, value: Option<f64>) {
    let (value, whole) = (value.expect("stage present"), millis(started.elapsed()));
    assert!(value <= whole, "{value} ms of {whole}");
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

const CLIENT_HELLO: &[u8] = &[0x16, 0x03, 0x01, 0x00, 0x05, 0x01, 0, 0, 1, 0];

/// One flow through `config`: the client sends `first`, the destination
/// answers after `answer_after`, and both close.
async fn exchange(config: &str, first: &[u8], answer_after: Duration) -> FlowTiming {
    let f = start_listening(config).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let started = Instant::now();
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(first).await.unwrap();
    assert_eq!(read_exact(&mut remote.io, first.len()).await, first);
    tokio::time::sleep(answer_after).await;
    remote.io.write_all(b"answer").await.unwrap();
    assert_eq!(read_exact(&mut client, 6).await, b"answer");
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Completed);
    let timing = end.timing.expect("timing");
    no_longer_than(started, timing.first_download_ms);
    // The closed record carries the same stages.
    let (closed, _) = list(&f, FlowScope::Closed).await;
    assert_eq!(closed[0].timing.as_ref(), Some(&timing));
    *timing
}

async fn list(f: &Fixture, scope: FlowScope) -> (Vec<Flow>, u64) {
    let Ok(Reply::FlowsList(list)) = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            offset: 0,
            limit: 100,
            filter: FlowFilter::default(),
            scope,
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
    else {
        panic!("flows.list failed")
    };
    (list.flows, list.total)
}

fn stages_fit(t: &FlowTiming) {
    let sum = [
        t.routing_ms,
        t.resolve_ms,
        t.connect_ms,
        t.tls_ms,
        t.site_ms,
    ]
    .into_iter()
    .flatten()
    .sum::<f64>();
    let total = t.first_download_ms.expect("first download");
    let w = &t.wait;
    let parts = [
        w.routing_ms,
        w.dns_ms,
        w.node_ms,
        w.site_ms,
        w.processing_ms,
        w.app_ms,
    ];
    let whole = parts.iter().sum::<f64>();
    assert!((whole - total).abs() < 1e-6, "{t:?}");
    assert!(sum <= total, "{t:?}");
    assert!(t.handoff_ms.unwrap() <= total, "{t:?}");
}

#[tokio::test]
async fn new_connection_stages() {
    let config = config(
        json!([["resolved", 20], ["connected", 40], ["secured", 30]]),
        "ok",
    );
    let t = exchange(&config, CLIENT_HELLO, Duration::from_millis(120)).await;
    assert!(!t.reused);
    at_least(t.resolve_ms, 20.0);
    let connect = at_least(t.connect_ms, 40.0);
    at_least(t.tls_ms, 30.0);
    // A new connection's round trip is its connection time.
    assert_eq!(t.node_rtt_ms, Some(connect));
    // The answer to the ClientHello came 120 ms later: one round trip to
    // the node of it is on the way there and back.
    assert!(t.site_estimated);
    // The answer less a round trip to the node, halved.
    at_least(t.site_ms, (120.0 - connect) / 2.0);
    at_least(t.handoff_ms, 90.0);
    assert_eq!(t.failed_stage, None);
    stages_fit(&t);
}

#[tokio::test]
async fn only_handshakes_estimate_the_site() {
    let config = config(json!([["connected", 10]]), "ok");
    let t = exchange(
        &config,
        b"GET / HTTP/1.1\r\n\r\n",
        Duration::from_millis(30),
    )
    .await;
    at_least(t.connect_ms, 10.0);
    assert_eq!((t.site_ms, t.site_estimated), (None, false));
    at_least(t.first_download_ms, 40.0);
    stages_fit(&t);
}

#[tokio::test]
async fn reused_session_confirmed_by_the_node() {
    let config = config(json!([["reused", 20], ["confirmed", 70]]), "ok");
    let t = exchange(&config, CLIENT_HELLO, Duration::from_millis(10)).await;
    assert!(t.reused);
    assert_eq!((t.resolve_ms, t.connect_ms, t.tls_ms), (None, None, None));
    assert_eq!(t.node_rtt_ms, Some(20.0));
    // Measured, not estimated: 70 ms until the node answered, one round
    // trip of it on the way.
    assert!(!t.site_estimated);
    at_least(t.site_ms, 50.0);
    stages_fit(&t);
}

async fn failed_in(milestones: Value, mode: &str) -> (FlowTiming, String) {
    let f = start_listening(&config(milestones, mode)).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let started = Instant::now();
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("example.com", 443));
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
    let closed = tokio::time::timeout(WAIT, async {
        loop {
            let (flows, total) = list(&f, FlowScope::Closed).await;
            if total > 0 {
                return flows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let flow = &closed[0];
    let error = flow.end.as_ref().unwrap().error.clone().unwrap();
    let timing = *flow.timing.clone().expect("timing");
    for stage in [timing.resolve_ms, timing.connect_ms, timing.tls_ms] {
        no_longer_than(started, stage.or(Some(0.0)));
    }
    (timing, error)
}

#[tokio::test]
async fn failures_fall_in_the_last_stage_reached() {
    let (t, error) = failed_in(json!([]), "fail_dns").await;
    assert_eq!(t.failed_stage, Some(TimingStage::Resolve), "{error}");
    let (t, _) = failed_in(json!([["resolved", 5]]), "fail_io").await;
    assert_eq!(t.failed_stage, Some(TimingStage::Connect));
    at_least(t.resolve_ms, 5.0);
    let (t, _) = failed_in(json!([["connected", 5]]), "fail_io").await;
    assert_eq!(t.failed_stage, Some(TimingStage::Tls));
    let (t, _) = failed_in(json!([["connected", 5], ["secured", 5]]), "fail_io").await;
    assert_eq!(t.failed_stage, Some(TimingStage::Confirm));
    assert_eq!(t.handoff_ms, None);
}

/// A DNS server that filters advertisements blocks the name: nothing failed.
#[tokio::test]
async fn a_name_the_dns_server_blocks_fails_no_stage() {
    let dns = DnsServer::start().await;
    dns.set("ads.test", &["0.0.0.0"]);
    dns.set("site.test", &["127.0.0.1"]);
    let config = json!({
        "nodes": [{"type": "direct", "name": "d"}],
        "final": "d",
        "dns": {"servers": [dns.entry("filter")], "final": "filter"},
    });
    let f = start_listening(&config.to_string()).await;
    let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = site.local_addr().unwrap().port();
    let (_, sink) = f.hub.sink("L1", None).await;
    for (name, accepted) in [("site.test", true), ("ads.test", false)] {
        let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain(name, port));
        let outcome = outcome(answer).await;
        assert_eq!(matches!(outcome, Outcome::Accepted(_)), accepted, "{name}");
    }
    let (closed, _) = list(&f, FlowScope::Closed).await;
    let ads = closed
        .iter()
        .find(|flow| flow.domain.as_deref() == Some("ads.test"))
        .expect("it is listed");
    let details = ads.end.as_ref().unwrap().details.as_ref().unwrap();
    assert_eq!(details.code.as_str(), "dns.blocked");
    assert_eq!(details.params["server"], "filter");
    let failed = ads.timing.as_ref().and_then(|t| t.failed_stage);
    assert_eq!(failed, None);
}

#[tokio::test]
async fn datagram_sessions_time_their_first_exchange() {
    let f = start_listening(&config(json!([]), "ok")).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    client.send(socket("192.0.2.1:443"), &[0xc3, 0, 0, 0, 1, 8, 0]);
    assert!(client.recv(WAIT).await.is_some());
    let (active, _) = list(&f, FlowScope::Active).await;
    let t = *active[0].timing.clone().expect("timing");
    let (handoff, first) = (t.handoff_ms.unwrap(), t.first_download_ms.unwrap());
    assert!(handoff <= first, "{t:?}");
    // The fake reports no point of its own, so there is no round trip to
    // the node to estimate the site with.
    assert_eq!((t.connect_ms, t.site_ms), (None, None));
    assert_eq!((t.routing_ms, t.route_dns_ms), (None, None));
}

/// One flow through `config` that exchanges a greeting and an answer (the
/// answer only with `answer`), then ends as `end` makes it end.
async fn ended(config: &str, answer: bool, end: impl FnOnce(&Fault, &Remote)) -> FlowEnd {
    let end = closed(config, answer, end).await;
    assert_eq!(end.reason, FlowEndReason::Error, "{end:?}");
    end
}

async fn closed(config: &str, answer: bool, end: impl FnOnce(&Fault, &Remote)) -> FlowEnd {
    let f = start_listening(config).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote, fault) = f.connect_faulty("L1", domain("example.com", 443)).await;
    client.write_all(CLIENT_HELLO).await.unwrap();
    read_exact(&mut remote.io, CLIENT_HELLO.len()).await;
    if answer {
        remote.io.write_all(b"answer").await.unwrap();
        assert_eq!(read_exact(&mut client, 6).await, b"answer");
    }
    end(&fault, &remote);
    flow_end(&mut events).await
}

fn peer(end: &FlowEnd) -> &str {
    end.details.as_ref().unwrap().params["peer"]
        .as_str()
        .unwrap()
}

#[tokio::test]
async fn an_app_done_with_its_connection_may_reset_it() {
    let reset = |app: &Fault, _: &Remote| app.fail(io::ErrorKind::ConnectionReset);
    let end = closed(&config(json!([]), "ok"), true, reset).await;
    let t = end.timing.clone().unwrap();
    assert_eq!(t.failed_stage, None, "{t:?}");
    assert!(t.first_download_ms.is_some());
    assert_eq!((end.reason, &end.error), (FlowEndReason::Completed, &None));
    assert_eq!(end.details.unwrap().code.as_str(), "flow.completed");
    // What it did is kept with what the kernel saw.
    let seen = end.detail.unwrap();
    assert_eq!(seen.closed_by, Some(ClosedBy::Client));
    assert_eq!(
        seen.dropped.as_deref(),
        Some("app upload: connection reset")
    );

    // Before an answer it is no ordinary end, though nothing failed.
    let end = ended(&config(json!([]), "ok"), false, reset).await;
    assert_eq!(end.timing.as_ref().unwrap().failed_stage, None);
    assert_eq!(end.error.as_deref(), Some("app upload: connection reset"));
    assert_eq!(peer(&end), "app");
}

#[tokio::test]
async fn a_destination_done_with_its_connection_may_reset_it() {
    let reset = |_: &Fault, remote: &Remote| remote.fault.fail(io::ErrorKind::ConnectionReset);
    let end = closed(&config(json!([]), "ok"), true, reset).await;
    assert_eq!(end.timing.as_ref().unwrap().failed_stage, None);
    assert_eq!((end.reason, &end.error), (FlowEndReason::Completed, &None));
    let seen = end.detail.unwrap();
    assert_eq!(seen.closed_by, Some(ClosedBy::Remote));
    assert_eq!(
        seen.dropped.as_deref(),
        Some("remote download: connection reset")
    );

    // Without a byte of answer the site was not reached.
    let end = ended(&config(json!([]), "ok"), false, reset).await;
    let t = end.timing.clone().unwrap();
    assert_eq!(t.failed_stage, Some(TimingStage::Confirm));
    assert_eq!((t.first_download_ms, end.downloaded_bytes), (None, 0));
    assert_eq!(
        end.error.as_deref(),
        Some("remote download: connection reset")
    );
}

#[tokio::test]
async fn a_destination_that_goes_silent_fails_the_transfer() {
    let end = ended(&config(json!([]), "ok"), true, |_, remote| {
        remote.fault.fail(io::ErrorKind::TimedOut)
    })
    .await;
    assert_eq!(
        end.timing.as_ref().unwrap().failed_stage,
        Some(TimingStage::Transfer)
    );
    assert_eq!(end.error.as_deref(), Some("remote download: timed out"));
    assert_eq!(peer(&end), "remote");
}

/// A pooled session (Naive's HTTP/2) that the node or a middlebox cuts
/// fails each of its streams with `ConnectionAborted`: still a failure.
#[tokio::test]
async fn a_dropped_node_session_fails_the_transfer() {
    let config = config(json!([["reused", 20], ["confirmed", 30]]), "ok");
    let end = ended(&config, true, |_, remote| {
        remote.fault.fail(io::ErrorKind::ConnectionAborted)
    })
    .await;
    assert_eq!(
        end.timing.as_ref().unwrap().failed_stage,
        Some(TimingStage::Transfer)
    );
    assert_eq!(
        end.error.as_deref(),
        Some("remote download: connection aborted")
    );
}

/// A node's late answer that it could not reach the destination (a
/// CONNECT reply after Fast Open, a multiplexed stream's refusal) fails the
/// confirmation, not the transfer.
#[tokio::test]
async fn a_late_answer_that_the_node_could_not_reach_the_destination_fails_the_confirmation() {
    let config = config(json!([["reused", 20]]), "ok");
    let end = ended(&config, false, |_, remote| {
        remote.fault.refuse_destination()
    })
    .await;
    let t = end.timing.clone().unwrap();
    assert_eq!(t.failed_stage, Some(TimingStage::Confirm), "{t:?}");
    assert_eq!(
        end.error.as_deref(),
        Some("remote download: connection refused")
    );
}

/// The `traffic` event carries a flow's stages once, in the first second
/// after its first download.
#[tokio::test]
async fn the_traffic_event_carries_the_stages_once() {
    use rivulet_control::{Event, Update};
    let config = config(json!([["connected", 10]]), "ok");
    let f = start_listening(&config).await;
    let mut events = f.engine.events().subscribe(&[EventKind::Traffic]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    let mut carried = Vec::new();
    let mut next = async || match tokio::time::timeout(WAIT, events.recv()).await {
        Ok(Update::Event(notice)) => match notice.event {
            Event::Traffic(sample) => sample,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    // Upload only: no first download yet, no stages.
    client.write_all(b"up").await.unwrap();
    read_exact(&mut remote.io, 2).await;
    loop {
        let sample = next().await;
        if let Some(flow) = sample.flows.first() {
            assert!(flow.timing.is_none());
            break;
        }
    }
    for _ in 0..2 {
        remote.io.write_all(b"down").await.unwrap();
        read_exact(&mut client, 4).await;
        loop {
            let sample = next().await;
            if let Some(flow) = sample.flows.first() {
                carried.push(flow.timing.clone());
                break;
            }
        }
    }
    let first = carried[0].as_ref().expect("stages with the first download");
    assert!(first.first_download_ms.is_some());
    assert!(carried[1].is_none(), "carried twice");
}

/// A request sent through `config` that the other end never answers, then
/// what `end` does: the reason it ended for, and the stage that failed.
async fn unanswered(
    end: impl AsyncFnOnce(tokio::io::DuplexStream, Remote),
) -> (String, Option<TimingStage>) {
    let f = start_listening(&config(json!([]), "ok")).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(&[7; 200]).await.unwrap();
    read_exact(&mut remote.io, 200).await;
    end(client, remote).await;
    let end = flow_end(&mut events).await;
    let failed = end.timing.as_ref().unwrap().failed_stage;
    (end.details.unwrap().code.as_str().to_owned(), failed)
}

/// A node that cannot reach the site may have no way to say so (Naive's
/// CONNECT was answered long before): it closes, in good order.
#[tokio::test]
async fn closing_without_a_word_to_a_request_never_reached_the_site() {
    let (code, failed) = unanswered(async |mut client, mut remote| {
        remote.io.shutdown().await.unwrap();
        assert_eq!(client.read(&mut [0; 8]).await.unwrap(), 0);
    })
    .await;
    assert_eq!(code, "flow.no_answer");
    assert_eq!(failed, Some(TimingStage::Confirm));
}

/// So it is whatever the app makes of that: a browser resets its side.
#[tokio::test]
async fn a_site_that_does_not_exist_failed_though_the_app_resets_its_side() {
    let f = start_listening(&config(json!([]), "ok")).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote, app) = f.connect_faulty("L1", domain("example.com", 443)).await;
    client.write_all(b"hello").await.unwrap();
    read_exact(&mut remote.io, 5).await;
    remote.io.shutdown().await.unwrap();
    assert_eq!(client.read(&mut [0; 8]).await.unwrap(), 0);
    app.fail(io::ErrorKind::ConnectionReset);
    let end = flow_end(&mut events).await;
    assert_eq!(end.details.unwrap().code.as_str(), "flow.no_answer");
    assert_eq!(end.timing.unwrap().failed_stage, Some(TimingStage::Confirm));
    let seen = end.detail.unwrap();
    assert_eq!(seen.closed_by, Some(ClosedBy::Remote));
    assert_eq!(
        seen.dropped.as_deref(),
        Some("app upload: connection reset")
    );
}

/// Opened ahead of need, as browsers do, and never used.
#[tokio::test]
async fn a_connection_nothing_was_sent_on_did_not_fail() {
    let f = start_listening(&config(json!([]), "ok")).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    remote.io.shutdown().await.unwrap();
    assert_eq!(client.read(&mut [0; 8]).await.unwrap(), 0);
    drop(client);
    let end = flow_end(&mut events).await;
    assert_eq!(end.details.unwrap().code.as_str(), "flow.completed");
    assert_eq!(end.timing.and_then(|t| t.failed_stage), None);
}

#[tokio::test]
async fn an_app_that_breaks_off_did_not_fail() {
    // At once: it changed its mind.
    let (code, failed) = unanswered(async |client, mut remote| {
        drop(client);
        assert_eq!(remote.io.read(&mut [0; 8]).await.unwrap(), 0);
    })
    .await;
    assert_eq!((code.as_str(), failed), ("flow.completed", None));
    // After a while: it gave up waiting.
    let (code, failed) = unanswered(async |client, mut remote| {
        tokio::time::sleep(Duration::from_millis(3_100)).await;
        drop(client);
        assert_eq!(remote.io.read(&mut [0; 8]).await.unwrap(), 0);
    })
    .await;
    assert_eq!((code.as_str(), failed), ("flow.given_up", None));
}

/// A TLS connection to a real direct site. Its first bytes move while the
/// kernel watches for an MTU black hole, before the relay runs.
struct Direct {
    client: tokio::io::DuplexStream,
    /// When the client wrote to it.
    wrote: Instant,
    app: Fault,
    events: EventSubscription,
    _f: Fixture,
}
impl Direct {
    /// The start of a ClientHello of 200 bytes.
    const HELLO: [u8; 200] = {
        let mut hello = [0; 200];
        (hello[0], hello[1], hello[2], hello[4], hello[5]) = (0x16, 3, 1, 195, 1);
        hello
    };
    /// The connection and the site's end of it, once `sent` arrived there.
    async fn open(sent: &[u8]) -> (Self, tokio::net::TcpStream) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = json!({"nodes": [{"type": "direct", "name": "d"}], "final": "d"}).to_string();
        let f = start_listening(&config).await;
        let events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
        let (_, sink) = f.hub.sink("L1", None).await;
        let (mut client, answer, app) =
            offer_faulty_stream(&f.hub, &sink, "in", socket(&addr.to_string()), None);
        assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
        let (mut site, _) = listener.accept().await.unwrap();
        let wrote = Instant::now();
        client.write_all(sent).await.unwrap();
        site.read_exact(&mut vec![0; sent.len()]).await.unwrap();
        let direct = Self {
            client,
            wrote,
            app,
            events,
            _f: f,
        };
        (direct, site)
    }
    /// How it ended, and whether the app saw it closed in order.
    async fn end(mut self) -> (FlowEnd, bool) {
        let _ = self.client.read_to_end(&mut Vec::new()).await;
        drop(self.client);
        (flow_end(&mut self.events).await, self.app.closed())
    }
}

fn assert_reset_by_the_site((end, closed): (FlowEnd, bool)) {
    let details = end.details.unwrap();
    assert_eq!(details.code.as_str(), "flow.relay_failed");
    assert_eq!(details.params["peer"], "remote");
    assert_eq!(details.params["io_kind"], "connection reset");
    let error = end.error.as_deref();
    assert_eq!(error, Some("remote download: connection reset"));
    let failed = end.timing.unwrap().failed_stage;
    assert_eq!(failed, Some(TimingStage::Confirm));
    assert!(!closed, "the app is told of a reset too");
}

#[tokio::test]
async fn a_direct_site_that_resets_the_handshake_failed_it() {
    let (direct, site) = Direct::open(&Direct::HELLO).await;
    site.set_zero_linger().unwrap();
    drop(site);
    assert_reset_by_the_site(direct.end().await);
}

/// The reset is met by the rest of the ClientHello on its way out.
#[tokio::test]
async fn a_direct_site_that_resets_half_a_handshake_failed_it() {
    let (first, rest) = Direct::HELLO.split_at(100);
    let (mut direct, site) = Direct::open(first).await;
    site.set_zero_linger().unwrap();
    drop(site);
    tokio::time::sleep(Duration::from_millis(100)).await;
    direct.client.write_all(rest).await.unwrap();
    assert_reset_by_the_site(direct.end().await);
}

#[tokio::test]
async fn a_direct_site_that_closes_on_the_handshake_did_not_answer() {
    let (direct, mut site) = Direct::open(&Direct::HELLO).await;
    site.shutdown().await.unwrap();
    let (end, closed) = direct.end().await;
    assert_eq!(end.details.unwrap().code.as_str(), "flow.no_answer");
    assert_eq!(end.error, None);
    let failed = end.timing.unwrap().failed_stage;
    assert_eq!(failed, Some(TimingStage::Confirm));
    assert!(closed, "in order, as the site did");
}

/// Neither how long connecting took, which is the way there and back, nor how
/// late a timer runs is up to the kernel, so both are measured.
#[tokio::test]
async fn a_direct_site_is_timed_from_when_the_handshake_left() {
    let (direct, mut site) = Direct::open(&Direct::HELLO).await;
    let wrote = direct.wrote;
    // The handshake left before it arrived.
    let arrived = Instant::now();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let worked = millis(arrived.elapsed());
    site.write_all(b"answer").await.unwrap();
    drop(site);
    let (end, _) = direct.end().await;
    let waited = millis(wrote.elapsed());
    let t = end.timing.unwrap();
    let took = t.processing_ms.expect("an answer");
    let way = t.connect_ms.expect("connected");
    // Points are kept in whole microseconds.
    let from = (worked - way - 0.01).max(0.0);
    let to = (waited - way).max(0.0);
    assert!(
        (from..=to).contains(&took),
        "{took} ms, not {from} to {to}: {t:?}"
    );
}
