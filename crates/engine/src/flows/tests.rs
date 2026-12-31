use super::*;
use crate::{Engine, EngineOptions, Registry};
use rivulet_control::{
    FlowEndReason, Handler,
    methods::{Reply, Request},
    types::{FlowAxis, FlowGroupsQuery, FlowPage, FlowTargetKind},
};
use rivulet_core::addr::Target;
use serde_json::json;

fn route(outbound: &str) -> RouteInfo {
    RouteInfo {
        summary: RouteSummary {
            adaptations: Vec::new(),
            kernel: None,
            fact_keys: Vec::new(),
            outbound: outbound.into(),
            reason: "final".into(),
            selectors: Vec::new(),
        },
        chain: Vec::new(),
        selectors: Vec::new(),
        explain: None,
        resolution: None,
    }
}

/// A closed record of the kind `origin` (`app` or `rivulet`).
fn record(id: u64, origin: &str, ended_ms: u64) -> RecentFlow {
    let kernel = (origin == "rivulet")
        .then(|| json!({"key": "endpoints.ts.peer_route", "class": "peer_udp"}));
    RecentFlow {
        flow: serde_json::from_value(json!({
            "id": id, "generation": 1, "inbound": "in", "source": "127.0.0.1:1",
            "destination": "192.0.2.1:3478", "network": "udp",
            "origin": {"kind": origin, "key": if origin == "app" { "com.example.App" } else { "endpoints" }},
            "target": {"kind": "address", "key": "192.0.2.1", "host": "192.0.2.1"},
            "route": {"outbound": "direct", "reason": "x", "selectors": [], "kernel": kernel},
            "state": "closed", "started_ms": ended_ms - 1, "ended_ms": ended_ms,
            "end": {"reason": "completed"},
        }))
        .unwrap(),
        tags: Vec::new(),
        facts: None,
    }
}

/// The owner found after a refusal goes into its record while it is
/// kept; a record already pushed out is skipped.
#[test]
fn a_refusal_learns_its_owner_while_its_record_is_kept() {
    let recent = RecentFlows::new(1);
    recent.rejected(record(1, "app", 100));
    recent.rejected(record(2, "app", 101));
    let owner = || rivulet_route::ProcessIdentity {
        name: Some("curl".into()),
        path: Some("/usr/bin/curl".into()),
        pid: Some(7),
        uid: Some(1000),
        ..Default::default()
    };
    assert!(!recent.rejected_owner(1, &owner()));
    assert!(recent.rejected_owner(2, &owner()));
    let kept = recent.filtered(FlowScope::Rejected, &FlowFilter::default());
    let [flow] = &kept[..] else {
        panic!("{kept:?}")
    };
    assert_eq!(
        (flow.process.as_deref(), flow.app.as_deref()),
        (Some("curl"), Some("curl"))
    );
    let detail = flow.detail.as_ref().unwrap();
    assert_eq!((detail.pid, detail.uid), (Some(7), Some(1000)));
    assert_eq!(detail.process_path.as_deref(), Some("/usr/bin/curl"));
    let origin = flow.origin.as_ref().unwrap();
    assert_eq!(
        (origin.kind, origin.key.as_str()),
        (FlowOriginKind::App, "curl")
    );
}

#[test]
fn the_kernels_flows_cannot_push_the_applications_out() {
    let recent = RecentFlows::with_rivulet(3, 2, 0);
    for id in 1..=3 {
        recent.closed(record(id, "app", 100 + id));
    }
    // A burst of the kernel's own flows, as Tailscale's STUN probes make.
    for id in 10..300 {
        recent.closed(record(id, "rivulet", 200 + id));
    }
    let all = recent.filtered(FlowScope::Closed, &FlowFilter::default());
    let ids: Vec<u64> = all.iter().map(|f| f.id).collect();
    assert_eq!(ids, [299, 298, 3, 2, 1], "newest first, both kinds");
    // Every flow that ended after the latest one dropped is kept.
    assert_eq!(recent.closed_complete_after_ms(), 200 + 297);
    // A record of an older kernel without an origin is placed by its route.
    let mut old = record(400, "rivulet", 900);
    old.flow.origin = None;
    recent.closed(old);
    let kept = recent.filtered(FlowScope::Closed, &FlowFilter::default());
    assert!(kept.iter().any(|f| f.id == 1), "the applications' stay");
    assert!(!kept.iter().any(|f| f.id == 298));
}

async fn engine(dir: &std::path::Path, configure: impl FnOnce(&mut EngineOptions)) -> Engine {
    let mut options = EngineOptions::new(dir.join("state"), dir.join("cache"));
    configure(&mut options);
    Engine::start(
        Registry::new(),
        options,
        r#"{"nodes":[{"type":"direct","name":"a"}],"final":"a"}"#,
    )
    .await
    .unwrap()
}

/// An application flow of `bundle` to `destination`, closed.
fn app_flow(
    inner: &crate::engine::Inner,
    id: u64,
    bundle: &str,
    destination: &str,
    domain: Option<&str>,
) {
    let entry = Arc::new(
        FlowEntry::new(
            id,
            1,
            Tag::new("tun-in").unwrap(),
            "172.19.0.1:40000".parse().unwrap(),
            destination.into(),
            Network::Tcp,
            inner.env.root.child_token(),
            route("a"),
            FlowState::Established,
        )
        .with_ends((origin::Locality::Process, None, None))
        .with_domain(domain.map(|d| (DomainName::new(d).unwrap(), DomainSource::Sniff))),
    );
    entry.note_owner(Arc::new(ProcessIdentity {
        name: Some("Helper".into()),
        bundle: Some(bundle.into()),
        ..Default::default()
    }));
    inner.flows.insert(entry.clone());
    inner.finish_flow(&entry, FlowEndReason::Completed, None, None);
}

async fn list(engine: &Engine, filter: serde_json::Value) -> Vec<Flow> {
    let page: FlowPage =
        serde_json::from_value(json!({"scope": "closed", "limit": 10_000, "filter": filter}))
            .unwrap();
    let Reply::FlowsList(list) = engine.handle(Request::FlowsList(page)).await.unwrap() else {
        panic!()
    };
    list.flows
}

async fn groups(engine: &Engine, query: FlowGroupsQuery) -> rivulet_control::types::FlowGroups {
    let Reply::FlowsGroups(groups) = engine.handle(Request::FlowsGroups(query)).await.unwrap()
    else {
        panic!()
    };
    groups
}

#[tokio::test]
async fn an_ip_filter_keeps_the_whole_address_on_live_and_closed_flows() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path(), |_| {}).await;
    for (id, to) in [
        (1, "192.0.2.1:443"),
        (2, "10.0.2.1:80"),
        (3, "[2001:db8::1]:443"),
        (4, "[2001:db9::1]:443"),
    ] {
        app_flow(&engine.inner, id, "app", to, None);
    }
    for (address, id) in [("192.0.2.1", 1), ("10.0.2.1", 2), ("2001:0db8::1", 3)] {
        let matches = list(&engine, json!({"service":address})).await;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].id, id);
    }
    let live = entry(5);
    let filter = |ip: &str| FlowFilter {
        service: Some(ip.into()),
        ..Default::default()
    };
    assert!(live.matches(&filter("198.18.0.7")));
    assert!(!live.matches(&filter("10.18.0.7")));
}

#[tokio::test]
async fn stun_probes_are_the_kernels_and_groups_count_what_flows_list_lists() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path(), |o| {
        o.recent_flows = 4;
        o.recent_rivulet_flows = 3;
    })
    .await;
    let inner = &engine.inner;
    app_flow(
        inner,
        1,
        "com.google.Chrome",
        "camo.githubusercontent.com:443",
        Some("camo.githubusercontent.com"),
    );
    app_flow(
        inner,
        2,
        "com.google.Chrome",
        "raw.githubusercontent.com:443",
        Some("raw.githubusercontent.com"),
    );
    app_flow(inner, 3, "com.apple.Safari", "192.168.1.1:80", None);
    // Tailscale's STUN probes, through the endpoint's peer path.
    let stun = crate::kernel::PhysicalPath::new(&inner.env, &Tag::new("ts").unwrap(), true, None);
    for _ in 0..10 {
        let guard = stun
            .begin(
                &Target::Socket("192.0.2.9:3478".parse().unwrap()),
                Network::Udp,
                "STUN",
                false,
            )
            .unwrap();
        let open = inner.flows.all();
        let probe = open.iter().find(|f| f.inbound.as_str() == "ts").unwrap();
        assert_eq!(probe.origin().kind, FlowOriginKind::Rivulet);
        drop(guard);
    }
    let all = list(&engine, json!({})).await;
    assert_eq!(all.len(), 3 + 3, "three apps' and the latest three probes");
    for f in all.iter().filter(|f| f.inbound == "ts") {
        let origin = f.origin.as_ref().unwrap();
        assert_eq!(
            (origin.kind, origin.key.as_str()),
            (FlowOriginKind::Rivulet, "endpoints")
        );
        let target = f.target.as_ref().unwrap();
        assert_eq!(
            (target.kind, target.key.as_str()),
            (FlowTargetKind::Address, "192.0.2.9")
        );
    }
    let chrome = list(
        &engine,
        json!({"origin_kind": "app", "origin_key": "com.google.Chrome"}),
    )
    .await;
    assert_eq!(chrome.iter().map(|f| f.id).collect::<Vec<_>>(), [2, 1]);
    let site = list(&engine, json!({"target_key": "githubusercontent.com"})).await;
    assert_eq!(site.len(), 2);
    assert_eq!(list(&engine, json!({"target_key": "lan"})).await.len(), 1);

    // Each group counts what flows.list lists with its filter.
    let by_origin = groups(&engine, FlowGroupsQuery::default()).await;
    assert_eq!(by_origin.total, 3);
    for group in &by_origin.groups {
        let origin = group.origin.as_ref().unwrap();
        let listed = list(
            &engine,
            json!({"origin_kind": origin.kind, "origin_key": origin.key}),
        )
        .await;
        assert_eq!(group.flows, listed.len() as u64, "{origin:?}");
        let inner_total: u64 = group.groups.iter().map(|g| g.flows).sum();
        assert_eq!(inner_total, group.flows);
        for split in &group.groups {
            let target = split.target.as_ref().unwrap();
            assert!(target.host.is_none());
            let listed = list(
                &engine,
                json!({"origin_kind": origin.kind, "origin_key": origin.key, "target_key": target.key}),
            )
            .await;
            assert_eq!(split.flows, listed.len() as u64, "{origin:?} {target:?}");
        }
    }
    let by_target = groups(
        &engine,
        FlowGroupsQuery {
            by: FlowAxis::Target,
            exclude_rivulet: true,
            ..Default::default()
        },
    )
    .await;
    let keys: Vec<_> = by_target
        .groups
        .iter()
        .map(|g| g.target.as_ref().unwrap().key.as_str())
        .collect();
    assert_eq!(keys.len(), 2);
    assert!(keys.contains(&"githubusercontent.com") && keys.contains(&"lan"));
    let github = by_target
        .groups
        .iter()
        .find(|g| g.target.as_ref().unwrap().key == "githubusercontent.com")
        .unwrap();
    assert_eq!(github.flows, 2);
    assert_eq!(github.groups.len(), 1);
    assert_eq!(
        github.groups[0].origin.as_ref().unwrap().key,
        "com.google.Chrome"
    );
    engine.shutdown();
}

pub(super) fn entry(id: u64) -> Arc<FlowEntry> {
    Arc::new(
        FlowEntry::new(
            id,
            1,
            Tag::new("tun-in").unwrap(),
            "172.19.0.1:40000".parse().unwrap(),
            "198.18.0.7:443".into(),
            Network::Tcp,
            CancellationToken::new(),
            route("proxy"),
            FlowState::Established,
        )
        .with_ends((
            origin::Locality::Process,
            None,
            Some(detail::fakeip_query("198.18.0.7".parse().unwrap(), 1_000)),
        )),
    )
}

#[tokio::test]
async fn state_checks_each_flow_once_across_all_selectors() {
    use rivulet_control::types::{ConfigInput, Empty};

    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path(), |_| {}).await;
    let flows = &engine.inner.flows;
    let entries: Vec<_> = (1..=64).map(entry).collect();
    for flow in &entries {
        flows.insert(flow.clone());
    }
    let reads = || {
        entries
            .iter()
            .map(|f| f.instance_reads.swap(0, Ordering::Relaxed))
            .sum::<u64>()
    };
    let state = || engine.handle(Request::StateGet(Empty {}));
    state().await.unwrap();
    assert_eq!(reads(), 0, "no manual groups");
    let groups: Vec<_> = (0..16)
        .map(|n| json!({"name":format!("s{n}"),"members":["a"]}))
        .collect();
    let config = json!({
        "nodes":[{"type":"direct","name":"a"}], "groups":groups, "final":"a",
    });
    engine
        .apply(
            engine.generation(),
            &ConfigInput::Config(config.to_string()),
            None,
            None,
        )
        .await
        .unwrap();
    let snapshot = engine.snapshot();
    for flow in &entries {
        let tag = Tag::new(&format!("s{}", flow.id % 8)).unwrap();
        let chain = crate::dispatch::resolve_chain(&snapshot, &tag, None, false, false)
            .ok()
            .unwrap();
        flow.retain_instances(&chain.instances);
    }
    reads();
    let Reply::StateGet(status) = state().await.unwrap() else {
        panic!()
    };
    assert_eq!(reads(), 64);
    assert_eq!(status.groups.len(), 16);
    for (tag, group) in status.groups {
        let id = snapshot.routable(&Tag::new(&tag).unwrap()).unwrap().id;
        assert_eq!(
            group.in_use,
            !flows.select(|flow| flow.uses_instance(id)).is_empty()
        );
    }
    assert_eq!(reads(), 16 * 64);
    engine.shutdown();
}

#[test]
fn a_changed_route_keeps_all_used_tags_and_members() {
    let flow = entry(1);
    let group = Tag::new("group").unwrap();
    let first = Tag::new("a").unwrap();
    let second = Tag::new("b").unwrap();
    let via = |member: &Tag| {
        let mut info = route(member.as_str());
        info.chain = vec![group.clone(), member.clone()];
        info.selectors.push((group.clone(), member.clone()));
        info
    };
    flow.set_route(via(&first));
    flow.set_route(via(&first));
    {
        let routes = flow.route.lock().unwrap();
        assert!(routes.earlier_tags.is_empty());
        assert!(routes.earlier_choices.is_empty());
    }
    flow.set_route(via(&second));
    assert!(flow.uses_other_member(&group, &second));
    assert!(flow.uses_member(&group, &first));
    assert!(flow.uses_member(&group, &second));
    assert!(flow.matches(&FlowFilter {
        outbound: Some(first.to_string()),
        ..Default::default()
    }));
    flow.set_route(via(&first));
    let closed = flow.closed(
        TrafficBytes::default(),
        FlowEndInfo {
            reason: FlowEndReason::Completed,
            error: None,
            details: None,
        },
    );
    assert_eq!(closed.tags, ["a", "b", "group"]);
    assert_eq!(closed.flow.route.outbound, "a");
}

#[test]
fn a_flow_shows_what_was_reported_and_omits_the_rest() {
    use rivulet_core::flow::{LookupFacts, SessionFacts, TimingObserver};
    let bare = Arc::new(FlowEntry::new(
        1,
        1,
        Tag::new("socks-in").unwrap(),
        "127.0.0.1:1".parse().unwrap(),
        "192.0.2.1:80".into(),
        Network::Tcp,
        CancellationToken::new(),
        route("direct"),
        FlowState::Established,
    ));
    assert!(
        bare.to_wire().detail.is_none(),
        "nothing seen, nothing shown"
    );

    let e = entry(2);
    e.note_owner(Arc::new(ProcessIdentity {
        name: Some("curl".into()),
        path: Some("/usr/bin/curl".into()),
        pid: Some(4242),
        uid: Some(501),
        ..Default::default()
    }));
    e.first_upload(&crate::sniff::client_hello_handshake_record(
        "api.example.test",
    ));
    e.looked_up(LookupFacts {
        query_type: "A",
        server: Some(Tag::new("local").unwrap()),
        via: None,
        addresses: vec!["192.0.2.9".parse().unwrap()],
        ttl: Some(60),
        elapsed: std::time::Duration::from_micros(1_500),
        cached: true,
    });
    e.session(SessionFacts {
        id: 77,
        established_ms: 500,
        flows: 3,
        remote: Some("203.0.113.5:443".parse().unwrap()),
    });
    let detail = e.to_wire().detail.unwrap();
    assert_eq!((detail.pid, detail.uid), (Some(4242), Some(501)));
    assert_eq!(detail.process_path.as_deref(), Some("/usr/bin/curl"));
    assert_eq!(detail.remote.as_deref(), Some("203.0.113.5:443"));
    let handshake = detail.handshake.unwrap();
    assert_eq!(handshake.sni.as_deref(), Some("api.example.test"));
    let session = detail.session.unwrap();
    assert_eq!(
        (session.id, session.established_ms, session.flows),
        (77, 500, 3)
    );
    let dns = detail.dns.unwrap();
    let fakeip = dns.fakeip.unwrap();
    assert_eq!(
        (fakeip.queried_ms, fakeip.query_type.as_str()),
        (1_000, "A")
    );
    assert_eq!(dns.lookups.len(), 1);
    let lookup = &dns.lookups[0];
    assert_eq!(lookup.server.as_deref(), Some("local"));
    assert_eq!(lookup.addresses, ["192.0.2.9"]);
    assert_eq!((lookup.ttl, lookup.cached), (Some(60), true));
    assert!((lookup.elapsed_ms - 1.5).abs() < 1e-9);
    // No closer while active, and no curve before five seconds.
    assert!(detail.closed_by.is_none() && detail.rate.is_none());
}

#[test]
fn flows_on_one_session_share_its_number() {
    use rivulet_core::flow::{SessionFacts, TimingObserver};
    let id = rivulet_core::flow::next_session_id();
    let (a, b) = (entry(3), entry(4));
    for (flow, flows) in [(&a, 1), (&b, 2)] {
        flow.session(SessionFacts {
            id,
            established_ms: 9,
            flows,
            remote: None,
        });
    }
    let (a, b) = (
        a.to_wire().detail.unwrap().session.unwrap(),
        b.to_wire().detail.unwrap().session.unwrap(),
    );
    assert_eq!(a.id, b.id);
    assert_eq!((a.flows, b.flows), (1, 2));
    assert_ne!(rivulet_core::flow::next_session_id(), id);
}

#[test]
fn a_retry_does_not_inherit_the_failed_dials_session() {
    use rivulet_core::flow::{SessionFacts, TimingObserver};
    let flow = entry(1);
    flow.dial_stream(false, None);
    flow.reused(None);
    flow.session(SessionFacts {
        id: 8,
        established_ms: 10,
        flows: 1,
        remote: Some("192.0.2.1:443".parse().unwrap()),
    });
    assert!(flow.to_wire().timing.unwrap().reused);
    flow.dial_stream(true, None);
    let wire = flow.to_wire();
    let detail = wire.detail.unwrap();
    assert!(!wire.timing.unwrap().reused);
    assert!(detail.session.is_none() && detail.remote.is_none());
}

#[tokio::test]
async fn session_is_matched_before_paging_in_memory_and_on_the_timeline() {
    use rivulet_core::flow::{SessionFacts, TimingObserver};
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path(), |_| {}).await;
    let inner = &engine.inner;
    // Two members, a missing observation, a different session opened at
    // the same time and a number reused after restart.
    let entries = [entry(1), entry(2), entry(3), entry(4), entry(5)];
    for (flow, id, established_ms, flows) in [
        (&entries[0], 7, 90, 1),
        (&entries[1], 7, 90, 2),
        (&entries[3], 8, 90, 1),
        (&entries[4], 7, 99, 1),
    ] {
        flow.session(SessionFacts {
            id,
            established_ms,
            flows,
            remote: None,
        });
    }
    for flow in &entries {
        inner.flows.insert(flow.clone());
    }
    let filter = json!({"session":{"id":7,"established_ms":90}});
    let page: FlowPage = serde_json::from_value(json!({
        "filter": filter, "offset": 1, "limit": 1
    }))
    .unwrap();
    let Reply::FlowsList(active) = engine.handle(Request::FlowsList(page)).await.unwrap() else {
        panic!()
    };
    assert_eq!(active.total, 2);
    assert_eq!(active.flows.len(), 1);
    assert_eq!(active.flows[0].id, 2);
    for flow in &entries {
        inner.finish_flow(flow, FlowEndReason::Completed, None, None);
    }
    let closed = list(&engine, filter.clone()).await;
    assert_eq!(closed.iter().map(|f| f.id).collect::<Vec<_>>(), [2, 1]);
    // A window starting at zero forces a read from the timeline.
    let page: FlowPage = serde_json::from_value(json!({
        "scope": "closed", "since_ms": 0, "filter": filter, "limit": 1
    }))
    .unwrap();
    let Reply::FlowsList(past) = engine.handle(Request::FlowsList(page)).await.unwrap() else {
        panic!()
    };
    assert_eq!(past.total, 2);
    assert_eq!(past.flows.len(), 1);
    assert_eq!(past.flows[0].id, 2);
    engine.shutdown();
}

#[tokio::test]
async fn a_session_can_end_after_its_last_flow_and_survive_a_restart() {
    use rivulet_core::flow::{SessionFacts, TimingObserver};
    use rivulet_core::session::{
        FlowSessionKey, SessionObserver, SessionPhase, SessionProtocol, SessionSignal, SessionTrace,
    };
    let dir = tempfile::tempdir().unwrap();
    let key;
    {
        let daemon = engine(dir.path(), |_| {}).await;
        let inner = &daemon.inner;
        key = FlowSessionKey {
            id: 141,
            established_ms: inner.now_ms(),
        };
        let flow = entry(7);
        flow.session(SessionFacts {
            id: key.id,
            established_ms: key.established_ms,
            flows: 1,
            remote: None,
        });
        inner.flows.insert(flow.clone());
        let trace = SessionTrace::default();
        // The driver can process a GOAWAY before the first lease reports.
        trace.note(
            SessionProtocol::Http2,
            SessionPhase::Draining,
            SessionSignal::PeerGoaway,
            Some(1),
            Some(0),
            Some(3),
        );
        let sink: Arc<dyn SessionObserver> = inner.timeline.clone();
        trace.bind(key, &Arc::downgrade(&sink));
        trace.bind(key, &Arc::downgrade(&sink));
        inner.finish_flow(&flow, FlowEndReason::Completed, None, None);
        drop(flow);
        trace.note(
            SessionProtocol::Http2,
            SessionPhase::Closed,
            SessionSignal::Drained,
            Some(0),
            None,
            None,
        );
        trace.note(
            SessionProtocol::Http2,
            SessionPhase::Closed,
            SessionSignal::WriteError,
            Some(0),
            None,
            None,
        );
        daemon.shutdown();
    }
    let daemon = engine(dir.path(), |_| {}).await;
    let query = async |session: FlowSessionKey, offset: u64, until: Option<u64>| {
        let page: FlowPage = serde_json::from_value(json!({
            "scope":"closed","filter":{"session":session},"limit":1,"offset":offset,"until_ms":until
        }))
        .unwrap();
        let Reply::FlowsList(list) = daemon.handle(Request::FlowsList(page)).await.unwrap() else {
            panic!()
        };
        list
    };
    let result = query(key, 0, None).await;
    assert_eq!(result.flows[0].id, 7);
    let trace = result.trace.unwrap();
    assert_eq!(trace.session, key);
    let events = trace.events;
    assert!(
        events
            .iter()
            .all(|event| (trace.since_ms..trace.until_ms).contains(&event.at_ms))
    );
    let [drain, end] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(drain.signal, SessionSignal::PeerGoaway);
    assert_eq!(end.signal, SessionSignal::Drained);
    assert!(drain.at_ms <= end.at_ms);
    let beyond = query(key, 2, None).await;
    assert!(beyond.flows.is_empty());
    assert_eq!(beyond.trace.unwrap().events, events);
    let before = query(key, 0, Some(drain.at_ms)).await;
    assert!(before.trace.unwrap().events.is_empty());
    let other = query(
        FlowSessionKey {
            established_ms: key.established_ms - 1,
            ..key
        },
        0,
        None,
    )
    .await;
    assert!(other.flows.is_empty() && other.trace.unwrap().events.is_empty());
    daemon.shutdown();
}

/// A closed record that moved `bytes`, with a rate curve.
fn curved(id: u64, bytes: u64) -> RecentFlow {
    let mut r = record(id, "app", 1_000 + id);
    r.flow.downloaded_bytes = bytes;
    r.flow.detail = Some(Box::new(rivulet_control::types::FlowDetail {
        rate: Some(rivulet_control::types::RateCurve {
            start_ms: 0,
            step_ms: 1_000,
            up: vec![0],
            down: vec![bytes],
        }),
        ..Default::default()
    }));
    r
}

#[test]
fn only_the_largest_kept_flows_keep_their_curves() {
    let recent = RecentFlows::with_rivulet(10, 10, 0).with_curves(2);
    for (id, bytes) in [(1, 100), (2, 300), (3, 50), (4, 200)] {
        let mut r = curved(id, bytes);
        recent.admit_curve(&mut r.flow);
        recent.closed(r);
    }
    let curves: Vec<u64> = recent
        .filtered(FlowScope::Closed, &FlowFilter::default())
        .iter()
        .filter(|f| f.detail.as_ref().is_some_and(|d| d.rate.is_some()))
        .map(|f| f.id)
        .collect();
    assert_eq!(curves, [4, 2], "the two that moved the most");
}

/// The node side of a kernel request's stream that fails every read and
/// write with a reset.
struct Reset;
impl rivulet_core::stream::RecvStream for Reset {
    fn poll_recv(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<Option<rivulet_core::buf::Buf>>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
    }
}
impl rivulet_core::stream::SendStream for Reset {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
    }
    fn start_send(
        self: std::pin::Pin<&mut Self>,
        _: rivulet_core::buf::Buf,
    ) -> std::io::Result<()> {
        Err(std::io::ErrorKind::ConnectionReset.into())
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
    }
    fn poll_close(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
    }
}

#[tokio::test]
async fn a_kernel_request_its_connection_failed_ends_failing_the_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(dir.path(), |_| {}).await;
    let path =
        crate::kernel::PhysicalPath::new(&engine.inner.env, &Tag::new("ts").unwrap(), true, None);
    let request = |n| {
        let guard = path
            .begin(
                &Target::Socket(format!("192.0.2.{n}:443").parse().unwrap()),
                Network::Tcp,
                "control",
                false,
            )
            .unwrap();
        crate::kernel::observe_stream(
            rivulet_core::stream::Duplex {
                recv: Box::pin(Reset),
                send: Box::pin(Reset),
            },
            guard,
        )
    };
    let mut failed = request(1);
    let read = std::future::poll_fn(|cx| failed.recv.as_mut().poll_recv(cx)).await;
    assert!(read.is_err());
    drop(failed);
    // A request that read nothing and let go ended normally.
    drop(request(2));

    let ended = list(&engine, json!({"origin_kind": "rivulet"})).await;
    let [quiet, failed] = &ended[..] else {
        panic!("{ended:?}")
    };
    let end = failed.end.as_ref().unwrap();
    assert_eq!(end.reason, FlowEndReason::Error);
    assert_eq!(
        end.error.as_deref(),
        Some("remote download: connection reset")
    );
    assert_eq!(
        end.details.as_ref().unwrap().code.as_str(),
        "flow.relay_failed"
    );
    assert_eq!(
        failed.timing.as_ref().unwrap().failed_stage,
        Some(rivulet_control::types::TimingStage::Confirm)
    );
    let end = quiet.end.as_ref().unwrap();
    assert_eq!(end.reason, FlowEndReason::Completed);
    assert_eq!(
        end.details.as_ref().unwrap().code.as_str(),
        "flow.completed"
    );
    assert!(
        quiet
            .timing
            .as_ref()
            .is_none_or(|t| t.failed_stage.is_none())
    );
}

#[test]
fn closed_pages_count_without_cloning_the_whole_ring_and_respect_coverage() {
    let recent = RecentFlows::with_rivulet(2, 2, 0);
    for (id, kind, at) in [
        (1, "app", 99),
        (2, "app", 100),
        (3, "rivulet", 100),
        (4, "app", 101),
    ] {
        recent.closed(record(id, kind, at));
    }
    let mut page: FlowPage = serde_json::from_value(json!({
        "scope": "closed", "limit": 0,
    }))
    .unwrap();
    assert!(recent.closed_page(&page, 99, 102).is_none());
    let counted = recent.closed_page(&page, 100, 101).unwrap();
    assert_eq!(counted.total, 2);
    assert!(counted.flows.is_empty());
    page.offset = 1;
    page.limit = 1;
    let next = recent.closed_page(&page, 100, 102).unwrap();
    assert_eq!(next.total, 3);
    assert_eq!(next.flows[0].id, 3);
}
