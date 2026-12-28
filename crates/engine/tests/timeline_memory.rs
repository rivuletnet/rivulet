//! What the timeline keeps on the heap at most, in the iOS shape, counted
//! by the allocator: many flows to one service (so the aggregates stay
//! the same) with every closed flow written to the timeline and none kept
//! in memory (`recent_flows` 0), and an event per flow. What else keeps
//! something of each flow, such as the judgement of the network and the log,
//! keeps a number of them and has a budget of its own: it is full before the
//! counting starts.
mod support;
use rivulet_control::{
    Handler,
    methods::{Reply, Request},
    types::{Empty, NetworkKind},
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

/// Most the timeline may keep (the brief: 256 KB).
const BUDGET: usize = 256 << 10;
/// Flows: several batches' worth.
const FLOWS: usize = 400;
/// Flows until everything else keeps as much as it ever does.
const BEFORE: usize = 2600;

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

async fn exchange(f: &Fixture, name: &str) {
    let (mut client, mut remote) = f.connect("L1", domain(name, 443)).await;
    client.write_all(b"hello").await.unwrap();
    read_exact(&mut remote.io, 5).await;
    remote.io.write_all(b"answer").await.unwrap();
    read_exact(&mut client, 6).await;
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    drop((client, remote));
}

#[tokio::test]
async fn the_timeline_stays_within_its_heap_budget() {
    let config = json!({
        "nodes": [{
            "type": "fake", "name": "a", "label": "a", "mode": "ok",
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
    let name = "a-rather-long-host-name-of-a-video-service.example.com";
    let flow = async |i| {
        exchange(&f, name).await;
        f.engine
            .control_problem(rivulet_control::ControlProblem::Plaintext {
                listen: format!("0.0.0.0:{i}"),
            });
    };
    for i in 0..BEFORE {
        flow(i).await;
    }
    f.wait_flows(0).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let base = LIVE.load(Relaxed);
    let mut peak = 0;
    for i in 0..FLOWS {
        flow(i).await;
        peak = peak.max(LIVE.load(Relaxed).saturating_sub(base));
    }
    f.wait_flows(0).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let kept = LIVE.load(Relaxed).saturating_sub(base);
    let files: u64 = std::fs::read_dir(f.dir.path().join("state/timeline"))
        .unwrap()
        .flatten()
        .map(|e| e.metadata().unwrap().len())
        .sum();
    println!(
        "{FLOWS} flows and events: {kept} bytes kept, {peak} at most between flows, {files} bytes on disk"
    );
    assert!(files > 0, "batches were written");
    assert!(kept < BUDGET, "{kept} bytes");
}
