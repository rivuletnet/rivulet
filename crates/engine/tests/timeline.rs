//! The last hour in the state directory: closed flows beyond those kept in
//! memory through `flows.list` with a time range, network changes through
//! `insight.timeline`, and both again after a restart. Batches, intervals
//! and files are covered by the unit tests of `timeline`.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler,
    methods::{Reply, Request},
    types::{
        Empty, FlowFilter, FlowPage, FlowScope, FlowSort, InsightTimeline, InsightTimelineQuery,
        NetworkKind,
    },
};
use rivulet_engine::{Engine, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use support::*;
use tokio::io::AsyncWriteExt;

fn config() -> String {
    json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a", "mode": "ok"}],
        "final": "a",
    })
    .to_string()
}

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

fn cellular() -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 1,
            name: "pdp_ip0".into(),
            gateway: None,
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["10.64.0.2".parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(NetworkKind::Cellular),
        ..PlatformNetwork::default()
    }
}

async fn network(engine: &Engine) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let Ok(Reply::DaemonInfoMethod(info)) =
            engine.handle(Request::DaemonInfoMethod(Empty {})).await
        else {
            panic!("daemon.info failed")
        };
        if let Some(network) = info.network {
            return network.id;
        }
        assert!(std::time::Instant::now() < deadline, "no network");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn exchange(f: &Fixture, host: &str) {
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain(host, 443)).await;
    client.write_all(b"hello").await.unwrap();
    read_exact(&mut remote.io, 5).await;
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    flow_end(&mut ends).await;
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// The hosts of the closed flows that ended since `since_ms`, newest first.
async fn closed_since(engine: &Engine, since_ms: Option<u64>) -> Vec<String> {
    let Ok(Reply::FlowsList(list)) = engine
        .handle(Request::FlowsList(FlowPage {
            offset: 0,
            limit: 100,
            filter: FlowFilter::default(),
            scope: FlowScope::Closed,
            sort: FlowSort::Default,
            since_ms,
            until_ms: None,
        }))
        .await
    else {
        panic!("flows.list failed")
    };
    assert_eq!(list.total as usize, list.flows.len());
    list.flows
        .into_iter()
        .map(|f| f.domain.unwrap_or_default())
        .collect()
}

async fn timeline(engine: &Engine, network: Option<&str>) -> InsightTimeline {
    let Ok(Reply::InsightTimelineMethod(timeline)) = engine
        .handle(Request::InsightTimelineMethod(InsightTimelineQuery {
            network: network.map(str::to_owned),
            ..InsightTimelineQuery::default()
        }))
        .await
    else {
        panic!("insight.timeline failed")
    };
    timeline
}

/// The network changes in a timeline: the network before and after.
fn changes(t: &InsightTimeline) -> Vec<(Option<String>, Option<String>)> {
    t.entries
        .iter()
        .filter_map(|e| match &e.event {
            Event::NetworkChanged(c) => {
                Some((c.previous.clone(), c.network.as_ref().map(|n| n.id.clone())))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_last_hour_reaches_beyond_memory_and_restarts() {
    let f = start_with_listener(&config(), |o| {
        o.recent_flows = 3;
        o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
    })
    .await;
    let home = network(&f.engine).await;
    let start = now_ms();
    for i in 0..8 {
        exchange(&f, &format!("h{i}.test")).await;
    }
    let all: Vec<String> = (0..8).rev().map(|i| format!("h{i}.test")).collect();
    // Memory keeps 3; a range reaching further reads the state directory.
    assert_eq!(closed_since(&f.engine, None).await, all[..3]);
    assert_eq!(closed_since(&f.engine, Some(start)).await, all);
    // A range that memory covers is answered from there, the same.
    let recent = closed_since(&f.engine, Some(now_ms() - 1)).await;
    assert_eq!(recent, all[..recent.len()]);

    // A network change is in the timeline, also for each network.
    let mut changed = f.engine.events().subscribe(&[EventKind::NetworkChanged]);
    f.engine.platform_network_changed(cellular());
    tokio::time::timeout(Duration::from_secs(10), changed.recv())
        .await
        .expect("a network change");
    let t = timeline(&f.engine, None).await;
    let [(Some(before), Some(after))] = &changes(&t)[..] else {
        panic!("one change: {:?}", t.entries)
    };
    assert_eq!(*before, home);
    assert_ne!(*after, home);
    assert!(t.since_ms < start && t.until_ms >= start);
    assert_eq!(changes(&timeline(&f.engine, Some(&home)).await).len(), 1);
    assert_eq!(changes(&timeline(&f.engine, Some(after)).await).len(), 1);
    assert!(changes(&timeline(&f.engine, Some("0000000000000000")).await).is_empty());
    // Every event of the timeline is an occasional one.
    assert!(
        t.entries
            .iter()
            .all(|e| !matches!(e.event, Event::FlowClosed(_) | Event::FlowOpened(_))),
        "{:?}",
        t.entries
    );

    // A shutdown saves what was in memory.
    let f = f.restart(&config()).await;
    assert_eq!(closed_since(&f.engine, Some(start)).await, all);
    assert_eq!(changes(&timeline(&f.engine, None).await).len(), 1);
}

#[tokio::test]
async fn time_ranges_are_for_closed_flows() {
    let f = start_listening(&config()).await;
    let error = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            offset: 0,
            limit: 100,
            filter: FlowFilter::default(),
            scope: FlowScope::Active,
            sort: FlowSort::Default,
            since_ms: Some(0),
            until_ms: None,
        }))
        .await
        .unwrap_err();
    assert!(error.message.contains("closed flows"), "{error:?}");
}
