//! Stream relaying: integrity, half-close, idle timeout and cancellation.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, FlowEndReason, Handler, Notice, Update,
    methods::{Reply, Request},
    types::{CloseFlows, CloseSelection, Explain, ExplainSubject, FlowFilter, FlowPage},
};
use serde_json::json;
use std::{io, time::Duration};
use support::*;
use tokio::io::AsyncWriteExt;

fn config() -> String {
    json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "rules": [{"name": "everything", "port": 443, "to": "a"}], "final": "a",
    })
    .to_string()
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

#[tokio::test]
async fn both_directions_arrive_intact() {
    let f = start_listening(&config()).await;
    let (client, remote) = f.connect("L1", domain("example.com", 443)).await;
    let (up, down) = (pattern(1 << 20, 1), pattern(700_001, 7));
    let (mut client_read, mut client_write) = tokio::io::split(client);
    let (mut remote_read, mut remote_write) = tokio::io::split(remote.io);
    let (up2, down2) = (up.clone(), down.clone());
    let writers = tokio::spawn(async move {
        let a = async {
            client_write.write_all(&up2).await.unwrap();
            client_write.shutdown().await.unwrap();
        };
        let b = async {
            remote_write.write_all(&down2).await.unwrap();
            remote_write.shutdown().await.unwrap();
        };
        tokio::join!(a, b);
    });
    let mut got_up = Vec::new();
    let mut got_down = Vec::new();
    use tokio::io::AsyncReadExt;
    let (r1, r2) = tokio::join!(
        remote_read.read_to_end(&mut got_up),
        client_read.read_to_end(&mut got_down)
    );
    r1.unwrap();
    r2.unwrap();
    writers.await.unwrap();
    assert!(got_up == up, "upload corrupted");
    assert!(got_down == down, "download corrupted");
    f.wait_flows(0).await;
    let Reply::StatsGet(stats) = f
        .engine
        .handle(Request::StatsGet(Default::default()))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(
        (stats.uploaded_bytes, stats.downloaded_bytes),
        (1 << 20, 700_001)
    );
}

#[tokio::test]
async fn half_close_keeps_the_other_direction_open() {
    let f = start_listening(&config()).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(b"request").await.unwrap();
    client.shutdown().await.unwrap();
    assert_eq!(read_to_end(&mut remote.io).await, b"request");
    remote.io.write_all(b"response").await.unwrap();
    assert_eq!(read_exact(&mut client, 8).await, b"response");
    assert_eq!(f.engine.flow_count(), 1);
    remote.io.shutdown().await.unwrap();
    assert!(read_to_end(&mut client).await.is_empty());
    f.wait_flows(0).await;
    match events.recv().await {
        Update::Event(Notice {
            event: Event::FlowClosed(end),
            ..
        }) => {
            assert_eq!(end.route.outbound, "a");
            assert_eq!(end.reason, FlowEndReason::Completed);
            assert_eq!((end.uploaded_bytes, end.downloaded_bytes), (7, 8));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn idle_flows_are_closed() {
    let f = start_with_listener(&config(), |o| {
        o.tcp_idle_timeout = Duration::from_millis(150)
    })
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        client.write_all(b"k").await.unwrap();
        assert_eq!(read_exact(&mut remote.io, 1).await, b"k");
    }
    assert_eq!(f.engine.flow_count(), 1, "activity resets the timer");
    assert!(read_to_end(&mut client).await.is_empty());
    f.wait_flows(0).await;
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::IdleTimeout);
    assert_eq!((end.uploaded_bytes, end.downloaded_bytes), (3, 0));
}

#[tokio::test]
async fn closing_through_the_control_interface_cancels() {
    let f = start_listening(&config()).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut c1, _r1) = f.connect("L1", domain("example.com", 443)).await;
    let (mut c2, _r2) = f.connect("L1", domain("example.org", 80)).await;
    let Reply::FlowsList(list) = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            scope: Default::default(),
            offset: 0,
            limit: 10,
            filter: FlowFilter {
                outbound: Some("a".into()),
                ..Default::default()
            },
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(list.total, 2);
    let first = list.flows[0].id;
    assert!(
        list.flows[0].route.reason.contains("everything"),
        "{:?}",
        list.flows[0].route
    );
    let Reply::RouteExplain(explain) = f
        .engine
        .handle(Request::RouteExplain(Explain::from(
            ExplainSubject::FlowId(first),
        )))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(explain["route"]["outbound"], "a");
    assert_eq!(explain["trace"]["decision"]["rule"], 0);
    let Reply::FlowsClose(closed) = f
        .engine
        .handle(Request::FlowsClose(CloseFlows {
            selection: CloseSelection::FlowId(first),
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(closed.closed, 1);
    assert!(read_to_end(&mut c1).await.is_empty());
    f.wait_flows(1).await;
    let end = flow_end(&mut events).await;
    assert_eq!((end.id, end.reason), (first, FlowEndReason::Closed));
    c2.write_all(b"still").await.unwrap();
    f.engine.shutdown();
    assert!(read_to_end(&mut c2).await.is_empty());
    assert_eq!(flow_end(&mut events).await.reason, FlowEndReason::Shutdown);
}

#[tokio::test]
async fn failures_end_with_a_short_error() {
    let f = start_listening(&config()).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, remote) = f.connect("L1", domain("example.com", 443)).await;
    // The destination is reset.
    remote.fault.fail(io::ErrorKind::ConnectionReset);
    let _ = client.write_all(b"after the reset").await;
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Error);
    let error = end.error.expect("an error description");
    assert!(error.starts_with("remote "), "{error}");
    assert!(error.ends_with(": connection reset"), "{error}");
    assert!(error.len() < 64, "{error}");
    // A destination that ended the connection may refuse the rest of the
    // upload: the flow completed.
    let (mut client, remote) = f.connect("L1", domain("example.com", 443)).await;
    drop(remote);
    assert!(read_to_end(&mut client).await.is_empty());
    let _ = client.write_all(b"after the remote is gone").await;
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Completed);
    assert!(end.error.is_none());
    drop(client);
    // Completed flows carry none.
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Completed);
    assert!(end.error.is_none());
    drop(client);
}
