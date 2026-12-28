//! Configuration history and generations: every change that takes a
//! generation is recorded, a start that changes nothing records nothing,
//! and repeated generations left by earlier daemons fold into the newest.
mod support;
use rivulet_control::types::{
    DeviceUpdate, HistoryLayer, HistorySource as S, NewOverlay, RemoveOverlay,
};
use rivulet_engine::{Engine, Revision};
use serde_json::{Value, json};
use support::*;

fn config(rev: u32) -> String {
    json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a", "rev": rev},
          {"type": "fake", "name": "b", "label": "b"}],
        "groups": [{"type": "selector", "name": "s", "members": ["a", "b"]}],
        "final": "s",
    })
    .to_string()
}

/// The generations retained, oldest first.
fn generations(history: &[Revision]) -> Vec<u64> {
    history.iter().map(|h| h.snapshot.generation).collect()
}

/// Asserts that the history holds every generation up to the current one,
/// each showing a change from the one before it.
async fn assert_consistent(engine: &Engine) {
    let history = engine.revisions().await;
    let current = engine.generation();
    assert_eq!(
        generations(&history),
        (1..=current).collect::<Vec<_>>(),
        "every generation is recorded"
    );
    for entry in &history[1..] {
        assert!(
            !entry.diff.is_empty() || !entry.changed.is_empty(),
            "generation {} shows no change",
            entry.snapshot.generation
        );
    }
}

async fn restart(f: Fixture, text: &str) -> Fixture {
    f.stop().await;
    let engine = Engine::start(f.hub.registry(), options(&f.dir), text)
        .await
        .unwrap();
    Fixture { engine, ..f }
}

fn device_update(engine: &Engine, users: &[&str]) -> DeviceUpdate {
    DeviceUpdate {
        base_generation: engine.device_settings().generation,
        changes: json!({"control": {"unix_users": users}})
            .as_object()
            .unwrap()
            .clone(),
    }
}

#[tokio::test]
async fn repeated_starts_continue_the_generation() {
    let mut f = start(&config(1)).await;
    assert_eq!(f.engine.generation(), 1);
    for _ in 0..3 {
        f = restart(f, &config(1)).await;
        assert_eq!(f.engine.generation(), 1);
        let history = f.engine.revisions().await;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].source, Some(S::Startup));
    }
}

#[tokio::test]
async fn a_start_with_another_configuration_is_a_change_from_the_last() {
    let f = start(&config(1)).await;
    let f = restart(f, &config(2)).await;
    assert_eq!(f.engine.generation(), 2);
    let history = f.engine.revisions().await;
    let last = history.last().unwrap();
    assert_eq!(last.source, Some(S::StartupChanged));
    let changed: Vec<_> = last
        .diff
        .components
        .iter()
        .map(|c| c.id.tag.to_string())
        .collect();
    // Against the last generation, not an empty configuration.
    assert_eq!(changed, ["a"]);
    assert!(last.changed.is_empty());
    assert_consistent(&f.engine).await;
}

#[tokio::test]
async fn a_start_with_other_device_settings_names_them() {
    let f = start(&config(1)).await;
    f.engine.shutdown();
    let opts = options(&f.dir);
    write_device(&opts, &json!({"control": {"unix_users": ["other"]}}));
    let f = restart(f, &config(1)).await;
    assert_eq!(f.engine.generation(), 2);
    let last = f.engine.revisions().await.pop().unwrap();
    assert_eq!(last.source, Some(S::StartupChanged));
    assert_eq!(last.changed, [HistoryLayer::Device]);
    // The history names the change without showing the settings.
    assert!(!serde_json::to_string(&last).unwrap().contains("other"));
    assert_consistent(&f.engine).await;
    let f = restart(f, &config(1)).await;
    assert_eq!(f.engine.generation(), 2);
}

#[tokio::test]
async fn device_changes_are_recorded_generations() {
    let f = start(&config(1)).await;
    let generation = f
        .engine
        .set_device(device_update(&f.engine, &["one"]))
        .await
        .unwrap();
    assert_eq!(generation, 2);
    // Setting what is already set takes no generation.
    let again = f
        .engine
        .set_device(device_update(&f.engine, &["one"]))
        .await
        .unwrap();
    assert_eq!((again, f.engine.generation()), (2, 2));
    let last = f.engine.revisions().await.pop().unwrap();
    assert_eq!(last.snapshot.generation, 2);
    assert_eq!(last.source, Some(S::Device));
    assert_eq!(last.changed, [HistoryLayer::Device]);
    // Going back changes no device settings: it is no version of its own.
    let list = f.engine.history().await;
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].generation, list[0].source), (2, Some(S::Startup)));
    assert!(list[0].changed.is_empty());
    f.apply(&config(2), None).await.unwrap();
    assert_consistent(&f.engine).await;
    let list = f.engine.history().await;
    let generations: Vec<_> = list.iter().map(|e| e.generation).collect();
    assert_eq!(generations, [2, 3]);
    // The device settings and configuration of generation 3 are the ones
    // retained: a start continues it.
    let f = restart(f, &config(2)).await;
    assert_eq!(f.engine.generation(), 3);
    assert_consistent(&f.engine).await;
}

#[tokio::test]
async fn overlays_take_recorded_generations() {
    let f = start(&config(1)).await;
    let added = f
        .engine
        .add_overlay(&NewOverlay {
            replaces_overlays: Vec::new(),
            account: None,
            patch: json!([{"op": "upsert", "section": "nodes", "name": "a",
                "value": {"type": "fake", "name": "a", "label": "a", "rev": 9}}])
            .to_string(),
            expires_in_ms: None,
            note: None,
            actor: None,
            base_generation: None,
            connection_policy: None,
        })
        .await
        .unwrap();
    assert_eq!(added.generation, 2);
    let removed = f
        .engine
        .remove_overlay(&RemoveOverlay {
            account: None,
            id: added.id,
            actor: None,
            connection_policy: None,
        })
        .await
        .unwrap();
    assert_eq!(removed, 3);
    let history = f.engine.revisions().await;
    let sources: Vec<_> = history.iter().filter_map(|h| h.source).collect();
    assert_eq!(sources, [S::Startup, S::OverlayAdded, S::OverlayRemoved]);
    assert!(history[2].changed.contains(&HistoryLayer::Overlays));
    assert_consistent(&f.engine).await;
}

#[tokio::test]
async fn changes_through_the_panel_record_the_account() {
    use rivulet_control::{
        Event, EventKind, EventSource, Handler, Notice, Update,
        methods::Request,
        types::{Mode, Rollback},
    };
    let f = start(&config(1)).await;
    let mut events = f.engine.events().subscribe(&[
        EventKind::ConfigApplied,
        EventKind::OverlayAdded,
        EventKind::ModeChanged,
    ]);
    let added = f
        .engine
        .add_overlay(&NewOverlay {
            replaces_overlays: Vec::new(),
            patch: json!([{"op": "upsert", "section": "nodes", "name": "a",
                "value": {"type": "fake", "name": "a", "label": "a", "rev": 9}}])
            .to_string(),
            expires_in_ms: None,
            note: None,
            actor: Some("admin".into()),
            account: Some("admin".into()),
            base_generation: None,
            connection_policy: None,
        })
        .await
        .unwrap();
    f.engine
        .handle(Request::ConfigRollback(Rollback {
            profile: None,
            generation: 1,
            base_generation: None,
            connection_policy: None,
            actor: Some("admin".into()),
            account: Some("admin".into()),
        }))
        .await
        .unwrap();
    f.engine
        .handle(Request::ModeSet(Mode {
            mode: "global".into(),
            actor: Some("admin".into()),
            account: Some("admin".into()),
        }))
        .await
        .unwrap();
    let mut accounts = Vec::new();
    while accounts.len() < 4 {
        let Update::Event(Notice { event, .. }) = events.recv().await else {
            continue;
        };
        accounts.push(match event {
            Event::ConfigApplied(c) => c.account,
            Event::OverlayAdded(o) => o.account,
            Event::ModeChanged(m) => m.account,
            other => panic!("{other:?}"),
        });
    }
    assert!(
        accounts.iter().all(|a| a.as_deref() == Some("admin")),
        "{accounts:?}"
    );
    let history = f.engine.revisions().await;
    assert_eq!(history[1].account.as_deref(), Some("admin"));
    assert_eq!(history[1].source, Some(S::OverlayAdded));
    assert_eq!(f.engine.overlays()[0].id, added.id);
    // Local clients name themselves only.
    assert_eq!(history[0].account, None);
}

#[tokio::test]
async fn a_failed_apply_takes_no_generation() {
    let f = start(&config(1)).await;
    let broken = json!({"final": "missing"}).to_string();
    assert!(f.apply(&broken, None).await.is_err());
    assert_eq!(f.engine.generation(), 1);
    assert_eq!(f.engine.revisions().await.len(), 1);
    assert_eq!(f.apply(&config(2), None).await.unwrap(), 2);
    assert_consistent(&f.engine).await;
}

/// The history file as earlier daemons wrote it: no device settings and no
/// `changed`.
fn legacy(entry: &Value, generation: u64, source: &str) -> Value {
    let mut entry = entry.clone();
    let object = entry.as_object_mut().unwrap();
    object.remove("device");
    object.remove("changed");
    object["source"] = json!(source);
    entry["snapshot"]["generation"] = json!(generation);
    entry
}

/// `plan` with nothing changed in it.
fn nothing(plan: &Value) -> Value {
    let mut plan = plan.clone();
    for component in plan["components"].as_array_mut().unwrap() {
        component["change"] = json!("unchanged");
    }
    plan["affected"] = json!([]);
    for (key, value) in plan.as_object_mut().unwrap() {
        if key.ends_with("_changed") {
            *value = json!(false);
        }
    }
    plan
}

#[tokio::test]
async fn repeated_generations_left_behind_fold_into_the_newest() {
    // Two real generations to build the old file from.
    let f = start(&config(1)).await;
    f.apply(&config(2), None).await.unwrap();
    f.engine.shutdown();
    let path = options(&f.dir).state_dir.join("config-history.json");
    let written: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let (one, two) = (&written[0], &written[1]);
    // Nine identical starts, each diffed against an empty configuration,
    // then a real change, a start that changed nothing and showed
    // "no changes", and another real change; generation 12 was taken by a
    // device change and never recorded.
    let mut old: Vec<Value> = (1..=9).map(|g| legacy(one, g, "startup")).collect();
    old.push(legacy(two, 10, "apply"));
    let mut silent = legacy(two, 11, "startup_changed");
    silent["diff"] = nothing(&two["diff"]);
    old.push(silent);
    old.push(legacy(one, 13, "apply"));
    std::fs::write(&path, serde_json::to_string(&old).unwrap()).unwrap();

    let f = restart(f, &config(1)).await;
    let history = f.engine.revisions().await;
    assert_eq!(generations(&history), [9, 11, 13]);
    let sources: Vec<_> = history.iter().filter_map(|h| h.source).collect();
    // Each kept generation shows the change into its state.
    assert_eq!(sources, [S::Startup, S::Apply, S::Apply]);
    assert!(!history[1].diff.is_empty());
    // The start continues the newest, and the file holds the folded history.
    assert_eq!(f.engine.generation(), 13);
    let stored: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(stored.len(), 3);
    // The next change continues after it.
    assert_eq!(f.apply(&config(3), None).await.unwrap(), 14);
}
