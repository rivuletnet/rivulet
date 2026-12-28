//! What the insight aggregates keep on the heap at most, in the iOS shape,
//! counted by the allocator: flows to as many services as the running
//! interval and hour hold, each with every stage. Closed flows are not
//! kept (`recent_flows` 0) so that what stays is the aggregates.
mod support;
use rivulet_control::{
    Handler,
    methods::{Reply, Request},
    types::{Empty, InsightServicesQuery, NetworkKind},
};
use rivulet_engine::{Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::json;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};
use support::*;
use tokio::io::AsyncWriteExt;

/// Most the aggregates may keep (decision of the insight brief: 1 MB).
const BUDGET: usize = 1 << 20;
/// More services than the running hour holds (500).
const SERVICES: usize = 600;
/// The aggregates' interval.
const INTERVAL_MS: u128 = 5 * 60 * 1000;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
// SAFETY: every call goes unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counter only adds bookkeeping.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged to the system allocator.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: `p` came from `alloc` with this layout.
        unsafe { System.dealloc(p, layout) };
        LIVE.fetch_sub(layout.size(), Relaxed);
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

const CLIENT_HELLO: &[u8] = &[0x16, 0x03, 0x01, 0x00, 0x05, 0x01, 0, 0, 1, 0];

fn wifi() -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 0,
            name: "en0".into(),
            gateway: Some("192.168.1.1".parse().unwrap()),
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["192.168.1.20".parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(NetworkKind::Wifi),
        wifi_name: Some("Home".into()),
        subnets: vec!["192.168.1.0/24".parse().unwrap()],
        ..PlatformNetwork::default()
    }
}

/// A flow to `name` that reaches every stage.
async fn exchange(f: &Fixture, name: &str) {
    let (mut client, mut remote) = f.connect("L1", domain(name, 443)).await;
    client.write_all(CLIENT_HELLO).await.unwrap();
    read_exact(&mut remote.io, CLIENT_HELLO.len()).await;
    remote.io.write_all(b"answer").await.unwrap();
    read_exact(&mut client, 6).await;
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    drop((client, remote));
}

#[tokio::test]
async fn the_aggregates_stay_within_their_heap_budget() {
    let config = json!({
        "nodes": [{
            "type": "fake", "name": "a", "label": "a", "mode": "ok",
            "milestones": [["resolved", 1], ["connected", 1], ["secured", 1]],
        }],
        "final": "a",
    })
    .to_string();
    let f = start_with_listener(&config, |o| {
        o.ios_shape = true;
        o.recent_flows = 0;
        o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
    })
    .await;
    let rows = || async {
        let Ok(Reply::InsightServicesMethod(services)) = f
            .engine
            .handle(Request::InsightServicesMethod(
                InsightServicesQuery::default(),
            ))
            .await
        else {
            panic!("insight.services failed")
        };
        services.rows
    };
    // Wait for the network and warm everything a flow touches up.
    loop {
        let Ok(Reply::DaemonInfoMethod(info)) =
            f.engine.handle(Request::DaemonInfoMethod(Empty {})).await
        else {
            panic!("daemon.info failed")
        };
        if info.network.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    exchange(&f, "warm.test").await;
    f.wait_flows(0).await;
    drop(rows().await);
    // The flows must end in one interval: a finished one is saved with
    // its 50 largest aggregates only, and the hours start with intervals.
    let into_interval = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        % INTERVAL_MS;
    if INTERVAL_MS - into_interval < 30_000 {
        let left = (INTERVAL_MS - into_interval) as u64;
        tokio::time::sleep(Duration::from_millis(left + 100)).await;
        drop(rows().await);
    }
    let base = LIVE.load(Relaxed);
    for i in 0..SERVICES {
        exchange(&f, &format!("s{i}.test")).await;
    }
    f.wait_flows(0).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let kept = LIVE.load(Relaxed).saturating_sub(base);
    let rows = rows().await;
    let stages = rows.iter().map(|r| r.stages.len()).max().unwrap_or(0);
    println!(
        "{SERVICES} services, {} rows with up to {stages} stages: {kept} bytes kept",
        rows.len()
    );
    assert!(rows.len() > 200, "the interval is full: {}", rows.len());
    assert_eq!(stages, 6);
    assert!(kept < BUDGET, "{kept} bytes");
}
