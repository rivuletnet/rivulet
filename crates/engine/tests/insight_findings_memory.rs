//! What the judgement keeps on the heap at most, in the iOS shape, counted
//! by the allocator: all the votes it may keep, what is usual of more sites
//! than a saved interval keeps, and a trouble that shows in all of them. The
//! clock is moved by the test.
mod support;
use rivulet_control::{
    EventKind, EventSource, Handler, Update,
    methods::{Reply, Request},
    types::{Empty, InsightFindingsQuery, NetworkKind},
};
use rivulet_engine::{Clock, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::json;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering, Ordering::Relaxed},
    },
    time::Duration,
};
use support::*;
use tokio::io::AsyncWriteExt;

/// Most the inferences may add, with the eight problems made of them that
/// a phone keeps in memory (about 2 KB each).
const BUDGET: usize = 144 << 10;
/// More services than a saved interval keeps (50).
const SERVICES: usize = 60;
const MINUTE: u64 = 60_000;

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

const REQUEST: [u8; 100] = [7; 100];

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

/// A flow to `name` that reaches every stage, or one the destination
/// resets.
async fn flow(f: &Fixture, name: &str, fail: bool) {
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain(name, 443)).await;
    client.write_all(&REQUEST).await.unwrap();
    read_exact(&mut remote.io, REQUEST.len()).await;
    if fail {
        remote.fault.fail(io::ErrorKind::ConnectionReset);
    } else {
        remote.io.write_all(&[7; 1300]).await.unwrap();
        read_exact(&mut client, 1300).await;
        client.shutdown().await.unwrap();
        remote.io.shutdown().await.unwrap();
    }
    flow_end(&mut ends).await;
}

#[tokio::test]
async fn the_inferences_stay_within_their_heap_budget() {
    let config = json!({
        "nodes": [{
            "type": "fake", "name": "a", "label": "a", "mode": "ok",
            "milestones": [["resolved", 1], ["connected", 1], ["secured", 1]],
        }],
        "final": "a",
    })
    .to_string();
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let hour = wall - wall % (60 * MINUTE) + 60 * MINUTE;
    let now = Arc::new(AtomicU64::new(hour));
    let clock = now.clone();
    let at = |minutes: u64| now.store(hour + minutes * MINUTE, Ordering::SeqCst);
    let f = start_with_listener(&config, |o| {
        o.ios_shape = true;
        o.apply_phone_shape();
        o.recent_flows = 0;
        // The separate traffic ledger samples real time. Crossing a wall
        // minute between the counts can add another 512 flow contributions
        // on a desktop host, even with an injected engine clock. Keep both
        // counts within a single sample. Insight still sees every closure.
        o.sample_interval = Duration::from_secs(3600);
        o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
        o.clock = Some(Clock(Arc::new(move || clock.load(Ordering::SeqCst))));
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
    let findings = || async {
        let Ok(Reply::InsightFindingsMethod(found)) = f
            .engine
            .handle(Request::InsightFindingsMethod(
                InsightFindingsQuery::default(),
            ))
            .await
        else {
            panic!("insight.findings failed")
        };
        found
    };
    // A reference hour of every service, 20 flows each; the running
    // interval and hour hold every service when the count starts.
    for _ in 0..20 {
        for i in 0..SERVICES {
            flow(&f, &format!("s{i}.test"), false).await;
        }
    }
    drop(findings().await);
    // Flows and events share the engine clock. Move only the timeline
    // to the next interval with a mode event before each count, so that
    // a partly filled batch of flow lines is outside this budget.
    let settle = async |next_interval| {
        at(next_interval);
        for mode in ["global", "rule"] {
            let request = Request::ModeSet(rivulet_control::types::Mode {
                account: None,
                mode: mode.into(),
                actor: None,
            });
            f.engine.handle(request).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    settle(5).await;
    let base = LIVE.load(Relaxed);
    // Every service fails once a second, until that has been told.
    let mut started = f
        .engine
        .events()
        .subscribe(&[EventKind::InsightFindingStarted]);
    at(60);
    flow(&f, "s0.test", false).await;
    let file = f.dir.path().join("state/insight/reference.bin");
    while !file.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for second in 0..45 {
        now.store(hour + 65 * MINUTE + second * 1000, Ordering::SeqCst);
        for i in 0..SERVICES {
            flow(&f, &format!("s{i}.test"), true).await;
        }
        drop(findings().await);
    }
    match tokio::time::timeout(Duration::from_secs(10), started.recv())
        .await
        .expect("a finding")
    {
        Update::Event(_) => {}
        other => panic!("{other:?}"),
    }
    drop(started);
    let tracked: usize = findings()
        .await
        .findings
        .iter()
        .map(|f| f.evidence.len())
        .sum();
    // The interval of the count holds every service, as at the start.
    at(70);
    for i in 0..SERVICES {
        flow(&f, &format!("s{i}.test"), false).await;
    }
    settle(75).await;
    let kept = LIVE.load(Relaxed).saturating_sub(base);
    println!("{SERVICES} services, {tracked} in findings: {kept} bytes kept");
    assert!(tracked >= 50, "{tracked}");
    assert!(kept < BUDGET, "{kept} bytes");
}
