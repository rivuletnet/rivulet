//! A flow's transfer once connected, through a real engine and its
//! once-a-second traffic sample: a paced download pauses mid-transfer and
//! resumes without a new request.
mod support;
use rivulet_control::{
    EventKind, EventSource, FlowEndReason, Handler,
    methods::{Reply, Request},
    types::{Flow, FlowPage, FlowScope, InsightReportQuery, TimingStage},
};
use serde_json::json;
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// 256 KiB every 100 ms: about 21 Mbit/s.
const CHUNK: usize = 256 << 10;
const EVERY: Duration = Duration::from_millis(100);

/// `count` chunks, one every [`EVERY`].
async fn send(io: &mut tokio::io::DuplexStream, count: usize) {
    let chunk = vec![7u8; CHUNK];
    for _ in 0..count {
        io.write_all(&chunk).await.unwrap();
        tokio::time::sleep(EVERY).await;
    }
}

#[tokio::test]
async fn a_pause_mid_transfer_is_a_stall_and_bulk_transfer_has_a_rate() {
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a", "mode": "ok"}],
        "final": "a",
    })
    .to_string();
    let f = start_listening(&config).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(b"GET").await.unwrap();
    assert_eq!(read_exact(&mut remote.io, 3).await, b"GET");
    let reader = tokio::spawn(async move {
        let mut buf = vec![0; 1 << 20];
        let mut total = 0;
        loop {
            match client.read(&mut buf).await.unwrap() {
                0 => break (client, total),
                n => total += n,
            }
        }
    });
    send(&mut remote.io, 35).await;
    // Nothing either way for 1.5 s, then the rest of the answer.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    send(&mut remote.io, 35).await;
    remote.io.shutdown().await.unwrap();
    let (mut client, total) = reader.await.unwrap();
    assert_eq!(total, 70 * CHUNK);
    client.shutdown().await.unwrap();
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Completed);
    let transfer = end.transfer.expect("transfer");
    assert_eq!(transfer.up, None, "three bytes up are no bulk transfer");
    let down = transfer.down.expect("download");
    assert_eq!((down.stalls, down.unrecovered), (1, 0), "{down:?}");
    // The pause, the sleep after the last chunk before it and timer slack.
    assert!(
        (1500..2000).contains(&down.stall_ms),
        "stalled {} ms",
        down.stall_ms
    );
    let rate = down.rate_bps.expect("rate") as f64;
    let paced = (CHUNK * 8) as f64 / EVERY.as_secs_f64();
    assert!(
        rate > paced * 0.7 && rate < paced * 1.2,
        "{rate} bit/s, paced at {paced}"
    );
    assert!(down.bulk_ms >= 4000, "{down:?}");
}

async fn issue_ids(f: &Fixture, scope: FlowScope) -> Vec<u64> {
    let page = FlowPage {
        scope,
        filter: rivulet_control::types::FlowFilter {
            transfer_issue: Some(true),
            ..Default::default()
        },
        sort: Default::default(),
        offset: 0,
        limit: 1,
        since_ms: (scope == FlowScope::Closed).then_some(0),
        until_ms: None,
    };
    let Ok(Reply::FlowsList(list)) = f.engine.handle(Request::FlowsList(page)).await else {
        panic!("flows.list with transfer_issue failed");
    };
    assert_eq!(list.total as usize, list.flows.len());
    list.flows.into_iter().map(|flow| flow.id).collect()
}

async fn only_flow(f: &Fixture, scope: FlowScope) -> Flow {
    let page = FlowPage {
        scope,
        filter: Default::default(),
        sort: Default::default(),
        offset: 0,
        limit: 2,
        since_ms: (scope == FlowScope::Closed).then_some(0),
        until_ms: None,
    };
    let Ok(Reply::FlowsList(mut list)) = f.engine.handle(Request::FlowsList(page)).await else {
        panic!("flows.list failed");
    };
    assert_eq!(list.total, 1);
    list.flows.pop().unwrap()
}

#[tokio::test]
async fn a_live_slowdown_survives_a_stall_a_failure_and_timeline_replay() {
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a", "mode": "ok"}],
        "final": "a",
    })
    .to_string();
    let f = start_listening(&config).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("video.test", 443)).await;
    client.write_all(b"GET").await.unwrap();
    assert_eq!(read_exact(&mut remote.io, 3).await, b"GET");
    // Only the monotonic sample and activity clocks advance. Real traffic
    // crosses the engine's relay, including the pause and the remote failure.
    tokio::time::pause();
    let payload = vec![7; 128 << 10];
    let mut received = vec![0; payload.len()];
    let mut bytes = 0;
    for i in 0..100 {
        if i == 48 {
            assert!(issue_ids(&f, FlowScope::Active).await.is_empty());
        }
        let size = if i < 50 { 128 << 10 } else { 16 << 10 };
        let (sent, got) = tokio::join!(
            remote.io.write_all(&payload[..size]),
            client.read_exact(&mut received[..size]),
        );
        sent.unwrap();
        bytes += got.unwrap() as u64;
        tokio::time::sleep(EVERY).await;
    }
    let live = only_flow(&f, FlowScope::Active).await;
    assert_eq!(live.downloaded_bytes, bytes);
    assert_eq!(issue_ids(&f, FlowScope::Active).await, [live.id]);
    let down = live.transfer.unwrap().down.unwrap();
    let observed = down.slowdown.expect("the download is still in progress");
    assert_eq!(down.stalls, 0);
    assert!(
        (9_000_000..12_000_000).contains(&observed.before_bps),
        "{observed:?}"
    );
    assert!(
        (1_000_000..1_600_000).contains(&observed.after_bps),
        "{observed:?}"
    );
    assert!(observed.duration_ms >= 3000);
    tokio::time::sleep(Duration::from_secs(2)).await;
    // The pause could just be idle time. The remote failure below is the
    // first evidence that the transfer ended in an unrecovered stall.
    let paused = only_flow(&f, FlowScope::Active).await;
    let down = paused.transfer.unwrap().down.unwrap();
    assert_eq!((down.stalls, down.unrecovered), (0, 0));
    assert_eq!(down.slowdown.as_ref(), Some(&observed));
    remote.fault.fail(std::io::ErrorKind::ConnectionAborted);
    let end = flow_end(&mut events).await;
    tokio::time::resume();
    assert_eq!(end.id, live.id);
    assert_eq!(end.reason, FlowEndReason::Error);
    assert_eq!(
        end.timing.unwrap().failed_stage,
        Some(TimingStage::Transfer)
    );
    let finished = end.transfer.unwrap();
    let down = finished.down.as_ref().unwrap();
    assert_eq!((down.stalls, down.unrecovered), (1, 1));
    assert_eq!(down.slowdown.as_ref(), Some(&observed));
    assert!(finished.up.is_none() && finished.path.is_none());

    let f = f.restart(&config).await;
    let closed = only_flow(&f, FlowScope::Closed).await;
    assert_eq!(closed.id, live.id);
    assert_eq!(issue_ids(&f, FlowScope::Closed).await, [live.id]);
    assert_eq!(closed.transfer.as_deref(), Some(&*finished));
    let query = InsightReportQuery {
        until_ms: Some(closed.ended_ms.unwrap() + 1),
        ..Default::default()
    };
    let Ok(Reply::InsightReportMethod(page)) =
        f.engine.handle(Request::InsightReportMethod(query)).await
    else {
        panic!("insight.report failed");
    };
    let flow = page
        .lines
        .iter()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|line| line["kind"] == "flow")
        .expect("saved flow in report");
    assert_eq!(flow["flow"]["transfer"], json!(finished));
}

/// A direct flow reads its own TCP connection's statistics while it moves
/// data and once more as it ends.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
#[tokio::test]
async fn a_direct_flow_reads_its_tcp_path() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (mut r, mut w) = stream.into_split();
        if tokio::io::copy(&mut r, &mut w).await.is_ok() {
            let _ = w.shutdown().await;
        }
    });
    let config = json!({"nodes": [{"type": "direct", "name": "d"}], "final": "d"}).to_string();
    let f = start_listening(&config).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let (client, answer) = offer_stream(&f.hub, &sink, "in", socket(&addr.to_string()));
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    let (mut r, mut w) = tokio::io::split(client);
    const SIZE: usize = 20 << 20;
    let writer = tokio::spawn(async move {
        let chunk = vec![9u8; 1 << 20];
        for _ in 0..SIZE >> 20 {
            w.write_all(&chunk).await.unwrap();
        }
        w.shutdown().await.unwrap();
    });
    let mut echoed = Vec::new();
    r.read_to_end(&mut echoed).await.unwrap();
    writer.await.unwrap();
    assert_eq!(echoed.len(), SIZE);
    let end = flow_end(&mut events).await;
    let path = end.transfer.and_then(|t| t.path).expect("path");
    assert_eq!(path.source, rivulet_control::types::FlowPathSource::Tcp);
    assert!(
        path.rtt_ms.is_some() && path.base_rtt_ms.is_some(),
        "{path:?}"
    );
    // Loopback segments are up to 64 KiB.
    assert!(path.in_segments.unwrap() >= (SIZE >> 16) as u64, "{path:?}");
    let sent = path.out_segments.unwrap();
    assert!(sent >= (SIZE >> 16) as u64, "{path:?}");
    // Loopback loses nothing, but where the reader is late to run, TCP probes
    // with a segment it sent before.
    assert!(path.out_retransmitted.unwrap() * 10 < sent, "{path:?}");
}
