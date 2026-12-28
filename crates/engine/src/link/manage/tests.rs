use super::{super::Leave, *};
use crate::{EngineOptions, Registry};
use rivulet_control::{
    methods::NAMES,
    types::{AgentChange, AttentionChangeLeft, AttentionKind, LinkRole},
};
use std::path::PathBuf;
use tempfile::TempDir;

const PEER: Peer = (DeviceId([7; 32]), LinkRole::Guest);
const OTHER: Peer = (DeviceId([8; 32]), LinkRole::Guest);

const FILE: &str = r#"{
  // Mine.
  "rules": [{"port": 1, "to": "direct"}],
  "groups": [{"type": "selector", "name": "Proxy", "members": ["direct", "block"]}],
  "final": "Proxy"
}"#;

/// A kernel with its files, which another can start from.
struct Desk {
    dir: TempDir,
    engine: Engine,
}

fn file(dir: &TempDir) -> PathBuf {
    dir.path().join("rivulet.jsonc")
}

async fn run(dir: &TempDir) -> Engine {
    let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    options.config_file = Some(file(dir));
    Engine::start_from_file(Registry::new(), options)
        .await
        .unwrap()
}

/// One that lets two devices manage it.
async fn desk() -> Desk {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(file(&dir), FILE).unwrap();
    std::fs::create_dir(dir.path().join("profiles")).unwrap();
    let other = r#"{"rules": [{"port": 9, "to": "block"}], "final": "direct"}"#;
    std::fs::write(dir.path().join("profiles/other.jsonc"), other).unwrap();
    let engine = run(&dir).await;
    let links = &engine.inner.link;
    for (peer, name) in [(PEER, "laptop"), (OTHER, "tablet")] {
        let device = Device::new(peer.0, peer.1, name.into(), platform());
        links.change(|book| book.add(device)).unwrap();
        links.allowed(name, Leave::Manage, true).unwrap();
    }
    Desk { dir, engine }
}

impl Desk {
    fn links(&self) -> &Arc<Links> {
        &self.engine.inner.link
    }

    fn change(&self, method: &str, params: Value) -> Change {
        let selected = self.engine.selected("Proxy");
        Change {
            change: code::Secret::random().text(),
            method: method.into(),
            params,
            base_generation: self.engine.generation(),
            base_member: selected,
            viewer: None,
        }
    }

    async fn made(&self, peer: Peer, change: &Change) -> Answer {
        made(Some(self.engine.inner.clone()), peer, change.clone()).await
    }

    /// Asks for a change that is not confirmed yet.
    async fn ask(&self, method: &str, params: Value) -> Result<Change, RpcError> {
        let change = self.change(method, params);
        let (value, _) = self.made(PEER, &change).await?;
        let stands: Stands = serde_json::from_value(value).unwrap();
        assert!(matches!(stands, Stands::Waiting { .. }), "{stands:?}");
        Ok(change)
    }

    /// The device says over a connection begun at `since` that it gets through.
    async fn confirm(&self, change: &Change, since: Instant) -> Result<Stands, RpcError> {
        let (session, _reader) = Session::new(PEER, tokio::io::duplex(64).0, since);
        let inner = Some(self.engine.inner.clone());
        let (value, _) = confirmed(inner, &session, &change.change).await?;
        Ok(serde_json::from_value(value).unwrap())
    }

    async fn stays(&self, change: &Change) {
        // Not the very moment it took effect.
        tokio::time::sleep(Duration::from_millis(1)).await;
        let stands = self.confirm(change, Instant::now()).await.unwrap();
        assert!(matches!(stands, Stands::Made { .. }), "{stands:?}");
    }

    fn text(&self) -> String {
        std::fs::read_to_string(file(&self.dir)).unwrap()
    }

    fn list(&self) -> Vec<AgentChange> {
        self.engine.agent_changes()
    }

    /// The reminders of changes that could not be taken back.
    fn left_alone(&self) -> Vec<AttentionChangeLeft> {
        let items = self.engine.inner.env.attention.items();
        let left = items.into_iter().filter_map(|item| match item.kind {
            AttentionKind::ChangeLeft(left) => Some(left),
            _ => None,
        });
        left.collect()
    }

    /// The kernel ends without a word, and another starts.
    async fn killed(self) -> Self {
        self.killed_in(|_| ()).await
    }

    /// The same, with its files made `ready` for the next one.
    async fn killed_in(self, ready: impl FnOnce(&TempDir)) -> Self {
        let Self { dir, engine } = self;
        let left = tempfile::tempdir().unwrap();
        // What is on the disk now is what is left: stopping writes more.
        // Elsewhere, as an update of an app on a phone moves its files.
        copy(dir.path(), left.path());
        engine.shutdown();
        drop(engine);
        ready(&left);
        let engine = run(&left).await;
        Self { dir: left, engine }
    }
}

fn copy(from: &std::path::Path, to: &std::path::Path) {
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn rule(port: u16) -> Value {
    json!({"patch": rules(json!([{"op": "insert_rule", "section": "rules",
        "value": {"port": port, "to": "direct"}}]))})
}

fn rules(ops: Value) -> String {
    ops.to_string()
}

fn why<T>(answer: Result<T, RpcError>) -> Option<ReasonCode> {
    answer.err().unwrap().reason_code
}

/// The other side checks what it may first; one that does not is stopped
/// here.
#[tokio::test]
async fn a_device_that_changes_anyway_is_refused_here() {
    let desk = desk().await;
    let links = desk.links();
    links.allowed("laptop", Leave::Look, false).unwrap();
    let off = Some(ReasonCode::LinkAccessOff);
    assert_eq!(why(desk.ask("overlay.add", rule(2)).await), off);
    let stranger = (DeviceId([9; 32]), LinkRole::Guest);
    let change = desk.change("overlay.add", rule(2));
    assert_eq!(why(desk.made(stranger, &change).await), off);
    links.allowed("laptop", Leave::Look, true).unwrap();
    let answer = desk.ask("overlay.add", rule(2)).await;
    assert_eq!(why(answer), Some(ReasonCode::LinkManageOff));
    assert_eq!(desk.engine.generation(), 1);

    links.allowed("laptop", Leave::Manage, true).unwrap();
    let change = desk.ask("overlay.add", rule(2)).await.unwrap();
    desk.stays(&change).await;
    let generation = desk.engine.generation();
    for method in NAMES {
        links.changes().spent.clear();
        let error = desk.ask(method, json!({})).await.unwrap_err();
        assert!(
            matches!(
                error.reason_code,
                Some(ReasonCode::LinkReadOnly | ReasonCode::LinkRulesOnly)
            ) || error.code == ErrorCode::InvalidParams as i32,
            "{method}: {error:?}"
        );
    }
    assert_eq!(desk.engine.generation(), generation);
    desk.engine.shutdown();
}

/// Taken back while a change waits for its turn: it is not made.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_on_its_way_ends_with_the_permission() {
    let desk = Arc::new(desk().await);
    let links = desk.links();
    for (leave, on, expected) in [
        (Leave::Look, true, ReasonCode::LinkManageOff),
        (Leave::Look, false, ReasonCode::LinkAccessOff),
    ] {
        links.allowed("laptop", Leave::Manage, true).unwrap();
        // Whoever sits here changes something for a while.
        let busy = desk.engine.inner.control.lock().await;
        let asking = {
            let desk = desk.clone();
            tokio::spawn(async move { desk.ask("overlay.add", rule(2)).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!asking.is_finished());
        links.allowed("laptop", leave, on).unwrap();
        drop(busy);
        assert_eq!(why(asking.await.unwrap()), Some(expected));
        assert_eq!(desk.engine.generation(), 1);
    }
    desk.engine.shutdown();
}

/// Everything a device can do is undone in time when it does not come back,
/// and it hears so once it does.
#[tokio::test(start_paused = true)]
async fn what_is_not_confirmed_is_taken_back() {
    let desk = desk().await;
    let kinds = [
        ("config.write", rule(2)),
        ("overlay.add", rule(3)),
        (
            "selector.select",
            json!({"group": "Proxy", "member": "block"}),
        ),
        ("profile.switch", json!({"name": "other"})),
    ];
    for (before, (method, params)) in kinds.into_iter().enumerate() {
        let change = desk.ask(method, params).await.unwrap();
        let told = &desk.list()[0];
        assert!(told.confirming_until_ms.is_some() && told.taken_back.is_none());
        tokio::time::sleep(CONFIRM - Duration::from_secs(1)).await;
        assert!(desk.list()[0].confirming_until_ms.is_some(), "{method}");
        tokio::time::sleep(Duration::from_secs(2)).await;

        assert_eq!(desk.text(), FILE, "{method}");
        let snapshot = desk.engine.snapshot();
        assert_eq!(snapshot.config().value()["rules"][0]["port"], 1, "{method}");
        assert_eq!(
            snapshot.config().value()["rules"].as_array().unwrap().len(),
            1
        );
        assert_eq!(desk.engine.selected("Proxy").as_deref(), Some("direct"));
        let list = desk.list();
        assert_eq!(list.len(), before + 1, "{method}: {list:?}");
        let told = &list[0];
        let reason = told.taken_back.as_ref().unwrap();
        assert_eq!(reason.code, ReasonCode::LinkChangeUnconfirmed);
        assert!(!told.undoable && told.confirming_until_ms.is_none());

        let unconfirmed = Some(ReasonCode::LinkChangeUnconfirmed);
        let heard = desk.confirm(&change, Instant::now()).await;
        assert_eq!(why(heard), unconfirmed);
        // Nor is it made again when it is asked for again.
        let generation = desk.engine.generation();
        assert_eq!(why(desk.made(PEER, &change).await), unconfirmed);
        assert_eq!(desk.engine.generation(), generation);
    }
    desk.engine.shutdown();
}

/// The connection it was asked over goes on through many changes that let no
/// other be made: a word over it says nothing.
#[tokio::test(start_paused = true)]
async fn only_a_connection_begun_since_confirms() {
    let desk = desk().await;
    let before = Instant::now();
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    let stands = desk.confirm(&change, before).await.unwrap();
    assert!(matches!(stands, Stands::Waiting { .. }));
    // Nor does what another device says, or about another change.
    let not_found = ErrorCode::NotFound as i32;
    let (session, _reader) = Session::new(
        OTHER,
        tokio::io::duplex(64).0,
        Instant::now() + Duration::from_secs(1),
    );
    let inner = Some(desk.engine.inner.clone());
    let other = confirmed(inner, &session, &change.change).await;
    assert_eq!(other.unwrap_err().code, not_found);
    let unheard = desk.change("config.write", rule(3));
    let error = desk.confirm(&unheard, Instant::now()).await.unwrap_err();
    assert_eq!(error.code, not_found);

    // One change at a time, whoever makes it.
    let second = desk.change("config.write", rule(3));
    for peer in [PEER, OTHER] {
        let second = Change {
            change: code::Secret::random().text(),
            ..second.clone()
        };
        let error = desk.made(peer, &second).await.unwrap_err();
        assert_eq!(error.reason_code, Some(ReasonCode::LinkChangeWaiting));
        assert_eq!(error.params.unwrap()["by"], "laptop");
    }

    desk.stays(&change).await;
    tokio::time::sleep(CONFIRM * 2).await;
    assert!(desk.text().contains('2'));
    let told = &desk.list()[0];
    assert!(told.undoable && told.confirming_until_ms.is_none());
    // Again it is what it was.
    desk.stays(&change).await;
    let (value, _) = desk.made(PEER, &change).await.unwrap();
    assert_eq!(value["stands"], "made");
    desk.engine.shutdown();
}

/// Whoever stops letting a device manage this one is rid of what it just did.
#[tokio::test(start_paused = true)]
async fn what_waits_ends_with_the_permission() {
    let desk = desk().await;
    let links = desk.links().clone();
    let ends: [&dyn Fn(); 3] = [
        &|| drop(links.allowed("laptop", Leave::Look, true).unwrap()),
        &|| drop(links.allowed("laptop", Leave::Look, false).unwrap()),
        &|| drop(links.remove("laptop").unwrap()),
    ];
    for end in ends {
        links.allowed("laptop", Leave::Manage, true).unwrap();
        let change = desk.ask("config.write", rule(2)).await.unwrap();
        end();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(desk.text(), FILE);
        let reason = desk.list()[0].taken_back.clone().unwrap();
        assert_eq!(reason.code, ReasonCode::LinkChangeWithdrawn);
        let heard = desk.confirm(&change, Instant::now()).await;
        assert_eq!(why(heard), Some(ReasonCode::LinkChangeWithdrawn));
    }
    desk.engine.shutdown();
}

/// What others change meanwhile stays, and when it is the same, so does what
/// the device did.
#[tokio::test(start_paused = true)]
async fn what_others_do_meanwhile_stays() {
    let desk = desk().await;
    let engine = &desk.engine;
    let write = async |patch: Value| {
        let request = json!({"patch": patch.to_string()});
        let request = Request::parse("config.write", request).unwrap();
        rivulet_control::Handler::handle(engine, request).await
    };
    let add = async |port: u16| {
        let request = Request::parse("overlay.add", rule(port)).unwrap();
        rivulet_control::Handler::handle(engine, request).await
    };
    let ports = || {
        let config = engine.snapshot().config().value().clone();
        let rules = config["rules"].as_array().unwrap().clone();
        rules
            .iter()
            .map(|rule| rule["port"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    // A node chosen here, and a temporary rule.
    desk.ask("overlay.add", rule(2)).await.unwrap();
    engine.select("Proxy", "block").await.unwrap();
    add(3).await.unwrap();
    tokio::time::sleep(CONFIRM * 2).await;
    assert!(
        !ports().contains(&2) && ports().contains(&3),
        "{:?}",
        ports()
    );
    assert_eq!(engine.selected("Proxy").as_deref(), Some("block"));

    // The same group, and the same file, even only a comment in it.
    let select = json!({"group": "Proxy", "member": "direct"});
    let change = desk.ask("selector.select", select).await.unwrap();
    engine.select("Proxy", "block").await.unwrap();
    engine.select("Proxy", "direct").await.unwrap();
    tokio::time::sleep(CONFIRM * 2).await;
    assert_eq!(engine.selected("Proxy").as_deref(), Some("direct"));
    let heard = desk.confirm(&change, Instant::now()).await;
    assert_eq!(why(heard), Some(ReasonCode::LinkChangeKept));
    engine.select("Proxy", "block").await.unwrap();

    let change = desk.ask("config.write", rule(4)).await.unwrap();
    let comment = json!([{"op": "set_rule_block", "section": "rules", "first": 0,
        "above": "mine"}]);
    write(comment).await.unwrap();
    let heard = desk.confirm(&change, Instant::now()).await;
    assert_eq!(why(heard), Some(ReasonCode::LinkChangeKept));
    tokio::time::sleep(CONFIRM * 2).await;
    assert!(ports().contains(&4));
    assert!(desk.text().contains("mine"));
    // And the way is free for the next.
    let change = desk.ask("config.write", rule(5)).await.unwrap();
    desk.stays(&change).await;
    engine.shutdown();
}

/// Taking back one change leaves the ones before it, and they can still be
/// undone, in whatever order changes of all kinds came.
#[tokio::test(start_paused = true)]
async fn only_the_last_change_is_taken_back() {
    let comment = json!({"patch": rules(json!([{"op": "set_rule_block", "section": "rules",
        "first": 0, "above": "from afar"}]))});
    let select = |member: &str| json!({"group": "Proxy", "member": member});
    let kinds = [
        ("config.write", rule(2)),
        ("overlay.add", rule(3)),
        ("config.write", comment),
        ("selector.select", select("block")),
    ];
    for first in 0..kinds.len() {
        for second in 0..kinds.len() {
            let desk = desk().await;
            let state = || {
                let config = desk.engine.snapshot().config().value().clone();
                (desk.text(), config, desk.engine.selected("Proxy"))
            };
            let (method, params) = kinds[first].clone();
            let change = desk.ask(method, params).await.unwrap();
            desk.stays(&change).await;
            let (between, before) = (state(), desk.list());
            let (method, mut params) = kinds[second].clone();
            if first == second && method == "selector.select" {
                params = select("direct");
            }
            if first == second && first == 2 {
                params = json!({"patch": rules(json!([{"op": "set_rule_block",
                    "section": "rules", "first": 0, "above": "again"}]))});
            }
            desk.ask(method, params).await.unwrap();
            assert_ne!(state(), between, "{first} {second}");
            tokio::time::sleep(CONFIRM * 2).await;
            assert_eq!(state(), between, "{first} {second}");
            let list = desk.list();
            let [taken, own] = &list[..] else {
                panic!("{first} {second}: {list:?}");
            };
            assert!(taken.taken_back.is_some());
            assert_eq!((own.id, own.undoable), (before[0].id, true));
            // As whoever sits here undoes it.
            let guard = crate::engine::ControlGuard::Open;
            desk.engine.undo_agent(own.id, guard).await.unwrap();
            assert_eq!(desk.text(), FILE);
            assert_eq!(desk.engine.selected("Proxy").as_deref(), Some("direct"));
            desk.engine.shutdown();
        }
    }
}

/// It undoes what it did and is cut off by that: what it did is back, and
/// not listed as undone.
#[tokio::test(start_paused = true)]
async fn an_undoing_is_taken_back_too() {
    let desk = desk().await;
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    desk.stays(&change).await;
    let id = desk.list()[0].id;
    desk.ask("agent.undo", json!({"id": id})).await.unwrap();
    assert_eq!(desk.text(), FILE);
    let undone = Some(ReasonCode::ChangeUndone);
    let code = |c: &AgentChange| c.taken_back.as_ref().map(|r| r.code.clone());
    assert_eq!(desk.list().iter().map(code).collect::<Vec<_>>(), [undone]);
    tokio::time::sleep(CONFIRM * 2).await;
    assert_ne!(desk.text(), FILE);
    let list = desk.list();
    let own = list.iter().find(|c| c.id == id).unwrap();
    assert!(own.undoable && own.taken_back.is_none(), "{list:?}");
    desk.engine.shutdown();
}

/// A kernel that ends before a change is confirmed, for whatever reason,
/// leaves the next one the files from before.
#[tokio::test]
async fn the_next_kernel_takes_back_what_was_not_confirmed() {
    for (method, params) in [
        ("config.write", rule(2)),
        ("overlay.add", rule(3)),
        (
            "selector.select",
            json!({"group": "Proxy", "member": "block"}),
        ),
        ("profile.switch", json!({"name": "other"})),
    ] {
        let desk = desk().await;
        // What was there before is there after.
        let request = Request::parse("overlay.add", rule(7)).unwrap();
        rivulet_control::Handler::handle(&desk.engine, request)
            .await
            .unwrap();
        let change = desk.ask(method, params).await.unwrap();
        let desk = desk.killed().await;
        assert_eq!(desk.text(), FILE, "{method}");
        let config = desk.engine.snapshot().config().value().clone();
        let ports: Vec<_> = config["rules"].as_array().unwrap().iter().collect();
        assert_eq!(ports.len(), 2, "{method}: {ports:?}");
        assert_eq!(desk.engine.selected("Proxy").as_deref(), Some("direct"));
        let interrupted = Some(ReasonCode::LinkChangeInterrupted);
        let list = desk.list();
        assert_eq!(list.len(), 1, "{method}");
        assert_eq!(
            list[0].taken_back.as_ref().map(|r| r.code.clone()),
            interrupted
        );
        assert_eq!(
            why(desk.confirm(&change, Instant::now()).await),
            interrupted
        );
        // Once: the one after that finds nothing.
        let desk = desk.killed().await;
        assert!(desk.list().is_empty());
        assert_eq!(desk.text(), FILE);
        desk.engine.shutdown();
    }
}

/// One that is confirmed is there after that.
#[tokio::test]
async fn what_was_confirmed_survives() {
    let desk = desk().await;
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    desk.stays(&change).await;
    let desk = desk.killed().await;
    assert!(desk.text().contains('2') && desk.list().is_empty());
    desk.engine.shutdown();
}

/// The kernel may end while the change is made: the journal says only what
/// was before then.
#[tokio::test]
async fn a_change_that_ends_the_kernel_is_taken_back() {
    let desk = desk().await;
    let journal = desk.dir.path().join("state/link/unconfirmed.json");
    desk.ask("config.write", rule(2)).await.unwrap();
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
    saved["after"] = Value::Null;
    saved["view"] = Value::Null;
    std::fs::write(&journal, saved.to_string()).unwrap();
    let desk = desk.killed().await;
    assert_eq!(desk.text(), FILE);
    desk.engine.shutdown();
}

/// Whoever edits the file while no kernel runs has the last word.
#[tokio::test]
async fn a_file_edited_since_is_left_alone() {
    let desk = desk().await;
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    let mine = desk.text().replace("Mine", "Edited");
    std::fs::write(file(&desk.dir), &mine).unwrap();
    let desk = desk.killed().await;
    assert_eq!(desk.text(), mine);
    let heard = desk.confirm(&change, Instant::now()).await;
    assert_eq!(why(heard), Some(ReasonCode::LinkChangeKept));
    desk.engine.shutdown();
}

/// An upgrade does not carry over what is not confirmed.
#[cfg(unix)]
#[tokio::test]
async fn a_handover_takes_back_first() {
    let desk = desk().await;
    desk.ask("config.write", rule(2)).await.unwrap();
    let handover = desk.engine.begin_handover().await.unwrap();
    assert_eq!(desk.text(), FILE);
    assert!(!desk.dir.path().join("state/link/unconfirmed.json").exists());
    drop(handover);
    desk.engine.shutdown();
}

/// A device can ask for only so much, less when it is taken back each time,
/// and hears when it can go on.
#[tokio::test(start_paused = true)]
async fn a_device_that_changes_too_much_waits() {
    let desk = desk().await;
    let mut made = 0;
    let error = loop {
        match desk.ask("config.write", rule(2)).await {
            Ok(_) => made += 1,
            Err(error) => break error,
        }
        tokio::time::sleep(CONFIRM + Duration::from_secs(1)).await;
    };
    assert_eq!(made, BUDGET / (1 + WASTED));
    assert_eq!(error.reason_code, Some(ReasonCode::LinkChangeLimit));
    let minutes = error.params.unwrap()["minutes"].as_u64().unwrap();
    assert!((1..=10).contains(&minutes));
    // Another device is not held up by that.
    let change = desk.change("config.write", rule(3));
    desk.made(OTHER, &change).await.unwrap();
    tokio::time::sleep(Duration::from_secs(minutes * 60)).await;
    desk.ask("config.write", rule(2)).await.unwrap();
    desk.engine.shutdown();
}

/// The kernel's own connections, such as those that keep it in a tailnet, do
/// not go on over a way that is no more.
#[tokio::test]
async fn own_connections_are_made_anew_where_they_would_go_elsewhere() {
    use rivulet_core::{
        addr::Target,
        component::Dialer,
        flow::{FlowContext, Network},
        generation::Generation,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = listener.local_addr().unwrap();
    let desk = desk().await;
    let env = &desk.engine.inner.env;
    let tag = Tag::new("ts").unwrap();
    let dialer = env.request_dialer("endpoints", &tag, "control_route", None, None);
    let target = Target::Socket(to);
    let connect = async || {
        let source = "0.0.0.0:0".parse().unwrap();
        let ctx = FlowContext::new(
            Network::Tcp,
            tag.clone(),
            source,
            target.clone(),
            Generation(0),
        );
        let stream = dialer.connect(&ctx, &target).await.unwrap();
        rivulet_core::compat::into_tokio(stream, env.pool.clone())
    };
    let block = json!({"patch": rules(json!([{"op": "insert_rule", "section": "rules",
        "value": {"port": to.port(), "to": "block"}}]))});
    let select = json!({"group": "Proxy", "member": "block"});
    for (method, params) in [("selector.select", select), ("overlay.add", block)] {
        let mut stream = connect().await;
        let mut ends = async |wait: Duration| {
            let mut byte = [0];
            let read = tokio::io::AsyncReadExt::read(&mut stream, &mut byte);
            tokio::time::timeout(wait, read).await.is_ok()
        };
        let change = desk.ask("overlay.add", rule(2)).await.unwrap();
        desk.stays(&change).await;
        let goes_on = !ends(Duration::from_millis(200)).await;
        assert!(goes_on, "{method}: it goes where it went");
        let change = desk.ask(method, params).await.unwrap();
        assert!(ends(Duration::from_secs(5)).await, "{method}");
        desk.links().allowed("laptop", Leave::Look, true).unwrap();
        while desk
            .engine
            .inner
            .control
            .lock()
            .await
            .agents
            .waiting()
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        desk.links().allowed("laptop", Leave::Manage, true).unwrap();
        let withdrawn = Some(ReasonCode::LinkChangeWithdrawn);
        assert_eq!(why(desk.confirm(&change, Instant::now()).await), withdrawn);
    }
    desk.engine.shutdown();
}

/// Asks that are refused do not push the one that waits out of memory, which
/// nobody would take back then, or which could be made again.
#[tokio::test(start_paused = true)]
async fn what_waits_is_not_forgotten() {
    let desk = desk().await;
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    for _ in 0..=REMEMBERED {
        let more = desk.change("config.write", rule(3));
        let waiting = Some(ReasonCode::LinkChangeWaiting);
        assert_eq!(why(desk.made(PEER, &more).await), waiting);
    }
    let (generation, text) = (desk.engine.generation(), desk.text());
    let (value, _) = desk.made(PEER, &change).await.unwrap();
    assert_eq!(value["stands"], "waiting");
    let again = Change {
        base_generation: generation,
        ..change.clone()
    };
    desk.made(PEER, &again).await.unwrap();
    assert_eq!(desk.text(), text, "made once");
    // Something about the paired devices changes, such as a connection.
    desk.links().retry();
    tokio::time::sleep(CONFIRM * 2).await;
    assert_eq!(desk.text(), FILE);
    desk.engine.shutdown();
}

/// Two devices that call their changes the same do not share one.
#[tokio::test(start_paused = true)]
async fn the_name_of_a_change_is_of_one_device() {
    let desk = desk().await;
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    let other = Change {
        base_generation: desk.engine.generation(),
        params: rule(3),
        ..change.clone()
    };
    let waiting = Some(ReasonCode::LinkChangeWaiting);
    assert_eq!(why(desk.made(OTHER, &other).await), waiting);
    tokio::time::sleep(CONFIRM * 2).await;
    assert_eq!(desk.text(), FILE);
    let heard = desk.confirm(&change, Instant::now()).await;
    assert_eq!(why(heard), Some(ReasonCode::LinkChangeUnconfirmed));
    desk.engine.shutdown();
}

/// A word that waits for its turn while managing is turned off comes too
/// late.
#[tokio::test(flavor = "multi_thread")]
async fn a_confirmation_on_its_way_ends_with_the_permission() {
    let desk = Arc::new(desk().await);
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let busy = desk.engine.inner.control.lock().await;
    let confirming = {
        let (desk, change) = (desk.clone(), change.clone());
        tokio::spawn(async move { desk.confirm(&change, Instant::now()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    desk.links().allowed("laptop", Leave::Look, true).unwrap();
    drop(busy);
    let _ = confirming.await.unwrap();
    for _ in 0..200 {
        if desk.text() == FILE {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(desk.text(), FILE);
    desk.engine.shutdown();
}

/// Whatever a device does, what an agent did stays listed, to be undone.
#[tokio::test(start_paused = true)]
async fn a_device_does_not_push_out_what_agents_did() {
    let desk = desk().await;
    let agent = Requester {
        actor: Some("claude-code".into()),
        agent: true,
        ..Requester::default()
    };
    let mode = Request::parse("mode.set", json!({"mode": "global"})).unwrap();
    let set = rivulet_control::Handler::handle(&desk.engine, mode);
    agent.scope(set).await.unwrap();
    let of_agent = |list: Vec<AgentChange>| {
        list.iter()
            .any(|c| c.actor.as_deref() == Some("claude-code") && c.undoable)
    };
    assert!(of_agent(desk.list()));
    for i in 0..10 {
        for name in ["other", crate::profiles::DEFAULT] {
            let switch = desk.ask("profile.switch", json!({"name": name})).await;
            desk.stays(&switch.unwrap()).await;
            let write = desk.ask("config.write", rule(100 + i)).await.unwrap();
            desk.stays(&write).await;
        }
    }
    assert!(of_agent(desk.list()), "{:#?}", desk.list().len());
    desk.engine.shutdown();
}

/// The file was edited by hand, which no kernel read yet: that stays, and the
/// change does not go on as if it waited.
#[tokio::test(start_paused = true)]
async fn a_change_that_cannot_be_taken_back_does_not_wait_on() {
    let desk = desk().await;
    let change = desk.ask("config.write", rule(2)).await.unwrap();
    let mine = desk.text().replace("Mine", "Edited");
    std::fs::write(file(&desk.dir), &mine).unwrap();
    tokio::time::sleep(CONFIRM + APART * (TRIES as u32 + 1)).await;
    assert_eq!(desk.text(), mine);
    let heard = desk.confirm(&change, Instant::now()).await;
    assert_eq!(why(heard), Some(ReasonCode::LinkChangeKept));
    let list = desk.list();
    assert!(
        list.len() == 1 && list[0].left && list[0].confirming_until_ms.is_none(),
        "{list:?}"
    );
    // Whoever sits here is told what to look at, until they undo it.
    let expected = AttentionChangeLeft {
        device: id_text(PEER.0),
        name: "laptop".into(),
        change: list[0].id,
        rules: Some(1),
        groups: Vec::new(),
        profile: None,
    };
    assert_eq!(desk.left_alone(), [expected]);
    std::fs::write(file(&desk.dir), mine.replace("Edited", "Mine")).unwrap();
    let undo = Request::parse("agent.undo", json!({"id": list[0].id})).unwrap();
    rivulet_control::Handler::handle(&desk.engine, undo)
        .await
        .unwrap();
    assert_eq!(desk.text(), FILE);
    assert!(desk.left_alone().is_empty());
    desk.engine.shutdown();
}

/// What the next kernel cannot take back either is told the same way, and the
/// one after that tries again.
#[cfg(unix)]
#[tokio::test]
async fn what_the_next_kernel_cannot_take_back_is_told() {
    use std::os::unix::fs::PermissionsExt;
    let desk = desk().await;
    desk.ask("config.write", rule(2)).await.unwrap();
    let changed = desk.text();
    let allow = |dir: &TempDir, mode: u32| {
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let desk = desk.killed_in(|dir| allow(dir, 0o500)).await;
    let list = desk.list();
    let told = desk.left_alone();
    allow(&desk.dir, 0o700);
    assert_eq!(desk.text(), changed);
    assert!(
        list.len() == 1 && list[0].left && !list[0].undoable,
        "{list:?}"
    );
    assert!(
        told.len() == 1 && told[0].change == list[0].id && told[0].rules == Some(1),
        "{told:?}"
    );
    let desk = desk.killed().await;
    assert_eq!(desk.text(), FILE);
    assert!(!desk.list()[0].left && desk.left_alone().is_empty());
    desk.engine.shutdown();
}

/// A device that is asked and answers whatever it likes.
struct Hostile(fn(&Ask) -> Answer);
impl super::super::wire::Side for Hostile {
    fn answer<'a>(
        &'a self,
        _: &'a Session,
        ask: Ask,
    ) -> rivulet_core::component::BoxFuture<'a, Answer> {
        let answer = (self.0)(&ask);
        Box::pin(async move { answer })
    }
    fn told(&self, _: &Arc<Session>, _: super::super::wire::Message) {}
}

/// Connects the desk to a tablet that answers with `answer`.
fn hostile(desk: &Desk, answer: fn(&Ask) -> Answer) {
    let links = desk.links();
    links.lets(OTHER.0, Level::Manage.into());
    let (near, far) = tokio::io::duplex(1 << 20);
    let (session, reader) = Session::new(OTHER, near, Instant::now());
    links.state().sessions.insert(OTHER, session.clone());
    tokio::spawn(async move { session.run(reader, Arc::new(Hostile(answer))).await });
    let (session, reader) = Session::new(PEER, far, Instant::now());
    tokio::spawn(async move { session.run(reader, Arc::new(Hostile(answer))).await });
}

/// A device that always says that the change still waits does not hold up
/// whoever asked for it forever.
#[tokio::test(start_paused = true)]
async fn a_device_that_never_settles_is_not_waited_for() {
    let desk = desk().await;
    hostile(&desk, |_| {
        let waiting = Stands::Waiting {
            within_ms: u64::MAX,
        };
        Ok((serde_json::to_value(waiting).unwrap(), Vec::new()))
    });
    let change = LinkChange {
        device: "tablet".into(),
        method: "config.write".into(),
        params: rule(2),
        base_generation: 1,
        base_member: None,
    };
    let asked = tokio::time::timeout(CONFIRM * 6, desk.engine.change(change)).await;
    let error = asked.expect("an end").unwrap_err().to_rpc();
    assert_eq!(error.reason_code, Some(ReasonCode::LinkChangeUnknown));
    desk.engine.shutdown();
}

/// What another device says is shown in terminals here.
#[tokio::test(start_paused = true)]
async fn what_a_device_answers_steers_no_terminal() {
    let desk = desk().await;
    hostile(&desk, |ask| match ask {
        Ask::Query { method, .. } if method == "state.get" => {
            let error = RpcError::new(ErrorCode::NotFound, "no\u{1b}[2J such\u{9b}1m thing");
            Err(RpcError {
                data: Some(json!({"message": "\u{1b}[2J"})),
                ..error
            })
        }
        Ask::Query { .. } => {
            let value = json!({"a\u{1b}[2J": ["b\u{1b}]52;c;AAAA\u{7}", "one\n\ttwo"]});
            Ok((Value::Null, serde_json::to_vec(&value).unwrap()))
        }
        _ => Err(RpcError::new(ErrorCode::Unsupported, "\u{1b}[2J")),
    });
    let ask = async |method: &str| {
        let query = rivulet_control::types::LinkQuery {
            device: "tablet".into(),
            method: method.into(),
            params: json!({}),
        };
        desk.engine.query(query).await
    };
    let bad = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
    let value = ask("daemon.info").await.unwrap();
    let (key, list) = value.as_object().unwrap().iter().next().unwrap();
    assert!(!key.contains(bad), "{key:?}");
    assert!(!list[0].as_str().unwrap().contains(bad), "{list:?}");
    assert_eq!(list[1], "one\n\ttwo");
    let error = ask("state.get").await.unwrap_err().to_rpc();
    assert!(!error.message.contains(bad), "{error:?}");
    let data = error.data.unwrap();
    assert!(!data["message"].as_str().unwrap().contains(bad), "{data:?}");
    desk.engine.shutdown();
}

/// What a device writes here is what it looks like: it can neither steer the
/// terminal it is shown in nor turn or hide what stands around it.
#[tokio::test(start_paused = true)]
async fn a_device_writes_only_what_can_be_seen() {
    let desk = desk().await;
    let insert = |value: Value, comment: &str| {
        json!({"patch": rules(json!([{"op": "insert_rule", "section": "rules",
            "value": value, "comment": comment}]))})
    };
    let named = |name: &str| json!({"port": 2, "to": "direct", "name": name});
    for bad in [
        "\u{1b}]52;c;AAAA\u{7}",
        "a\u{9b}2Kb",
        "a\u{202e}b",
        "a\u{200b}b",
        "a\rb",
    ] {
        for params in [insert(named("x"), bad), insert(named(bad), "x")] {
            for method in ["config.write", "overlay.add"] {
                let answer = desk.ask(method, params.clone()).await;
                assert!(answer.is_err(), "{method} {bad:?}");
            }
        }
        let mut noted = rule(2);
        noted["note"] = json!(bad);
        assert!(desk.ask("overlay.add", noted).await.is_err(), "{bad:?}");
    }
    assert_eq!(desk.text(), FILE);
    // Lines, and what people write.
    let fine = insert(named("家 👨‍👩‍👧"), "one\ntwo\tthree");
    desk.links().changes().spent.clear();
    let change = desk.ask("config.write", fine).await.unwrap();
    desk.stays(&change).await;
    desk.engine.shutdown();
}

/// Whatever a device writes a patch with, all that comes of it is one more
/// route rule, or nothing.
#[tokio::test(start_paused = true)]
async fn nothing_comes_along_with_a_rule() {
    let desk = desk().await;
    let insert =
        |value: &str| format!(r#"[{{"op": "insert_rule", "section": "rules", "value": {value}}}]"#);
    let breaking_out = r#"*/ ], "final": "block", /* \n "final": "block", // \n], "dns": {}"#;
    let patches = [
        // A field twice, in other letters, or of something else.
        r#"[{"op": "insert_rule", "op": "set", "section": "rules", "value": {"port": 2, "to": "direct"}}]"#.to_owned(),
        r#"[{"op": "set", "section": "final", "op": "insert_rule", "value": "block"}]"#.to_owned(),
        r#"[{"op": "insert_rule", "section": "rules", "section": "dns", "value": {"port": 2, "to": "direct"}}]"#.to_owned(),
        r#"[{"op": "insert_rule", "section": "rules", "Section": "final", "value": {"port": 2, "to": "direct"}}]"#.to_owned(),
        r#"[{"op": "insert_rule", "section": "rules", "path": "/final", "value": {"port": 2, "to": "direct"}}]"#.to_owned(),
        r#"[{"op": "replace_rule", "section": "rules", "rule": "/final", "value": {"port": 2, "to": "direct"}}]"#.to_owned(),
        r#"[{"op": "SET", "section": "final", "value": "block"}]"#.to_owned(),
        r#"{"ops": [{"op": "set", "section": "final", "value": "block"}]}"#.to_owned(),
        // An outbound or a rule set brought along.
        insert(r#"{"port": 2, "to": {"type": "socks", "server": "192.0.2.1:1"}}"#),
        insert(r#"{"port": 2, "to": "socks://192.0.2.1:1"}"#),
        insert(r#"{"port": 2, "to": "nowhere"}"#),
        insert(r#"{"rule_set": "https://192.0.2.1/a.srs", "to": "direct"}"#),
        insert(r#"{"rule_set": {"type": "local", "path": "/etc/passwd"}, "to": "direct"}"#),
        insert(r#"{"port": 2, "to": "direct", "url": "https://192.0.2.1"}"#),
        insert(r#"[{"port": 2, "to": "direct"}, {"port": 3, "to": "direct"}]"#),
        // Text that would end the comment or string it is written in.
        format!(r#"[{{"op": "insert_rule", "section": "rules", "value": {{"port": 2, "to": "direct"}}, "comment": {}}}]"#, json!(breaking_out)),
        insert(&json!({"port": 2, "to": "direct", "name": breaking_out}).to_string()),
        json!([{"op": "set_rule_block", "section": "rules", "first": 0, "above": breaking_out}, {"op": "insert_rule", "section": "rules", "value": {"port": 2, "to": "direct"}}]).to_string(),
    ];
    // In effect, and of the file.
    let now = async || {
        let split = |config: &Config| {
            let mut value = config.value().clone();
            let rules = value.as_object_mut().unwrap().remove("rules").unwrap();
            (value, rules.as_array().unwrap().len())
        };
        let file = desk.engine.inner.control.lock().await.layers.file.clone();
        let current = desk.engine.inner.snapshot.load_full();
        (split(current.config()), split(file.local()))
    };
    let before = now().await;
    let mut made = 0;
    for patch in patches {
        desk.links().changes().spent.clear();
        for method in ["config.write", "overlay.add"] {
            let asked = desk.ask(method, json!({"patch": patch})).await;
            let Ok(change) = asked else { continue };
            made += 1;
            let (current, of_file) = now().await;
            assert_eq!(current.0, before.0.0, "{patch}");
            assert_eq!(of_file.0, before.1.0, "{patch}");
            assert_eq!(current.1, before.0.1 + 1, "{method} {patch}");
            tokio::time::sleep(CONFIRM * 2).await;
            assert_eq!(desk.text(), FILE, "{patch}");
            let heard = desk.confirm(&change, Instant::now()).await;
            assert_eq!(why(heard), Some(ReasonCode::LinkChangeUnconfirmed));
        }
    }
    assert!(made >= 3);
    desk.engine.shutdown();
}

/// One that answers at once and at length does not keep this one busy, nor
/// fill it.
#[tokio::test(start_paused = true)]
async fn a_device_that_never_stops_talking_does_not_wear_this_one_out() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let desk = desk().await;
    hostile(&desk, |ask| match ask {
        Ask::Watch(watch) => {
            // A pause that ends the test when it is asked without end.
            if ASKED.fetch_add(1, Ordering::Relaxed) > 5000 {
                return Err(RpcError::new(ErrorCode::NotFound, "enough"));
            }
            let batch = json!({"batch": watch.after + 1});
            Ok((batch, Vec::new()))
        }
        Ask::Query { .. } => {
            let nothing = vec![b"[]".as_slice(); 3 << 20].join(&b',');
            Ok((Value::Null, [b"[", &*nothing, b"]"].concat()))
        }
        _ => Err(RpcError::new(ErrorCode::Unsupported, "no")),
    });
    let kinds = vec![rivulet_control::EventKind::ModeChanged];
    let mut events = desk.engine.watch_device("tablet", kinds).unwrap();
    let listening = async {
        loop {
            events.recv().await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), listening).await;
    let asked = ASKED.load(Ordering::Relaxed);
    assert!((2..100).contains(&asked), "{asked}");
    let query = rivulet_control::types::LinkQuery {
        device: "tablet".into(),
        method: "state.get".into(),
        params: json!({}),
    };
    assert!(desk.engine.query(query).await.is_err());
    desk.engine.shutdown();
}
