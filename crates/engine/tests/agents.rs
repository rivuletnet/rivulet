//! What coding agents change: listed until it no longer holds, and put back
//! without taking anyone else's change along.
mod support;
use rivulet_control::{
    ErrorCode, Event, EventKind, EventSource, Handler, Requester, RpcError, Update,
    methods::{Reply, Request},
    types::{
        AgentChange, AgentChangeId, DeviceUpdate, Empty, Mode, NewOverlay, NewProfile, ProfileName,
        ProfileSelection, RemoveOverlay, RenameProfile, Selection, Standby, WritePatch,
    },
};
use rivulet_core::reason::ReasonCode;
use rivulet_engine::Engine;
use serde_json::{Value, json};
use std::path::PathBuf;
use support::*;

const FILE: &str = r#"{
  // two nodes
  "nodes": [
    {"type": "fake", "name": "a", "label": "a"}, // the first
    {"type": "fake", "name": "b", "label": "b"},
  ],
  "groups": [{"type": "selector", "name": "s", "members": ["a", "b"]}],
  "rules": [
    {"domain": ["one.example"], "to": "a"}, /* kept */
  ],
  "final": "s",
}
"#;

async fn from_file() -> (Fixture, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    // The path the engine reports, whatever links lead to it.
    let file = dir.path().canonicalize().unwrap().join("config.jsonc");
    std::fs::write(&file, FILE).unwrap();
    let hub = Hub::new();
    let mut opts = listener_options(&dir);
    opts.config_file = Some(file.clone());
    let engine = Engine::start(hub.registry(), opts, FILE).await.unwrap();
    (Fixture { hub, dir, engine }, file)
}

/// `request` as an agent sends it.
async fn agent(engine: &Engine, request: Request) -> Result<Reply, RpcError> {
    Requester {
        actor: Some("claude-code".into()),
        account: None,
        agent: true,
        device: None,
    }
    .scope(engine.handle(request))
    .await
}

async fn person(engine: &Engine, request: Request) -> Result<Reply, RpcError> {
    engine.handle(request).await
}

fn write(patch: Value) -> Request {
    Request::ConfigWrite(WritePatch {
        patch: Some(patch.to_string()),
        config: None,
        base_path: None,
        base_sha256: None,
        base_generation: None,
        replaces_overlays: vec![],
        connection_policy: None,
        actor: None,
        account: None,
        profile: None,
    })
}

fn rule(domain: &str) -> Value {
    json!([{"op": "insert_rule", "section": "rules", "value": {"domain": [domain], "to": "b"}}])
}

fn overlay(patch: Value) -> Request {
    Request::OverlayAdd(NewOverlay {
        replaces_overlays: Vec::new(),
        patch: patch.to_string(),
        expires_in_ms: None,
        note: None,
        actor: None,
        account: None,
        base_generation: None,
        connection_policy: None,
    })
}

fn mode(mode: &str) -> Request {
    Request::ModeSet(Mode {
        mode: mode.into(),
        actor: None,
        account: None,
    })
}

fn select(member: &str) -> Request {
    Request::SelectorSelect(Selection {
        group: "s".into(),
        member: member.into(),
        connection_policy: None,
        replaced: None,
    })
}

fn switch(name: &str) -> Request {
    Request::ProfileSwitch(ProfileSelection {
        name: name.into(),
        actor: None,
        account: None,
    })
}

async fn changes(engine: &Engine) -> Vec<AgentChange> {
    let Ok(Reply::AgentChangesMethod(list)) =
        engine.handle(Request::AgentChangesMethod(Empty {})).await
    else {
        panic!("agent.changes failed");
    };
    list
}

async fn undo(engine: &Engine, id: u64) -> Result<(), RpcError> {
    person(engine, Request::AgentUndo(AgentChangeId { id }))
        .await
        .map(drop)
}

fn sections(list: &[rivulet_control::types::SectionChange]) -> Vec<(&'static str, u32)> {
    list.iter().map(|s| (s.section.key(), s.changed)).collect()
}

/// What it undoes itself was in effect all the same: it stays listed, once
/// however often that goes on, and there is no end of others.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_undoes_its_change_leaves_a_trace() {
    let (f, _) = from_file().await;
    let mut ids = Vec::new();
    for domain in ["one.example", "two.example", "two.example"] {
        agent(&f.engine, write(rule(domain))).await.unwrap();
        let id = changes(&f.engine).await[0].id;
        let undo = Request::AgentUndo(AgentChangeId { id });
        agent(&f.engine, undo).await.unwrap();
        ids.push(id);
    }
    let list = changes(&f.engine).await;
    // They read the same: two times a rule was added.
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!((list[0].id, list[0].undoable), (ids[2], false));
    let why = list[0].taken_back.as_ref().map(|why| why.code.clone());
    assert_eq!(why, Some(ReasonCode::ChangeUndone));
    for port in 1..12 {
        let rules = (0..=port).map(|n| rule(&format!("{n}.example"))[0].clone());
        agent(&f.engine, write(rules.collect())).await.unwrap();
        let id = changes(&f.engine).await[0].id;
        let undo = Request::AgentUndo(AgentChangeId { id });
        agent(&f.engine, undo).await.unwrap();
    }
    assert_eq!(changes(&f.engine).await.len(), 8);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_puts_the_file_back_as_it_was_written() {
    let (f, file) = from_file().await;
    let mut events = f.engine.events().subscribe(&[EventKind::AgentChanges]);
    // What a person does is not listed.
    person(&f.engine, mode("global")).await.unwrap();
    assert!(changes(&f.engine).await.is_empty());

    agent(&f.engine, write(rule("two.example"))).await.unwrap();
    agent(&f.engine, write(rule("three.example")))
        .await
        .unwrap();
    let list = changes(&f.engine).await;
    let [change] = &list[..] else {
        panic!("one change in a row: {list:?}");
    };
    assert_eq!(change.actor.as_deref(), Some("claude-code"));
    assert_eq!(sections(&change.sections), [("rules", 2)]);
    assert!(change.file && change.undoable && change.mode.is_none());
    assert_eq!((change.from_generation, change.generation), (1, 3));
    for expected in [1, 2] {
        let Ok(Update::Event(notice)) = tokio::time::timeout(WAIT, events.recv()).await else {
            panic!("no event");
        };
        let Event::AgentChanges(list) = &notice.event else {
            panic!("another event");
        };
        assert_eq!(sections(&list[0].sections), [("rules", expected)]);
    }
    assert_ne!(std::fs::read_to_string(&file).unwrap(), FILE);

    undo(&f.engine, change.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), FILE);
    assert_eq!(
        f.engine.config_view().config["rules"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(f.engine.mode(), "global");
    assert!(changes(&f.engine).await.is_empty());
    // The file is the layer in effect, so it can be edited on.
    person(&f.engine, write(rule("four.example")))
        .await
        .unwrap();
    assert_eq!(
        undo(&f.engine, change.id).await.unwrap_err().code,
        ErrorCode::NotFound as i32
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_change_of_the_file_is_never_overwritten() {
    let (f, file) = from_file().await;
    agent(&f.engine, write(rule("two.example"))).await.unwrap();
    // Edited in an editor and not applied: only the undo finds out.
    let written = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("// mine\n{written}")).unwrap();
    let id = changes(&f.engine).await[0].id;
    let error = undo(&f.engine, id).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::FileChanged as i32);
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .starts_with("// mine")
    );

    std::fs::write(&file, &written).unwrap();
    person(&f.engine, write(rule("three.example")))
        .await
        .unwrap();
    let edited = std::fs::read_to_string(&file).unwrap();
    let change = changes(&f.engine).await.remove(0);
    assert!(!change.undoable);
    assert_eq!(sections(&change.sections), [("rules", 1)]);
    let error = undo(&f.engine, id).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::GenerationConflict as i32);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);

    // On top of that, the agent's next change stands alone.
    agent(&f.engine, write(rule("four.example"))).await.unwrap();
    let list = changes(&f.engine).await;
    assert_eq!(
        list.iter().map(|c| c.undoable).collect::<Vec<_>>(),
        [true, false]
    );
    undo(&f.engine, list[0].id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_others_changed_since_stays() {
    let (f, file) = from_file().await;
    let add = |name: &str| {
        overlay(json!([{"op": "upsert", "section": "nodes", "name": name,
            "value": {"type": "fake", "name": name, "label": name}}]))
    };
    person(&f.engine, add("old")).await.unwrap();
    agent(&f.engine, mode("global")).await.unwrap();
    agent(&f.engine, select("b")).await.unwrap();
    agent(&f.engine, add("c")).await.unwrap();
    agent(
        &f.engine,
        Request::OverlayRemove(RemoveOverlay {
            id: 1,
            actor: None,
            account: None,
            connection_policy: None,
        }),
    )
    .await
    .unwrap();
    let list = changes(&f.engine).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].mode.as_deref(), Some("global"));
    assert_eq!(list[0].selections[0].member, "b");
    assert_eq!(sections(&list[0].temporary), [("nodes", 1)]);
    assert_eq!(list[0].removed_overlays, 1);
    assert!(!list[0].file);

    // The mode is the person's now, and so is a modification of theirs.
    person(&f.engine, mode("direct")).await.unwrap();
    person(&f.engine, add("d")).await.unwrap();
    let list = changes(&f.engine).await;
    assert_eq!(list[0].mode, None);
    undo(&f.engine, list[0].id).await.unwrap();
    assert_eq!(f.engine.mode(), "direct");
    assert_eq!(f.engine.selected("s").as_deref(), Some("a"));
    assert_eq!(
        f.engine.overlays().iter().map(|o| o.id).collect::<Vec<_>>(),
        [1, 3]
    );
    assert!(changes(&f.engine).await.is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), FILE);

    // What someone else built on it keeps it.
    agent(&f.engine, add("e")).await.unwrap();
    person(&f.engine, add("e")).await.unwrap();
    let id = changes(&f.engine).await[0].id;
    let error = undo(&f.engine, id).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::GenerationConflict as i32);
    assert_eq!(f.engine.overlays().len(), 4);
    // Its own change back again leaves nothing to tell.
    person(&f.engine, mode("rule")).await.unwrap();
    let before = changes(&f.engine).await.len();
    agent(&f.engine, mode("global")).await.unwrap();
    agent(&f.engine, mode("rule")).await.unwrap();
    assert_eq!(changes(&f.engine).await.len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_settings_go_back_key_by_key() {
    let (f, _) = from_file().await;
    agent(&f.engine, Request::StandbySet(Standby { standby: true }))
        .await
        .unwrap();
    assert_eq!(changes(&f.engine).await[0].standby, Some(true));
    let generation = f.engine.generation();
    person(
        &f.engine,
        Request::DeviceSet(DeviceUpdate {
            base_generation: generation,
            changes: serde_json::Map::from_iter([(
                "control".into(),
                json!({"unix_users": ["one"]}),
            )]),
        }),
    )
    .await
    .unwrap();
    let list = changes(&f.engine).await;
    assert!(list[0].device.is_empty());
    undo(&f.engine, list[0].id).await.unwrap();
    assert!(!f.engine.standby().standby);
    let settings = f.engine.device_settings().settings;
    assert_eq!(settings["control"]["unix_users"], json!(["one"]));
    assert!(changes(&f.engine).await.is_empty());
}

/// What an agent added for a while goes with the profile it was added to, and
/// is still the agent's when that is in use again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_temporary_change_comes_back_with_its_profile() {
    let (f, _) = from_file().await;
    let work = NewProfile {
        name: Some("work".into()),
        config: Some(FILE.replace("one.example", "other.example")),
        ..NewProfile::default()
    };
    person(&f.engine, Request::ProfileCreate(work))
        .await
        .unwrap();
    let overlays = || f.engine.config_view().overlays.len();
    // One to the file is not told together with a switch.
    agent(&f.engine, write(rule("three.example")))
        .await
        .unwrap();
    agent(&f.engine, overlay(rule("two.example")))
        .await
        .unwrap();
    agent(&f.engine, switch("work")).await.unwrap();
    let list = changes(&f.engine).await;
    assert_eq!((list.len(), overlays()), (1, 0), "{list:?}");
    undo(&f.engine, list[0].id).await.unwrap();
    let list = changes(&f.engine).await;
    assert_eq!((list.len(), overlays()), (1, 1), "{list:?}");
    assert_eq!(sections(&list[0].temporary), [("rules", 1)]);
    undo(&f.engine, list[0].id).await.unwrap();
    assert_eq!(overlays(), 0);
    assert!(changes(&f.engine).await.is_empty());

    // Somebody else's switch and back again ends it.
    agent(&f.engine, overlay(rule("two.example")))
        .await
        .unwrap();
    person(&f.engine, switch("work")).await.unwrap();
    assert!(changes(&f.engine).await.is_empty());
    person(&f.engine, switch("默认")).await.unwrap();
    assert!(changes(&f.engine).await.is_empty());
    assert_eq!(overlays(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_switched_profile_is_switched_back() {
    let (f, file) = from_file().await;
    let other = FILE.replace("one.example", "other.example");
    person(
        &f.engine,
        Request::ProfileCreate(NewProfile {
            name: Some("work".into()),
            config: Some(other.clone()),
            ..NewProfile::default()
        }),
    )
    .await
    .unwrap();
    let work = file.with_file_name("profiles").join("work.jsonc");
    agent(&f.engine, switch("work")).await.unwrap();
    let list = changes(&f.engine).await;
    assert_eq!(list[0].profile.as_deref(), Some("work"));
    assert!(!list[0].file && list[0].sections.is_empty());

    // An edit of that profile is another change; once undone, the switch can be.
    agent(&f.engine, write(rule("two.example"))).await.unwrap();
    let list = changes(&f.engine).await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(sections(&list[0].sections), [("rules", 1)]);
    undo(&f.engine, list[0].id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&work).unwrap(), other);
    // Under another name it is the same file.
    person(
        &f.engine,
        Request::ProfileRename(RenameProfile {
            name: "work".into(),
            new_name: "office".into(),
        }),
    )
    .await
    .unwrap();
    let list = changes(&f.engine).await;
    assert!(list[0].undoable);
    undo(&f.engine, list[0].id).await.unwrap();
    assert_eq!(
        f.engine.config_view().file.path.map(PathBuf::from),
        Some(file)
    );
    assert!(changes(&f.engine).await.is_empty());

    // A profile deleted since cannot be selected again.
    agent(&f.engine, switch("office")).await.unwrap();
    let list = changes(&f.engine).await;
    assert_eq!(list.len(), 1);
    person(&f.engine, switch("默认")).await.unwrap();
    assert!(changes(&f.engine).await.is_empty());
    person(
        &f.engine,
        Request::ProfileDelete(ProfileName {
            name: "office".into(),
        }),
    )
    .await
    .unwrap();
}
