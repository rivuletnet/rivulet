//! QUIC that is unreachable through a proxy node, observed from real
//! datagram sessions: two destinations' Initials go unanswered with TCP
//! to port 443 answered in between, then QUIC through the node is refused
//! at once with the observation's reason, other traffic is unaffected, and
//! clearing the observation or QUIC passing again ends it. Detection, the
//! shadows and the network's memory are covered by the unit tests of
//! `adaptation`; the TUN's ICMP answer and a shadow that overturns it by
//! `e2e/tests/platform/adaptation.rs`.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Notice, RejectCause, Update,
    methods::{Reply, Request},
    types::{Empty, ObservationId, ObservationPath, PathFact, PathObservation},
};
use serde_json::json;
use std::time::Duration;
use support::*;
use tokio::io::AsyncWriteExt;

/// The first datagram curl sent for an HTTP/3 request: a QUIC v1 Initial.
fn initial() -> Vec<u8> {
    let line = include_str!("../src/testdata/quic-curl-ngtcp2.txt")
        .lines()
        .find(|l| !l.starts_with('#') && !l.is_empty())
        .unwrap();
    (0..line.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&line[i..i + 2], 16).unwrap())
        .collect()
}

async fn observations(f: &Fixture) -> Vec<PathObservation> {
    let Ok(Reply::ObservationsList(list)) =
        f.engine.handle(Request::ObservationsList(Empty {})).await
    else {
        panic!("observations.list failed")
    };
    list
}

/// A TCP flow to port 443 through the node that the far end answers.
async fn https(f: &Fixture) {
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, answer) = offer_stream(&f.hub, &sink, "in", domain("site.test", 443));
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    let mut remote = f.hub.remote().await;
    remote.io.write_all(b"hello").await.unwrap();
    assert_eq!(read_exact(&mut client, 5).await, b"hello");
}

/// Waits for the observation to satisfy `check`.
async fn until(f: &Fixture, what: &str, check: impl Fn(&[PathObservation]) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !check(&observations(f).await) {
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn quic_unreachable_through_a_node_is_refused_until_it_passes_or_is_cleared() {
    let f = start_listening(
        &json!({
            "nodes": [{"type": "fake", "name": "node", "label": "node"}],
            "final": "node",
        })
        .to_string(),
    )
    .await;
    let quic = initial();
    let mut rejections = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let mut added = f.engine.events().subscribe(&[EventKind::ObservationAdded]);
    f.hub.udp_blackholes.lock().unwrap().insert("node".into());
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut session, answer) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    // One destination unanswered is not enough, nor are two while nothing
    // else is answered either.
    session.send(socket("192.0.2.1:443"), &quic);
    session.send(socket("192.0.2.9:443"), &quic);
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert!(observations(&f).await.is_empty());
    https(&f).await;
    session.send(socket("192.0.2.2:443"), &quic);
    let observation = match tokio::time::timeout(Duration::from_secs(10), added.recv())
        .await
        .expect("an observation")
    {
        Update::Event(Notice {
            event: Event::ObservationAdded(o),
            ..
        }) => o,
        other => panic!("{other:?}"),
    };
    assert_eq!(observation.fact, PathFact::QuicUnreachable);
    assert!(matches!(&observation.path, ObservationPath::Node { tag, .. } if tag == "node"));
    assert!(observation.expires_ms.is_none());
    assert!(observation.next_shadow_ms.is_some());
    assert_eq!(observations(&f).await.len(), 1);

    // The next QUIC is refused, and its Initial shadowed: unanswered while
    // TCP works, the conclusion holds and the next shadow waits.
    session.send(socket("192.0.2.6:443"), &quic);
    https(&f).await;
    until(&f, "the shadow failed", |o| {
        o[0].next_shadow_ms.unwrap() > observation.started_ms + 290_000
    })
    .await;
    tokio::time::timeout(WAIT, rejections.recv())
        .await
        .expect("a refusal");

    // QUIC through the node is refused now, with the observation's reason.
    f.hub.udp_blackholes.lock().unwrap().clear();
    let opens = f.hub.opens("node");
    session.send(socket("192.0.2.3:443"), &quic);
    let r = match tokio::time::timeout(WAIT, rejections.recv())
        .await
        .expect("a refusal")
    {
        Update::Event(Notice {
            event: Event::FlowRejected(r),
            ..
        }) => r,
        other => panic!("{other:?}"),
    };
    assert_eq!(r.destination, "192.0.2.3:443");
    assert_eq!(r.cause, RejectCause::Observation);
    let details = r.details.unwrap();
    assert_eq!(details.code.as_str(), "route.quic_unreachable");
    assert_eq!(details.params["observation"], json!(observation.id));
    assert_eq!(session.recv(Duration::from_millis(200)).await, None);
    // Other datagrams to port 443 and TCP still go through.
    session.send(socket("192.0.2.4:443"), b"not quic");
    assert_eq!(
        session.recv(WAIT).await,
        Some((socket("192.0.2.4:443"), b"not quic".to_vec()))
    );
    assert_eq!(f.hub.opens("node"), opens + 1, "only the other datagram");
    https(&f).await;

    // Cleared, QUIC goes through again.
    let Ok(Reply::ObservationsClear(_)) = f
        .engine
        .handle(Request::ObservationsClear(ObservationId {
            id: observation.id,
        }))
        .await
    else {
        panic!("observations.clear failed")
    };
    assert!(observations(&f).await.is_empty());
    session.send(socket("192.0.2.5:443"), &quic);
    assert_eq!(
        session.recv(WAIT).await,
        Some((socket("192.0.2.5:443"), quic.clone()))
    );

    // Concluded again, but QUIC passes by the time of the next attempt:
    // that one is refused, and the answer to its shadow ends the
    // conclusion.
    f.hub.udp_blackholes.lock().unwrap().insert("node".into());
    session.send(socket("192.0.2.7:443"), &quic);
    tokio::time::sleep(Duration::from_millis(50)).await;
    https(&f).await;
    session.send(socket("192.0.2.8:443"), &quic);
    until(&f, "concluded again", |o| o.len() == 1).await;
    f.hub.udp_blackholes.lock().unwrap().clear();
    session.send(socket("192.0.2.10:443"), &quic);
    until(&f, "the shadow is answered", <[_]>::is_empty).await;
    session.send(socket("192.0.2.11:443"), &quic);
    assert_eq!(
        session.recv(WAIT).await,
        Some((socket("192.0.2.11:443"), quic))
    );
}
