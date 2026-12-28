//! Configuration layers: temporary modifications stacked on the
//! configuration file (adding, removing, expiry, invalidation, persistence,
//! history and rollback) and writes back to the configuration file.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, EventSubscription, Update,
    types::{ConfigInput, ConnectionPolicy, NewOverlay, PlanTarget, RemoveOverlay, WritePatch},
};
use rivulet_engine::{Engine, EngineError};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use support::*;
use tokio::io::AsyncWriteExt;

fn config(rev: u32) -> Value {
    json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a", "rev": rev},
          {"type": "fake", "name": "b", "label": "b"}],
        "groups": [{"type": "selector", "name": "s", "members": ["a", "b"]}],
        "final": "s",
    })
}

fn overlay(patch: Value) -> NewOverlay {
    NewOverlay {
        replaces_overlays: Vec::new(),
        account: None,
        patch: patch.to_string(),
        expires_in_ms: None,
        note: None,
        actor: Some("agent".into()),
        base_generation: None,
        connection_policy: None,
    }
}

fn upsert_a(rev: u32) -> Value {
    json!([{"op": "upsert", "section": "nodes", "name": "a",
            "value": {"type": "fake", "name": "a", "label": "a", "rev": rev}}])
}

fn remove(id: u64) -> RemoveOverlay {
    RemoveOverlay {
        account: None,
        id,
        actor: Some("person".into()),
        connection_policy: None,
    }
}

/// The next event, failing after [`WAIT`].
async fn next(events: &mut EventSubscription) -> Event {
    match tokio::time::timeout(WAIT, events.recv()).await {
        Ok(Update::Event(notice)) => notice.event,
        Ok(update) => panic!("{update:?}"),
        Err(_) => panic!("no event"),
    }
}

/// Starts an engine on `dir`'s state directory, optionally reading its
/// configuration from (and writing back to) `file`.
async fn boot(f: &Fixture, text: &str, file: Option<&Path>) -> Result<Engine, EngineError> {
    let mut opts = listener_options(&f.dir);
    opts.config_file = file.map(Path::to_path_buf);
    Engine::start(f.hub.registry(), opts, text).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlays_stack_on_the_file_layer_and_are_removed() {
    let f = start_listening(&config(1).to_string()).await;
    let mut events = f.engine.events().subscribe(&[]);
    let added = f.engine.add_overlay(&overlay(upsert_a(9))).await.unwrap();
    assert_eq!((added.id, added.generation), (1, 2));
    assert!(added.expires_at_ms.is_none());
    assert!(matches!(next(&mut events).await, Event::ConfigApplied(v) if v.generation == 2));
    match next(&mut events).await {
        Event::OverlayAdded(o) => {
            assert_eq!(o.id, 1);
            assert_eq!(o.actor.as_deref(), Some("agent"));
            assert_eq!(o.requires[0].section.key(), "nodes");
            assert_eq!(o.requires[0].name, "a");
        }
        other => panic!("{other:?}"),
    }
    let view = f.engine.config_view();
    assert_eq!(view.config["nodes"][0]["rev"], 9);
    assert_eq!(view.file.config["nodes"][0]["rev"], 1);
    assert_eq!(view.overlays.len(), 1);
    assert_eq!(f.engine.overlay_summary().count, 1);

    let history = f.engine.revisions().await;
    let last = history.last().unwrap();
    assert_eq!(last.actor.as_deref(), Some("agent"));
    assert_eq!(last.overlays.len(), 1);
    assert_eq!(last.file_config.as_ref().unwrap()["nodes"][0]["rev"], 1);
    assert_eq!(last.snapshot.config["nodes"][0]["rev"], 9);

    let generation = f.engine.remove_overlay(&remove(1)).await.unwrap();
    assert_eq!(generation, 3);
    assert!(matches!(next(&mut events).await, Event::ConfigApplied(v) if v.generation == 3));
    assert!(matches!(next(&mut events).await, Event::OverlayRemoved(o) if o.id == 1));
    assert_eq!(f.engine.config_view().config["nodes"][0]["rev"], 1);
    assert!(f.engine.overlays().is_empty());
    let history = f.engine.revisions().await;
    let last = history.last().unwrap();
    assert_eq!(last.actor.as_deref(), Some("person"));
    assert!(last.overlays.is_empty() && last.file_config.is_none());
    assert!(matches!(
        f.engine.remove_overlay(&remove(1)).await,
        Err(EngineError::NotFound(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_overlays_change_nothing() {
    let f = start_listening(&config(1).to_string()).await;
    let missing = json!([{"op": "remove", "section": "nodes", "name": "nope"}]);
    assert!(matches!(
        f.engine.add_overlay(&overlay(missing)).await,
        Err(EngineError::InvalidRequest(m)) if m.contains("does not exist")
    ));
    // Removing a component the selector needs fails validation.
    let breaking = json!([{"op": "remove", "section": "nodes", "name": "b"}]);
    assert!(matches!(
        f.engine.add_overlay(&overlay(breaking)).await,
        Err(EngineError::Invalid(_))
    ));
    let mut stale = overlay(upsert_a(2));
    stale.base_generation = Some(7);
    assert!(matches!(
        f.engine.add_overlay(&stale).await,
        Err(EngineError::Conflict { current: 1 })
    ));
    let mut zero = overlay(upsert_a(2));
    zero.expires_in_ms = Some(0);
    assert!(f.engine.add_overlay(&zero).await.is_err());
    assert_eq!(f.engine.generation(), 1);
    assert!(f.engine.overlays().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlays_expire_into_a_new_generation() {
    let f = start_listening(&config(1).to_string()).await;
    let mut events = f.engine.events().subscribe(&[EventKind::OverlayExpired]);
    let mut short = overlay(upsert_a(5));
    short.expires_in_ms = Some(300);
    let added = f.engine.add_overlay(&short).await.unwrap();
    let expires = added.expires_at_ms.unwrap();
    assert_eq!(f.engine.overlay_summary().next_expiry_ms, Some(expires));
    // A longer-lived one stays.
    let mut long = overlay(json!([{"op": "upsert", "section": "nodes", "name": "c",
                                   "value": {"type": "fake", "name": "c", "label": "c"}}]));
    long.expires_in_ms = Some(3_600_000);
    f.engine.add_overlay(&long).await.unwrap();
    assert!(matches!(next(&mut events).await, Event::OverlayExpired(o) if o.id == added.id));
    let view = f.engine.config_view();
    assert_eq!(view.config["nodes"][0]["rev"], 1);
    assert_eq!(view.overlays.len(), 1);
    assert_eq!(view.overlays[0].id, 2);
    assert_eq!(f.engine.generation(), 4);
    let history = f.engine.revisions().await;
    assert_eq!(
        history.last().unwrap().actor.as_deref(),
        Some("overlay expired")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_change_invalidates_overlays_it_breaks() {
    let f = start_listening(&config(1).to_string()).await;
    // 1 modifies `a`; 2 points the selector at a new outbound `c` only;
    // 3 modifies `b`.
    f.engine.add_overlay(&overlay(upsert_a(9))).await.unwrap();
    f.engine
        .add_overlay(&overlay(json!([
            {"op": "upsert", "section": "nodes", "name": "c",
             "value": {"type": "fake", "name": "c", "label": "c"}},
        ])))
        .await
        .unwrap();
    f.engine
        .add_overlay(&overlay(json!([
            {"op": "upsert", "section": "nodes", "name": "b",
             "value": {"type": "fake", "name": "b", "label": "b", "rev": 3}},
        ])))
        .await
        .unwrap();
    // The file drops `a`.
    let mut without_a = config(1);
    without_a["nodes"] = json!([
        {"type": "fake", "name": "b", "label": "b"},
    ]);
    without_a["groups"][0]["members"] = json!(["b"]);
    let preview = f
        .engine
        .plan(&ConfigInput::Config(without_a.to_string()))
        .await
        .unwrap();
    assert_eq!(preview.invalidated.len(), 1);
    assert_eq!(preview.invalidated[0].id, 1);
    assert!(
        preview.invalidated[0]
            .reason
            .contains("nodes 'a' no longer exists"),
        "{}",
        preview.invalidated[0].reason
    );
    let mut events = f
        .engine
        .events()
        .subscribe(&[EventKind::OverlayInvalidated]);
    f.apply(&without_a.to_string(), None).await.unwrap();
    match next(&mut events).await {
        Event::OverlayInvalidated(i) => {
            assert_eq!(i.overlay.id, 1);
            assert!(i.reason.contains("no longer exists"), "{}", i.reason);
        }
        other => panic!("{other:?}"),
    }
    let view = f.engine.config_view();
    let ids: Vec<u64> = view.overlays.iter().map(|o| o.id).collect();
    assert_eq!(ids, [2, 3]);
    assert_eq!(view.config["nodes"][0]["rev"], 3);
    assert!(
        view.config["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["name"] == "c")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_an_overlay_invalidates_those_built_on_it() {
    let f = start_listening(&config(1).to_string()).await;
    f.engine
        .add_overlay(&overlay(json!([
            {"op": "upsert", "section": "nodes", "name": "c",
             "value": {"type": "fake", "name": "c", "label": "c"}},
        ])))
        .await
        .unwrap();
    // Built on overlay 1: modifies `c` and routes to it.
    f.engine
        .add_overlay(&overlay(json!([
            {"op": "upsert", "section": "nodes", "name": "c",
             "value": {"type": "fake", "name": "c", "label": "c", "rev": 2}},
            {"op": "set", "section": "final", "value": "c"},
        ])))
        .await
        .unwrap();
    let mut events = f
        .engine
        .events()
        .subscribe(&[EventKind::OverlayRemoved, EventKind::OverlayInvalidated]);
    f.engine.remove_overlay(&remove(1)).await.unwrap();
    assert!(matches!(next(&mut events).await, Event::OverlayRemoved(o) if o.id == 1));
    assert!(matches!(next(&mut events).await, Event::OverlayInvalidated(i) if i.overlay.id == 2));
    assert!(f.engine.overlays().is_empty());
    assert_eq!(f.engine.config_view().config["final"], "s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlays_survive_restarts_until_they_expire() {
    let f = start_listening(&config(1).to_string()).await;
    f.engine.add_overlay(&overlay(upsert_a(7))).await.unwrap();
    let mut short = overlay(json!([{"op": "set", "section": "final", "value": "b"}]));
    short.expires_in_ms = Some(60_000);
    f.engine.add_overlay(&short).await.unwrap();
    f.engine.shutdown();
    let path = f.dir.path().join("state/overlays.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let short = &mut stored["overlays"][1];
    assert_eq!(short["id"], 2);
    assert!(short["expires_at_ms"].is_number());
    short["expires_at_ms"] = json!(1);
    std::fs::write(path, serde_json::to_vec(&stored).unwrap()).unwrap();
    let f = f.restart(&config(1).to_string()).await;
    let view = f.engine.config_view();
    let ids: Vec<u64> = view.overlays.iter().map(|o| o.id).collect();
    assert_eq!(ids, [1]);
    assert_eq!(view.config["nodes"][0]["rev"], 7);
    assert_eq!(view.config["final"], "s");
    // Identifiers are never reused.
    let added = f.engine.add_overlay(&overlay(upsert_a(8))).await.unwrap();
    assert_eq!(added.id, 3);
    let history = f.engine.revisions().await;
    let startup = history
        .iter()
        .rev()
        .find(|h| h.actor.as_deref() == Some("startup"))
        .unwrap();
    assert_eq!(startup.overlays.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlays_that_keep_the_engine_from_starting_are_dropped() {
    let f = start_listening(&config(1).to_string()).await;
    f.engine.add_overlay(&overlay(upsert_a(7))).await.unwrap();
    f.engine.shutdown();
    // Make the stored overlay one whose outbound fails to build.
    let path = f.dir.path().join("state/overlays.json");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace(r#""rev": 7"#, r#""rev": 7, "mode": "fail_build""#);
    std::fs::write(&path, text).unwrap();
    let f = f.restart(&config(1).to_string()).await;
    let view = f.engine.config_view();
    assert!(view.overlays.is_empty());
    assert_eq!(view.config["nodes"][0]["rev"], 1);
    let stored: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(stored["overlays"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rollback_restores_the_file_layer_and_keeps_overlays() {
    let f = start_listening(&config(1).to_string()).await;
    let mut two = config(2);
    two["final"] = json!("b");
    f.apply(&two.to_string(), None).await.unwrap();
    f.engine
        .add_overlay(&overlay(json!([
            {"op": "upsert", "section": "nodes", "name": "b",
             "value": {"type": "fake", "name": "b", "label": "b", "rev": 5}},
        ])))
        .await
        .unwrap();
    // Generation 3 has the overlay on top of the second file layer.
    f.engine.rollback(1, None, None).await.unwrap();
    let view = f.engine.config_view();
    assert_eq!(view.file.config["nodes"][0]["rev"], 1);
    assert_eq!(view.config["final"], "s");
    assert_eq!(view.config["nodes"][1]["rev"], 5);
    assert_eq!(view.overlays.len(), 1);
    // Rolling back to a generation with overlays restores its file layer only.
    f.engine.rollback(3, None, None).await.unwrap();
    let view = f.engine.config_view();
    assert_eq!(view.file.config["nodes"][0]["rev"], 2);
    assert!(view.file.config["nodes"][1].get("rev").is_none());
    assert_eq!(view.config["nodes"][1]["rev"], 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plans_preview_overlays_and_writes() {
    let f = start_listening(&config(1).to_string()).await;
    let preview = f
        .engine
        .plan_patch(&upsert_a(4).to_string(), PlanTarget::Overlay)
        .await
        .unwrap();
    let affected: Vec<&str> = preview
        .diff
        .affected
        .iter()
        .map(|i| i.id.tag.as_str())
        .collect();
    assert_eq!(affected, ["a", "s"]);
    assert!(f.engine.overlays().is_empty());
    // Without a configuration file there is nothing to write to.
    assert!(matches!(
        f.engine
            .plan_patch(&upsert_a(4).to_string(), PlanTarget::Write)
            .await,
        Err(EngineError::Unsupported(_))
    ));
    assert!(matches!(
        f.engine
            .write_config(&WritePatch {
                base_path: None,
                base_sha256: None,
                account: None,
                patch: Some(upsert_a(4).to_string()),
                config: None,
                base_generation: None,
                actor: None,
                connection_policy: None,
                replaces_overlays: vec![],
                profile: None
            })
            .await,
        Err(EngineError::Unsupported(_))
    ));
    assert_eq!(f.engine.generation(), 1);
}

const COMMENTED: &str = r#"{
  // Node definitions.
  "nodes": [
    // first
    {"type": "fake", "name": "a", "label": "a", "rev": 1},
    {"type": "fake", "name": "b", "label": "b"}],
  "groups": [{"type": "selector", "name": "s", "members": ["a", "b"]}],
  /* fallback */
  "final": "s",
}
"#;

fn write(patch: Value) -> WritePatch {
    WritePatch {
        base_path: None,
        base_sha256: None,
        account: None,
        patch: Some(patch.to_string()),
        config: None,
        base_generation: None,
        actor: Some("person".into()),
        connection_policy: None,
        replaces_overlays: vec![],
        profile: None,
    }
}

/// A fixture whose engine reads `COMMENTED` from `config.jsonc`.
async fn from_file() -> (Fixture, std::path::PathBuf) {
    let f = start_listening(&config(1).to_string()).await;
    f.engine.shutdown();
    let file = f.dir.path().join("config.jsonc");
    std::fs::write(&file, COMMENTED).unwrap();
    let engine = boot(&f, COMMENTED, Some(&file)).await.unwrap();
    let f = Fixture {
        hub: f.hub,
        dir: f.dir,
        engine,
    };
    (f, file)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_edit_the_file_in_place_and_apply_it() {
    let (f, file) = from_file().await;
    let base = f.engine.generation();
    let preview = f
        .engine
        .plan_patch(&upsert_a(2).to_string(), PlanTarget::Write)
        .await
        .unwrap();
    let edited = preview.file.unwrap();
    assert_eq!(edited, COMMENTED.replace(r#""rev": 1}"#, r#""rev": 2}"#));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), COMMENTED);

    let generation = f.engine.write_config(&write(upsert_a(2))).await.unwrap();
    assert_eq!(generation, base + 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
    let view = f.engine.config_view();
    assert!(view.file.from_file);
    assert_eq!(view.config["nodes"][0]["rev"], 2);
    let history = f.engine.revisions().await;
    assert_eq!(history.last().unwrap().actor.as_deref(), Some("person"));

    // Overlays stay on top of what is written.
    f.engine
        .add_overlay(&overlay(
            json!([{"op": "set", "section": "final", "value": "b"}]),
        ))
        .await
        .unwrap();
    f.engine
        .write_config(&write(
            json!([{"op": "remove", "section": "nodes", "name": "b"},
            {"op": "upsert", "section": "groups", "name": "s",
             "value": {"type": "selector", "name": "s", "members": ["a"]}}]),
        ))
        .await
        .unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("// Node definitions.") && text.contains("/* fallback */"),
        "{text}"
    );
    assert!(
        text.contains("// first") && !text.contains(r#""name": "b""#),
        "{text}"
    );
    // The overlay routed to `b`, which is gone.
    assert!(f.engine.overlays().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_refuse_a_file_changed_by_someone_else() {
    let (f, file) = from_file().await;
    let changed = COMMENTED.replace("// first", "// edited by hand");
    std::fs::write(&file, &changed).unwrap();
    assert!(matches!(
        f.engine.write_config(&write(upsert_a(2))).await,
        Err(EngineError::FileChanged(m)) if m.contains("changed since it was last read")
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), changed);
    // Applying the file makes it the known content again.
    f.apply(&changed, None).await.unwrap();
    f.engine.write_config(&write(upsert_a(2))).await.unwrap();
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("// edited by hand")
    );

    // A patch applied in memory makes the layer differ from the file.
    f.engine
        .apply(
            f.engine.generation(),
            &ConfigInput::Patch(upsert_a(3).to_string()),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(!f.engine.config_view().file.from_file);
    assert!(matches!(
        f.engine.write_config(&write(upsert_a(4))).await,
        Err(EngineError::FileChanged(m)) if m.contains("apply the file first")
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_writes_leave_the_file_and_the_generation() {
    let (f, file) = from_file().await;
    let generation = f.engine.generation();
    // A directory where the temporary file goes makes the write fail.
    let tmp = f.dir.path().join("config.jsonc.tmp");
    std::fs::create_dir(&tmp).unwrap();
    assert!(matches!(
        f.engine.write_config(&write(upsert_a(2))).await,
        Err(EngineError::Io(_))
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), COMMENTED);
    assert_eq!(f.engine.generation(), generation);
    assert!(tmp.is_dir());
    std::fs::remove_dir(&tmp).unwrap();

    // So does a change that cannot be prepared.
    let failing = json!([{"op": "upsert", "section": "nodes", "name": "a",
                          "value": {"type": "fake", "name": "a", "label": "a", "mode": "fail_build"}}]);
    assert!(matches!(
        f.engine.write_config(&write(failing)).await,
        Err(EngineError::Prepare { .. })
    ));
    // And an invalid one, located in the edited text.
    let invalid = json!([{"op": "remove", "section": "nodes", "name": "b"}]);
    match f.engine.write_config(&write(invalid)).await {
        Err(EngineError::Invalid(d)) => {
            assert!(d[0].path.starts_with("/groups/0/members"), "{d:?}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), COMMENTED);
    assert_eq!(f.engine.generation(), generation);
    // The file keeps its permissions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        f.engine.write_config(&write(upsert_a(2))).await.unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

const RULED: &str = r#"{

  "nodes": [
    {"type": "fake", "name": "a", "label": "a"},
    {"type": "fake", "name": "b", "label": "b"},
  ],
  "rules": [
      // ads go to b
      {"name": "ads", "domain": ["ads.test"], "to": "b"},
      // video goes to a
      {"name": "video", "domain": ["video.test"], "to": "a"},
    ],
    "final": "a",
}
"#;

/// A fixture whose engine reads `text` from `config.jsonc`.
async fn from_text(text: &str) -> (Fixture, std::path::PathBuf) {
    let f = start_listening(&config(1).to_string()).await;
    f.engine.shutdown();
    let file = f.dir.path().join("config.jsonc");
    std::fs::write(&file, text).unwrap();
    let engine = boot(&f, text, Some(&file)).await.unwrap();
    let f = Fixture {
        hub: f.hub,
        dir: f.dir,
        engine,
    };
    (f, file)
}

/// The comment of each rule in effect that has one, by the rule's name.
fn comments(view: &rivulet_control::types::ConfigView) -> Vec<(String, String)> {
    view.rule_comments
        .iter()
        .map(|c| {
            let rule = &view.config["rules"][c.index as usize];
            (rule["name"].as_str().unwrap().into(), c.text.clone())
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn comments_are_shown_with_the_rules_in_effect_and_written_back() {
    let (f, file) = from_text(RULED).await;
    let shown = || comments(&f.engine.config_view());
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        let own = list.iter().map(|(a, b)| ((*a).into(), (*b).into()));
        own.collect()
    };
    let as_written = pairs(&[("ads", "ads go to b"), ("video", "video goes to a")]);
    assert_eq!(shown(), as_written);

    // Changing only the comment is a change of the file.
    let generation = f.engine.generation();
    let video = json!({"name": "video", "domain": ["video.test"], "to": "a"});
    let change = json!([{"op": "replace_rule", "section": "rules", "rule": "video",
        "value": video, "comment": "看片\n先走 a"}]);
    f.engine.write_config(&write(change)).await.unwrap();
    let text = RULED.replace(
        "      // video goes to a\n",
        "      // 看片\n      // 先走 a\n",
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let written = pairs(&[("ads", "ads go to b"), ("video", "看片\n先走 a")]);
    assert_eq!(shown(), written);
    let history: Vec<Value> = ask(&f.engine, "config.history", json!({})).await;
    assert_eq!(history.last().unwrap()["source"], "write");
    assert_eq!(
        history.last().unwrap()["changes"]["rule_notes"],
        json!([{"first":1,"last":1}])
    );
    let earlier = f.engine.revision_view(generation).await.unwrap();
    assert_eq!(comments(&earlier), as_written);

    // Temporary changes move the rules, and may have comments themselves.
    let site = json!({"name": "site", "domain": ["site.test"], "to": "b"});
    let ops = json!([
        {"op": "insert_rule", "section": "rules", "before": 0, "value": site, "comment": "试试"},
        {"op": "remove_rule", "section": "rules", "rule": "ads"},
        {"op": "rename", "section": "nodes", "name": "a", "to": "A"},
    ]);
    let added = f.engine.add_overlay(&overlay(ops)).await.unwrap();
    let stacked = pairs(&[("site", "试试"), ("video", "看片\n先走 a")]);
    assert_eq!(shown(), stacked);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    f.engine.remove_overlay(&remove(added.id)).await.unwrap();
    assert_eq!(shown(), written);

    // Taking a rule out and putting it back is as it was.
    let change = json!([{"op": "remove_rule", "section": "rules", "rule": "video"}]);
    f.engine.write_config(&write(change)).await.unwrap();
    assert_eq!(shown(), pairs(&[("ads", "ads go to b")]));
    let change = json!([{"op": "insert_rule", "section": "rules", "value": video,
        "comment": "看片\n先走 a"}]);
    f.engine.write_config(&write(change)).await.unwrap();
    assert_eq!(shown(), written);
}

const BLOCKS: &str = include_str!("fixtures/blocks.jsonc");

/// The first of each block and the comments above and below it.
fn blocks(view: &rivulet_control::types::ConfigView) -> Vec<(u64, &str, &str)> {
    view.rule_blocks
        .iter()
        .map(|b| {
            let (above, below) = (b.above.as_deref(), b.below.as_deref());
            (
                b.first,
                above.unwrap_or_default(),
                below.unwrap_or_default(),
            )
        })
        .collect()
}

async fn ask<T: serde::de::DeserializeOwned>(engine: &Engine, method: &str, params: Value) -> T {
    use rivulet_control::{Handler, methods::Request};
    let request = Request::parse(method, params).unwrap();
    let reply = engine.handle(request).await;
    let reply = reply.unwrap_or_else(|e| panic!("{method}: {e:?}"));
    serde_json::from_value(reply.encode(method).unwrap()).unwrap()
}

/// `config.get`, put together from its pages.
async fn paged(engine: &Engine, query: Value) -> (rivulet_control::types::ConfigView, usize) {
    let (mut text, mut query, mut pages) = (String::new(), query, 0);
    loop {
        let page: Value = ask(engine, "config.get", query.clone()).await;
        text.push_str(page["text"].as_str().unwrap());
        pages += 1;
        if page["next"].is_null() {
            return (serde_json::from_str(&text).unwrap(), pages);
        }
        query["offset"] = page["next"].clone();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocks_are_shown_wherever_the_rules_come_from() {
    let written = [(0, "", ""), (1, "at home", "until here"), (3, "", "")];
    let (f, _file) = from_text(BLOCKS).await;
    let view = f.engine.config_view();
    assert_eq!(blocks(&view), written);
    let generation = f.engine.generation();

    // A temporary rule stands where it applies, in the block it is put in.
    let site = json!({"domain": ["site.test"], "to": "b"});
    let ops = json!([{"op": "insert_rule", "section": "rules", "after": 2, "value": site,
        "comment": "for now"}]);
    let added = f.engine.add_overlay(&overlay(ops)).await.unwrap();
    let view = f.engine.config_view();
    let stacked = [(0, "", ""), (1, "at home", "until here"), (4, "", "")];
    assert_eq!(blocks(&view), stacked);
    assert_eq!(view.config["rules"][3]["domain"][0], "site.test");
    let own = view.rule_comments.iter().find(|c| c.index == 3).unwrap();
    assert_eq!(own.beside.as_deref(), Some("for now"));
    let earlier = f.engine.revision_view(generation).await.unwrap();
    assert_eq!(blocks(&earlier), written);
    let there = f.engine.revision_view(added.generation).await.unwrap();
    assert_eq!(blocks(&there), stacked);

    // One that is not in use, and one of many pages.
    let new = json!({"name": "other", "config": BLOCKS});
    let _: Value = ask(&f.engine, "profile.create", new).await;
    let (view, _) = paged(&f.engine, json!({"profile": "other"})).await;
    assert_eq!(blocks(&view), written);
    let many: String = (0..12_000)
        .map(|i| format!("    {{\"domain\": [\"host-{i}.with-a-long-name.example.test\"], \"to\": \"b\"}}, // no. {i}\n"))
        .collect();
    let last = BLOCKS.rfind("  ],").unwrap();
    let large = format!(
        "{}\n    // many\n{many}{}",
        &BLOCKS[..last],
        &BLOCKS[last..]
    );
    f.engine.remove_overlay(&remove(added.id)).await.unwrap();
    f.engine.write_config(&write_text(&large)).await.unwrap();
    let (view, pages) = paged(&f.engine, json!({})).await;
    assert!(pages > 1);
    assert_eq!(blocks(&view)[..3], written);
    assert_eq!(blocks(&view)[3].1, "many");
    let last = view.rule_comments.last().unwrap();
    assert_eq!(last.text, "no. 11999");
    assert_eq!(
        last.index + 1,
        view.config["rules"].as_array().unwrap().len() as u64
    );
}

/// Comments are in a file: what is only in memory has no place for one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_comment_of_a_block_is_only_written_to_a_file() {
    use rivulet_control::{Handler, methods::Request};
    let (f, file) = from_text(BLOCKS).await;
    let title = |first: u64, last: u64, above: &str| {
        json!([{"op": "set_rule_block", "section": "rules", "first": first, "last": last,
                "above": above}])
    };
    let patch = title(1, 2, "in the house").to_string();
    let base = f.engine.generation();
    for (method, params) in [
        ("overlay.add", json!({"patch": patch})),
        ("config.plan", json!({"patch": patch})),
        (
            "config.apply",
            json!({"input": {"patch": patch}, "base_generation": base}),
        ),
    ] {
        let request = Request::parse(method, params).unwrap();
        let refused = f.engine.handle(request).await.unwrap_err();
        let reason = refused.reason_code.unwrap();
        assert_eq!(reason.as_str(), "overlay.rule_comment", "{method}");
    }
    for (first, last, above, reason) in [
        (0, 1, "all", "rules.comment_between"),
        (1, 1, "one", "rules.comment_shared"),
        (1, 2, "{\"to\": \"a\"}", "rules.commented_out"),
    ] {
        let params = json!({"patch": title(first, last, above).to_string()});
        let request = Request::parse("config.write", params).unwrap();
        let refused = f.engine.handle(request).await.unwrap_err();
        assert_eq!(refused.data.unwrap()["diagnostics"][0]["code"], reason);
    }
    assert_eq!(f.engine.generation(), base);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), BLOCKS);

    // It is planned and written like any other change of the file, and one
    // of a configuration that is not in use.
    let new = json!({"name": "other", "config": BLOCKS});
    let _: Value = ask(&f.engine, "profile.create", new).await;
    let written = [(0, "", ""), (1, "in the house", "until here"), (3, "", "")];
    let _: Value = ask(
        &f.engine,
        "config.plan",
        json!({"patch": patch, "target": "write"}),
    )
    .await;
    for profile in [json!({}), json!({"profile": "other"})] {
        let mut change = profile.clone();
        change["patch"] = patch.clone().into();
        let _: Value = ask(&f.engine, "config.write", change).await;
        assert_eq!(blocks(&paged(&f.engine, profile).await.0), written);
    }
    let text = BLOCKS.replace("// at home", "// in the house");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

/// Going back to the generation before a change is its undo: the file is
/// again what it was to the byte, unless something else changed since.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_rules_is_undone_to_the_byte() {
    for text in [BLOCKS.to_owned(), BLOCKS.replace('\n', "\r\n")] {
        let (f, file) = from_text(&text).await;
        let disk = || std::fs::read_to_string(&file).unwrap();
        // One temporary change stays through all of it.
        let site = json!({"name": "site", "domain": ["site.test"], "to": "b"});
        let ops = json!([{"op": "insert_rule", "section": "rules", "value": site}]);
        f.engine.add_overlay(&overlay(ops)).await.unwrap();
        let rules = f.engine.config_view().file.config["rules"].clone();
        let mut off = rules[3].clone();
        off["disabled"] = true.into();
        let block = |mut op: Value| {
            op["op"] = "set_rule_block".into();
            op["section"] = "rules".into();
            json!([op])
        };
        let take = |at: usize| json!({"op": "remove_rule", "section": "rules", "rule": at});
        let changes = [
            json!([take(0)]),
            json!([take(1)]),
            json!([take(3)]),
            json!([take(0), {"op": "insert_rule", "section": "rules", "after": 1, "value": rules[0]}]),
            json!([take(3), {"op": "insert_rule", "section": "rules", "before": 0, "value": rules[3]}]),
            json!([{"op": "replace_rule", "section": "rules", "rule": 3, "value": off}]),
            json!([{"op": "replace_rule", "section": "rules", "rule": 0, "value": rules[0], "comment": ""}]),
            block(json!({"first": 1, "above": "in the house\nand garden", "below": ""})),
            block(json!({"first": 1, "above": ""})),
            block(json!({"first": 3, "above": "films", "below": "to here"})),
            block(json!({"first": 0, "last": 0, "below": "no more"})),
        ];
        for change in changes {
            let before = f.engine.generation();
            let after: Value = ask(
                &f.engine,
                "config.write",
                json!({"patch": change.to_string()}),
            )
            .await;
            assert_ne!(disk(), text, "{change}");
            let undo = json!({"generation": before, "base_generation": after["generation"]});
            let _: Value = ask(&f.engine, "config.rollback", undo).await;
            assert_eq!(disk(), text, "{change}");
            assert_eq!(rule_names(&f).last().unwrap(), "site");
        }
        let before = f.engine.generation();
        let change = json!([take(0)]);
        f.engine.write_config(&write(change)).await.unwrap();
        let mine = f.engine.generation();
        f.engine.write_config(&write(upsert_a(2))).await.unwrap();
        let theirs = disk();
        let undo = rivulet_control::types::Rollback {
            generation: before,
            base_generation: Some(mine),
            ..Default::default()
        };
        let request = rivulet_control::methods::Request::ConfigRollback(undo);
        assert!(
            rivulet_control::Handler::handle(&f.engine, request)
                .await
                .is_err()
        );
        assert_eq!(disk(), theirs);
        f.engine.shutdown();
    }
}

fn rule_names(f: &Fixture) -> Vec<String> {
    f.engine.config_view().config["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_overlays_keep_later_changes_to_other_rules() {
    let (f, file) = from_text(RULED).await;
    // Temporarily send everything for one site through b, first.
    f.engine
        .add_overlay(&overlay(
            json!([{"op": "insert_rule", "section": "rules", "before": 0,
            "value": {"name": "site", "domain": ["site.test"], "to": "b"}}]),
        ))
        .await
        .unwrap();
    assert_eq!(rule_names(&f), ["site", "ads", "video"]);
    // The file's other rules change afterwards, written in place.
    f.engine
        .write_config(&write(
            json!([{"op": "replace_rule", "section": "rules", "rule": "video",
            "value": {"name": "video", "domain": ["video.test", "tv.test"], "to": "b"}}]),
        ))
        .await
        .unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(
        written.contains("// ads go to b") && written.contains("// video goes to a"),
        "{written}"
    );
    assert!(
        written.contains(r#"["video.test", "tv.test"]"#),
        "{written}"
    );
    assert!(
        !written.contains("site.test"),
        "the overlay is not written: {written}"
    );
    // The overlay still sits on top, and the file's change shows through.
    let view = f.engine.config_view();
    assert_eq!(rule_names(&f), ["site", "ads", "video"]);
    assert_eq!(view.config["rules"][2]["domain"][1], "tv.test");
    assert_eq!(view.overlays.len(), 1);
    // An overlay naming a rule the file loses no longer applies.
    f.engine
        .add_overlay(&overlay(
            json!([{"op": "remove_rule", "section": "rules", "rule": "ads"}]),
        ))
        .await
        .unwrap();
    assert_eq!(rule_names(&f), ["site", "video"]);
    let mut events = f
        .engine
        .events()
        .subscribe(&[EventKind::OverlayInvalidated]);
    f.engine
        .write_config(&write(
            json!([{"op": "remove_rule", "section": "rules", "rule": "ads"}]),
        ))
        .await
        .unwrap();
    match next(&mut events).await {
        Event::OverlayInvalidated(i) => {
            assert_eq!(i.overlay.id, 2);
            assert!(i.reason.contains("no rule named 'ads'"), "{}", i.reason);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(rule_names(&f), ["site", "video"]);
    // The history entry of that write lists what it dropped.
    let history = f.engine.revisions().await;
    let last = history.last().unwrap();
    assert_eq!(last.invalidated.len(), 1);
    assert_eq!(last.invalidated[0].overlay.id, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_records_what_made_each_generation() {
    use rivulet_control::types::HistorySource as S;
    let (f, _file) = from_text(RULED).await;
    let added = f
        .engine
        .add_overlay(&overlay(
            json!([{"op": "remove_rule", "section": "rules", "rule": 0}]),
        ))
        .await
        .unwrap();
    f.engine.remove_overlay(&remove(added.id)).await.unwrap();
    f.engine
        .write_config(&write(json!([{"op": "insert_rule", "section": "rules",
            "value": {"name": "late", "domain": ["late.test"], "to": "a"}}])))
        .await
        .unwrap();
    let applied = f
        .engine
        .apply(
            f.engine.generation(),
            &ConfigInput::Config(RULED.into()),
            None,
            None,
        )
        .await
        .unwrap();
    f.engine.rollback(applied - 1, None, None).await.unwrap();
    let mut expiring = overlay(json!([{"op": "remove_rule", "section": "rules", "rule": 0}]));
    expiring.expires_in_ms = Some(50);
    f.engine.add_overlay(&expiring).await.unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    while f.engine.overlays().len() == 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the overlay did not expire"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let sources: Vec<_> = f
        .engine
        .revisions()
        .await
        .iter()
        .filter_map(|h| h.source)
        .collect();
    assert_eq!(
        sources[sources.len() - 8..],
        [
            // `from_text` restarts with another configuration.
            S::StartupChanged,
            S::OverlayAdded,
            S::OverlayRemoved,
            S::Write,
            S::Apply,
            S::Rollback,
            S::OverlayAdded,
            S::OverlayExpired,
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_temporary_site_rule_replaces_its_predecessor_in_one_revision() {
    let (f, _) = from_text(RULED).await;
    let route = |to: &str| {
        overlay(
            json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"name": "site", "domain_suffix": ["site.test"], "to": to}}]),
        )
    };
    let old = f.engine.add_overlay(&route("b")).await.unwrap();
    let history = f.engine.revisions().await.len();
    let mut new = route("a");
    new.replaces_overlays = vec![old.id];
    let mut invalid = route("missing");
    invalid.replaces_overlays = new.replaces_overlays.clone();
    assert!(f.engine.add_overlay(&invalid).await.is_err());
    assert_eq!(f.engine.config_view().config["rules"][0]["to"], "b");
    let added = f.engine.add_overlay(&new).await.unwrap();
    assert_eq!(added.generation, old.generation + 1);
    assert!(matches!(
        f.engine.add_overlay(&new).await,
        Err(EngineError::NotFound(_))
    ));
    let view = f.engine.config_view();
    assert_eq!(view.overlays.len(), 1);
    assert_eq!(view.overlays[0].id, added.id);
    assert_eq!(view.config["rules"][0]["to"], "a");
    assert_eq!(view.config["rules"][1], view.file.config["rules"][0]);
    assert_eq!(f.engine.revisions().await.len(), history + 1);
}

/// Making a temporary modification lasting is one change, not one and a
/// second that takes something back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_replaces_the_overlay_it_makes_lasting() {
    let (f, file) = from_text(RULED).await;
    let rule = json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"domain_suffix": ["site.test"], "to": "b"}}]);
    let mut asked = overlay(rule.clone());
    asked.note = Some("site.test to b".into());
    let added = f.engine.add_overlay(&asked).await.unwrap();
    let other = json!([{"op": "remove_rule", "section": "rules", "rule": "ads"}]);
    let other = f.engine.add_overlay(&overlay(other)).await.unwrap();
    let mut events = f.engine.events().subscribe(&[]);
    let generation = f
        .engine
        .write_config(&WritePatch {
            // One that ended meanwhile is let pass.
            replaces_overlays: vec![added.id, 99],
            ..write(rule)
        })
        .await
        .unwrap();
    assert_eq!(generation, other.generation + 1);
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("site.test")
    );
    let view = f.engine.config_view();
    let targets: Vec<_> = view.config["rules"].as_array().unwrap().iter().collect();
    assert_eq!(targets.len(), 2, "{targets:?}");
    assert_eq!(targets[0]["domain_suffix"], json!(["site.test"]));
    let left: Vec<_> = view.overlays.iter().map(|o| o.id).collect();
    assert_eq!(left, [other.id]);
    assert!(
        matches!(next(&mut events).await, Event::ConfigApplied(v) if v.generation == generation)
    );
    f.engine.remove_overlay(&remove(other.id)).await.unwrap();
    assert!(matches!(next(&mut events).await, Event::ConfigApplied(_)));
    assert!(matches!(next(&mut events).await, Event::OverlayRemoved(o) if o.id == other.id));

    use rivulet_control::{
        Handler,
        methods::{Reply, Request},
        types::ProfileQuery,
    };
    let Reply::ConfigHistory(list) = f
        .engine
        .handle(Request::ConfigHistory(ProfileQuery::default()))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    let [.., first, _, kept, undone] = &list[..] else {
        panic!("{list:?}")
    };
    let said = |entry: &rivulet_control::types::HistoryEntry| {
        serde_json::to_value(&entry.changes.items).unwrap()
    };
    let site = json!([{"kind": "rule", "change": "added", "count": 1, "names": [], "rules":
        [{"field": "domain_suffix", "values": ["site.test"], "count": 1, "to": "b"}]}]);
    assert_eq!(said(first), site);
    assert_eq!(said(kept), site);
    assert_eq!(kept.ended[0].note.as_deref(), Some("site.test to b"));
    assert!(kept.changed.is_empty() && kept.ended.len() == 1);
    assert_eq!(undone.ended[0].id, other.id);
    assert_eq!(said(undone)[0]["names"], json!(["ads"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_view_carries_the_file_text() {
    let (f, file) = from_text(RULED).await;
    assert_eq!(f.engine.config_view().file.text.as_deref(), Some(RULED));
    f.engine
        .write_config(&write(
            json!([{"op": "remove_rule", "section": "rules", "rule": "ads"}]),
        ))
        .await
        .unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        f.engine.config_view().file.text.as_deref(),
        Some(written.as_str())
    );
    // A patch applied in memory is not the file's text.
    f.engine
        .apply(
            f.engine.generation(),
            &ConfigInput::Patch(
                json!([{"op": "remove_rule", "section": "rules", "rule": 0}]).to_string(),
            ),
            None,
            None,
        )
        .await
        .unwrap();
    let view = f.engine.config_view();
    assert!(!view.file.from_file && view.file.text.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_records_a_generation_only_for_a_changed_configuration() {
    use rivulet_control::types::HistorySource as S;
    let f = start_listening(&config(1).to_string()).await;
    let first = f.engine.generation();
    assert_eq!(f.engine.revisions().await[0].source, Some(S::Startup));
    f.engine.shutdown();
    // The same file: the generation continues and nothing is recorded.
    let again = boot(&f, &config(1).to_string(), None).await.unwrap();
    assert_eq!(again.generation(), first);
    assert_eq!(again.revisions().await.len(), 1);
    // The same file and the same temporary modification.
    let added = again.add_overlay(&overlay(upsert_a(9))).await.unwrap();
    again.shutdown();
    let third = boot(&f, &config(1).to_string(), None).await.unwrap();
    assert_eq!(third.generation(), added.generation);
    assert_eq!(third.revisions().await.len(), 2);
    let removed = third.remove_overlay(&remove(added.id)).await.unwrap();
    third.shutdown();
    // A changed file: recorded as found at startup, against the last
    // generation, with the same complete diff an apply has.
    let changed = boot(&f, &config(2).to_string(), None).await.unwrap();
    assert_eq!(changed.generation(), removed + 1);
    let history = changed.revisions().await;
    assert_eq!(history.len(), 4);
    let last = history.last().unwrap();
    assert_eq!(last.source, Some(S::StartupChanged));
    let changed_tags: Vec<String> = last
        .diff
        .components
        .iter()
        .map(|c| c.id.tag.to_string())
        .collect();
    assert_eq!(changed_tags, ["a"]);
    assert!(last.diff.affected.iter().any(|a| a.id.tag.as_str() == "s"));
}

fn write_text(text: &str) -> WritePatch {
    WritePatch {
        base_path: None,
        base_sha256: None,
        account: None,
        patch: None,
        config: Some(text.into()),
        base_generation: None,
        actor: Some("editor".into()),
        connection_policy: None,
        replaces_overlays: vec![],
        profile: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_complete_text_is_previewed_then_written_as_given() {
    use rivulet_control::{
        Handler,
        methods::{Reply, Request},
        types::PlanRequest,
    };
    let (f, file) = from_file().await;
    // A new comment, a field order of its own and a new section.
    let text = COMMENTED
        .replace(
            r#"{"type": "fake", "name": "b", "label": "b"},"#,
            "// the second exit\n    {\"name\": \"b\", \"tag\": \"b\", \"type\": \"fake\", \"rev\": 2},",
        )
        .replace("/* fallback */", "\"latency_test\": {\"timeout\": \"2s\"}, /* fallback */");
    let Reply::ConfigPlan(preview) = f
        .engine
        .handle(Request::ConfigPlan(PlanRequest {
            input: ConfigInput::Config(text.clone()),
            base_dir: None,
            target: Some(PlanTarget::Write),
            facts: None,
            file: true,
            profile: None,
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(preview.file.as_deref(), Some(text.as_str()));
    assert!(preview.diff.latency_test_changed);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), COMMENTED);
    let generation = f.engine.write_config(&write_text(&text)).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert_eq!(
        f.engine.config_view().file.text.as_deref(),
        Some(text.as_str())
    );
    let last = f.engine.revisions().await.pop().unwrap();
    assert_eq!(last.snapshot.generation, generation);
    assert_eq!(last.actor.as_deref(), Some("editor"));
    // Someone else edits the file: a text based on the old one is refused.
    std::fs::write(&file, COMMENTED).unwrap();
    assert!(matches!(
        f.engine.write_config(&write_text(&text)).await,
        Err(EngineError::FileChanged(_))
    ));
    // Exactly one of patch and text.
    let mut both = write_text(&text);
    both.patch = Some("[]".into());
    assert!(matches!(
        f.engine.write_config(&both).await,
        Err(EngineError::InvalidRequest(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn placeholders_of_hidden_values_are_refused_where_they_would_land() {
    let (f, file) = from_file().await;
    let hidden_url = json!([{"op": "set", "section": "rule_sets", "value": [{"name": "r", "type": "remote", "format": "binary",
                       "url": "https://rules.example/a.srs?(redacted)"}]}]);
    let refused = |result: Result<u64, EngineError>| match result {
        Err(EngineError::Invalid(list)) => {
            assert_eq!(list[0].path, "/rule_sets/0/url", "{list:?}");
            assert!(list[0].message.contains("?(redacted)"), "{list:?}");
        }
        other => panic!("{other:?}"),
    };
    refused(f.engine.write_config(&write(hidden_url.clone())).await);
    refused(
        f.engine
            .add_overlay(&overlay(hidden_url.clone()))
            .await
            .map(|o| o.generation),
    );
    let mut config: Value = serde_json::from_str(&config(1).to_string()).unwrap();
    config["rule_sets"] = hidden_url[0]["value"].clone();
    let applied = f
        .engine
        .apply(
            f.engine.generation(),
            &ConfigInput::Config(config.to_string()),
            None,
            None,
        )
        .await;
    refused(applied);
    // So is a hidden password, from any client.
    let hidden = json!([{"op": "upsert", "section": "nodes", "name": "t", "value": {
        "name": "t", "type": "trojan", "server": "t.example:443", "password": "(redacted)"}}]);
    match f.engine.add_overlay(&overlay(hidden)).await {
        Err(EngineError::Invalid(list)) => {
            assert!(list[0].path.ends_with("/password"), "{list:?}");
            assert!(list[0].message.contains("(redacted)"), "{list:?}");
        }
        other => panic!("{other:?}"),
    }
    // The whole text locates the field.
    let text = COMMENTED.replace(
        r#""final": "s","#,
        r#""final": "s", "rule_sets": [{"name": "r", "type": "remote", "format": "binary", "url": "https://rules.example/a.srs?(redacted)"}],"#,
    );
    match f.engine.write_config(&write_text(&text)).await {
        Err(EngineError::Invalid(list)) => assert!(list[0].line > 1, "{list:?}"),
        other => panic!("{other:?}"),
    }
    // A hidden password hash already fails validation, saying why.
    let mut changes = serde_json::Map::new();
    changes.insert(
        "control".into(),
        json!({"accounts":[{"username":"a","password_hash":"(redacted)","level":"read_only"}]}),
    );
    match f
        .engine
        .set_device(rivulet_control::types::DeviceUpdate {
            base_generation: f.engine.generation(),
            changes,
        })
        .await
    {
        Err(EngineError::Invalid(list)) => {
            assert_eq!(list[0].path, "/device/control/accounts/0/password_hash");
            assert!(list[0].message.contains("hidden"), "{list:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), COMMENTED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn section_removal_previews_and_writes_the_same_edit() {
    let (f, file) = from_file().await;
    let with_dns = COMMENTED.replace(
        "  /* fallback */",
        "  // DNS strategy.\n  \"dns\": {\"strategy\": \"ipv4_only\"},\n  /* fallback */",
    );
    f.engine.write_config(&write_text(&with_dns)).await.unwrap();

    let patch = json!([{"op": "remove_section", "section": "dns"}]);
    let preview = f
        .engine
        .plan_patch(&patch.to_string(), PlanTarget::Write)
        .await
        .unwrap();
    assert_eq!(preview.file.as_deref(), Some(COMMENTED));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), with_dns);

    f.engine.write_config(&write(patch)).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), COMMENTED);
    assert!(f.engine.config_view().config.get("dns").is_none());

    let bad = write(json!([{"op": "remove_section", "section": "final"}]));
    let Err(EngineError::Invalid(diagnostics)) = f.engine.write_config(&bad).await else {
        panic!("deleting the explicit final must fail with several outbounds");
    };
    assert!(diagnostics.iter().any(|d| d.path == "/final"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), COMMENTED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editors_compare_the_file_they_opened_before_writing() {
    use rivulet_control::{
        Handler, Origin,
        methods::Request,
        types::{NewProfile, WriteProfile},
    };
    let (f, file) = from_file().await;
    let original = COMMENTED;
    let hash = rivulet_tls::crypto::sha256(&[original.as_bytes()])
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let edited = format!("// new\n{original}");
    let mut write = write_text(&edited);
    write.base_path = Some("another.jsonc".into());
    write.base_sha256 = Some(hash.clone());
    assert!(matches!(
        f.engine.write_config(&write).await,
        Err(EngineError::FileChanged(_))
    ));
    write.base_path = Some(file.to_string_lossy().into_owned());
    assert!(
        f.engine
            .handle_from(Request::ConfigWrite(write.clone()), Origin::Account)
            .await
            .is_err()
    );
    f.engine.write_config(&write).await.unwrap();
    assert!(matches!(
        f.engine.write_config(&write).await,
        Err(EngineError::FileChanged(_))
    ));
    assert_eq!(std::fs::read_to_string(file).unwrap(), edited);

    let name = "other".to_owned();
    f.engine
        .handle(Request::ProfileCreate(NewProfile {
            name: Some(name.clone()),
            config: Some(original.into()),
            ..NewProfile::default()
        }))
        .await
        .unwrap();
    let mut inactive = WriteProfile {
        name: name.clone(),
        config: edited.clone(),
        base_sha256: Some(hash),
    };
    assert!(
        f.engine
            .handle_from(Request::ProfileWrite(inactive.clone()), Origin::Account)
            .await
            .is_err()
    );
    f.engine
        .handle(Request::ProfileWrite(inactive.clone()))
        .await
        .unwrap();
    inactive.config = original.into();
    assert!(
        f.engine
            .handle(Request::ProfileWrite(inactive.clone()))
            .await
            .is_err()
    );
    let other = f.dir.path().join("profiles/other.jsonc");
    assert_eq!(std::fs::read_to_string(&other).unwrap(), edited);
    inactive.base_sha256 = None;
    f.engine
        .handle(Request::ProfileWrite(inactive))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(other).unwrap(), original);
    f.engine.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rollback_writes_the_file_and_lasts() {
    let (f, file) = from_file().await;
    let disk = || std::fs::read_to_string(&file).unwrap();
    let first = f.engine.generation();
    let written = COMMENTED.replace(r#""rev": 1}"#, r#""rev": 2}"#);
    f.engine.write_config(&write_text(&written)).await.unwrap();
    let second = f.engine.generation();
    f.engine.rollback(first, None, None).await.unwrap();
    let restored = f.engine.config_view();
    assert!(restored.file.from_file);
    assert_eq!(restored.file.config["nodes"][0]["rev"], 1);
    assert_eq!(disk(), COMMENTED);
    f.engine.shutdown();

    let engine = boot(&f, &disk(), Some(&file)).await.unwrap();
    assert_eq!(engine.generation(), restored.generation);
    engine.rollback(second, None, None).await.unwrap();
    assert_eq!(disk(), written);
    // What was changed in memory only is gone, and the file as it was.
    let patch = ConfigInput::Patch(upsert_a(7).to_string());
    engine
        .apply(engine.generation(), &patch, None, None)
        .await
        .unwrap();
    engine.rollback(second, None, None).await.unwrap();
    assert_eq!(engine.config_view().file.config["nodes"][0]["rev"], 2);
    assert_eq!(disk(), written);
    // Nobody has seen what the user wrote here.
    let by_hand = written.replace(r#""rev": 2}"#, r#""rev": 3}"#);
    std::fs::write(&file, &by_hand).unwrap();
    let error = engine.rollback(first, None, None).await.unwrap_err();
    assert!(matches!(error, EngineError::FileChanged(_)), "{error:?}");
    assert_eq!(disk(), by_hand);
    engine.shutdown();
}

/// A client that keeps its connection, as browsers do, goes the new way with
/// its next request, and back: only what the rules send elsewhere is cut.
#[tokio::test]
async fn a_site_sent_another_way_reconnects_that_way() {
    let f = start_listening(&config(1).to_string()).await;
    let site = || domain("example.com", 443);
    let (mut kept, mut remote) = f.connect("L1", domain("example.org", 443)).await;
    let (mut client, first) = f.connect("L1", site()).await;
    assert_eq!(first.name, "a");

    let mut send = overlay(
        json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"name": "sent", "domain": "example.com", "to": "b"}}]),
    );
    let preserved = f.engine.add_overlay(&send).await.unwrap();
    assert_eq!(f.engine.flow_count(), 2, "kept unless asked otherwise");
    f.engine
        .remove_overlay(&remove(preserved.id))
        .await
        .unwrap();

    send.connection_policy = Some(ConnectionPolicy::Disconnect);
    let sent = f.engine.add_overlay(&send).await.unwrap();
    assert!(read_to_end(&mut client).await.is_empty());
    let (mut client, second) = f.connect("L1", site()).await;
    assert_eq!(second.name, "b");

    // Taken back as it was made.
    f.engine.remove_overlay(&remove(sent.id)).await.unwrap();
    assert!(read_to_end(&mut client).await.is_empty());
    let (mut client, third) = f.connect("L1", site()).await;
    assert_eq!(third.name, "a");

    // One that ends by itself does the same.
    send.expires_in_ms = Some(2000);
    f.engine.add_overlay(&send).await.unwrap();
    assert!(read_to_end(&mut client).await.is_empty());
    let (mut client, fourth) = f.connect("L1", site()).await;
    assert_eq!(fourth.name, "b");
    assert!(read_to_end(&mut client).await.is_empty());

    // The other site never noticed.
    kept.write_all(b"ping").await.unwrap();
    assert_eq!(read_exact(&mut remote.io, 4).await, b"ping");
}

/// Every generation a change answered with, or was based on, can be gone
/// back to, also where it differs from the next in nothing but the text of
/// the file: each order of temporary modifications, comments, blank space
/// and chosen nodes, over a restart as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_generation_answered_can_be_gone_back_to() {
    #[derive(Clone, Copy, Debug)]
    enum Step {
        Temporary,
        Comment,
        Space,
        Node,
        Same,
    }
    use Step::*;
    const TEXT: &str = r#"{
  "nodes": [
    {"type": "fake", "name": "a", "label": "a"},
    {"type": "fake", "name": "b", "label": "b"}],
  "groups": [{"type": "selector", "name": "s", "members": ["a", "b"]}],
  "rules": [
    {"port": 1, "to": "a"}
  ],
  "final": "s"
}
"#;
    let orders: [&[Step]; 7] = [
        &[Temporary, Comment],
        &[Comment, Temporary, Comment, Space],
        &[Temporary, Space, Temporary, Comment, Node, Comment],
        &[Node, Comment, Node, Space, Temporary],
        &[Same, Comment, Same, Same],
        &[Temporary, Same, Comment, Temporary, Same, Space],
        &[Space, Comment, Space, Comment, Space, Comment],
    ];
    for order in orders {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new();
        let file = dir.path().join("config.jsonc");
        std::fs::write(&file, TEXT).unwrap();
        let start = async || {
            let mut options = options(&dir);
            options.config_file = Some(file.clone());
            // Going back makes generations too.
            options.history_limit = 100;
            Engine::start_from_file(hub.registry(), options)
                .await
                .unwrap()
        };
        let disk = || std::fs::read_to_string(&file).unwrap();
        let mut engine = start().await;
        // Each generation there was, with the file as it was then.
        let mut seen = vec![(engine.generation(), disk())];
        for (i, step) in order.iter().enumerate() {
            let port = 100 + i;
            let answered = match step {
                Temporary => {
                    let rule = json!([{"op": "insert_rule", "section": "rules", "before": 0,
                        "value": {"port": port, "to": "b"}}]);
                    engine.add_overlay(&overlay(rule)).await.unwrap().generation
                }
                Comment => {
                    let last = engine.config_view().file.config["rules"]
                        .as_array()
                        .unwrap()
                        .len()
                        - 1;
                    let block = json!([{"op": "set_rule_block", "section": "rules",
                        "first": last, "above": format!("step {i}")}]);
                    engine.write_config(&write(block)).await.unwrap()
                }
                Space => {
                    let text = disk().replacen("\n  \"final\"", "\n\n  \"final\"", 1);
                    engine.write_config(&write_text(&text)).await.unwrap()
                }
                Node => {
                    let member = if i % 2 == 0 { "b" } else { "a" };
                    engine.select("s", member).await.unwrap();
                    engine.generation()
                }
                Same => engine.write_config(&write_text(&disk())).await.unwrap(),
            };
            assert_eq!(answered, engine.generation(), "{order:?}");
            if seen.last().unwrap().0 != answered {
                seen.push((answered, disk()));
            }
        }
        let check = async |engine: &Engine| {
            let overlays = engine.overlays().len();
            for (generation, text) in seen.iter().chain(seen.iter().rev()) {
                let view = engine.revision_view(*generation).await;
                assert_eq!(view.unwrap().generation, *generation, "{order:?}");
                engine
                    .rollback(*generation, None, None)
                    .await
                    .unwrap_or_else(|e| panic!("{order:?}: {generation}: {e:?}"));
                assert_eq!(&disk(), text, "{order:?}: {generation}");
                assert_eq!(engine.overlays().len(), overlays, "they stay");
            }
        };
        check(&engine).await;
        engine.shutdown();
        engine = start().await;
        check(&engine).await;
        engine.shutdown();
    }
}

/// Two configurations that say the same are still two.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn going_back_finds_which_configuration_it_was() {
    use rivulet_control::{Handler, methods::Request};
    let (f, _) = from_file().await;
    let call = async |method: &str, params: Value| {
        let request = Request::parse(method, params).unwrap();
        let reply = f.engine.handle(request).await.unwrap();
        reply.encode(method).unwrap()
    };
    let current = async || {
        let list = call("profile.list", json!({})).await;
        let list = list.as_array().unwrap().clone();
        let current = list.iter().find(|p| p["current"] == true);
        current.unwrap()["name"].as_str().unwrap().to_owned()
    };
    let first = (f.engine.generation(), current().await);
    let twin = json!({"name": "twin", "config": COMMENTED});
    call("profile.create", twin).await;
    call("profile.switch", json!({"name": "twin"})).await;
    let second = (f.engine.generation(), "twin".to_owned());
    assert_eq!(current().await, second.1);
    for (generation, name) in [&first, &second, &first] {
        f.engine.rollback(*generation, None, None).await.unwrap();
        assert_eq!(&current().await, name);
    }
    // By the name it has now.
    let new = json!({"name": "twin", "new_name": "zwilling"});
    call("profile.rename", new).await;
    f.engine.rollback(second.0, None, None).await.unwrap();
    assert_eq!(current().await, "zwilling");
    f.engine.shutdown();
}

#[tokio::test]
async fn a_file_version_names_which_rule_comment_changed_without_its_text() {
    let (f, _) = from_text(BLOCKS).await;
    let _: Value = ask(
        &f.engine,
        "profile.create",
        json!({"name": "other", "config": BLOCKS}),
    )
    .await;
    let rule = f.engine.config_view().file.config["rules"][0].clone();
    for (op, expected) in [
        (
            json!({"op":"replace_rule","section":"rules","rule":0,"value":rule,"comment":"private"}),
            json!({"first":0,"last":0}),
        ),
        (
            json!({"op":"set_rule_block","section":"rules","first":1,"above":"private"}),
            json!({"first":1,"last":2}),
        ),
        (
            json!({"op":"set_rule_block","section":"rules","first":1,"below":""}),
            json!({"first":1,"last":2,"below":true}),
        ),
    ] {
        let _: Value = ask(
            &f.engine,
            "config.write",
            json!({"profile":"other","patch":json!([op]).to_string()}),
        )
        .await;
        let entries: Vec<Value> =
            ask(&f.engine, "config.history", json!({"profile":"other"})).await;
        let changes = &entries.last().unwrap()["changes"];
        assert_eq!(changes["rule_notes"], json!([expected]), "{changes}");
        assert_eq!(changes["route_rules_changed"], false);
        assert!(!entries.iter().any(|e| e.to_string().contains("private")));
    }
}

#[tokio::test]
async fn moving_or_removing_the_last_member_takes_its_notes_and_undo_restores_the_bytes() {
    let (f, file) = from_text(BLOCKS).await;
    let remove = json!({"op":"remove_rule","section":"rules","rule":1});
    f.engine
        .write_config(&write(json!([remove])))
        .await
        .unwrap();
    let original = std::fs::read(&file).unwrap();
    let current = f.engine.config_view();
    let last = &current.config["rules"][1];
    let insert = json!({"op":"insert_rule","section":"rules","before":0,"value":last});
    for patch in [json!([remove]), json!([remove, insert])] {
        let before = f.engine.generation();
        let after = f.engine.write_config(&write(patch.clone())).await.unwrap();
        let view = f.engine.config_view();
        let moved = patch.as_array().unwrap().len() == 2;
        for word in ["at home", "the printer, too", "until here"] {
            let found = view
                .rule_comments
                .iter()
                .filter(|c| c.text.contains(word))
                .map(|c| c.index)
                .collect::<Vec<_>>();
            assert_eq!(found, if moved { vec![0] } else { vec![] }, "{view:?}");
            assert_eq!(
                std::fs::read_to_string(&file)
                    .unwrap()
                    .matches(word)
                    .count(),
                usize::from(moved)
            );
        }
        let _: Value = ask(
            &f.engine,
            "config.rollback",
            json!({"generation":before,"base_generation":after}),
        )
        .await;
        assert_eq!(std::fs::read(&file).unwrap(), original);
    }
}
