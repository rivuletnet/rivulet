//! Files components report through `SettingsFactory::files`: checks against
//! the base directory and the factory's content check, and rebuilds (with
//! `component_rebuilt`) when a file or the base directory changes.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Notice, Update,
    types::{ConfigInput, Preview},
};
use rivulet_engine::{Engine, EngineError};
use serde_json::json;
use std::{path::Path, time::Duration};
use support::*;

/// `rel` reads `ca.pem` relative to the base directory, `abs` reads
/// `absolute` and `plain` reads nothing.
fn config(absolute: &Path) -> String {
    json!({
        "nodes": [
            {"type": "fake", "name": "rel", "label": "rel", "file": "ca.pem"},
            {"type": "fake", "name": "abs", "label": "abs", "file": absolute},
            {"type": "fake", "name": "plain", "label": "plain"},
        ],
        "final": "plain",
    })
    .to_string()
}

/// An engine whose base directory holds `ca.pem` ("one") and the file of
/// `abs` ("absolute").
async fn fixture(poll: Option<Duration>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ca.pem"), "one").unwrap();
    std::fs::write(dir.path().join("absolute.pem"), "absolute").unwrap();
    let hub = Hub::new();
    let mut opts = options(&dir);
    opts.rule_set_poll_interval = poll;
    let engine = Engine::start(hub.registry(), opts, &config(&absolute(&dir)))
        .await
        .unwrap();
    Fixture { hub, dir, engine }
}

fn absolute(dir: &tempfile::TempDir) -> std::path::PathBuf {
    dir.path().join("absolute.pem")
}

fn rebuilt(preview: &Preview) -> Vec<(&str, &str)> {
    preview
        .rebuilt
        .iter()
        .map(|r| (r.tag.as_str(), r.reason.as_str()))
        .collect()
}

/// Subscribes to `component_rebuilt`.
fn rebuild_events(f: &Fixture) -> rivulet_control::EventSubscription {
    f.engine.events().subscribe(&[EventKind::ComponentRebuilt])
}

/// The next `component_rebuilt` event as (kind, tag, reason).
async fn next_rebuild(events: &mut rivulet_control::EventSubscription) -> (String, String, String) {
    match tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("no component_rebuilt")
    {
        Update::Event(Notice {
            event: Event::ComponentRebuilt(r),
            ..
        }) => (r.kind, r.tag, r.reason),
        other => panic!("{other:?}"),
    }
}

/// `(outbound, tag, reason)` as owned strings.
fn rebuild(tag: &str, reason: &str) -> (String, String, String) {
    ("outbound".into(), tag.into(), reason.into())
}

fn builds(f: &Fixture) -> [usize; 3] {
    ["rel", "abs", "plain"].map(|n| f.hub.builds(n))
}

#[tokio::test]
async fn checks_report_the_factories_notes() {
    let hub = Hub::new();
    let text = json!({
        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b", "ignored": true},
        ],
        "final": "a",
    })
    .to_string();
    let report = rivulet_engine::check(&hub.registry(), &text, None)
        .await
        .unwrap();
    assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    assert_eq!(report.notes[0].path, "/nodes/1/ignored");
    assert_eq!(report.notes[0].message, "ignored: has no effect");
}

/// What is no file, or never ends, is refused instead of read.
#[cfg(unix)]
#[tokio::test]
async fn only_regular_files_of_some_size_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let huge = dir.path().join("huge");
    let file = std::fs::File::create(&huge).unwrap();
    file.set_len(1 << 40).unwrap();
    let hub = Hub::new();
    for (path, why) in [
        (Path::new("/dev/zero"), "not a regular file"),
        (&pipe, "not a regular file"),
        (dir.path(), "not a regular file"),
        (&huge, "larger than 16 MiB"),
    ] {
        let node = json!({
            "nodes": [{"type": "fake", "name": "a", "label": "a", "file": path}],
            "final": "a",
        });
        let set = json!({
            "nodes": [{"type": "fake", "name": "a", "label": "a"}],
            "rule_sets": [{"name": "r", "type": "local", "format": "source", "path": path}],
            "final": "a",
        });
        let check = async |text: serde_json::Value| {
            let (hub, text) = (hub.registry(), text.to_string());
            let check = rivulet_engine::check(&hub, &text, None);
            let checked = tokio::time::timeout(WAIT, check).await.expect("ends");
            format!("{:?}", checked.unwrap_err())
        };
        let said = check(node).await;
        assert!(said.contains(why), "{said}");
        // A rule set is read a piece at a time, up to what does not fit it.
        if path != huge {
            let said = check(set).await;
            assert!(said.contains(why), "{said}");
        }
    }
}

#[tokio::test]
async fn unreadable_files_fail_checks_at_their_field() {
    let f = fixture(None).await;
    assert_eq!(f.hub.outbound_file("rel").as_deref(), Some("one"));
    let text = config(&absolute(&f.dir));
    // Relative to the right directory, the check passes.
    rivulet_engine::check(&f.hub.registry(), &text, Some(f.dir.path()))
        .await
        .unwrap();
    // Elsewhere the relative file is missing: reported at its field, with
    // the path it was looked for at.
    let elsewhere = tempfile::tempdir().unwrap();
    let missing = elsewhere.path().join("ca.pem");
    let check = |list: Vec<rivulet_config::Diagnostic>| {
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].path, "/nodes/0/file");
        assert_eq!(list[0].line, 1);
        assert!(
            list[0]
                .message
                .starts_with(&format!("cannot read {}: ", missing.display())),
            "{}",
            list[0].message
        );
    };
    match rivulet_engine::check(&f.hub.registry(), &text, Some(elsewhere.path())).await {
        Err(EngineError::Invalid(list)) => check(list),
        other => panic!("{other:?}"),
    }
    // config.plan and config.apply refuse it the same way and change nothing.
    let input = ConfigInput::Config(text);
    match f.engine.plan_from(&input, Some(elsewhere.path())).await {
        Err(EngineError::Invalid(list)) => check(list),
        other => panic!("{other:?}"),
    }
    match f
        .engine
        .apply_from(1, &input, Some(elsewhere.path()), None, None)
        .await
    {
        Err(EngineError::Invalid(list)) => check(list),
        other => panic!("{other:?}"),
    }
    assert_eq!(f.engine.generation(), 1);
    // A missing absolute file is reported at its field as well.
    std::fs::remove_file(absolute(&f.dir)).unwrap();
    match rivulet_engine::check(&f.hub.registry(), input_text(&input), Some(f.dir.path())).await {
        Err(EngineError::Invalid(list)) => {
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!(list[0].path, "/nodes/1/file");
        }
        other => panic!("{other:?}"),
    }
}

fn input_text(input: &ConfigInput) -> &str {
    match input {
        ConfigInput::Config(text) | ConfigInput::Patch(text) => text,
    }
}

#[tokio::test]
async fn a_changed_file_rebuilds_only_its_component() {
    let f = fixture(None).await;
    assert_eq!(builds(&f), [1, 1, 1]);
    let text = config(&absolute(&f.dir));
    let input = ConfigInput::Config(text.clone());
    assert!(!f.engine.reload_files().await.unwrap(), "unchanged");
    // The same size, other content.
    std::fs::write(f.dir.path().join("ca.pem"), "two").unwrap();
    let preview = f.engine.plan(&input).await.unwrap();
    assert!(preview.diff.affected.is_empty());
    assert_eq!(rebuilt(&preview), [("rel", "file 'ca.pem' changed")]);
    let revision = f.engine.snapshot().rule_sets_revision();
    let mut events = rebuild_events(&f);
    assert!(f.engine.reload_files().await.unwrap());
    assert_eq!(builds(&f), [2, 1, 1]);
    // The reload announces the rebuild with the reason the plan gave.
    assert_eq!(
        next_rebuild(&mut events).await,
        rebuild("rel", "file 'ca.pem' changed")
    );
    assert_eq!(f.hub.outbound_file("rel").as_deref(), Some("two"));
    assert_eq!(f.engine.generation(), 1, "no new generation");
    assert_eq!(f.engine.snapshot().rule_sets_revision(), revision + 1);
    // Afterwards the plan has nothing to rebuild.
    assert!(rebuilt(&f.engine.plan(&input).await.unwrap()).is_empty());
    // A change of the absolute file found by an apply rebuilds that one.
    std::fs::write(absolute(&f.dir), "changed").unwrap();
    f.apply(&text, None).await.unwrap();
    assert_eq!(builds(&f), [2, 2, 1]);
    assert_eq!(f.hub.outbound_file("abs").as_deref(), Some("changed"));
    let absolute = absolute(&f.dir);
    assert_eq!(
        next_rebuild(&mut events).await,
        rebuild("abs", &format!("file '{}' changed", absolute.display()))
    );
    // Nothing else was announced: `plain` and the unchanged `rel` were reused.
    assert!(
        tokio::time::timeout(Duration::from_millis(50), events.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_factory_checks_file_content_at_its_field() {
    let f = fixture(None).await;
    let text = config(&absolute(&f.dir));
    let input = ConfigInput::Config(text.clone());
    let refused = f.dir.path().join("ca.pem");
    std::fs::write(&refused, "bad").unwrap();
    let check = |result: Result<(), EngineError>| match result {
        Err(EngineError::Invalid(list)) => {
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!(list[0].path, "/nodes/0/file");
            assert_eq!(
                list[0].message,
                format!("{}: content is bad", refused.display())
            );
        }
        other => panic!("{other:?}"),
    };
    check(
        rivulet_engine::check(&f.hub.registry(), &text, Some(f.dir.path()))
            .await
            .map(|_| ()),
    );
    check(f.engine.plan(&input).await.map(|_| ()));
    check(f.apply(&text, None).await.map(|_| ()));
    // A reload refuses it before building anything.
    assert!(f.engine.reload_files().await.is_err());
    assert_eq!(builds(&f), [1, 1, 1]);
    assert_eq!(f.engine.generation(), 1);
    // So does startup.
    let hub = Hub::new();
    let started = Engine::start(hub.registry(), options(&f.dir), &text).await;
    assert!(
        matches!(&started, Err(EngineError::Invalid(list)) if list[0].path == "/nodes/0/file"),
        "{started:?}"
    );
}

#[tokio::test]
async fn a_failed_file_reload_keeps_the_running_components() {
    let f = fixture(None).await;
    let mut warnings = f.engine.events().subscribe(&[EventKind::ConfigProblem]);
    let rel = f.engine.snapshot().instance_id(&outbound("rel"));
    std::fs::remove_file(f.dir.path().join("ca.pem")).unwrap();
    assert!(f.engine.reload_files().await.is_err());
    match warnings.recv().await {
        Update::Event(Notice {
            event: Event::ConfigProblem(rivulet_control::ConfigProblem::FilesNotReloaded { error }),
            ..
        }) => {
            assert!(error.contains("/nodes/0/file: cannot read"), "{error}")
        }
        other => panic!("{other:?}"),
    }
    // A build that fails keeps the old instance too.
    std::fs::write(f.dir.path().join("ca.pem"), "fail_build").unwrap();
    assert!(f.engine.reload_files().await.is_err());
    assert_eq!(f.engine.snapshot().instance_id(&outbound("rel")), rel);
    assert_eq!(builds(&f), [1, 1, 1]);
    // Once the file is valid, the next reload takes it.
    std::fs::write(f.dir.path().join("ca.pem"), "three").unwrap();
    assert!(f.engine.reload_files().await.unwrap());
    assert_eq!(f.hub.outbound_file("rel").as_deref(), Some("three"));
}

#[tokio::test]
async fn polling_picks_up_changed_files() {
    let f = fixture(Some(Duration::from_millis(20))).await;
    let mut events = rebuild_events(&f);
    std::fs::write(f.dir.path().join("ca.pem"), "polled").unwrap();
    tokio::time::timeout(WAIT, async {
        while f.hub.outbound_file("rel").as_deref() != Some("polled") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("file was not reloaded");
    assert_eq!(builds(&f), [2, 1, 1]);
    assert_eq!(
        next_rebuild(&mut events).await,
        rebuild("rel", "file 'ca.pem' changed")
    );
}

#[tokio::test]
async fn a_new_base_directory_rebuilds_only_relative_paths() {
    let f = fixture(None).await;
    let text = config(&absolute(&f.dir));
    let input = ConfigInput::Config(text);
    let other = tempfile::tempdir().unwrap();
    // The same content in another directory: the path is what changed.
    std::fs::write(other.path().join("ca.pem"), "one").unwrap();
    let preview = f
        .engine
        .plan_from(&input, Some(other.path()))
        .await
        .unwrap();
    assert!(preview.diff.affected.is_empty());
    assert_eq!(rebuilt(&preview), [("rel", "base directory changed")]);
    let mut events = rebuild_events(&f);
    f.engine
        .apply_from(1, &input, Some(other.path()), None, None)
        .await
        .unwrap();
    assert_eq!(builds(&f), [2, 1, 1]);
    assert_eq!(
        next_rebuild(&mut events).await,
        rebuild("rel", "base directory changed")
    );
    assert_eq!(
        f.hub.outbound_context("rel").1.as_deref(),
        Some(other.path())
    );
    // Rolling back to the startup generation returns to its directory.
    std::fs::write(f.dir.path().join("ca.pem"), "back").unwrap();
    f.engine.rollback(1, None, None).await.unwrap();
    assert_eq!(builds(&f), [3, 1, 1]);
    // Rollbacks announce their rebuilds too.
    assert_eq!(
        next_rebuild(&mut events).await,
        rebuild("rel", "base directory changed")
    );
    assert_eq!(f.hub.outbound_file("rel").as_deref(), Some("back"));
}

fn outbound(tag: &str) -> rivulet_config::ComponentId {
    rivulet_config::ComponentId {
        kind: rivulet_core::component::ComponentKind::Outbound,
        tag: rivulet_core::tag::Tag::new(tag).unwrap(),
    }
}
