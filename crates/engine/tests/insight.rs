//! Network insight aggregates: flows through fake outbounds on a known
//! network, some failing, then `insight.services`, `insight.history` and
//! `insight.export`. The layers themselves (intervals, what is usual,
//! files) are covered by the unit tests of `insight`.
mod support;
use rivulet_control::{
    EventKind, EventSource, Handler,
    methods::{Reply, Request},
    types::{
        Empty, FlowOriginKind, InsightExportQuery, InsightFamily, InsightHistoryQuery,
        InsightOrigins, InsightOriginsQuery, InsightRow, InsightServicesQuery, InsightStage,
        InsightSubjectKind, InsightTargets, InsightTargetsQuery, Network, NetworkKind, TimingStage,
    },
};
use rivulet_engine::{Engine, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use support::*;
use tokio::io::AsyncWriteExt;

const CLIENT_HELLO: &[u8] = &[0x16, 0x03, 0x01, 0x00, 0x05, 0x01, 0, 0, 1, 0];

fn config() -> String {
    json!({
        "nodes": [
            {"type": "fake", "name": "a", "label": "a",
             "milestones": [["connected", 20]], "mode": "ok"},
            {"type": "fake", "name": "b", "label": "b",
             "milestones": [["connected", 5]], "mode": "fail_io"},
        ],
        "groups": [{"type": "selector", "name": "proxy", "members": ["a", "b"]}],
        "rules": [{"domain": "broken.test", "to": "b"}],
        "final": "proxy",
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
        dns_servers: vec!["192.168.1.1:53".parse().unwrap()],
        kind: Some(NetworkKind::Wifi),
        wifi_name: Some("Home".into()),
        subnets: vec!["192.168.1.0/24".parse().unwrap()],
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

/// One flow to `target` that the destination answers after `wait`.
async fn exchange(f: &Fixture, target: rivulet_core::addr::Target, wait: Duration) {
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", target).await;
    client.write_all(CLIENT_HELLO).await.unwrap();
    read_exact(&mut remote.io, CLIENT_HELLO.len()).await;
    tokio::time::sleep(wait).await;
    remote.io.write_all(b"answer").await.unwrap();
    read_exact(&mut client, 6).await;
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    flow_end(&mut ends).await;
}

/// A flow to `target` that fails to connect; it is among the closed
/// flows once it failed.
async fn failing(f: &Fixture, target: rivulet_core::addr::Target) {
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", target);
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
}

fn row<'a>(rows: &'a [InsightRow], name: Option<&str>) -> &'a InsightRow {
    rows.iter()
        .find(|r| r.key.name.as_deref() == name)
        .unwrap_or_else(|| panic!("no row for {name:?} in {rows:?}"))
}

#[tokio::test]
async fn domain_filter_groups_hosts_before_paging_for_active_and_closed_flows() {
    use rivulet_control::types::{FlowFilter, FlowPage, FlowScope};

    let f = start_with_listener(&config(), |options| {
        options.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
    })
    .await;
    let id = network(&f.engine).await;
    let query = |service: &str, scope| {
        f.engine.handle(Request::FlowsList(FlowPage {
            filter: FlowFilter {
                service: Some(service.to_owned()),
                network_id: Some(id.clone()),
                outbound: Some("a".into()),
                ..Default::default()
            },
            offset: 0,
            limit: 1,
            sort: Default::default(),
            since_ms: (scope == FlowScope::Closed).then_some(0),
            until_ms: None,
            scope,
        }))
    };

    let first = f.connect("L1", domain("chatgpt.com", 443)).await;
    let second = f.connect("L1", domain("ws.chatgpt.com", 443)).await;
    for (key, count) in [("chatgpt", 0), ("chatgpt.com", 2)] {
        let Reply::FlowsList(page) = query(key, FlowScope::Active).await.unwrap() else {
            unreachable!();
        };
        assert_eq!(page.total, count);
        assert_eq!(page.flows.len(), usize::from(count > 0));
        for flow in page.flows {
            assert_eq!(flow.service, None);
            assert_eq!(flow.registrable_domain.as_deref(), Some(key));
        }
    }
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    drop(second);
    flow_end(&mut ends).await;
    drop(first);
    flow_end(&mut ends).await;
    for (key, count) in [("chatgpt", 0), ("chatgpt.com", 2)] {
        let Reply::FlowsList(page) = query(key, FlowScope::Closed).await.unwrap() else {
            unreachable!();
        };
        assert_eq!(page.total, count);
        assert_eq!(page.flows.len(), usize::from(count > 0));
        for flow in page.flows {
            assert_eq!(flow.service, None);
            assert_eq!(flow.registrable_domain.as_deref(), Some(key));
        }
    }
}

/// `open.test` among the targets, through each outbound, and the flows of
/// origins other than the kernel's own.
async fn open_rows(engine: &Engine) -> (InsightTargets, InsightOrigins) {
    let Ok(Reply::InsightTargetsMethod(targets)) = engine
        .handle(Request::InsightTargetsMethod(InsightTargetsQuery {
            target: Some("open.test".into()),
            ..Default::default()
        }))
        .await
    else {
        panic!("insight.targets failed")
    };
    let Ok(Reply::InsightOriginsMethod(origins)) = engine
        .handle(Request::InsightOriginsMethod(InsightOriginsQuery::default()))
        .await
    else {
        panic!("insight.origins failed")
    };
    (targets, origins)
}

fn not_own(origins: &InsightOrigins) -> u64 {
    origins
        .origins
        .iter()
        .filter(|o| o.kind != FlowOriginKind::Rivulet)
        .map(|o| o.counts.flows)
        .chain(origins.other.as_ref().map(|o| o.flows))
        .sum()
}

#[tokio::test]
async fn an_open_flow_counts_among_origins_and_targets_once() {
    let f = start_with_listener(&config(), |options| {
        options.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
    })
    .await;
    network(&f.engine).await;
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("open.test", 443)).await;
    client.write_all(CLIENT_HELLO).await.unwrap();
    read_exact(&mut remote.io, CLIENT_HELLO.len()).await;
    remote.io.write_all(b"answer").await.unwrap();
    read_exact(&mut client, 6).await;
    // Open: counted with what it moved so far.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let (targets, origins) = loop {
        let (targets, origins) = open_rows(&f.engine).await;
        if targets
            .targets
            .first()
            .is_some_and(|t| t.counts.downloaded_bytes >= 6)
        {
            break (targets, origins);
        }
        assert!(std::time::Instant::now() < deadline, "{targets:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(targets.targets[0].counts.flows, 1);
    let outbounds = targets.outbounds.as_ref().unwrap();
    assert_eq!(outbounds.len(), 1);
    assert_eq!(outbounds[0].outbound.as_deref(), Some("a"));
    if origins.supported {
        assert_eq!(not_own(&origins), 1, "{origins:?}");
    }
    // Ended: counted once, in its hour.
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    flow_end(&mut ends).await;
    let (targets, origins) = open_rows(&f.engine).await;
    assert_eq!(targets.targets[0].counts.flows, 1, "{targets:?}");
    assert_eq!(targets.targets[0].counts.downloaded_bytes, 6);
    if origins.supported {
        assert_eq!(not_own(&origins), 1, "{origins:?}");
    }
}

#[tokio::test]
async fn services_history_and_export_describe_the_flows() {
    let f = start_with_listener(&config(), |options| {
        options.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
    })
    .await;
    let id = network(&f.engine).await;
    for wait in [10, 30, 50] {
        exchange(
            &f,
            domain("video.example.com", 443),
            Duration::from_millis(wait),
        )
        .await;
    }
    exchange(&f, socket("192.0.2.1:443"), Duration::from_millis(1)).await;
    for _ in 0..2 {
        failing(&f, domain("broken.test", 443)).await;
    }

    let Ok(Reply::InsightServicesMethod(services)) = f
        .engine
        .handle(Request::InsightServicesMethod(
            InsightServicesQuery::default(),
        ))
        .await
    else {
        panic!("insight.services failed")
    };
    assert_eq!(services.network.as_deref(), Some(id.as_str()));
    assert_eq!(services.rows.len(), 3, "{:?}", services.rows);

    // The group is expanded to the node that carried the flows.
    let video = row(&services.rows, Some("example.com"));
    assert_eq!(video.key.kind, InsightSubjectKind::Domain);
    assert_eq!(video.key.outbound.as_deref(), Some("a"));
    assert_eq!(video.key.transport, Some(Network::Tcp));
    assert_eq!(video.key.network, id);
    assert_eq!((video.counts.flows, video.counts.failed), (3, 0));
    assert_eq!(video.counts.uploaded_bytes, 3 * CLIENT_HELLO.len() as u64);
    assert_eq!(video.counts.downloaded_bytes, 18);
    let connect = video
        .stages
        .iter()
        .find(|s| s.stage == InsightStage::Connect)
        .unwrap();
    assert_eq!(connect.samples, 3);
    assert!(
        (16.0..60.0).contains(&connect.median_ms),
        "about 20 ms: {connect:?}"
    );
    assert_eq!(connect.reference, None);
    let first = video
        .stages
        .iter()
        .find(|s| s.stage == InsightStage::FirstDownload)
        .unwrap();
    assert!(
        first.p90_ms >= first.median_ms && first.median_ms >= 40.0,
        "{first:?}"
    );

    // An address without a name, and its family.
    let bare = row(&services.rows, None);
    assert_eq!(bare.key.kind, InsightSubjectKind::NoDomain);
    assert_eq!(bare.key.family, Some(InsightFamily::Ipv4));

    // Failures by the stage they happened in.
    let broken = row(&services.rows, Some("broken.test"));
    assert_eq!(broken.key.outbound.as_deref(), Some("b"));
    assert_eq!((broken.counts.flows, broken.counts.failed), (2, 2));
    assert_eq!(broken.counts.failures[0].stage, TimingStage::Tls);
    assert_eq!(broken.failure_rate, 1.0);

    // Another network has nothing.
    let Ok(Reply::InsightServicesMethod(other)) = f
        .engine
        .handle(Request::InsightServicesMethod(InsightServicesQuery {
            network: Some("0000000000000000".into()),
        }))
        .await
    else {
        panic!("insight.services failed")
    };
    assert!(other.rows.is_empty());

    let Ok(Reply::InsightHistoryMethod(history)) = f
        .engine
        .handle(Request::InsightHistoryMethod(InsightHistoryQuery {
            service: Some("example.com".into()),
            ..InsightHistoryQuery::default()
        }))
        .await
    else {
        panic!("insight.history failed")
    };
    assert_eq!(history.series.len(), 1);
    assert_eq!(history.series[0].outbound.as_deref(), Some("a"));
    let flows: u64 = history.series[0]
        .points
        .iter()
        .map(|p| p.counts.flows)
        .sum();
    assert_eq!(flows, 3);
    let missing = f
        .engine
        .handle(Request::InsightHistoryMethod(InsightHistoryQuery::default()))
        .await;
    assert!(missing.is_err());

    let Ok(Reply::InsightExportMethod(export)) = f
        .engine
        .handle(Request::InsightExportMethod(InsightExportQuery::default()))
        .await
    else {
        panic!("insight.export failed")
    };
    let current = export.current.unwrap();
    let entries: u64 = current
        .slots
        .iter()
        .flat_map(|s| &s.entries)
        .map(|e| e.counts.flows)
        .sum();
    assert_eq!(entries, 6);
    let text = serde_json::to_string(&current).unwrap();
    for private in ["video.example.com", "192.0.2.1", ":443"] {
        assert!(!text.contains(private), "{private} in {text}");
    }

    // Saved at exit and read again at the next start.
    let f = f.restart(&config()).await;
    let Ok(Reply::InsightServicesMethod(services)) = f
        .engine
        .handle(Request::InsightServicesMethod(InsightServicesQuery {
            network: Some(id.clone()),
        }))
        .await
    else {
        panic!("insight.services failed")
    };
    assert_eq!(row(&services.rows, Some("example.com")).counts.flows, 3);
}

async fn assert_completion(engine: &Engine, network: &str, outbound: Option<&str>) {
    use rivulet_control::types::{FlowFilter, FlowPage, FlowScope, FlowSort};
    let Ok(Reply::InsightServicesMethod(result)) = engine
        .handle(Request::InsightServicesMethod(InsightServicesQuery {
            network: Some(network.to_owned()),
        }))
        .await
    else {
        panic!("insight.services failed")
    };
    let item = row(&result.rows, Some("example.com"));
    assert_eq!(item.key.outbound.as_deref(), outbound);
    assert_eq!(
        (
            item.counts.flows,
            item.counts.uploaded_bytes,
            item.counts.downloaded_bytes
        ),
        (1, 6, 8)
    );
    let Ok(Reply::StatsGet(stats)) = engine.handle(Request::StatsGet(Default::default())).await
    else {
        panic!("stats.get failed")
    };
    assert_eq!((stats.uploaded_bytes, stats.downloaded_bytes), (6, 8));
    let Ok(Reply::FlowsList(page)) = engine
        .handle(Request::FlowsList(FlowPage {
            offset: 0,
            limit: 100,
            filter: FlowFilter::default(),
            scope: FlowScope::Closed,
            sort: FlowSort::Default,
            since_ms: Some(1),
            until_ms: None,
        }))
        .await
    else {
        panic!("flows.list failed")
    };
    assert_eq!(
        page.flows
            .iter()
            .filter(|f| f.domain.as_deref() == Some("video.example.com"))
            .count(),
        1
    );
}

async fn finish_during_handover(rollback: bool, replace_node: bool) {
    use rivulet_engine::upgrade::{Inheritance, InheritanceSlot, Parcel, Traffic};
    let platform = || Platform::new(Arc::new(|_| Ok(())), None, wifi());
    let f = start_with_listener(&config(), |options| options.platform = Some(platform())).await;
    let id = network(&f.engine).await;
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("video.example.com", 443)).await;
    client.write_all(b"before").await.unwrap();
    read_exact(&mut remote.io, 6).await;
    let mut old = f.engine.begin_handover().await.unwrap();
    let mut descriptors = Parcel::new();
    let offer = old.offer(&mut descriptors).unwrap();
    let next = if rollback {
        None
    } else {
        let mut opts = options(&f.dir);
        opts.platform = Some(platform());
        opts.inherit = Some(InheritanceSlot::new(
            Inheritance::from_offer(offer, &mut descriptors).unwrap(),
        ));
        opts.hold_inbounds = true;
        Some(
            Engine::start(Hub::new().registry(), opts, &config())
                .await
                .unwrap(),
        )
    };
    let mut parcel = Parcel::new();
    let commit = old.commit(&mut parcel).unwrap();
    if let Some(next) = &next {
        next.set_previous_process(Some(7));
        next.take_over(commit, &mut parcel).await.unwrap();
        assert!(next.begin_handover().await.is_err());
        if replace_node {
            let changed = config().replace(r#""label":"a""#, r#""label":"another-server""#);
            assert_ne!(changed, config());
            next.apply(
                next.generation(),
                &rivulet_control::types::ConfigInput::Config(changed),
                None,
                None,
            )
            .await
            .unwrap();
        }
    }
    // End in the gap between commit and the first report, before knowing
    // which process will ultimately own the files.
    remote.io.write_all(b"response").await.unwrap();
    read_exact(&mut client, 8).await;
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    flow_end(&mut ends).await;
    if let Some(next) = next {
        let drain = old.finish();
        let wire = serde_json::to_vec(&drain.traffic()).unwrap();
        let report = serde_json::from_slice::<Traffic>(&wire).unwrap();
        next.old_traffic(&report);
        next.old_traffic(&report);
        next.old_traffic(&drain.traffic());
        next.old_gone();
        assert!(!next.following_previous());
        assert_completion(&next, &id, (!replace_node).then_some("a")).await;
        next.begin_handover().await.unwrap().resume();
        next.shutdown();
    } else {
        old.resume();
        assert!(f.engine.is_accepting());
        assert_completion(&f.engine, &id, Some("a")).await;
    }
    f.engine.shutdown();
}

#[tokio::test]
#[cfg_attr(windows, ignore = "adopting the journal requires the Windows service")]
async fn a_drained_flow_reaches_the_new_engine_exactly_once() {
    finish_during_handover(false, false).await;
}

#[tokio::test]
async fn a_failed_handover_recovers_the_flow_that_ended_during_commit() {
    finish_during_handover(true, false).await;
}

#[tokio::test]
#[cfg_attr(windows, ignore = "adopting the journal requires the Windows service")]
async fn a_replacement_node_does_not_inherit_traffic_from_the_previous_process() {
    finish_during_handover(false, true).await;
}

#[tokio::test]
async fn dns_servers_are_timed_and_their_silence_counts() {
    use rivulet_control::types::DnsQuery;
    let server = DnsServer::start().await;
    server.set("site.test", &["192.0.2.1"]);
    // Bound, but nobody answers.
    let mute = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "final": "a",
        "dns": {
            "servers": [
                server.entry("good"),
                {"type": "udp", "name": "mute", "detour": "direct", "server": "127.0.0.1",
                 "port": mute.local_addr().unwrap().port(), "timeout": "200ms"},
            ],
            "rules": [{"domain_suffix": ["mute.test"], "server": "mute"}],
            "final": "good",
        },
    })
    .to_string();
    let f = start_with_listener(&config, |options| {
        options.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
    })
    .await;
    let id = network(&f.engine).await;
    // The second question is answered from the cache.
    for name in ["site.test", "site.test", "gone.test", "a.mute.test"] {
        let request = DnsQuery {
            domain: name.into(),
            query_type: None,
            origin: None,
        };
        f.engine.dns_query(&request).await.unwrap();
    }
    let Ok(Reply::InsightExportMethod(export)) = f
        .engine
        .handle(Request::InsightExportMethod(InsightExportQuery::default()))
        .await
    else {
        panic!("insight.export failed")
    };
    let slots = export.current.unwrap().slots;
    // The queries may fall on both sides of the end of an interval.
    let of = |server: &str| {
        let all = slots.iter().flat_map(|s| &s.lookups);
        all.filter(|l| l.server == server)
            .fold((0, 0, 0), |sum, l| {
                assert_eq!(l.network, id);
                assert_eq!(l.outbound.as_deref(), Some("direct"));
                let answers: u64 = l.counts.iter().sum();
                (sum.0 + l.asked, sum.1 + l.failed, sum.2 + answers)
            })
    };
    assert_eq!(of("good"), (2, 0, 2));
    assert_eq!(of("mute"), (1, 1, 0));
}
