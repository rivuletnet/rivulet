//! What the engine tells an app that is not connected to the control socket
//! when it happens (iOS: the network extension posts the notifications and
//! forwards the log). The engine calls the app's [`Announcer`] at the moment
//! an event is published, so neither side looks at a clock for it.

use crate::RUNNING;
use rivulet_config::subscriptions::UserInfo;
use rivulet_control::{
    Event, EventHub, EventKind, EventSource, EventSubscription, Handler, Update,
    methods::{Reply, Request},
    types::{
        AttentionItem, Empty, LogEntry, LogQuery, ManagedStatus, ProfileQuery, SubscriptionStatus,
        TaildropQuery,
    },
};
use rivulet_engine::Engine;
use std::{
    collections::HashSet,
    sync::{Arc, PoisonError},
    time::Duration,
};

/// Learns what happens in the engine as it happens. Called on the engine's
/// own threads: an implementation hands the work to a queue of its own and
/// returns. It must not call the library from inside a call.
#[uniffi::export(with_foreign)]
pub trait Announcer: Send + Sync {
    /// The attention table changed. The first call after a start gives the
    /// whole list.
    fn attention(&self, change: AttentionChange);
    /// A file arrived through Taildrop.
    fn file_received(&self, file: ReceivedFile);
    /// No file the endpoint `name` received waits any more: a client took
    /// the last one, or none waited when the engine started. Not called for
    /// an endpoint that puts its files into a directory.
    fn files_taken(&self, name: String);
    /// The engine logged `line`. The first calls after a start give the
    /// entries from before it, oldest first.
    fn logged(&self, line: LogLine);
}

/// What happened to the attention table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum AttentionChangeKind {
    /// The whole list, after the engine started or when changes were lost:
    /// what an app shows is reconciled with it.
    Listed,
    /// `attention_raised`.
    Raised,
    /// `attention_updated`.
    Updated,
    /// `attention_resolved`.
    Resolved,
}

/// One change: its kind and the control protocol's JSON of it (an
/// `AttentionItem`, an `AttentionResolution`, or an array of items for
/// [`AttentionChangeKind::Listed`]), which the app decodes with its
/// generated types.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AttentionChange {
    /// What happened.
    pub kind: AttentionChangeKind,
    /// The item, resolution or list.
    pub json: String,
}

/// A file a Tailscale endpoint received completely (Taildrop). It waits in
/// the endpoint's inbox until a client takes it.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ReceivedFile {
    /// The endpoint's name.
    pub name: String,
    /// The file's name, after renaming to avoid a clash.
    pub filename: String,
    /// Size in bytes.
    pub size: u64,
    /// The sending device's name.
    pub from: String,
}

/// One entry of the engine's log, for an app that forwards it to the
/// platform's log (iOS: the unified log, where Console and `log stream`
/// show it; the app has no other way to see the engine's failures).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct LogLine {
    /// `error`, `warn`, `info`, `debug` or `trace`.
    pub level: String,
    /// What happened; never contains credentials.
    pub message: String,
}

impl From<LogEntry> for LogLine {
    fn from(entry: LogEntry) -> Self {
        Self {
            level: entry.level.as_str().to_owned(),
            message: entry.message,
        }
    }
}

/// When a subscription ends, for an app that reminds of it while the engine
/// does not run.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SubscriptionExpiry {
    /// The subscription's name.
    pub name: String,
    /// When it expires, in milliseconds since the epoch.
    pub expire_ms: u64,
    /// How long before that the engine says that it expires soon.
    pub ahead_ms: Option<u64>,
    /// It is the provider the whole configuration follows, by what it calls
    /// itself, not a subscription in the configuration.
    pub managed: bool,
}

/// The expiry of each subscription whose server gives one, and of the
/// configuration when it follows a provider that does. `None` when the
/// engine does not run or is busy for more than half a second.
#[uniffi::export]
pub fn subscription_expiries() -> Option<Vec<SubscriptionExpiry>> {
    ask(async |engine| {
        let query = ProfileQuery::default;
        let (list, followed) = tokio::join!(
            engine.handle(Request::SubscriptionList(query())),
            engine.handle(Request::ManagedStatusMethod(query())),
        );
        let (Reply::SubscriptionList(list), Reply::ManagedStatusMethod(followed)) =
            (list.ok()?, followed.ok()?)
        else {
            return None;
        };
        Some(expiries(list, followed))
    })
}

fn expiries(
    list: Vec<SubscriptionStatus>,
    followed: Option<ManagedStatus>,
) -> Vec<SubscriptionExpiry> {
    let subscriptions = list
        .into_iter()
        .map(|s| (s.tag, s.userinfo, s.expiring_ms, false));
    let followed = followed.and_then(|m| Some((m.name?, m.userinfo, m.expiring_ms, true)));
    let expiry = |(name, info, ahead_ms, managed): (_, Option<UserInfo>, _, _)| {
        let expire = info?.expire.filter(|seconds| *seconds > 0)?;
        Some(SubscriptionExpiry {
            name,
            expire_ms: expire.saturating_mul(1000),
            ahead_ms,
            managed,
        })
    };
    // Of one name, the later is the one the engine raises.
    let all = followed.into_iter().chain(subscriptions);
    all.filter_map(expiry).collect()
}

/// The name of network `id` as the engine knows it (the Wi-Fi name, a
/// name the user gave, or a derived one); `None` when it does not, or the
/// engine does not run.
#[uniffi::export]
pub fn network_name(id: String) -> Option<String> {
    ask(async |engine| {
        let Reply::NetworkList(list) = engine.handle(Request::NetworkList(Empty {})).await.ok()?
        else {
            return None;
        };
        list.into_iter().find(|n| n.id == id).map(|n| n.name)
    })
}

/// One snapshot, one app stack and one budget, even for a pair of queries.
/// Do not hold the engine lock while waiting for the control plane.
fn ask<T: Send>(query: impl AsyncFnOnce(Engine) -> Option<T> + Send) -> Option<T> {
    super::on_own_stack(|| {
        let (engine, handle) = {
            let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
            let running = running.as_ref()?;
            (running.engine.clone(), running.runtime.handle().clone())
        };
        handle.block_on(async {
            tokio::time::timeout(Duration::from_millis(500), query(engine))
                .await
                .ok()?
        })
    })
}

/// Tells `announcer` everything from now on, until the runtime stops.
/// Called inside the runtime, before anybody else uses the engine.
pub(crate) fn announce(announcer: Arc<dyn Announcer>, engine: &Engine) {
    let events = engine.events();
    // Subscribed here, not in the tasks: nothing from now on is missed.
    let log = events.subscribe(&[EventKind::Log]);
    let kept = engine
        .logs(&LogQuery {
            limit: LOG_KEPT,
            ..LogQuery::default()
        })
        .entries;
    tokio::spawn(tell_log(announcer.clone(), log, kept));
    tokio::spawn(tell_attention(announcer.clone(), events.clone(), {
        let engine = engine.clone();
        move || list(engine.clone())
    }));
    tokio::spawn(tell_files(announcer, events, {
        let engine = engine.clone();
        move |name| waiting(engine.clone(), name)
    }));
}

/// Entries from the start of the engine told to a new [`Announcer`].
const LOG_KEPT: u32 = 200;

async fn tell_log(
    announcer: Arc<dyn Announcer>,
    mut events: EventSubscription,
    kept: Vec<LogEntry>,
) {
    let mut last = 0;
    for entry in kept {
        last = entry.seq;
        announcer.logged(entry.into());
    }
    loop {
        // Lost lines are in the engine's own log, which the app shows.
        if let Update::Event(notice) = events.recv().await
            && let Event::Log(entry) = notice.event
            && entry.seq > last
        {
            announcer.logged(entry.into());
        }
    }
}

async fn tell_attention<L: Future<Output = Vec<AttentionItem>>>(
    announcer: Arc<dyn Announcer>,
    events: Arc<EventHub>,
    list: impl Fn() -> L,
) {
    // Subscribed before listing: nothing between the two is lost.
    let mut events = events.subscribe(&[
        EventKind::AttentionRaised,
        EventKind::AttentionUpdated,
        EventKind::AttentionResolved,
    ]);
    let tell = |kind, json: serde_json::Result<String>| {
        if let Ok(json) = json {
            announcer.attention(AttentionChange { kind, json });
        }
    };
    tell(
        AttentionChangeKind::Listed,
        serde_json::to_string(&list().await),
    );
    loop {
        let notice = match events.recv().await {
            Update::Event(notice) => notice,
            Update::Lost(_) => {
                tell(
                    AttentionChangeKind::Listed,
                    serde_json::to_string(&list().await),
                );
                continue;
            }
            // Of other devices.
            Update::There(_) | Update::Away(_) => continue,
        };
        match &notice.event {
            Event::AttentionRaised(item) => {
                tell(AttentionChangeKind::Raised, serde_json::to_string(item));
            }
            Event::AttentionUpdated(item) => {
                tell(AttentionChangeKind::Updated, serde_json::to_string(item));
            }
            Event::AttentionResolved(resolution) => tell(
                AttentionChangeKind::Resolved,
                serde_json::to_string(resolution),
            ),
            _ => {}
        }
    }
}

/// `waiting` counts the files waiting in an endpoint's inbox; `None` when it
/// cannot tell.
async fn tell_files<W: Future<Output = Option<usize>>>(
    announcer: Arc<dyn Announcer>,
    events: Arc<EventHub>,
    waiting: impl Fn(String) -> W,
) {
    let mut events = events.subscribe(&[EventKind::TaildropReceived, EventKind::TailscaleStatus]);
    // Endpoints the app knows to have no file waiting.
    let mut empty = HashSet::new();
    loop {
        let notice = match events.recv().await {
            Update::Event(notice) => notice,
            Update::Lost(_) => {
                empty.clear();
                continue;
            }
            // Of other devices.
            Update::There(_) | Update::Away(_) => continue,
        };
        match notice.event {
            Event::TaildropReceived(received) => {
                empty.remove(&received.tag);
                announcer.file_received(ReceivedFile {
                    name: received.tag,
                    filename: received.name,
                    size: received.size,
                    from: received.from,
                });
            }
            Event::TailscaleStatus(status) => {
                let none = status
                    .taildrop
                    .is_some_and(|t| t.waiting == 0 && !t.to_directory);
                // The status may be from just before a file whose event came
                // first, so the inbox has the last word.
                if none
                    && !empty.contains(&status.tag)
                    && waiting(status.tag.clone()).await == Some(0)
                {
                    empty.insert(status.tag.clone());
                    announcer.files_taken(status.tag);
                }
            }
            _ => {}
        }
    }
}

/// The engine's attention list now.
async fn list(engine: Engine) -> Vec<AttentionItem> {
    match engine.handle(Request::AttentionList(Empty {})).await {
        Ok(Reply::AttentionList(items)) => items,
        _ => Vec::new(),
    }
}

async fn waiting(engine: Engine, name: String) -> Option<usize> {
    let query = TaildropQuery { tag: Some(name) };
    match engine.handle(Request::TailscaleFileList(query)).await {
        Ok(Reply::TailscaleFileList(files)) => Some(files.len()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_control::types::{
        AttentionCaptivePortal, AttentionEnd, AttentionKind, AttentionLevel, AttentionResolution,
        ConclusionButton, ConclusionLevel, TaildropReceived, TaildropStatus, TailscaleStatusUpdate,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::mpsc;

    /// The provider the configuration follows ends like a subscription does.
    #[test]
    fn both_kinds_of_provider_have_an_expiry() {
        let info = serde_json::json!({"expire": 7});
        let list = serde_json::from_value(serde_json::json!([
            {"name": "a", "type": "remote", "nodes": 1, "skipped": [], "userinfo": info,
                "expiring_ms": 5},
            {"name": "none", "type": "remote", "nodes": 1, "skipped": [], "userinfo": {"total": 1}},
        ]));
        let followed = serde_json::from_value(serde_json::json!(
            {"source": "http://localhost/", "name": "b", "userinfo": info, "expiring_ms": 5}
        ));
        let of = |name: &str, managed| SubscriptionExpiry {
            name: name.into(),
            expire_ms: 7_000,
            ahead_ms: Some(5),
            managed,
        };
        let all = expiries(list.unwrap(), Some(followed.unwrap()));
        assert_eq!(all, [of("b", true), of("a", false)]);
    }

    #[derive(Debug, PartialEq)]
    enum Told {
        Attention(AttentionChange),
        Received(ReceivedFile),
        Taken(String),
        Logged(LogLine),
    }

    struct Recorder(mpsc::UnboundedSender<Told>);
    impl Announcer for Recorder {
        fn attention(&self, change: AttentionChange) {
            let _ = self.0.send(Told::Attention(change));
        }
        fn file_received(&self, file: ReceivedFile) {
            let _ = self.0.send(Told::Received(file));
        }
        fn files_taken(&self, name: String) {
            let _ = self.0.send(Told::Taken(name));
        }
        fn logged(&self, line: LogLine) {
            let _ = self.0.send(Told::Logged(line));
        }
    }

    fn recorder() -> (Arc<Recorder>, mpsc::UnboundedReceiver<Told>) {
        let (told, heard) = mpsc::unbounded_channel();
        (Arc::new(Recorder(told)), heard)
    }

    fn hub(capacity: usize) -> Arc<EventHub> {
        Arc::new(EventHub::new(
            std::num::NonZeroUsize::new(capacity).unwrap(),
        ))
    }

    fn item(key: &str) -> AttentionItem {
        AttentionItem {
            key: key.into(),
            kind: AttentionKind::CaptivePortal(AttentionCaptivePortal { portal: None }),
            level: AttentionLevel::Connectivity,
            conclusion_level: ConclusionLevel::NeedsYou,
            buttons: vec![ConclusionButton::TemporaryDirect],
            since_ms: 1,
            updated_ms: 1,
            quiet: false,
            text: "conclusion.captive_portal".into(),
        }
    }

    async fn change(heard: &mut mpsc::UnboundedReceiver<Told>) -> AttentionChange {
        match heard.recv().await {
            Some(Told::Attention(change)) => change,
            other => panic!("an attention change, not {other:?}"),
        }
    }

    /// The list comes first, then the events in order.
    #[tokio::test]
    async fn attention_starts_with_the_list() {
        let (announcer, mut heard) = recorder();
        let hub = hub(64);
        tokio::spawn(tell_attention(announcer, hub.clone(), async || {
            vec![item("a")]
        }));
        hub.subscribed().await;
        hub.publish(1, Event::AttentionRaised(item("b")));
        hub.publish(
            1,
            Event::AttentionResolved(AttentionResolution {
                key: "a".into(),
                since_ms: 1,
                ended: AttentionEnd::Recovered,
                ended_ms: 1,
                text: item("a").text,
                kind: item("a").kind,
            }),
        );
        let listed = change(&mut heard).await;
        assert_eq!(listed.kind, AttentionChangeKind::Listed);
        assert!(
            listed.json.starts_with('[') && listed.json.contains("\"key\":\"a\""),
            "{}",
            listed.json
        );
        assert_eq!(change(&mut heard).await.kind, AttentionChangeKind::Raised);
        let resolved = change(&mut heard).await;
        assert_eq!(resolved.kind, AttentionChangeKind::Resolved);
        assert!(
            resolved.json.contains("\"ended\":\"recovered\""),
            "{}",
            resolved.json
        );
    }

    /// When the hub dropped changes, the list is given again.
    #[tokio::test]
    async fn lost_attention_is_listed_again() {
        let (announcer, mut heard) = recorder();
        let hub = hub(1);
        tokio::spawn(tell_attention(announcer, hub.clone(), async || {
            vec![item("a")]
        }));
        assert_eq!(change(&mut heard).await.kind, AttentionChangeKind::Listed);
        // The task cannot run between the two.
        hub.publish(1, Event::AttentionRaised(item("b")));
        hub.publish(1, Event::AttentionRaised(item("c")));
        assert_eq!(change(&mut heard).await.kind, AttentionChangeKind::Listed);
        assert_eq!(change(&mut heard).await.kind, AttentionChangeKind::Raised);
    }

    fn received(name: &str) -> Event {
        Event::TaildropReceived(TaildropReceived {
            tag: "ts".into(),
            name: name.into(),
            size: 3,
            from: "mac".into(),
        })
    }

    fn status(waiting: u64, to_directory: bool) -> Event {
        let mut status: TailscaleStatusUpdate = serde_json::from_value(serde_json::json!({
            "name": "ts", "state": "running", "complete": false, "peers": [], "removed": []
        }))
        .unwrap();
        status.taildrop = Some(TaildropStatus {
            enabled: true,
            waiting,
            to_directory,
        });
        Event::TailscaleStatus(status)
    }

    /// Every file is told as it comes, and once that none waits any more.
    #[tokio::test]
    async fn files_are_told_until_taken() {
        let (announcer, mut heard) = recorder();
        let hub = hub(64);
        let inbox = Arc::new(AtomicUsize::new(0));
        let count = inbox.clone();
        tokio::spawn(tell_files(announcer, hub.clone(), move |name| {
            assert_eq!(name, "ts");
            let count = count.clone();
            async move { Some(count.load(Ordering::Relaxed)) }
        }));
        hub.subscribed().await;
        // At the start: whatever was told before is gone.
        hub.publish(1, status(0, false));
        assert_eq!(heard.recv().await, Some(Told::Taken("ts".into())));
        // No news.
        hub.publish(1, status(0, false));
        inbox.store(1, Ordering::Relaxed);
        hub.publish(1, received("a.jpg"));
        assert_eq!(
            heard.recv().await,
            Some(Told::Received(ReceivedFile {
                name: "ts".into(),
                filename: "a.jpg".into(),
                size: 3,
                from: "mac".into(),
            }))
        );
        // A status from before the file does not take it back.
        hub.publish(1, status(0, false));
        hub.publish(1, received("b.jpg"));
        assert!(matches!(heard.recv().await, Some(Told::Received(f)) if f.filename == "b.jpg"));
        inbox.store(0, Ordering::Relaxed);
        hub.publish(1, status(0, false));
        assert_eq!(heard.recv().await, Some(Told::Taken("ts".into())));
        // Straight into a directory: nothing waits, and nobody takes it.
        hub.publish(1, received("c.jpg"));
        hub.publish(1, status(0, true));
        hub.publish(1, received("d.jpg"));
        assert!(matches!(heard.recv().await, Some(Told::Received(f)) if f.filename == "c.jpg"));
        assert!(matches!(heard.recv().await, Some(Told::Received(f)) if f.filename == "d.jpg"));
    }
}
