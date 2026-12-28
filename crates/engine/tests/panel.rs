//! What the panel reads besides telemetry: flow start times, recently
//! closed and rejected flows, selector switches with a chosen policy, the
//! log level at run time, component error categories, the names shown for
//! flows, the selectors they passed and the daemon's resident memory.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, FlowEndReason, Handler, RejectCause, RejectMethod, Update,
    methods::{Reply, Request},
    types::{
        CloseFlows, CloseSelection, ConnectionPolicy, DomainSource, Flow, FlowFilter, FlowPage,
        FlowScope, FlowState, LogLevel, LogQuery, Selection, SelectorChoice, SetLogLevel,
    },
};
use rivulet_core::error::FlowErrorKind;
use serde_json::json;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::*;
use tokio::io::AsyncWriteExt;

fn config() -> String {
    json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a"},
          {"type": "fake", "name": "b", "label": "b"},
          {"type": "fake", "name": "refusing", "label": "refusing", "mode": "refuse"}],
        "groups": [{"type": "selector", "name": "proxy", "members": ["a", "b"]}],
        "rules": [
                {"port": 1, "to": "refusing"},
                {"name": "ads", "domain": ["ads.test"], "action": "reject"},
            ],
            "final": "proxy",
    })
    .to_string()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

async fn list(f: &Fixture, scope: FlowScope, filter: FlowFilter) -> (Vec<Flow>, u64) {
    let Ok(Reply::FlowsList(list)) = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            offset: 0,
            limit: 100,
            filter,
            scope,
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
    else {
        panic!("flows.list failed")
    };
    (list.flows, list.total)
}

async fn wait_closed(f: &Fixture, n: u64) -> Vec<Flow> {
    tokio::time::timeout(WAIT, async {
        loop {
            let (flows, total) = list(f, FlowScope::Closed, FlowFilter::default()).await;
            if total >= n {
                return flows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("closed flows")
}

#[tokio::test]
async fn flows_carry_their_start_time() {
    let f = start_listening(&config()).await;
    let before = now_ms();
    let (_client, _remote) = f.connect("L1", domain("example.com", 443)).await;
    let (flows, _) = list(&f, FlowScope::Active, FlowFilter::default()).await;
    let started = flows[0].started_ms;
    assert!(
        started >= before.saturating_sub(5) && started <= now_ms(),
        "{started}"
    );
    assert!(flows[0].ended_ms.is_none() && flows[0].end.is_none());
}

#[tokio::test]
async fn closed_flows_are_kept_newest_first() {
    let f = start_listening(&config()).await;
    // One that relayed and ended.
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    client.write_all(b"hello").await.unwrap();
    read_exact(&mut remote.io, 5).await;
    drop(client);
    drop(remote);
    f.wait_flows(0).await;
    // One whose outbound refused.
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("example.com", 1));
    assert!(matches!(
        outcome(answer).await,
        Outcome::Rejected(FlowErrorKind::Refused)
    ));
    let closed = wait_closed(&f, 2).await;
    let (refused, relayed) = (&closed[0], &closed[1]);
    assert_eq!(refused.state, FlowState::Closed);
    let end = refused.end.as_ref().unwrap();
    assert_eq!(end.reason, FlowEndReason::Error);
    assert_eq!(end.error.as_deref(), Some("connect: refused"));
    assert_eq!(refused.route.outbound, "refusing");
    assert_eq!(relayed.uploaded_bytes, 5);
    assert_eq!((relayed.upload_rate, relayed.download_rate), (0, 0));
    assert!(relayed.ended_ms.unwrap() >= relayed.started_ms);
    assert_eq!(relayed.route.outbound, "a");
    // Filters apply, including the selector a flow went through.
    let filter = FlowFilter {
        outbound: Some("proxy".into()),
        ..FlowFilter::default()
    };
    let (via_proxy, total) = list(&f, FlowScope::Closed, filter).await;
    assert_eq!((total, via_proxy[0].id), (1, relayed.id));
    // Only active flows can be closed.
    let page = FlowPage {
        offset: 0,
        limit: 10,
        filter: FlowFilter::default(),
        scope: FlowScope::Closed,
        sort: Default::default(),
        since_ms: None,
        until_ms: None,
    };
    assert!(
        f.engine
            .handle(Request::FlowsClose(CloseFlows {
                selection: CloseSelection::Page(Box::new(page)),
            }))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn rejected_flows_are_kept_up_to_the_capacity() {
    let f = start_with_listener(&config(), |o| o.recent_flows = 2).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    for name in ["ads.test", "ads.test", "ads.test"] {
        let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain(name, 443));
        assert!(matches!(
            outcome(answer).await,
            Outcome::Rejected(FlowErrorKind::Rejected)
        ));
    }
    let (rejected, total) = list(&f, FlowScope::Rejected, FlowFilter::default()).await;
    assert_eq!(total, 2, "the oldest was dropped");
    assert!(rejected[0].id > rejected[1].id, "newest first");
    let flow = &rejected[0];
    assert_eq!(flow.state, FlowState::Rejected);
    assert_eq!(flow.destination, "ads.test:443");
    let refusal = flow.rejection.as_ref().unwrap();
    assert_eq!(refusal.cause, RejectCause::Rule);
    assert_eq!(refusal.reason, "rule 2 (ads)");
    assert_eq!(refusal.method, RejectMethod::Default);
    assert!(flow.ended_ms.is_some() && flow.started_ms > 0);
    assert_eq!(
        list(&f, FlowScope::Active, FlowFilter::default()).await.1,
        0
    );
}

#[tokio::test]
async fn a_selection_can_choose_what_happens_to_old_flows() {
    let f = start_listening(&config()).await;
    let (mut client, _remote) = f.connect("L1", domain("example.com", 443)).await;
    let select = |member: &str, policy| {
        Request::SelectorSelect(Selection {
            replaced: None,
            group: "proxy".into(),
            member: member.into(),
            connection_policy: policy,
        })
    };
    // The selector disconnects by default; preserve keeps the flow.
    f.engine
        .handle(select("b", Some(ConnectionPolicy::Preserve)))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.engine.flow_count(), 1);
    client.write_all(b"still").await.unwrap();
    // Without a policy, the configured one applies.
    f.engine.handle(select("a", None)).await.unwrap();
    f.engine.handle(select("b", None)).await.unwrap();
    f.wait_flows(0).await;
    let closed = wait_closed(&f, 1).await;
    assert_eq!(
        closed[0].end.as_ref().unwrap().reason,
        FlowEndReason::SelectorChanged
    );
}

#[tokio::test]
async fn the_log_level_changes_while_running() {
    let f = start_listening(&config()).await;
    let set = |level| Request::LogsSetLevel(SetLogLevel { level });
    let Ok(Reply::LogsSetLevel(change)) = f.engine.handle(set(Some(LogLevel::Debug))).await else {
        panic!("logs.set_level failed")
    };
    assert_eq!(
        (change.level, change.previous, change.default),
        (LogLevel::Debug, LogLevel::Info, LogLevel::Info)
    );
    let (client, remote) = f.connect("L1", domain("example.com", 443)).await;
    drop((client, remote));
    f.wait_flows(0).await;
    let logs = f.engine.logs(&LogQuery::default());
    assert_eq!(logs.level, LogLevel::Debug);
    assert!(
        logs.entries
            .iter()
            .any(|e| e.message.starts_with("flow opened #")),
        "{logs:?}"
    );
    assert!(
        logs.entries
            .iter()
            .any(|e| e.message == "log level changed from info to debug")
    );
    // Back to the level the engine started with.
    let Ok(Reply::LogsSetLevel(change)) = f.engine.handle(set(None)).await else {
        panic!("logs.set_level failed")
    };
    assert_eq!(
        (change.level, change.previous),
        (LogLevel::Info, LogLevel::Debug)
    );
    assert!(!f.engine.log_enabled(LogLevel::Debug));
}

#[tokio::test]
async fn component_errors_carry_their_category() {
    let f = start_listening(&config()).await;
    let mut events = f.engine.events().subscribe(&[EventKind::ComponentError]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("example.com", 1));
    outcome(answer).await;
    match tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
        Update::Event(notice) => match notice.event {
            Event::ComponentError(e) => {
                assert_eq!(e.category, "refused");
                assert!(e.message.contains("refused by fake"), "{e:?}");
            }
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

fn shown(flow: &Flow) -> (Option<&str>, Option<DomainSource>) {
    (flow.domain.as_deref(), flow.domain_source)
}

#[tokio::test]
async fn flows_show_the_name_the_inbound_gave_and_their_selectors() {
    let f = start_listening(&config()).await;
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let mut refusals = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (client, remote) = f.connect("L1", domain("www.example.co.uk", 443)).await;
    let (active, _) = list(&f, FlowScope::Active, FlowFilter::default()).await;
    let request = (Some("www.example.co.uk"), Some(DomainSource::Request));
    assert_eq!(shown(&active[0]), request);
    // With its registrable domain, by the public suffix list.
    assert_eq!(
        active[0].registrable_domain.as_deref(),
        Some("example.co.uk")
    );
    assert_eq!(
        active[0].route.selectors,
        [SelectorChoice {
            decision: None,
            group: "proxy".into(),
            member: "a".into()
        }]
    );
    drop((client, remote));
    let end = flow_end(&mut ends).await;
    assert_eq!(
        (end.domain.as_deref(), end.domain_source),
        request,
        "flow_closed carries it"
    );
    assert_eq!(end.registrable_domain.as_deref(), Some("example.co.uk"));
    assert_eq!(end.route.selectors.len(), 1);
    assert_eq!(shown(&wait_closed(&f, 1).await[0]), request);
    // Refused flows show it too, in the list and the event.
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("ads.test", 443));
    outcome(answer).await;
    let (rejected, _) = list(&f, FlowScope::Rejected, FlowFilter::default()).await;
    assert_eq!(
        shown(&rejected[0]),
        (Some("ads.test"), Some(DomainSource::Request))
    );
    let Update::Event(notice) = tokio::time::timeout(WAIT, refusals.recv()).await.unwrap() else {
        unreachable!()
    };
    let Event::FlowRejected(refusal) = notice.event else {
        panic!("{:?}", notice.event)
    };
    assert_eq!(refusal.domain.as_deref(), Some("ads.test"));
    // An address nothing names has no name.
    let (_client, _remote) = f.connect("L1", socket("192.0.2.1:22")).await;
    let (active, _) = list(&f, FlowScope::Active, FlowFilter::default()).await;
    assert_eq!(shown(&active[0]), (None, None));
}

#[tokio::test]
async fn a_name_in_the_first_data_is_shown_and_announced_once() {
    let f = start_listening(&config()).await;
    let (mut client, mut remote) = f.connect("L1", socket("192.0.2.1:80")).await;
    let (active, _) = list(&f, FlowScope::Active, FlowFilter::default()).await;
    assert_eq!(shown(&active[0]), (None, None));
    let mut traffic = f.engine.events().subscribe(&[EventKind::Traffic]);
    let request = b"GET / HTTP/1.1\r\nHost: late.test\r\n\r\n";
    client.write_all(request).await.unwrap();
    read_exact(&mut remote.io, request.len()).await;
    let sniffed = (Some("late.test"), Some(DomainSource::Sniff));
    let (active, _) = list(&f, FlowScope::Active, FlowFilter::default()).await;
    assert_eq!(shown(&active[0]), sniffed, "flows.list has it at once");
    // The next `traffic` event listing the flow carries the name, later
    // ones do not.
    let mut announced = Vec::new();
    while announced.len() < 2 {
        let Update::Event(notice) = tokio::time::timeout(WAIT, traffic.recv()).await.unwrap()
        else {
            unreachable!()
        };
        let Event::Traffic(sample) = notice.event else {
            continue;
        };
        if let Some(moved) = sample.flows.first() {
            announced.push((moved.domain.clone(), moved.domain_source));
            client.write_all(b"more").await.unwrap();
            read_exact(&mut remote.io, 4).await;
        }
    }
    assert_eq!(
        announced,
        [
            (Some("late.test".to_string()), Some(DomainSource::Sniff)),
            (None, None)
        ]
    );
    let (active, _) = list(&f, FlowScope::Active, FlowFilter::default()).await;
    assert_eq!(shown(&active[0]), sniffed);
}

#[tokio::test]
async fn logs_read_returns_the_level_kept() {
    let f = start_with_listener(&config(), |o| o.log_level = LogLevel::Debug).await;
    let read = || Request::LogsRead(LogQuery::default());
    let Ok(Reply::LogsRead(list)) = f.engine.handle(read()).await else {
        panic!("logs.read failed")
    };
    assert_eq!(list.level, LogLevel::Debug, "the level it started with");
    f.engine
        .handle(Request::LogsSetLevel(SetLogLevel {
            level: Some(LogLevel::Warn),
        }))
        .await
        .unwrap();
    let Ok(Reply::LogsRead(list)) = f.engine.handle(read()).await else {
        panic!("logs.read failed")
    };
    assert_eq!(list.level, LogLevel::Warn, "the level set since");
}

#[tokio::test]
async fn stats_measure_resident_memory() {
    let f = start_listening(&config()).await;
    let Ok(Reply::StatsGet(stats)) = f.engine.handle(Request::StatsGet(Default::default())).await
    else {
        panic!("stats.get failed")
    };
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert!(stats.resident_bytes > 0);
    }
}

#[tokio::test]
async fn registrable_domains_come_from_the_public_suffix_list() {
    use rivulet_control::{
        Handler,
        methods::{Reply, Request},
        types::{Registrable, RegistrableRequest},
    };
    let f = start_listening(&config()).await;
    let ask = |names: Vec<String>| {
        f.engine
            .handle(Request::DomainRegistrable(RegistrableRequest { names }))
    };
    fn got(a: &Registrable) -> (Option<&str>, Option<&str>) {
        (a.registrable_domain.as_deref(), a.public_suffix.as_deref())
    }
    let Reply::DomainRegistrable(answers) = ask(vec![
        "WWW.Example.CO.UK.".into(),
        "user.github.io".into(),
        "co.uk".into(),
        "not a name".into(),
    ])
    .await
    .unwrap() else {
        unreachable!()
    };
    assert_eq!(got(&answers[0]), (Some("example.co.uk"), Some("co.uk")));
    assert_eq!(
        got(&answers[1]),
        (Some("user.github.io"), Some("github.io"))
    );
    assert_eq!(got(&answers[2]), (None, Some("co.uk")));
    assert_eq!(got(&answers[3]), (None, None));
    assert_eq!(answers[0].name, "WWW.Example.CO.UK.");
    assert!(ask(vec!["a.com".into(); 1001]).await.is_err());
}
