//! A control round trip over a real socket: plan → apply → history → rollback.
mod support;
use rivulet_control::{
    Client, ClientError, ErrorCode, Server,
    methods::*,
    types::{
        Apply, ConfigInput, DnsQuery, Empty, Explain, ExplainSubject, HistoryKind, PlanFacts,
        PlanRequest, Rollback, Selection,
    },
};
use serde_json::json;
use std::sync::Arc;
use support::*;

fn config(rev: u32) -> String {
    json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a", "rev": rev},
          {"type": "fake", "name": "b", "label": "b"}],
        "groups": [{"type": "selector", "name": "s", "members": ["a", "b"]}],
        "rules": [{"domain_suffix": "example.com", "to": "s"}], "final": "b",
    })
    .to_string()
}

fn socket(f: &Fixture, name: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        format!(r"\\.\pipe\rivulet-engine-{name}-{}", std::process::id()).into()
    } else {
        f.dir.path().join(format!("run/{name}.sock"))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_apply_history_rollback_over_the_socket() {
    let f = start_listening(&config(1)).await;
    let socket = socket(&f, "control");
    let server = Server::bind(&socket, Default::default()).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serve = tokio::spawn(
        server.serve(Arc::new(f.engine.clone()), f.engine.events(), async {
            let _ = stopped.await;
        }),
    );
    let mut client = Client::connect(&socket).await.unwrap();

    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let info = client.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
    assert_eq!(info.generation, 1);
    assert!(info.started_at_ms > 0 && info.started_at_ms <= before);
    let started_at_ms = info.started_at_ms;
    let preview = client
        .call::<ConfigPlan>(&ConfigInput::Config(config(2)).into())
        .await
        .unwrap();
    assert_eq!(preview.base_generation, 1);
    let affected: Vec<&str> = preview
        .diff
        .affected
        .iter()
        .map(|i| i.id.tag.as_str())
        .collect();
    assert_eq!(affected, ["a", "s"]);

    let apply = |base: u64| Apply {
        account: None,
        base_generation: base,
        input: ConfigInput::Config(config(2)),
        connection_policy: None,
        actor: Some("agent".into()),
        base_dir: None,
    };
    match client.call::<ConfigApply>(&apply(7)).await {
        Err(ClientError::Remote(e)) => {
            assert_eq!(e.code, ErrorCode::GenerationConflict as i32);
            assert_eq!(e.data.unwrap()["current_generation"], 1);
        }
        other => panic!("{other:?}"),
    }
    let applied = client.call::<ConfigApply>(&apply(1)).await.unwrap();
    assert_eq!(applied.generation, 2);

    let history = client
        .call::<ConfigHistory>(&Default::default())
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].actor.as_deref(), Some("agent"));
    let content = client.config(Some(history[1].generation)).await.unwrap();
    assert_eq!(content.config["nodes"][0]["rev"], 2);

    let rolled = client
        .call::<ConfigRollback>(&Rollback {
            profile: None,
            account: None,
            generation: 1,
            base_generation: None,
            connection_policy: None,
            actor: Some("operator".into()),
        })
        .await
        .unwrap();
    assert_eq!(rolled.generation, 3);
    let history = client
        .call::<ConfigHistory>(&Default::default())
        .await
        .unwrap();
    assert_eq!(history[2].actor.as_deref(), Some("operator"));
    let current = client.config(None).await.unwrap();
    assert_eq!(current.generation, 3);
    assert_eq!(current.config["nodes"][0]["rev"], 1);
    let info = client.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
    assert_eq!(info.generation, 3);
    assert_eq!(
        info.started_at_ms, started_at_ms,
        "changes keep the start time"
    );

    client
        .call::<SelectorSelect>(&Selection {
            replaced: None,
            group: "s".into(),
            member: "b".into(),
            connection_policy: None,
        })
        .await
        .unwrap();
    let state = client.call::<StateGet>(&Empty {}).await.unwrap();
    assert_eq!(state.selectors["s"], "b");
    assert!(
        state
            .components
            .iter()
            .any(|c| c.tag == "in" && c.status == "running")
    );

    let explain = client
        .call::<RouteExplain>(&Explain::from(ExplainSubject::Destination(
            "www.example.com:443".into(),
        )))
        .await
        .unwrap();
    assert_eq!(explain["route"]["outbound"], "b");
    assert_eq!(explain["route"]["selectors"][0]["member"], "b");
    assert_eq!(explain["trace"]["decision"]["rule"], 0);

    // With no DNS section, the selected proxy route answers with a fake address.
    let answer = client
        .call::<DnsQueryMethod>(&DnsQuery {
            domain: "example.com".into(),
            query_type: None,
            origin: None,
        })
        .await
        .unwrap();
    let answer = serde_json::to_value(answer).unwrap();
    assert_eq!(answer["origin"], "hijack");
    assert_eq!(answer["query_type"], "A");
    assert_eq!(answer["fact_key"], "dns.answer.proxy");
    assert_eq!(answer["route"]["rule"], 0);
    assert_eq!(answer["route"]["outbound"], "s");
    assert_eq!(answer["result"]["kind"], "fake_ip");
    assert_eq!(answer["result"]["ttl"], 1);
    // Every method in the catalogue, but the handover and the update
    // without their hooks.
    let served: Vec<&str> = rivulet_control::methods::NAMES
        .iter()
        .copied()
        .filter(|name| !matches!(*name, "daemon.upgrade" | "daemon.update" | "update.install"))
        .collect();
    assert_eq!(info.features, served);
    assert!(info.features.iter().any(|f| f == "insight.export"));

    drop(client);
    stop.send(()).unwrap();
    serve.await.unwrap().unwrap();
}

/// Machine-local control policy used to exercise the server's origin guard.
fn control(level: &str) -> serde_json::Value {
    json!({"accounts":[{
        "username":"panel",
        "password_hash":"$argon2id$v=19$m=8,t=1,p=1$c29tZXNhbHQ$AAECAwQFBgcICQoLDA0ODw",
        "level":level
    }]})
}

/// A client reads the device settings, a subscription arrives or the
/// configuration changes otherwise, and the client writes: nothing it read
/// has changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_change_of_the_device_settings_stands_against_one() {
    use rivulet_control::{Handler, methods::Request, types::DeviceUpdate};
    let f = start_with(&config(1), |_| {}).await;
    let set = |base_generation, listen: &str| {
        Request::DeviceSet(DeviceUpdate {
            base_generation,
            changes: json!({"inbounds": [{"type": "fake", "name": "in", "listen": listen}]})
                .as_object()
                .unwrap()
                .clone(),
        })
    };
    f.engine
        .handle(Request::ConfigApply(Apply {
            account: None,
            base_generation: 1,
            input: ConfigInput::Config(config(2)),
            connection_policy: None,
            actor: None,
            base_dir: None,
        }))
        .await
        .unwrap();
    assert_eq!(f.engine.generation(), 2);
    f.engine.handle(set(1, "L1")).await.unwrap();
    assert_eq!(f.engine.generation(), 3);
    // Those of the first generation are gone now, and a later one is not
    // there yet.
    for base in [1, 2, 4] {
        let error = f.engine.handle(set(base, "L2")).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::GenerationConflict as i32, "{base}");
    }
    f.engine.handle(set(3, "L2")).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accounts_cannot_change_the_control_section() {
    use rivulet_control::{
        Handler, Origin,
        methods::Request,
        types::{DeviceUpdate, Rollback},
    };
    let f = start_with(&config(1), |opts| {
        write_device(opts, &json!({"control": control("read_only")}));
    })
    .await;
    let update = |value| {
        Request::DeviceSet(DeviceUpdate {
            base_generation: f.engine.generation(),
            changes: json!({"control":value}).as_object().unwrap().clone(),
        })
    };
    for value in [control("destructive"), serde_json::Value::Null] {
        let error = f
            .engine
            .handle_from(update(value), Origin::Account)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden as i32);
        assert!(error.message.contains("control section"));
    }
    assert_eq!(f.engine.generation(), 1);
    f.engine
        .handle_from(update(control("destructive")), Origin::Local)
        .await
        .unwrap();
    assert_eq!(f.engine.generation(), 2);
    let reply = f
        .engine
        .handle_from(
            Request::ConfigApply(Apply {
                account: None,
                base_generation: 2,
                input: ConfigInput::Config(config(2)),
                connection_policy: None,
                actor: Some("panel".into()),
                base_dir: None,
            }),
            Origin::Account,
        )
        .await
        .unwrap();
    assert!(matches!(reply, Reply::ConfigApply(_)));
    f.engine
        .handle_from(
            Request::ConfigRollback(Rollback {
                profile: None,
                account: None,
                generation: 1,
                base_generation: None,
                connection_policy: None,
                actor: Some("panel".into()),
            }),
            Origin::Account,
        )
        .await
        .unwrap();
    assert_eq!(
        f.engine.device_settings().settings["control"],
        control("destructive")
    );
    let history = f.engine.revisions().await;
    assert!(
        history
            .iter()
            .all(|h| h.snapshot.config.get("control").is_none())
    );
    assert_eq!(history.last().unwrap().actor.as_deref(), Some("panel"));
}

/// A configuration of `nodes` nodes, each about as long as a real one.
fn large(nodes: usize, rules: usize) -> serde_json::Value {
    let name = |i| format!("香港 IEPL 专线 {i:04}");
    json!({
        "nodes": (0..nodes).map(|i| json!({
            "type": "fake", "name": name(i), "label": format!("hk{i:04}.node.example.com:443"),
            "uuid": "b831381d-6324-4d53-ad4f-8cda48b30811", "sni": "www.example.com",
            "public_key": "jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0",
        })).collect::<Vec<_>>(),
        "groups": [{"type": "selector", "name": "proxy", "members": (0..nodes).map(name).collect::<Vec<_>>()}],
        "rules": (0..rules).map(|i| json!({
            "name": format!("rule {i}"), "domain_suffix": format!("s{i}.example.com"), "to": "proxy",
        })).collect::<Vec<_>>(),
        "final": "proxy",
    })
}

/// Every reading a client needs works at any size: the list of generations,
/// one generation's content, its difference from another, and going back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_configuration_of_thousands_of_nodes_reads_and_rolls_back() {
    let nodes = 5000;
    // Larger than a message by itself.
    assert!(large(nodes, 0).to_string().len() > rivulet_control::DEFAULT_MESSAGE_LIMIT);
    let f = start_listening(&large(nodes, 0).to_string()).await;
    let socket = socket(&f, "large");
    let server = Server::bind(&socket, Default::default()).await.unwrap();
    let _serve = tokio::spawn(server.serve(
        Arc::new(f.engine.clone()),
        f.engine.events(),
        std::future::pending::<()>(),
    ));
    let mut client = Client::connect(&socket).await.unwrap();

    let patch = |i: usize| {
        json!([{"op": "insert_rule", "section": "rules", "before": 0,
            "value": {"name": format!("rule {i}"), "domain_suffix": "a.example.com", "to": "proxy"}}])
        .to_string()
    };
    let mut plan = PlanRequest {
        facts: Some(PlanFacts::Changed),
        ..ConfigInput::Patch(patch(0)).into()
    };
    let preview = client.call::<ConfigPlan>(&plan).await.unwrap();
    assert!(preview.diff.route_rules_changed && preview.diff.components.is_empty());
    let changed: Vec<_> = preview.facts.iter().map(|f| f.key.as_str()).collect();
    assert!(changed.len() < 10, "{changed:?}");
    assert!(preview.facts_unchanged > nodes as u64 && preview.facts_omitted == 0);
    // As many as fit, and how many more there are.
    plan.facts = Some(PlanFacts::All);
    let all = client.call::<ConfigPlan>(&plan).await.unwrap();
    assert!(all.facts.len() > 100 && all.facts_omitted > 0);
    assert_eq!(
        all.facts.len() as u64 + all.facts_omitted,
        changed.len() as u64 + preview.facts_unchanged
    );
    for i in 0..3 {
        f.engine
            .apply(i as u64 + 1, &ConfigInput::Patch(patch(i)), None, None)
            .await
            .unwrap();
    }

    let history = client
        .call::<ConfigHistory>(&Default::default())
        .await
        .unwrap();
    assert_eq!(history.len(), 4);
    let first = &history[0].changes.items;
    let added = first.iter().find(|i| i.kind == HistoryKind::Node).unwrap();
    assert!(added.count >= nodes as u64);
    assert_eq!(added.names.len(), 8);
    assert!(serde_json::to_vec(&history).unwrap().len() < 16 * 1024);

    let (old, new) = (
        client.config(Some(1)).await.unwrap(),
        client.config(None).await.unwrap(),
    );
    assert_eq!(old.config, large(nodes, 0));
    assert_eq!((old.generation, new.generation), (1, 4));
    assert_eq!(new.config["rules"].as_array().unwrap().len(), 3);
    assert_eq!(new.config["nodes"], old.config["nodes"]);
    let facts = client.config_facts().await.unwrap();
    assert!(facts.facts.len() > nodes);

    client
        .call::<ConfigRollback>(&Rollback {
            profile: None,
            account: None,
            generation: 2,
            base_generation: None,
            connection_policy: None,
            actor: None,
        })
        .await
        .unwrap();
    let back = client.config(None).await.unwrap();
    assert_eq!(back.config["rules"].as_array().unwrap().len(), 1);
    let history = client
        .call::<ConfigHistory>(&Default::default())
        .await
        .unwrap();
    assert_eq!(history.last().unwrap().restored, Some(2));
    let gone = client.config(Some(99)).await.unwrap_err();
    assert!(matches!(gone, ClientError::Remote(e) if e.code == ErrorCode::NotFound as i32));
}
