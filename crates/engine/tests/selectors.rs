//! Selector switching, persistence and reconciliation.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, FlowEndReason, Handler, Notice, Update,
    methods::{Reply, Request},
    types::{
        ConfigInput, Empty, Explain, ExplainSubject, FactValue, FlowPage, Network, SelectorChoice,
    },
};
use serde_json::json;
use support::*;

fn config(members: &[&str]) -> String {
    json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a"},
          {"type": "fake", "name": "b", "label": "b"},
          {"type": "fake", "name": "c", "label": "c"}],
        "groups": [{"type": "selector", "name": "s", "members": members},
          {"type": "selector", "name": "outer", "members": ["s", "c"]}],
        "final": "outer",
    })
    .to_string()
}

#[tokio::test]
async fn state_tracks_all_udp_destinations_by_group_instance() {
    let version = |members: &[&str]| {
        let mut cfg: serde_json::Value = serde_json::from_str(&config(members)).unwrap();
        cfg["groups"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"other", "members":["c"]}));
        cfg["rules"] = json!([{"port":53, "to":"other"}]);
        cfg.to_string()
    };
    let f = start_listening(&version(&["a", "b"])).await;
    let in_use = || async {
        let Reply::StateGet(state) = f.engine.handle(Request::StateGet(Empty {})).await.unwrap()
        else {
            panic!()
        };
        ["outer", "s", "other"].map(|tag| state.groups[tag].in_use)
    };
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    let mut exchange = async |addr| {
        let peer = socket(addr);
        client.send(peer.clone(), b"data");
        assert_eq!(client.recv(WAIT).await, Some((peer, b"data".to_vec())));
    };
    exchange("192.0.2.1:443").await;
    assert_eq!(in_use().await, [true, true, false]);
    exchange("192.0.2.2:53").await;
    assert_eq!(in_use().await, [true, true, true]);
    // Replacing s also rebuilds outer. Only other is still the same instance.
    f.apply(&version(&["a", "b", "c"]), None).await.unwrap();
    assert_eq!(in_use().await, [false, false, true]);
    f.engine
        .select_with("s", "b", Some(rivulet_engine::FlowPolicy::Keep))
        .await
        .unwrap();
    exchange("192.0.2.3:443").await;
    assert_eq!(
        (f.hub.opens("a"), f.hub.opens("b"), f.hub.opens("c")),
        (1, 1, 1)
    );
    assert_eq!(in_use().await, [false, false, true]);
}

#[tokio::test]
async fn switching_interrupts_flows_on_the_old_member() {
    let f = start_listening(&config(&["a", "b"])).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("a"));
    let (mut client, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "a", "outer → s → a");
    let mut events = f.engine.events().subscribe(&[EventKind::SelectorChanged]);
    let mut closed = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    f.engine.select("s", "b").await.unwrap();
    assert!(read_to_end(&mut client).await.is_empty());
    f.wait_flows(0).await;
    assert_eq!(
        flow_end(&mut closed).await.reason,
        FlowEndReason::SelectorChanged
    );
    match events.recv().await {
        Update::Event(Notice {
            event: Event::SelectorChanged(s),
            ..
        }) => {
            assert_eq!((s.group.as_str(), s.member.as_str()), ("s", "b"))
        }
        other => panic!("{other:?}"),
    }
    let (_client, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "b");
}

/// The (group, member) choices the active flows' route summaries list, in
/// flow order.
async fn chains(f: &Fixture) -> Vec<Vec<(String, String)>> {
    let Ok(Reply::FlowsList(list)) = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            scope: Default::default(),
            offset: 0,
            limit: 10,
            filter: Default::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
    else {
        panic!("flows.list failed")
    };
    list.flows
        .into_iter()
        .map(|flow| {
            flow.route
                .selectors
                .into_iter()
                .map(|SelectorChoice { group, member, .. }| (group, member))
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn route_summaries_list_the_selectors_passed() {
    let f = start_listening(&config(&["a", "b"])).await;
    let pair = |g: &str, m: &str| (g.to_string(), m.to_string());
    let (_first, _) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(chains(&f).await, [vec![pair("outer", "s"), pair("s", "a")]]);
    f.engine.select("outer", "c").await.unwrap();
    f.wait_flows(0).await;
    let (_second, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "c");
    assert_eq!(chains(&f).await, [vec![pair("outer", "c")]]);
}

#[tokio::test]
async fn reselecting_the_current_member_keeps_flows() {
    let f = start_listening(&config(&["a", "b"])).await;
    let (_client, _remote) = f.connect("L1", domain("example.com", 443)).await;
    f.engine.select("s", "a").await.unwrap();
    // Switching another group's member does not touch this flow either.
    f.engine.select("outer", "s").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(f.engine.flow_count(), 1);
}

#[tokio::test]
async fn unknown_groups_and_members_are_rejected() {
    let f = start_listening(&config(&["a", "b"])).await;
    assert!(f.engine.select("missing", "a").await.is_err());
    assert!(f.engine.select("s", "c").await.is_err());
    assert!(f.engine.select("a", "b").await.is_err(), "not a selector");
    assert_eq!(f.engine.selected("s").as_deref(), Some("a"));
}

#[tokio::test]
async fn choices_and_mode_persist_across_restarts() {
    let f = start_listening(&config(&["a", "b"])).await;
    f.engine.select("s", "b").await.unwrap();
    f.engine.set_mode("global").await.unwrap();
    let f = f.restart(&config(&["a", "b"])).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("b"));
    assert_eq!(f.engine.mode(), "global");
}

#[tokio::test]
async fn removed_member_falls_back_to_the_default() {
    let f = start_listening(&config(&["a", "b"])).await;
    f.engine.select("s", "b").await.unwrap();
    let mut events = f.engine.events().subscribe(&[EventKind::SelectorChanged]);
    f.apply(&config(&["a", "c"]), None).await.unwrap();
    assert_eq!(f.engine.selected("s").as_deref(), Some("a"));
    match events.recv().await {
        Update::Event(Notice {
            event: Event::SelectorChanged(s),
            ..
        }) => {
            assert_eq!((s.group.as_str(), s.member.as_str()), ("s", "a"))
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_pick_returns_with_its_member() {
    let f = start_listening(&config(&["a", "b"])).await;
    f.engine.select("s", "b").await.unwrap();
    f.apply(&config(&["a", "c"]), None).await.unwrap();
    let (mut client, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "a");
    let mut events = f.engine.events().subscribe(&[EventKind::SelectorChanged]);
    let preview = f
        .engine
        .plan(&ConfigInput::Config(config(&["a", "b"])))
        .await
        .unwrap();
    let selected = preview
        .facts
        .iter()
        .find(|fact| fact.key == "groups.s.selected")
        .unwrap();
    assert_eq!(selected.value, Some(FactValue::Text("b".into())));
    f.apply(&config(&["a", "b"]), None).await.unwrap();
    assert_eq!(f.engine.selected("s").as_deref(), Some("b"));
    match events.recv().await {
        Update::Event(Notice {
            event: Event::SelectorChanged(s),
            ..
        }) => assert_eq!((s.member.as_str(), s.replaced), ("b", None)),
        other => panic!("{other:?}"),
    }
    // As when it is picked by hand.
    assert!(read_to_end(&mut client).await.is_empty());
}

#[tokio::test]
async fn a_pick_returns_after_a_restart() {
    let f = start_listening(&config(&["a", "b"])).await;
    f.engine.select("s", "b").await.unwrap();
    f.apply(&config(&["a", "c"]), None).await.unwrap();
    // Missing at one more start, then there again.
    let f = f.restart(&config(&["a", "c"])).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("a"));
    let f = f.restart(&config(&["a", "b"])).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("b"));
}

#[tokio::test]
async fn a_later_pick_replaces_the_missing_one() {
    let f = start_listening(&config(&["a", "b"])).await;
    f.engine.select("s", "b").await.unwrap();
    f.apply(&config(&["a", "c"]), None).await.unwrap();
    // Even the member already in use, once it is picked.
    f.engine.select("s", "a").await.unwrap();
    f.apply(&config(&["c", "a", "b"]), None).await.unwrap();
    assert_eq!(f.engine.selected("s").as_deref(), Some("a"));
    let f = f.restart(&config(&["c", "a", "b"])).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("a"));
}

#[tokio::test]
async fn restart_with_a_missing_member_uses_the_default() {
    let f = start_listening(&config(&["a", "b"])).await;
    f.engine.select("s", "b").await.unwrap();
    let f = f.restart(&config(&["c", "a"])).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("c"));
    let state = std::fs::read_to_string(f.dir.path().join("state/runtime-state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert!(state["selectors"].get("s").is_none());
    assert_eq!(state["invalid_selections"]["s"], "b");
}

#[tokio::test]
async fn missing_picks_do_not_fall_back_to_a_direct_exit() {
    let original = config(&["direct", "a", "b"]);
    let f = start_listening(&original).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("direct"));
    f.engine.select("s", "b").await.unwrap();
    for (members, default, expected) in [
        (vec!["direct", "a"], Some("direct"), Some("direct")),
        (vec!["direct", "a"], Some("a"), Some("a")),
        (vec!["local", "direct", "a"], None, Some("a")),
        (vec!["local", "direct"], None, None),
    ] {
        let mut cfg: serde_json::Value = serde_json::from_str(&config(&members)).unwrap();
        cfg["final"] = json!("s");
        cfg["groups"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"local","members":["direct"]}));
        if let Some(default) = default {
            cfg["groups"][0]["default"] = json!(default);
        }
        let plan = f
            .engine
            .plan(&ConfigInput::Config(cfg.to_string()))
            .await
            .unwrap();
        for key in ["groups.s.selected", "groups.s.udp"] {
            let fact = plan.facts.iter().find(|f| f.key == key).unwrap();
            assert_eq!(fact.value, expected.map(|m| FactValue::Text(m.into())));
            assert_eq!(
                serde_json::to_value(fact).unwrap()["status"]["invalid"]["code"]
                    == "config.member_missing",
                key.ends_with("selected") || expected.is_none()
            );
        }
        f.apply(&cfg.to_string(), None).await.unwrap();
        let Reply::StateGet(state) = f.engine.handle(Request::StateGet(Empty {})).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(state.groups["s"].tcp.as_deref(), expected);
        assert_eq!(state.groups["s"].udp.as_deref(), expected);
    }
    for network in [Network::Tcp, Network::Udp] {
        let Reply::RouteExplain(why) = f
            .engine
            .handle(Request::RouteExplain(Explain {
                subject: ExplainSubject::Destination("192.0.2.1:443".into()),
                network: Some(network),
                inbound: None,
                ip_protocol: None,
                resolve: false,
            }))
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(why["route"]["code"], "config.member_missing", "{why}");
        assert_eq!(why["route"]["params"]["member"], "b");
    }
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", socket("192.0.2.1:443"));
    assert!(matches!(
        outcome(answer).await,
        Outcome::Rejected(rivulet_core::error::FlowErrorKind::Rejected)
    ));
    let Update::Event(Notice {
        event: Event::FlowRejected(r),
        ..
    }) = events.recv().await
    else {
        panic!()
    };
    assert_eq!(
        r.details.unwrap().code,
        rivulet_core::reason::ReasonCode::ConfigMemberMissing
    );
    let f = f.restart(&config(&["direct"])).await;
    assert_eq!(f.engine.selected("s"), None);
    f.apply(&original, None).await.unwrap();
    assert_eq!(f.engine.selected("s").as_deref(), Some("b"));
}
