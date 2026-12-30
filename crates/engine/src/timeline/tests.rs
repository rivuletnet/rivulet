use super::*;
use serde_json::json;

/// A closed flow that ended at `ended_ms`, its route padded to `pad`
/// bytes.
fn flow(id: u64, ended_ms: u64, pad: usize) -> Flow {
    serde_json::from_value(json!({
        "id": id, "generation": 1, "inbound": "in", "source": "127.0.0.1:1",
        "destination": "192.0.2.1:443", "network": "tcp", "domain": "a.test",
        "route": {"outbound": "direct", "reason": "x".repeat(pad), "selectors": []},
        "state": "closed", "started_ms": ended_ms.saturating_sub(10), "ended_ms": ended_ms,
        "end": {"reason": "completed"},
    }))
    .unwrap()
}

fn ids(lines: &[Line]) -> Vec<u64> {
    lines
        .iter()
        .filter_map(|l| match l {
            Line::Flow { flow, .. } => Some(flow.id),
            Line::Event(_) | Line::Session { .. } => None,
        })
        .collect()
}

fn saved(dir: &Path) -> Vec<u64> {
    slots(&dir.join(DIR))
}

/// An hour of intervals from a round time.
const T0: u64 = 1_800_000_000_000 - 1_800_000_000_000 % SLOT_MS;

fn loop_warning(transport: &str) -> Event {
    Event::SystemProblem(rivulet_control::SystemProblem::RoutingLoop {
        inbound: "utun".to_owned(),
        network: transport.to_owned(),
        source: "192.0.2.15:52344".to_owned(),
        destination: "198.51.100.10:443".to_owned(),
    })
}

#[tokio::test]
async fn incidents_outlive_raw_events_and_survive_a_handover_without_addresses() {
    use rivulet_control::types::{IncidentAction, IncidentRecovery, InsightIncidentsQuery};
    let dir = tempfile::tempdir().unwrap();
    let a = Timeline::new(dir.path(), false);
    let b = Timeline::new(dir.path(), true);
    let all = InsightIncidentsQuery::default();
    for ms in [0, 5_000, 57_000] {
        a.event(T0 + ms, Some("wifi"), &loop_warning("TCP"));
    }
    // No full raw batch or subscriber is needed to wake the background writer.
    tokio::time::timeout(std::time::Duration::from_secs(1), a.wanted())
        .await
        .unwrap();
    a.flush(T0 + 58_000).unwrap();
    assert!(saved(dir.path()).is_empty());
    let file = dir.path().join(DIR).join("incidents-v1.json");
    let json = std::fs::read_to_string(&file).unwrap();
    for secret in ["192.0.2.15", "198.51.100.10", "source", "destination"] {
        assert!(!json.contains(secret));
    }
    a.detach(T0 + 58_000).unwrap();
    a.event(T0 + 59_000, Some("wifi"), &loop_warning("TCP"));
    assert!(b.attach().is_none());
    b.event(T0 + 60_000, Some("wifi"), &loop_warning("UDP"));
    b.event(T0 + 61_000, Some("cell"), &loop_warning("TCP"));
    b.event(T0 + 118_000, Some("wifi"), &loop_warning("TCP"));
    let day = 24 * KEEP_MS;
    b.close(T0 + day).unwrap();
    let c = Timeline::new(dir.path(), false);
    assert!(c.read(T0, T0 + day).0.is_empty());
    let records = c.incidents(&all, T0 + day);
    assert_eq!(records.routing_loops.len(), 4);
    let first = &records.routing_loops[3];
    assert_eq!(
        (first.first_ms, first.last_ms, first.alerts),
        (T0, T0 + 57_000, 3)
    );
    assert_eq!(first.action, IncidentAction::Dropped);
    assert_eq!(first.recovery, IncidentRecovery::Unconfirmed);
    let wifi = InsightIncidentsQuery {
        since_ms: Some(T0 + 60_000),
        network: Some("wifi".into()),
    };
    let selected = c.incidents(&wifi, T0 + day);
    assert_eq!(selected.routing_loops.len(), 2);
    assert_eq!(selected.routing_loops[0].last_ms, T0 + 118_000);
    assert_eq!(selected.routing_loops[1].transport, "UDP");
    let after = T0 + 7 * day + 118_001;
    assert!(c.incidents(&all, after).routing_loops.is_empty());
    c.flush(after).unwrap();
    assert!(!std::fs::read_to_string(&file).unwrap().contains("wifi"));
}

#[test]
fn incident_capacity_is_visible_and_failed_writes_are_retried() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    for n in 0..257 {
        t.event(T0 + n, Some(&n.to_string()), &loop_warning("UDP"));
    }
    // Evicting a late arrival must not hide the gap at T0 after a restart.
    t.event(T0 - 1, Some("delayed"), &loop_warning("UDP"));
    let now = T0 + 300;
    let file = dir.path().join(DIR);
    std::fs::write(&file, "not a directory").unwrap();
    assert!(t.flush(now).is_err());
    std::fs::remove_file(&file).unwrap();
    t.flush(now).unwrap();
    let read = Timeline::new(dir.path(), false);
    let range = rivulet_control::types::InsightIncidentsQuery {
        since_ms: Some(T0),
        network: None,
    };
    let result = read.incidents(&range, now);
    assert!(result.truncated);
    assert_eq!(result.routing_loops.len(), 256);
    assert_eq!(result.routing_loops.last().unwrap().first_ms, T0 + 1);
    let recent = rivulet_control::types::InsightIncidentsQuery {
        since_ms: Some(T0 + 1),
        network: None,
    };
    assert!(!read.incidents(&recent, now).truncated);
}

#[tokio::test]
async fn incidents_are_available_via_control_without_opening_a_stream() {
    use rivulet_control::{
        Handler,
        methods::{Reply, Request},
    };
    let dir = tempfile::tempdir().unwrap();
    let mut options = crate::EngineOptions::new(dir.path(), dir.path().join("cache"));
    options.clock = Some(crate::Clock(std::sync::Arc::new(|| T0)));
    let engine = crate::Engine::start(
        crate::Registry::new(),
        options,
        r#"{"nodes":[{"type":"direct","name":"a"}],"final":"a"}"#,
    )
    .await
    .unwrap();
    engine.inner.publish(loop_warning("ICMP"));
    let Reply::InsightIncidentsMethod(answer) = engine
        .handle(Request::InsightIncidentsMethod(Default::default()))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(answer.routing_loops.len(), 1);
    assert_eq!(answer.routing_loops[0].transport, "ICMP");
    assert_eq!(answer.routing_loops[0].last_ms, T0);
    engine.shutdown();
}

#[test]
fn batches_go_to_the_writer_when_full_or_the_interval_changes() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    // Nothing is handed over below a batch.
    t.flow(&flow(1, T0 + 1, 100), &["proxy".into()]);
    t.flush(T0 + 2).unwrap();
    assert!(saved(dir.path()).is_empty());
    // A full batch is.
    let mut id = 2;
    while t.state.lock().unwrap().unsaved.is_empty() {
        t.flow(&flow(id, T0 + id, 1000), &[]);
        id += 1;
    }
    t.flush(T0 + id).unwrap();
    assert_eq!(saved(dir.path()), vec![T0]);
    // The next interval's first line hands over the rest of this one.
    t.flow(&flow(1000, T0 + 10, 100), &[]);
    t.event(
        T0 + SLOT_MS + 1,
        Some("net"),
        &Event::RuleSetUpdated("w".into()),
    );
    t.flush(T0 + SLOT_MS + 2).unwrap();
    assert_eq!(saved(dir.path()), vec![T0]);
    let (lines, warnings) = t.read(T0, T0 + 2 * SLOT_MS);
    assert!(warnings.is_empty());
    let mut expected: Vec<u64> = (1..id).collect();
    expected.push(1000);
    expected.sort_by_key(|i| if *i == 1000 { T0 + 10 } else { T0 + i });
    assert_eq!(ids(&lines), expected);
    // The event is still in memory, and read from there.
    let Line::Event(entry) = lines.last().unwrap() else {
        panic!("the event is last")
    };
    assert_eq!(entry.network_id.as_deref(), Some("net"));
    assert!(matches!(&entry.event, Event::RuleSetUpdated(w) if w == "w"));
    // The routing tags come back with the flow.
    let Line::Flow { tags, .. } = &lines[0] else {
        panic!("a flow is first")
    };
    assert_eq!(tags, &["proxy".to_owned()]);
}

#[test]
fn files_older_than_an_hour_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    for i in 0..14 {
        t.flow(&flow(i, T0 + i * SLOT_MS, 10), &[]);
        t.flush(T0 + i * SLOT_MS).unwrap();
    }
    t.close(T0 + 13 * SLOT_MS).unwrap();
    // The interval that ended an hour ago or earlier is gone.
    let kept = saved(dir.path());
    assert_eq!(kept.first(), Some(&(T0 + SLOT_MS)));
    assert_eq!(kept.len(), 13);
    // A clock that went back leaves files ahead: those go too.
    t.flush(T0).unwrap();
    assert_eq!(saved(dir.path()), vec![T0 + SLOT_MS]);
}

#[test]
fn a_shutdown_saves_everything_and_a_detached_one_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    t.flow(&flow(1, T0 + 1, 10), &[]);
    t.detach(T0 + 2).unwrap();
    t.flow(&flow(2, T0 + 3, 10), &[]);
    t.close(T0 + 4).unwrap();
    let again = Timeline::new(dir.path(), true);
    assert_eq!(ids(&again.read(T0, T0 + SLOT_MS).0), vec![1]);
    // Detached at the start for a handover, until attached.
    again.flow(&flow(3, T0 + 5, 10), &[]);
    assert!(again.attach().is_none());
    again.flow(&flow(4, T0 + 6, 10), &[]);
    again.close(T0 + 7).unwrap();
    assert_eq!(ids(&again.read(T0, T0 + SLOT_MS).0), vec![1, 4]);
}

#[test]
fn reads_keep_to_the_range() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    for i in 0..6 {
        t.flow(&flow(i, T0 + i * 100_000, 10), &[]);
    }
    t.close(T0 + SLOT_MS).unwrap();
    assert_eq!(ids(&t.read(T0 + 100_000, T0 + 400_000).0), vec![1, 2, 3]);
}

#[test]
fn files_of_another_format_are_discarded_and_lines_skipped_alone() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    t.flow(&flow(1, T0 + 1, 10), &[]);
    t.flow(&flow(2, T0 + SLOT_MS + 1, 10), &[]);
    t.flow(&flow(3, T0 + 2 * SLOT_MS + 1, 10), &[]);
    t.close(T0 + 2 * SLOT_MS + 2).unwrap();
    let path = |slot: u64| file(&dir.path().join(DIR), slot);
    // Another version.
    std::fs::write(path(T0), b"{\"rivulet_timeline\":99}\n").unwrap();
    // An event of a kind this build no longer has, and a line that does
    // not decode, before a flow: only they are skipped.
    let old = std::fs::read(path(T0 + SLOT_MS)).unwrap();
    let body = old.iter().position(|b| *b == b'\n').unwrap() + 1;
    let gone = json!({"event": {"at_ms": T0 + SLOT_MS, "event": {"kind": "warning", "data": {"message": "old"}}}});
    let middle = [
        &old[..body],
        format!("{gone}\n{{\"flow\":1}}\n").as_bytes(),
        &old[body..],
    ]
    .concat();
    std::fs::write(path(T0 + SLOT_MS), &middle).unwrap();
    // A torn last line, as a crash in an append leaves.
    let mut last = std::fs::read(path(T0 + 2 * SLOT_MS)).unwrap();
    last.extend_from_slice(b"{\"flow\":{\"id\":");
    std::fs::write(path(T0 + 2 * SLOT_MS), &last).unwrap();
    let (lines, warnings) = t.read(T0, T0 + 3 * SLOT_MS);
    assert_eq!(ids(&lines), vec![2, 3]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(saved(dir.path()), vec![T0 + SLOT_MS, T0 + 2 * SLOT_MS]);
    // Read again: nothing more to warn of.
    assert!(t.read(T0, T0 + 3 * SLOT_MS).1.is_empty());
    // A later append must not become part of the torn line.
    t.flow(&flow(99, T0 + 2 * SLOT_MS + 2, 10), &[]);
    t.close(T0 + 2 * SLOT_MS + 3).unwrap();
    assert_eq!(ids(&t.read(T0, T0 + 3 * SLOT_MS).0), [2, 3, 99]);
    // Writing to a file of another version starts it again.
    std::fs::write(path(T0 + 2 * SLOT_MS), b"garbage\n").unwrap();
    t.flow(&flow(4, T0 + 2 * SLOT_MS + 3, 10), &[]);
    t.close(T0 + 2 * SLOT_MS + 4).unwrap();
    let (lines, warnings) = t.read(T0, T0 + 3 * SLOT_MS);
    assert_eq!((ids(&lines), warnings.len()), (vec![2, 4], 0));
}

#[test]
fn a_writer_that_falls_behind_loses_the_oldest_batches() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    for i in 0..(UNSAVED_BATCHES as u64 + 2) {
        t.flow(&flow(i, T0 + i * SLOT_MS, 10), &[]);
    }
    assert_eq!(t.state.lock().unwrap().unsaved.len(), UNSAVED_BATCHES);
    let error = t.flush(T0 + 6 * SLOT_MS).unwrap_err();
    assert!(error.to_string().contains("dropped 1 batches"), "{error}");
}

#[test]
fn occasional_events_are_kept_and_streams_are_not() {
    assert!(kept(&Event::StateProblem(
        rivulet_control::StateProblem::not_saved(rivulet_control::StateStore::Timeline)
    )));
    assert!(!kept(&Event::ProfileListChanged(
        rivulet_control::types::Empty {}
    )));
    // Nothing is taken over on standby, whatever is asked for otherwise.
    let capture = |standby: bool| {
        Event::CaptureChanged(
            serde_json::from_value(serde_json::json!({
                "external": true,
                "status": {
                    "platform_controlled": false, "standby": standby,
                    "desired": {"system_proxy": true, "tun": false},
                    "actual": {"system_proxy": false, "tun": false},
                },
            }))
            .unwrap(),
        )
    };
    assert!(kept(&capture(false)) && !kept(&capture(true)));
}

#[test]
fn old_wakes_do_not_hide_a_real_network_change_after_an_upgrade() {
    use rivulet_control::types::{NetworkChangeKind, NetworkChanged, ResumeSource, SystemResume};

    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    let wake = Event::SystemResumed(SystemResume {
        slept_ms: 42_000,
        short_sleeps: 3,
        detected_by: ResumeSource::Notification,
    });
    assert!(!kept(&wake));
    // Bypass the publisher's filter to emulate an older file.
    t.event(T0, Some("home"), &wake);
    let offline = Event::NetworkChanged(NetworkChanged {
        previous: Some("home".into()),
        network: None,
        change: NetworkChangeKind::Resumed,
    });
    t.event(T0 + 1, None, &offline);
    t.event(T0 + 2, None, &wake);
    t.close(T0 + 3).unwrap();
    let again = Timeline::new(dir.path(), false);
    let (lines, warnings) = again.read(T0, T0 + SLOT_MS);
    assert!(warnings.is_empty());
    let [Line::Event(entry)] = &lines[..] else {
        panic!("expected only the network change: {lines:?}");
    };
    assert!(matches!(&entry.event, Event::NetworkChanged(change)
        if change.change == NetworkChangeKind::Resumed && change.network.is_none()));
}

#[test]
fn mixed_version_flows_preserve_the_original_host_and_isolate_old_names() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    let mut old = flow(1, T0 + 1, 10);
    old.service = Some("chatgpt".into());
    old.domain = Some("chatgpt.com".into());
    t.add(T0 + 1, &json!({"flow":{"flow":old}}), false);
    let mut new = flow(2, T0 + 2, 10);
    new.service = Some("chatgpt".into());
    new.domain = Some("ws.chatgpt.com".into());
    t.add(T0 + 2, &json!({"flow":{"flow":new,"atlas":true}}), false);
    for persisted in [false, true] {
        if persisted {
            t.close(T0 + 3).unwrap();
        }
        let lines = t.read(T0, T0 + 4).0;
        let [Line::Flow { flow: a, .. }, Line::Flow { flow: b, .. }] = &lines[..] else {
            panic!()
        };
        assert_eq!(a.service.as_deref(), Some("chatgpt"));
        assert_eq!(a.domain, old.domain);
        assert_eq!(b.service.as_deref(), Some("atlas:chatgpt"));
        assert_eq!(b.domain, new.domain);
    }
}

#[test]
fn old_findings_point_to_the_same_legacy_subject_as_their_flows() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    let finding = serde_json::from_value(json!({
        "network": "net", "states": ["slower"], "since_ms": T0, "window_start_ms": T0,
        "cause": {"kind": "service", "service": "google"},
        "evidence": [{"key": {"network": "net", "kind": "service", "name": "google"},
            "states": ["slower"], "since_ms": T0, "flows": 10, "failure_rate": 0.0, "reference": "none"}],
    })).unwrap();
    let event = Event::InsightFindingStarted(finding);
    let old = Line::Event(Box::new(TimelineEntry {
        actor: None,
        account: None,
        from_device: None,
        at_ms: T0,
        network_id: None,
        event: event.clone(),
        level: None,
        ended_ms: None,
        ended: None,
    }));
    t.add(T0, &old, false);
    let mut product = event;
    let Event::InsightFindingStarted(f) = &mut product else {
        unreachable!()
    };
    f.cause.as_mut().unwrap().service = Some("atlas:google".into());
    f.evidence[0].key.name = Some("atlas:google".into());
    t.event(T0 + 1, Some("net"), &product);
    t.close(T0 + 2).unwrap();
    let lines = t.read(T0, T0 + 2).0;
    assert_eq!(lines.len(), 2, "{lines:?}");
    for (line, expected) in lines.iter().zip(["google", "atlas:google"]) {
        let Line::Event(e) = line else { panic!() };
        let Event::InsightFindingStarted(f) = &e.event else {
            panic!()
        };
        assert_eq!(f.cause.as_ref().unwrap().service.as_deref(), Some(expected));
        assert_eq!(f.evidence[0].key.name.as_deref(), Some(expected));
    }
}

#[tokio::test]
async fn timeline_links_only_unambiguous_historical_services() {
    use rivulet_control::{
        Handler,
        methods::{Reply, Request},
        types::InsightFinding,
    };

    let dir = tempfile::tempdir().unwrap();
    let mut options = crate::EngineOptions::new(dir.path(), dir.path().join("cache"));
    options.clock = Some(crate::Clock(std::sync::Arc::new(|| T0 + 10)));
    let engine = crate::Engine::start(
        crate::Registry::new(),
        options,
        r#"{"nodes":[{"type":"direct","name":"a"}],"final":"a"}"#,
    )
    .await
    .unwrap();
    let name = "example.com";
    let cases = [
        (vec!["service"], "service:example.com"),
        (vec!["domain"], name),
        (vec!["service", "domain"], name),
        (vec![], name),
    ];
    for (i, (kinds, _)) in cases.iter().enumerate() {
        let evidence: Vec<_> = kinds.iter().map(|kind| json!({
            "key": {"network": "net", "kind": kind, "name": name},
            "states": ["slower"], "since_ms": T0, "flows": 10, "failure_rate": 0.0, "reference": "none"
        })).collect();
        let finding: InsightFinding = serde_json::from_value(json!({
            "network": "net", "states": ["slower"], "since_ms": T0, "window_start_ms": T0,
            "cause": {"kind": "service", "service": name}, "evidence": evidence,
        }))
        .unwrap();
        for event in [
            Event::InsightFindingStarted(finding.clone()),
            Event::InsightFindingEnded(finding),
        ] {
            engine
                .inner
                .timeline
                .event(T0 + i as u64, Some("net"), &event);
        }
    }
    engine.inner.timeline.close(T0 + 10).unwrap();
    let request = Request::InsightTimelineMethod(rivulet_control::types::InsightTimelineQuery {
        network: Some("net".into()),
        ..Default::default()
    });
    let Reply::InsightTimelineMethod(timeline) = engine.handle(request).await.unwrap() else {
        panic!()
    };
    assert_eq!(timeline.entries.len(), cases.len() * 2);
    for entry in timeline.entries {
        let (Event::InsightFindingStarted(f) | Event::InsightFindingEnded(f)) = entry.event else {
            panic!()
        };
        let (kinds, cause) = &cases[(entry.at_ms - T0) as usize];
        assert_eq!(f.cause.unwrap().service.as_deref(), Some(*cause));
        assert_eq!(f.evidence.len(), kinds.len());
        for (e, kind) in f.evidence.iter().zip(kinds) {
            let expected = if *kind == "service" {
                "service:example.com"
            } else {
                name
            };
            assert_eq!(e.key.name.as_deref(), Some(expected));
        }
    }
    engine.shutdown();
}

#[test]
fn the_kernels_own_flows_are_kept_apart_and_only_the_latest() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false).with_rivulet_cap(3);
    let kernel = |id: u64, ended: u64| {
        let mut f = flow(id, ended, 10);
        f.origin = Some(rivulet_control::types::FlowOrigin {
            kind: rivulet_control::types::FlowOriginKind::Rivulet,
            key: "endpoints".into(),
            name: None,
        });
        f
    };
    let mut id = 0;
    for slot in 0..3 {
        for _ in 0..2 {
            id += 1;
            t.flow(&kernel(id, T0 + slot * SLOT_MS + id), &[]);
        }
        t.flow(&flow(100 + slot, T0 + slot * SLOT_MS + 50, 10), &[]);
        t.close(T0 + slot * SLOT_MS + 60).unwrap();
    }
    // The applications' files are as before; the kernel's are apart, and
    // the oldest of them went once the newer ones held three flows.
    assert_eq!(saved(dir.path()), vec![T0, T0 + SLOT_MS, T0 + 2 * SLOT_MS]);
    assert_eq!(
        slots(&dir.path().join(DIR).join(RIVULET_DIR)),
        vec![T0 + SLOT_MS, T0 + 2 * SLOT_MS]
    );
    let (lines, warnings) = t.read(T0, T0 + 3 * SLOT_MS);
    assert!(warnings.is_empty());
    let mut read = ids(&lines);
    read.sort_unstable();
    assert_eq!(read, vec![3, 4, 5, 6, 100, 101, 102]);
    // A new process counts what is on disk before it adds.
    let again = Timeline::new(dir.path(), false).with_rivulet_cap(3);
    again.flow(&kernel(7, T0 + 3 * SLOT_MS + 1), &[]);
    again.close(T0 + 3 * SLOT_MS + 2).unwrap();
    assert_eq!(
        slots(&dir.path().join(DIR).join(RIVULET_DIR)),
        vec![T0 + 2 * SLOT_MS, T0 + 3 * SLOT_MS]
    );
}

#[test]
fn a_conclusion_is_one_row() {
    use rivulet_control::types::{Conclusion, ConclusionEnd, ConclusionEnded, ConclusionLevel};
    let conclusion = |level: &str| -> Conclusion {
        serde_json::from_value(json!({"key": "ipv6_unreachable:network:n",
            "kind": "ipv6_unreachable", "object": {"kind": "network", "name": "n"},
            "level": level, "scope": "local_network",
            "evidence": {"count": 2, "first_ms": 1, "last_ms": 2},
            "text": "conclusion.ipv6_unreachable", "since_ms": 1}))
        .unwrap()
    };
    let entry = |at_ms, event| TimelineEntry {
        actor: None,
        account: None,
        from_device: None,
        at_ms,
        network_id: Some("n".into()),
        event,
        level: None,
        ended_ms: None,
        ended: None,
    };
    let ended = |at_ms| {
        entry(
            at_ms,
            Event::ConclusionEnded(ConclusionEnded {
                conclusion: conclusion("tells_why"),
                ended: ConclusionEnd::Left,
                ended_ms: at_ms,
            }),
        )
    };
    const C: u64 = crate::conclusions::COOLDOWN_MS;
    let rows = rows(vec![
        // One that started before the range ends in it.
        ended(5),
        entry(C + 10, Event::ConclusionStarted(conclusion("handled"))),
        entry(C + 20, Event::ConclusionUpdated(conclusion("tells_why"))),
        ended(C + 30),
        // Again within the cooldown: the same row goes on.
        entry(C + 40, Event::ConclusionStarted(conclusion("tells_why"))),
        ended(C + 50),
        // Long after: a row of its own.
        entry(2 * C + 60, Event::ConclusionStarted(conclusion("handled"))),
    ]);
    assert_eq!(rows.len(), 3, "{rows:#?}");
    assert!(matches!(rows[0].event, Event::ConclusionEnded(_)));
    assert_eq!(rows[0].ended_ms, Some(5));
    assert_eq!(rows[1].at_ms, C + 10);
    assert_eq!(rows[1].level, Some(ConclusionLevel::TellsWhy));
    assert_eq!(
        (rows[1].ended_ms, rows[1].ended),
        (Some(C + 50), Some(ConclusionEnd::Left))
    );
    assert!(matches!(rows[1].event, Event::ConclusionStarted(_)));
    assert_eq!(rows[2].ended_ms, None);
}

#[test]
fn review_separates_temporal_neighbors_from_a_session_and_keeps_only_counts() {
    use rivulet_control::types::{
        FlowSessionKey, InsightReviewQuery, NetworkChangeKind, NetworkChanged,
    };
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    let first = T0 + 9_995;
    let session = FlowSessionKey {
        id: 141,
        established_ms: T0,
    };
    for n in (0..27).rev() {
        let mut f = flow(n, first + n / 2, 0);
        f.end.as_mut().unwrap().reason = rivulet_control::FlowEndReason::Error;
        f.timing = Some(serde_json::from_value(json!({"failed_stage": "transfer"})).unwrap());
        if n != 26 {
            f.detail = Some(
                serde_json::from_value(
                    json!({"session":{"id":141,"established_ms":T0,"flows":n+1}}),
                )
                .unwrap(),
            );
        }
        t.flow(&f, &[]);
    }
    for (id, key, start) in [(28, 141, T0 + 1), (29, 157, first + 100)] {
        let mut f = flow(id, first + 500, 0);
        f.detail = Some(
            serde_json::from_value(json!({"session":{"id":key,"established_ms":start,"flows":1}}))
                .unwrap(),
        );
        f.timing = Some(serde_json::from_value(json!({"first_download_ms": 2.5})).unwrap());
        t.flow(&f, &[]);
    }
    let mut other = flow(30, first + 30, 0);
    other.route.outbound = "elsewhere".into();
    // Its application broke it off, which is no failure.
    other.end.as_mut().unwrap().reason = rivulet_control::FlowEndReason::Error;
    t.flow(&other, &[]);
    t.event(
        first - 30,
        None,
        &Event::NetworkChanged(NetworkChanged {
            change: NetworkChangeKind::Interface,
            network: None,
            previous: Some("wifi".into()),
        }),
    );
    let now = first + 6_000;
    let (result, warnings) = t.review(InsightReviewQuery::default(), now);
    assert!(warnings.is_empty() && !result.partial);
    assert_eq!(
        (result.closed, result.failed, result.burst_count),
        (30, 27, 1)
    );
    let b = &result.bursts[0];
    assert_eq!((b.last_ms - b.first_ms, b.linked, b.unlinked), (13, 26, 1));
    assert_eq!(b.session, Some(session));
    assert_eq!(b.changes.len(), 1);
    assert_eq!(
        b.peers.iter().map(|p| p.closed).collect::<Vec<_>>(),
        [26, 2, 1, 1]
    );
    assert_eq!((b.peers[1].completed, b.peers[1].downloaded), (2, 2));
    assert_eq!(b.next_download.as_ref().unwrap().id, 29);
    assert!(b.signals.is_empty());
    t.detach(now).unwrap();
    let stored = std::fs::read_to_string(dir.path().join(DIR).join("incidents-v1.json")).unwrap();
    for private in ["a.test", "192.0.2.1", "direct", "wifi"] {
        assert!(!stored.contains(private));
    }
    let fresh = Timeline::new(dir.path(), false);
    let (history, _) = fresh.review(Default::default(), now + KEEP_MS);
    assert_eq!(history.closed, 0);
    assert_eq!(history.history.len(), 1);
    assert_eq!(history.history[0].failed, 26);
    assert_eq!(history.history[0].session, session);
    let after = now + 7 * 24 * KEEP_MS;
    assert!(fresh.review(Default::default(), after).0.history.is_empty());
}

#[test]
fn review_bounds_both_dense_clusters_and_the_long_tail() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    for n in 0..300 {
        let mut f = flow(n, T0 + n * 2_000, 0);
        f.end.as_mut().unwrap().reason = rivulet_control::FlowEndReason::Error;
        f.timing = Some(serde_json::from_value(json!({"failed_stage": "transfer"})).unwrap());
        f.detail = Some(
            serde_json::from_value(json!({"session":{"id":n,"established_ms":T0,"flows":1}}))
                .unwrap(),
        );
        t.flow(&f, &[]);
        if n % 40 == 0 {
            t.flush(T0 + n * 2_000).unwrap();
        }
    }
    let now = T0 + 610_000;
    let r = t.review(Default::default(), now).0;
    assert!(r.history_truncated);
    assert_eq!(
        (r.burst_count, r.bursts.len(), r.history.len()),
        (300, 16, 256)
    );
    let end = r.bursts.last().unwrap().first_ms;
    let q = rivulet_control::types::InsightReviewQuery {
        since_ms: Some(T0),
        until_ms: Some(end),
    };
    let older = t.review(q, now).0;
    assert_eq!(older.burst_count, 284);
    assert!(older.bursts.iter().all(|b| b.last_ms < end));
}

#[test]
fn a_paused_reader_pins_prefixes_and_batches_without_delaying_the_writer() {
    use std::{sync::mpsc, thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    let next = T0 + SLOT_MS;
    t.flow(&flow(1, T0, 1), &[]);
    t.flow(&flow(2, next, 1), &[]);
    t.close(next).unwrap();
    t.flow(&flow(3, next, BATCH_BYTES), &[]);
    t.flow(&flow(4, next, 1), &[]);
    thread::scope(|scope| {
        let (ready, start) = mpsc::channel();
        let (done, resume) = mpsc::channel();
        let timeline = &t;
        let reader = scope.spawn(move || {
            let mut seen = Vec::new();
            let warnings = timeline.visit(T0, u64::MAX, &mut |line| {
                if seen.is_empty() {
                    ready.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                seen.push(line);
            });
            assert!(warnings.is_empty());
            ids(&seen)
        });
        start.recv().unwrap();
        // Remove the first file, append to the second, and drain more
        // batches than could wait for this reader.
        for id in 5..=9 {
            t.flow(&flow(id, next, BATCH_BYTES), &[]);
            t.flush(next + KEEP_MS).unwrap();
        }
        assert_eq!(t.state.lock().unwrap().dropped, 0);
        t.detach(next + KEEP_MS).unwrap();
        let owner = Timeline::new(dir.path(), false);
        owner.flow(&flow(10, next, 1), &[]);
        owner.detach(next + KEEP_MS).unwrap();
        assert!(t.attach().is_none());
        done.send(()).unwrap();
        assert_eq!(reader.join().unwrap(), [1, 2, 3, 4]);
    });
    assert_eq!(ids(&t.read(T0, u64::MAX).0), (2..=10).collect::<Vec<_>>());
}

#[test]
fn an_old_reader_cannot_remove_a_repaired_or_handed_over_file() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    let next = T0 + SLOT_MS;
    t.flow(&flow(1, T0, 1), &[]);
    t.close(T0).unwrap();
    let path = file(&t.dir, next);
    std::fs::write(&path, b"wrong version\n").unwrap();
    let warnings = t.visit(T0, u64::MAX, &mut |_| {
        t.flow(&flow(2, next, 1), &[]);
        t.close(next).unwrap();
    });
    assert_eq!(warnings.len(), 1);
    assert_eq!(ids(&t.read(T0, u64::MAX).0), [1, 2]);
    std::fs::write(&path, b"another version\n").unwrap();
    let warnings = t.visit(T0, u64::MAX, &mut |_| t.detach(next).unwrap());
    assert_eq!(warnings.len(), 1);
    assert!(path.exists());
}

#[test]
fn handing_over_with_a_full_queue_preserves_both_tails() {
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    for rivulet in [false, true] {
        for id in 0..=UNSAVED_BATCHES {
            let pad = if id == UNSAVED_BATCHES {
                0
            } else {
                BATCH_BYTES
            };
            let flow = Box::new(flow(id as u64, T0, pad));
            t.add(
                T0,
                &Line::Flow {
                    flow,
                    tags: vec![],
                    atlas: false,
                },
                rivulet,
            );
        }
    }
    t.detach(T0).unwrap();
    let read = Timeline::new(dir.path(), false);
    let expected: Vec<_> = (0..=UNSAVED_BATCHES as u64)
        .cycle()
        .take(2 * (UNSAVED_BATCHES + 1))
        .collect();
    assert_eq!(ids(&read.read(T0, T0 + 1).0), expected);
}

#[test]
fn closed_pages_keep_visit_order_for_ties_and_decode_only_the_page_twice() {
    use rivulet_control::types::FlowPage;
    let dir = tempfile::tempdir().unwrap();
    let t = Timeline::new(dir.path(), false);
    for id in 0..120 {
        t.flow(&flow(id, T0 + id % 5, 10), &[format!("via-{}", id % 2)]);
        if id == 77 {
            t.close(T0 + 5).unwrap();
        }
    }
    t.event(T0, None, &Event::RuleSetUpdated("rule".into()));
    let mut page: FlowPage = serde_json::from_value(json!({
        "scope":"closed", "filter":{"outbound":"via-1"}, "limit":7
    }))
    .unwrap();
    let mut expected: Vec<_> = (0..120).filter(|id| id % 2 == 1 && id % 5 < 4).collect();
    expected.sort_by_key(|id| id % 5);
    expected.reverse();
    for (offset, limit) in [(0, 7), (7, 7), (41, 10), (0, 0), (u64::MAX, 1)] {
        page.offset = offset;
        page.limit = limit;
        DECODES.set(0);
        let (list, warnings) = t.closed_page(&page, T0, T0 + 4);
        assert!(warnings.is_empty());
        assert_eq!(list.total, expected.len() as u64);
        let want: Vec<_> = expected
            .iter()
            .copied()
            .skip(offset as usize)
            .take(limit as usize)
            .collect();
        assert_eq!(list.flows.iter().map(|f| f.id).collect::<Vec<_>>(), want);
        assert_eq!(DECODES.get(), 120 + want.len());
    }
}
