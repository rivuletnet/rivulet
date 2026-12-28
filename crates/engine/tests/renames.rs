//! Renaming a component in place: everything the engine keeps by name
//! follows, in the file and in temporary modifications.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Update,
    methods::{Reply, Request},
    types::{Empty, LatencyTest, NewOverlay, RemoveOverlay, RouteHits, RuntimeState, WritePatch},
};
use rivulet_engine::Engine;
use serde_json::{Value, json};
use support::*;

const FILE: &str = r#"{
  "nodes": [
    // The first one.
    {"type": "fake", "name": "a", "label": "a", "mode": "refuse"},
    {"type": "fake", "name": "b", "label": "b", "mode": "refuse"}, // the second
    {"type": "fake", "name": "c", "label": "c", "mode": "refuse", "detour": "b"},
    {"type": "fake", "name": "d", "label": "d"},
  ],
  "endpoints": [{"type": "fake", "name": "home", "listen": "E1", "label": "home"}],
  "groups": [
    {"type": "selector", "name": "s", "members": ["a", "b", "c", "d"]},
    {"type": "selector", "name": "unset", "members": ["b", "a"]},
  ],
  "rules": [
    {"name": "video", "domain": ["video.test"], "to": "s"},
  ],
  "final": "d", // fallback
  "latency_test": {"url": "http://127.0.0.1:9/"},
}
"#;

/// An engine that reads [`FILE`] from `config.jsonc`.
async fn from_file() -> (Fixture, std::path::PathBuf) {
    let hub = Hub::new();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.jsonc");
    std::fs::write(&file, FILE).unwrap();
    let engine = boot(&hub, &dir, &file).await;
    (Fixture { hub, dir, engine }, file)
}

async fn boot(
    hub: &std::sync::Arc<Hub>,
    dir: &tempfile::TempDir,
    file: &std::path::Path,
) -> Engine {
    let mut opts = listener_options(dir);
    opts.config_file = Some(file.to_path_buf());
    let text = std::fs::read_to_string(file).unwrap();
    Engine::start(hub.registry(), opts, &text).await.unwrap()
}

fn rename(section: &str, name: &str, to: &str) -> Value {
    json!({"op": "rename", "section": section, "name": name, "to": to})
}

async fn write(engine: &Engine, patch: Value) {
    engine
        .write_config(&WritePatch {
            base_path: None,
            base_sha256: None,
            account: None,
            patch: Some(patch.to_string()),
            config: None,
            base_generation: None,
            actor: None,
            replaces_overlays: vec![],
            connection_policy: None,
            profile: None,
        })
        .await
        .unwrap();
}

async fn add(engine: &Engine, patch: Value, expires_in_ms: Option<u64>) -> u64 {
    engine
        .add_overlay(&NewOverlay {
            replaces_overlays: Vec::new(),
            account: None,
            patch: patch.to_string(),
            expires_in_ms,
            note: None,
            actor: None,
            base_generation: None,
            connection_policy: None,
        })
        .await
        .unwrap()
        .id
}

async fn state(engine: &Engine) -> RuntimeState {
    let Ok(Reply::StateGet(state)) = engine.handle(Request::StateGet(Empty {})).await else {
        panic!("state.get failed")
    };
    state
}

async fn hits(engine: &Engine) -> RouteHits {
    let Ok(Reply::RouteHitsMethod(hits)) = engine.handle(Request::RouteHitsMethod(Empty {})).await
    else {
        panic!("route.hits failed")
    };
    hits
}

async fn test(engine: &Engine, outbounds: &[&str]) {
    engine
        .handle(Request::OutboundsTest(LatencyTest {
            outbounds: outbounds.iter().map(|&name| name.to_owned()).collect(),
            url: None,
            timeout_ms: Some(1000),
        }))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_written_rename_takes_everything_along() {
    let (f, file) = from_file().await;
    f.engine.select("s", "b").await.unwrap();
    test(&f.engine, &["a", "b", "c"]).await;
    let mut events = f.engine.events().subscribe(&[EventKind::SelectorChanged]);
    write(
        &f.engine,
        json!([rename("nodes", "b", "B2"), rename("groups", "s", "main")]),
    )
    .await;
    let text = std::fs::read_to_string(&file).unwrap();
    let expected = FILE
        .replace(r#""name": "b""#, r#""name": "B2""#)
        .replace(r#""detour": "b""#, r#""detour": "B2""#)
        .replace(r#"["a", "b","#, r#"["a", "B2","#)
        .replace(r#"["b", "a"]"#, r#"["B2", "a"]"#)
        .replace(r#""name": "s""#, r#""name": "main""#)
        .replace(r#""to": "s""#, r#""to": "main""#);
    assert_eq!(text, expected);
    assert_eq!(f.engine.selected("main").as_deref(), Some("B2"));
    let now = state(&f.engine).await;
    // The node below `c` has another name, and is the same one.
    let tested: Vec<_> = now.latency.keys().map(String::as_str).collect();
    assert_eq!(tested, ["B2", "a", "c"]);
    assert_eq!(now.latency["B2"].outbound, "B2");
    let event = tokio::time::timeout(std::time::Duration::from_millis(50), events.recv()).await;
    assert!(event.is_err(), "nobody chose anything else");

    // The default of `unset` is the default still, not a pick.
    write(
        &f.engine,
        json!([{"op": "upsert", "section": "groups", "name": "unset",
                "value": {"type": "selector", "name": "unset", "members": ["a", "B2"]}}]),
    )
    .await;
    assert_eq!(f.engine.selected("unset").as_deref(), Some("a"));

    f.engine.shutdown();
    let engine = boot(&f.hub, &f.dir, &file).await;
    assert_eq!(engine.selected("main").as_deref(), Some("B2"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_edited_with_its_name_keeps_the_pick_only() {
    let (f, _) = from_file().await;
    f.engine.select("s", "b").await.unwrap();
    test(&f.engine, &["a", "b", "c"]).await;
    write(
        &f.engine,
        json!([rename("nodes", "b", "B2"),
               {"op": "upsert", "section": "nodes", "name": "B2",
                "value": {"type": "fake", "name": "B2", "label": "other"}}]),
    )
    .await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("B2"));
    let now = state(&f.engine).await;
    let tested: Vec<_> = now.latency.keys().map(String::as_str).collect();
    assert_eq!(tested, ["a"], "nor what goes through it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hits_and_listeners_survive_a_rename() {
    let (f, _) = from_file().await;
    f.engine.select("s", "d").await.unwrap();
    let (_client, _remote) = f.connect("L1", domain("video.test", 443)).await;
    let (_client, _remote) = f.connect("L1", domain("other.test", 443)).await;
    let listener = f
        .hub
        .inbound_builds
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .listener;
    write(
        &f.engine,
        json!([
            rename("groups", "s", "main"),
            rename("nodes", "d", "D"),
            rename("endpoints", "home", "lab"),
        ]),
    )
    .await;
    let hits = hits(&f.engine).await;
    assert_eq!((hits.rules[0].count.hits, hits.fallback.hits), (1, 1));
    let build = f.hub.inbound_builds.lock().unwrap().last().unwrap().clone();
    assert_eq!(build.tag.as_deref(), Some("lab"));
    assert!(build.inherited, "the port stays open");
    assert_eq!(build.listener, listener);
    assert!(!f.hub.stopped_listening.lock().unwrap().contains(&listener));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_temporary_name_ends_with_its_modification() {
    let (f, file) = from_file().await;
    f.engine.select("s", "b").await.unwrap();
    let id = add(&f.engine, json!([rename("nodes", "b", "tmp")]), None).await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("tmp"));
    f.engine
        .remove_overlay(&RemoveOverlay {
            account: None,
            id,
            actor: None,
            connection_policy: None,
        })
        .await
        .unwrap();
    assert_eq!(f.engine.selected("s").as_deref(), Some("b"));

    // Picked under the temporary name, which then expires.
    f.engine.select("s", "a").await.unwrap();
    let mut events = f.engine.events().subscribe(&[EventKind::OverlayExpired]);
    add(&f.engine, json!([rename("nodes", "b", "tmp")]), Some(300)).await;
    f.engine.select("s", "tmp").await.unwrap();
    let expired = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
    assert!(matches!(expired, Update::Event(n) if matches!(n.event, Event::OverlayExpired(_))));
    assert_eq!(f.engine.selected("s").as_deref(), Some("b"));

    // Or expires while the engine does not run.
    add(
        &f.engine,
        json!([rename("nodes", "b", "tmp")]),
        Some(60_000),
    )
    .await;
    assert_eq!(f.engine.selected("s").as_deref(), Some("tmp"));
    f.engine.shutdown();
    let path = f.dir.path().join("state/overlays.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    stored["overlays"][0]["expires_at_ms"] = json!(1);
    std::fs::write(path, stored.to_string()).unwrap();
    let engine = boot(&f.hub, &f.dir, &file).await;
    assert_eq!(engine.selected("s").as_deref(), Some("b"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_modification_that_renames_needs_what_it_renames() {
    let (f, _) = from_file().await;
    add(
        &f.engine,
        json!([rename("nodes", "b", "tmp"), rename("nodes", "tmp", "tmp2")]),
        None,
    )
    .await;
    let requires: Vec<_> = f.engine.overlays()[0]
        .requires
        .iter()
        .map(|target| target.name.clone())
        .collect();
    assert_eq!(requires, ["b"]);
    write(&f.engine, json!([rename("nodes", "b", "B2")])).await;
    assert!(f.engine.overlays().is_empty());
}
