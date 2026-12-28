//! Traffic sampling, per-outbound statistics, the log and the generation
//! carried by events.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, EventSubscription, Handler, Notice, Update,
    methods::{Reply, Request},
    types::{
        Flow, FlowPage, FlowScope, FlowSort, LogLevel, LogQuery, OutboundStats, Selection, Stats,
        TrafficBytes, TrafficHistory, TrafficMinuteQuery, TrafficQuery, TrafficResolution,
    },
};
use serde_json::json;
use std::time::Duration;
use support::*;
use tokio::io::AsyncWriteExt;

fn config() -> String {
    json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a"},
          {"type": "fake", "name": "b", "label": "b"},
          {"type": "fake", "name": "refusing", "label": "refusing", "mode": "refuse"},
          {"type": "block", "name": "block"}],
        "groups": [{"type": "selector", "name": "proxy", "members": ["a", "b"]}],
        "rules": [
                {"port": 1, "to": "refusing"},
                {"port": 53, "to": "b"},
            ],
            "final": "proxy",
    })
    .to_string()
}

async fn call(f: &Fixture, request: Request) -> Reply {
    f.engine.handle(request).await.unwrap()
}
async fn flows(f: &Fixture) -> Vec<Flow> {
    let Reply::FlowsList(list) = call(
        f,
        Request::FlowsList(FlowPage {
            scope: Default::default(),
            offset: 0,
            limit: 100,
            filter: Default::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }),
    )
    .await
    else {
        unreachable!()
    };
    list.flows
}
async fn stats(f: &Fixture) -> Stats {
    let Reply::StatsGet(stats) = call(f, Request::StatsGet(Default::default())).await else {
        unreachable!()
    };
    stats
}
async fn history(f: &Fixture, resolution: TrafficResolution) -> TrafficHistory {
    let query = TrafficQuery {
        resolution,
        ..TrafficQuery::default()
    };
    let Reply::TrafficHistoryMethod(history) = call(f, Request::TrafficHistoryMethod(query)).await
    else {
        unreachable!()
    };
    history
}
fn outbound<'a>(stats: &'a Stats, tag: &str) -> &'a OutboundStats {
    stats
        .outbounds
        .iter()
        .find(|o| o.tag == tag)
        .unwrap_or_else(|| panic!("no outbound {tag} in {:?}", stats.outbounds))
}
fn bytes(up: u64, down: u64) -> TrafficBytes {
    TrafficBytes {
        uploaded_bytes: up,
        downloaded_bytes: down,
    }
}
async fn next(events: &mut EventSubscription) -> Notice {
    match tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
        Update::Event(notice) => notice,
        other => panic!("{other:?}"),
    }
}

/// With the clock paused, each second of virtual time is one sample.
#[tokio::test(start_paused = true)]
async fn flows_and_outbounds_are_sampled_every_second() {
    let f = start_listening(&config()).await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(&[1; 1000]).await.unwrap();
    read_exact(&mut remote.io, 1000).await;
    remote.io.write_all(&[2; 300]).await.unwrap();
    read_exact(&mut client, 300).await;
    let flow = &flows(&f).await[0];
    assert_eq!((flow.uploaded_bytes, flow.downloaded_bytes), (1000, 300));
    assert_eq!(
        (flow.upload_rate, flow.download_rate),
        (0, 0),
        "not sampled yet"
    );
    // Counted before any sample, toward the member the selector chose.
    let s = stats(&f).await;
    assert!(s.memory_estimates.is_none());
    assert_eq!((s.uploaded_bytes, s.downloaded_bytes), (1000, 300));
    let a = outbound(&s, "a");
    assert_eq!(
        (a.uploaded_bytes, a.downloaded_bytes, a.active_flows),
        (1000, 300, 1)
    );
    let tags: Vec<_> = s.outbounds.iter().map(|o| o.tag.as_str()).collect();
    assert_eq!(tags, ["a"], "only what carried something, and no selector");

    tokio::time::sleep(Duration::from_millis(1010)).await;
    let flow = &flows(&f).await[0];
    assert_eq!((flow.upload_rate, flow.download_rate), (1000, 300));
    let Reply::StatsGet(wide) = call(
        &f,
        Request::StatsGet(rivulet_control::types::StatsQuery { memory: Some(true) }),
    )
    .await
    else {
        unreachable!()
    };
    let memory = wide.memory_estimates.unwrap();
    assert!(memory.flow_records > 0 && memory.history > 0);
    assert_eq!(memory.tailscale, 0);
    #[cfg(target_os = "macos")]
    {
        let p = memory.process.unwrap();
        assert!(p.allocator_used.unwrap() > 0);
        assert!(p.allocator_dirty.unwrap() > 0);
        assert!(p.stack_resident.unwrap() > 0);
    }
    #[cfg(target_os = "linux")]
    {
        let p = memory.process.unwrap();
        assert!(p.anonymous_resident.unwrap() > 0);
        assert!(p.mapped_resident.unwrap() > 0);
    }
    let seconds = history(&f, TrafficResolution::Second).await;
    let point = seconds.points.last().unwrap();
    assert_eq!((point.total, point.interval_ms), (bytes(1000, 300), 1000));
    assert_eq!(point.outbounds["a"], bytes(1000, 300));
    assert!(!point.outbounds.contains_key("proxy"));
    let minute = history(&f, TrafficResolution::Minute).await;
    let running = minute.points.last().unwrap();
    assert!(running.partial && running.total == bytes(1000, 300));

    let Reply::TrafficMinuteMethod(detail) = call(
        &f,
        Request::TrafficMinuteMethod(TrafficMinuteQuery {
            time_ms: running.time_ms,
        }),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(detail.point.as_ref(), Some(running));
    assert_eq!(detail.flows.len(), 1);
    let row = &detail.flows[0];
    assert_eq!(
        (row.id, row.started_ms, row.generation),
        (flow.id, flow.started_ms, flow.generation)
    );
    assert_eq!(row.service.as_deref(), Some("example.com"));
    assert_eq!(row.bytes, running.total);
    assert!(detail.other.is_zero());
    assert_eq!(row.outbound.as_deref(), Some(flow.route.outbound.as_str()));
    assert_eq!(row.network_id, flow.network_id);

    // The `traffic` event lists the flows that moved during the second.
    let mut events = f.engine.events().subscribe(&[EventKind::Traffic]);
    client.write_all(&[3; 10]).await.unwrap();
    read_exact(&mut remote.io, 10).await;
    let notice = next(&mut events).await;
    assert_eq!(notice.generation, f.engine.generation());
    let Event::Traffic(sample) = notice.event else {
        panic!("{:?}", notice.event)
    };
    assert_eq!(sample.point.total, bytes(10, 0));
    assert_eq!(sample.flows.len(), 1);
    let moved = &sample.flows[0];
    assert_eq!((moved.uploaded_bytes, moved.upload_rate), (1010, 10));
    // Idle seconds still produce a point, without flows.
    let Event::Traffic(sample) = next(&mut events).await.event else {
        unreachable!()
    };
    assert!(sample.flows.is_empty() && sample.point.total == bytes(0, 0));
    assert_eq!(flows(&f).await[0].upload_rate, 0);

    // Ended flows stay in the totals.
    drop(client);
    drop(remote);
    f.wait_flows(0).await;
    let a = outbound(&stats(&f).await, "a").clone();
    assert_eq!((a.uploaded_bytes, a.active_flows), (1010, 0));
}

/// `sort: rate` lists the fastest active flows first, before paging.
#[tokio::test(start_paused = true)]
async fn flows_sort_by_rate_before_paging() {
    let f = start_listening(&config()).await;
    let mut held = Vec::new();
    // IDs in order 1, 2, 3; the second moves most, the first and third tie.
    for size in [100, 5000, 100] {
        let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
        client.write_all(&vec![1; size]).await.unwrap();
        read_exact(&mut remote.io, size).await;
        held.push((client, remote));
    }
    tokio::time::sleep(Duration::from_millis(1010)).await;
    let page = |sort, scope, offset, limit| {
        Request::FlowsList(FlowPage {
            scope,
            offset,
            limit,
            filter: Default::default(),
            sort,
            since_ms: None,
            until_ms: None,
        })
    };
    let Reply::FlowsList(all) = call(&f, page(FlowSort::Default, FlowScope::Active, 0, 10)).await
    else {
        unreachable!()
    };
    let ids: Vec<u64> = all.flows.iter().map(|f| f.id).collect();
    assert!(ids.is_sorted(), "ID order by default: {ids:?}");
    let Reply::FlowsList(fast) = call(&f, page(FlowSort::Rate, FlowScope::Active, 0, 2)).await
    else {
        unreachable!()
    };
    assert_eq!(fast.total, 3, "the total counts every match");
    let rates: Vec<u64> = fast.flows.iter().map(|f| f.upload_rate).collect();
    assert_eq!(rates, [5000, 100]);
    assert_eq!(fast.flows[1].id, ids[0], "ties stay in ID order");
    let Reply::FlowsList(rest) = call(&f, page(FlowSort::Rate, FlowScope::Active, 2, 2)).await
    else {
        unreachable!()
    };
    assert_eq!(rest.flows.len(), 1);
    assert_eq!(rest.flows[0].id, ids[2]);
    // Closed flows no longer move data.
    let Err(e) = f
        .engine
        .handle(page(FlowSort::Rate, FlowScope::Closed, 0, 10))
        .await
    else {
        panic!()
    };
    assert_eq!(e.code, rivulet_control::ErrorCode::InvalidParams as i32);
}

#[tokio::test]
async fn datagram_sessions_count_toward_each_outbound_they_use() {
    let f = start_listening(&config()).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    for (peer, payload) in [("192.0.2.1:53", &b"four"[..]), ("192.0.2.2:443", b"sixsix")] {
        client.send(socket(peer), payload);
        assert!(client.recv(WAIT).await.is_some(), "echoed");
    }
    let s = stats(&f).await;
    assert_eq!((s.uploaded_bytes, s.downloaded_bytes), (10, 10));
    let (a, b) = (outbound(&s, "a"), outbound(&s, "b"));
    assert_eq!(
        (a.uploaded_bytes, a.downloaded_bytes, a.active_flows),
        (6, 6, 1)
    );
    assert_eq!(
        (b.uploaded_bytes, b.downloaded_bytes, b.active_flows),
        (4, 4, 1)
    );
    assert_eq!(s.active_flows, 1, "one session");
    let flow = &flows(&f).await[0];
    assert_eq!((flow.uploaded_bytes, flow.downloaded_bytes), (10, 10));
}

#[tokio::test]
async fn the_day_survives_a_restart() {
    let f = start_listening(&config()).await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(&[1; 4096]).await.unwrap();
    read_exact(&mut remote.io, 4096).await;
    // Restarting takes a last sample and saves the quarter hours.
    let f = f.restart(&config()).await;
    let quarters = history(&f, TrafficResolution::QuarterHour).await;
    let total: u64 = quarters.points.iter().map(|p| p.total.uploaded_bytes).sum();
    assert_eq!(total, 4096);
    assert!(quarters.points.last().unwrap().partial);
    assert_eq!(
        quarters.points.last().unwrap().outbounds["a"].uploaded_bytes,
        4096
    );
    // The finer resolutions start over.
    assert!(
        history(&f, TrafficResolution::Second)
            .await
            .points
            .is_empty()
    );
    assert_eq!(
        stats(&f).await.uploaded_bytes,
        0,
        "totals count since start"
    );
}

#[tokio::test]
async fn events_carry_the_generation_in_effect() {
    let f = start_listening(&config()).await;
    let mut events = f.engine.events().subscribe(&[]);
    let before = f.engine.generation();
    let mut changed: serde_json::Value = serde_json::from_str(&config()).unwrap();
    changed["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "fake", "name": "c", "label": "c"}));
    let applied = f.apply(&changed.to_string(), None).await.unwrap();
    assert!(applied > before);
    let notice = next(&mut events).await;
    assert!(
        matches!(&notice.event, Event::ConfigApplied(v) if v.generation == applied),
        "{notice:?}"
    );
    assert_eq!(notice.generation, applied);
    f.engine.select("proxy", "b").await.unwrap();
    let notice = next(&mut events).await;
    assert!(matches!(notice.event, Event::SelectorChanged(_)));
    assert_eq!(notice.generation, applied);
}

async fn logs(f: &Fixture, query: LogQuery) -> Vec<(LogLevel, String)> {
    let Reply::LogsRead(list) = call(f, Request::LogsRead(query)).await else {
        unreachable!()
    };
    list.entries
        .into_iter()
        .map(|e| (e.level, e.message))
        .collect()
}

#[tokio::test]
async fn the_log_keeps_recent_entries_without_error_details() {
    let f = start_listening(&config()).await;
    let mut warnings = f.engine.events().subscribe(&[EventKind::LogWarn]);
    let mut errors = f.engine.events().subscribe(&[EventKind::ComponentError]);
    f.engine.log(LogLevel::Info, "daemon started");
    f.engine
        .log(LogLevel::Debug, "not kept at the default level");
    f.engine.select("proxy", "b").await.unwrap();
    // A refused connection: the event has the outbound's message, the log
    // only the category, since protocol messages can quote credentials.
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, rx) = offer_stream(&f.hub, &sink, "in", domain("example.com", 1));
    outcome(rx).await;
    let Event::ComponentError(error) = next(&mut errors).await.event else {
        unreachable!()
    };
    assert!(error.message.contains("refused by fake"), "{error:?}");
    let all = logs(&f, LogQuery::default()).await;
    assert_eq!(
        all,
        [
            (LogLevel::Info, "daemon started".to_string()),
            (LogLevel::Info, "selector proxy selects b".to_string()),
            (
                LogLevel::Error,
                "refusing: example.com:1: refused".to_string()
            ),
        ]
    );
    let severe = logs(
        &f,
        LogQuery {
            level: Some(LogLevel::Warn),
            ..LogQuery::default()
        },
    )
    .await;
    assert_eq!(severe.len(), 1);
    // The warn filter passed the error but nothing less severe.
    let notice = next(&mut warnings).await;
    assert!(
        matches!(&notice.event, Event::Log(e) if e.level == LogLevel::Error),
        "{notice:?}"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), warnings.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn debug_logging_records_every_flow() {
    let f = start_with_listener(&config(), |o| o.log_level = LogLevel::Debug).await;
    assert!(f.engine.log_enabled(LogLevel::Debug));
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(b"hello").await.unwrap();
    read_exact(&mut remote.io, 5).await;
    drop(client);
    drop(remote);
    f.wait_flows(0).await;
    let lines: Vec<_> = logs(&f, LogQuery::default())
        .await
        .into_iter()
        .map(|(_, m)| m)
        // What the system does not report is said at the start.
        .skip_while(|m| !m.starts_with("flow "))
        .collect();
    assert!(
        lines[0].starts_with("flow opened #")
            && lines[0].contains(": tcp in")
            && lines[0].ends_with("-> example.com:443 via a"),
        "{lines:?}"
    );
    assert!(
        lines[1].starts_with("flow closed #") && lines[1].contains("5 B up"),
        "{lines:?}"
    );
}

#[tokio::test]
async fn selections_attribute_traffic_to_the_new_member() {
    let f = start_listening(&config()).await;
    call(
        &f,
        Request::SelectorSelect(Selection {
            replaced: None,
            group: "proxy".into(),
            member: "b".into(),
            connection_policy: None,
        }),
    )
    .await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "b");
    client.write_all(b"xyz").await.unwrap();
    read_exact(&mut remote.io, 3).await;
    let s = stats(&f).await;
    assert_eq!(outbound(&s, "b").uploaded_bytes, 3);
    let others = s.outbounds.iter().filter(|o| o.tag != "b");
    assert_eq!(others.map(|o| o.uploaded_bytes).sum::<u64>(), 0);
}

#[tokio::test]
async fn traffic_totals_come_without_the_flows() {
    let f = start_listening(&config()).await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    let mut totals = f.engine.events().subscribe(&[EventKind::TrafficTotal]);
    // Not part of the default subscription either.
    let mut default = f.engine.events().subscribe(&[]);
    client.write_all(&[1; 25]).await.unwrap();
    read_exact(&mut remote.io, 25).await;
    let point = loop {
        let notice = next(&mut totals).await;
        let Event::TrafficTotal(point) = notice.event else {
            panic!("{:?}", notice.event)
        };
        if !point.total.is_zero() {
            break point;
        }
    };
    assert_eq!(point.total, bytes(25, 0));
    assert_eq!(point.outbounds["a"], bytes(25, 0));
    assert!(
        tokio::time::timeout(Duration::from_millis(1500), default.recv())
            .await
            .is_err(),
        "the default subscription got traffic"
    );
}

#[tokio::test]
async fn mode_changes_and_applies_say_what_and_who() {
    use rivulet_control::types::HistorySource;
    let f = start_listening(&config()).await;
    let mut events = f.engine.events().subscribe(&[]);
    f.engine.set_mode("rule").await.unwrap();
    let request = Request::ModeSet(rivulet_control::types::Mode {
        account: None,
        mode: "global".into(),
        actor: Some("phone".into()),
    });
    call(&f, request).await;
    let Event::ModeChanged(m) = next(&mut events).await.event else {
        panic!("expected mode_changed")
    };
    assert_eq!((m.previous.as_str(), m.mode.as_str()), ("rule", "global"));
    assert_eq!(m.actor.as_deref(), Some("phone"));
    let mut changed: serde_json::Value = serde_json::from_str(&config()).unwrap();
    changed["nodes"][0]["rev"] = json!(2);
    let applied = f.apply(&changed.to_string(), None).await.unwrap();
    let Event::ConfigApplied(c) = next(&mut events).await.event else {
        panic!("expected config_applied")
    };
    assert_eq!(c.generation, applied);
    assert_eq!(c.source, Some(HistorySource::Apply));
    assert_eq!(c.actor.as_deref(), Some("test"));
    f.engine.rollback(1, None, None).await.unwrap();
    let c = loop {
        if let Event::ConfigApplied(c) = next(&mut events).await.event {
            break c;
        }
    };
    assert_eq!(c.source, Some(HistorySource::Rollback));
    assert_eq!(c.actor.as_deref(), Some("rollback to 1"));
}

#[tokio::test]
async fn daemon_info_reports_the_build() {
    let f = start_listening(&config()).await;
    let Reply::DaemonInfoMethod(info) =
        call(&f, Request::DaemonInfoMethod(Default::default())).await
    else {
        unreachable!()
    };
    assert_eq!(info.build, info.version, "the engine's version by default");
    let f = start_with_listener(&config(), |o| o.build = "1.2.3+abc.dirty".into()).await;
    let Reply::DaemonInfoMethod(info) =
        call(&f, Request::DaemonInfoMethod(Default::default())).await
    else {
        unreachable!()
    };
    assert_eq!(info.build, "1.2.3+abc.dirty");
}
