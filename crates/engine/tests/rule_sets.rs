//! Local rule sets: loading, explicit reload and polling.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Notice, Update,
    methods::{Reply, Request},
    types::{Explain, ExplainSubject},
};
use serde_json::json;
use std::time::Duration;
use support::*;

fn config() -> String {
    json!({

        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
        ],
        "rule_sets": [{"name": "listed", "type": "local", "format": "source", "path": "listed.json"}],
            "rules": [{"rule_set": "listed", "to": "a"}],
            "final": "b",
    })
    .to_string()
}
fn write_set(dir: &std::path::Path, domain: &str) {
    let set = json!({"version": 3, "rules": [{"domain": [domain]}]});
    std::fs::write(dir.join("listed.json"), set.to_string()).unwrap();
}
async fn outbound_for(f: &Fixture, destination: &str) -> String {
    let Reply::RouteExplain(v) = f
        .engine
        .handle(Request::RouteExplain(Explain::from(
            ExplainSubject::Destination(destination.into()),
        )))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    v["route"]["outbound"].as_str().unwrap().to_string()
}

async fn fixture(poll: Option<Duration>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    write_set(dir.path(), "example.org");
    let hub = Hub::new();
    let mut opts = listener_options(&dir);
    opts.rule_set_poll_interval = poll;
    let engine = rivulet_engine::Engine::start(hub.registry(), opts, &config())
        .await
        .unwrap();
    Fixture { hub, dir, engine }
}

#[tokio::test]
async fn reload_replaces_tables_without_a_new_generation() {
    let f = fixture(None).await;
    assert_eq!(outbound_for(&f, "example.org:443").await, "a");
    assert_eq!(outbound_for(&f, "example.net:443").await, "b");
    assert!(!f.engine.reload_files().await.unwrap(), "unchanged");
    let mut events = f.engine.events().subscribe(&[EventKind::RuleSetUpdated]);
    write_set(f.dir.path(), "example.net");
    assert!(f.engine.reload_files().await.unwrap());
    assert_eq!(f.engine.generation(), 1);
    assert_eq!(f.engine.snapshot().rule_sets_revision(), 1);
    assert_eq!(outbound_for(&f, "example.org:443").await, "b");
    assert_eq!(outbound_for(&f, "example.net:443").await, "a");
    match events.recv().await {
        Update::Event(Notice {
            event: Event::RuleSetUpdated(tag),
            ..
        }) => assert_eq!(tag, "listed"),
        other => panic!("{other:?}"),
    }
}

/// Writes of the same length within one tick of the file system's clock
/// leave the same size and times.
#[tokio::test]
async fn quick_rewrites_of_the_same_length_are_all_taken() {
    let f = fixture(None).await;
    for n in 0..100 {
        let [now, before] = [n % 2, 1 - n % 2].map(|n| ["example.net", "example.org"][n]);
        write_set(f.dir.path(), now);
        assert!(f.engine.reload_files().await.unwrap(), "write {n}");
        assert_eq!(outbound_for(&f, &format!("{now}:443")).await, "a");
        assert_eq!(outbound_for(&f, &format!("{before}:443")).await, "b");
    }
}

#[tokio::test]
async fn broken_rule_set_keeps_the_previous_tables() {
    use rivulet_control::{RuleSetErrorKind, RuleSetFallback};
    let f = fixture(None).await;
    let mut events = f.engine.events().subscribe(&[EventKind::RuleSetFailed]);
    std::fs::write(f.dir.path().join("listed.json"), "{").unwrap();
    assert!(f.engine.reload_files().await.is_err());
    assert_eq!(f.engine.snapshot().rule_sets_revision(), 0);
    assert_eq!(outbound_for(&f, "example.org:443").await, "a");
    let failure = match tokio::time::timeout(WAIT, events.recv()).await {
        Ok(Update::Event(Notice {
            event: Event::RuleSetFailed(failure),
            ..
        })) => failure,
        other => panic!("{other:?}"),
    };
    assert_eq!(failure.tag, "listed");
    assert_eq!(failure.category, RuleSetErrorKind::InvalidContent);
    assert_eq!(failure.fallback, RuleSetFallback::Previous);
    assert_eq!(failure.next_attempt_ms, None);
    // The same failure is announced once.
    assert!(f.engine.reload_files().await.is_err());
    std::fs::remove_file(f.dir.path().join("listed.json")).unwrap();
    assert!(f.engine.reload_files().await.is_err());
    let Ok(Update::Event(Notice {
        event: Event::RuleSetFailed(failure),
        ..
    })) = tokio::time::timeout(WAIT, events.recv()).await
    else {
        panic!("no second failure")
    };
    assert_eq!(failure.category, RuleSetErrorKind::Read);
}

#[tokio::test]
async fn changed_files_are_picked_up_by_polling() {
    let f = fixture(Some(Duration::from_millis(20))).await;
    write_set(f.dir.path(), "polled.example.net");
    tokio::time::timeout(WAIT, async {
        while f.engine.snapshot().rule_sets_revision() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("rule set was not reloaded");
    assert_eq!(outbound_for(&f, "polled.example.net:443").await, "a");
}

/// The system reports the change: no polling within the test's time.
#[tokio::test]
async fn changed_files_are_noticed_without_polling() {
    let f = fixture(Some(Duration::from_secs(3600))).await;
    // Written in place, then replaced by a rename as editors save.
    for (n, domain) in ["written.example.net", "renamed.example.net"]
        .iter()
        .enumerate()
    {
        if n == 0 {
            write_set(f.dir.path(), domain);
        } else {
            let tmp = f.dir.path().join("tmp");
            std::fs::create_dir(&tmp).unwrap();
            write_set(&tmp, domain);
            std::fs::rename(tmp.join("listed.json"), f.dir.path().join("listed.json")).unwrap();
        }
        tokio::time::timeout(WAIT, async {
            while outbound_for(&f, &format!("{domain}:443")).await != "a" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{domain}: rule set was not reloaded"));
    }
}

#[tokio::test]
async fn relative_paths_follow_the_base_directory_of_each_generation() {
    use rivulet_control::types::{ConfigInput, PlanRequest};
    use rivulet_engine::EngineError;
    let f = fixture(None).await;
    let sub = f.dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    write_set(&sub, "sub.example");
    let text = config();
    let input = ConfigInput::Config(text.replace("\"b\"}", "\"b\", \"rev\": 2}"));
    // Without a base, the current one (the startup directory) applies.
    let preview = f.engine.plan(&input).await.unwrap();
    assert_eq!(preview.base_generation, 1);
    // A base must be absolute and is meaningless for a patch.
    for (input, base) in [
        (input.clone(), std::path::Path::new("sub")),
        (ConfigInput::Patch("[]".into()), sub.as_path()),
    ] {
        assert!(matches!(
            f.engine.apply_from(1, &input, Some(base), None, None).await,
            Err(EngineError::InvalidRequest(_))
        ));
    }
    // With the subdirectory as base, its rule set is used, also by plans.
    let Reply::ConfigPlan(_) = f
        .engine
        .handle(Request::ConfigPlan(PlanRequest {
            input: input.clone(),
            base_dir: Some(sub.to_string_lossy().into_owned()),
            target: None,
            facts: None,
            file: false,
            profile: None,
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    f.engine
        .apply_from(1, &input, Some(&sub), None, None)
        .await
        .unwrap();
    assert_eq!(f.engine.snapshot().base_dir(), Some(sub.as_path()));
    assert_eq!(outbound_for(&f, "sub.example:443").await, "a");
    assert_eq!(outbound_for(&f, "example.org:443").await, "b");
    // Reloads read the file next to the generation's configuration.
    write_set(&sub, "changed.example");
    assert!(f.engine.reload_files().await.unwrap());
    assert_eq!(outbound_for(&f, "changed.example:443").await, "a");
    // Rolling back restores the base of the restored generation.
    f.engine.rollback(1, None, None).await.unwrap();
    assert_eq!(f.engine.snapshot().base_dir(), Some(f.dir.path()));
    assert_eq!(outbound_for(&f, "example.org:443").await, "a");
    let history = f.engine.revisions().await;
    assert_eq!(
        history[1].base_dir.as_deref(),
        Some(sub.to_string_lossy().as_ref())
    );
}

#[tokio::test]
async fn plan_lists_rule_set_changes() {
    use rivulet_config::Change;
    use rivulet_control::types::ConfigInput;
    use rivulet_core::component::ComponentKind;
    let f = fixture(None).await;
    write_set(f.dir.path(), "example.net");
    std::fs::copy(
        f.dir.path().join("listed.json"),
        f.dir.path().join("moved.json"),
    )
    .unwrap();
    std::fs::copy(
        f.dir.path().join("listed.json"),
        f.dir.path().join("extra.json"),
    )
    .unwrap();
    let with_sets = |sets: serde_json::Value, rules: serde_json::Value| {
        let mut config: serde_json::Value = serde_json::from_str(&config()).unwrap();
        config["rule_sets"] = sets;
        config["rules"] = rules;
        config.to_string()
    };
    let set = |tag: &str, path: &str| json!({"name": tag, "type": "local", "format": "source", "path": path});
    let rule_sets = |preview: &rivulet_control::types::Preview| -> Vec<(String, Change)> {
        preview
            .diff
            .components
            .iter()
            .filter(|c| c.id.kind == ComponentKind::RuleSet)
            .map(|c| (c.id.tag.to_string(), c.change))
            .collect()
    };
    // Only the file's content changed: not a configuration change.
    let preview = f.engine.plan(&ConfigInput::Config(config())).await.unwrap();
    assert!(rule_sets(&preview).is_empty());
    assert!(preview.diff.affected.is_empty());
    // A moved file and a new set are; so is a removed one.
    let next = with_sets(
        json!([set("listed", "moved.json"), set("extra", "extra.json")]),
        json!([{"rule_set": ["listed", "extra"], "to": "a"}]),
    );
    let preview = f
        .engine
        .plan(&ConfigInput::Config(next.clone()))
        .await
        .unwrap();
    assert_eq!(
        rule_sets(&preview),
        [
            ("extra".to_owned(), Change::Added),
            ("listed".to_owned(), Change::Modified),
        ]
    );
    assert_eq!(preview.affected_flows, 0);
    f.apply(&next, None).await.unwrap();
    let preview = f
        .engine
        .plan(&ConfigInput::Config(with_sets(
            json!([set("listed", "moved.json")]),
            json!([{"rule_set": "listed", "to": "a"}]),
        )))
        .await
        .unwrap();
    assert_eq!(rule_sets(&preview), [("extra".to_owned(), Change::Removed)]);
    // The history records rule-set changes too.
    let history = f.engine.revisions().await;
    let startup = &history[history.len() - 2].diff;
    assert!(
        startup
            .components
            .iter()
            .any(|c| c.id.kind == ComponentKind::RuleSet
                && c.id.tag.as_str() == "listed"
                && c.change == Change::Added)
    );
}

#[tokio::test]
async fn local_blocking_entries_follow_rule_set_updates() {
    let f = fixture(None).await;
    let mut cfg: serde_json::Value = serde_json::from_str(&config()).unwrap();
    cfg["rules"] = json!([{"rule_set":"listed","to":"a"},{"rule_set":"listed","to":"block"}]);
    f.apply(&cfg.to_string(), None).await.unwrap();
    for (name, other) in [("nas.lan", "printer.local"), ("printer.local", "nas.lan")] {
        write_set(f.dir.path(), name);
        assert!(f.engine.reload_files().await.unwrap());
        assert_eq!(outbound_for(&f, &format!("{name}:443")).await, "block");
        assert_eq!(outbound_for(&f, &format!("{other}:443")).await, "direct");
    }
}
