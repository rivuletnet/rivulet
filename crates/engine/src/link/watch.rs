//! What happens on a paired device, as it happens.
//!
//! The device that looks asks for the next batch and the other one answers
//! once there is something to tell: there is never more under way than one
//! batch, so whoever is slow gets the rest later, and what waits meanwhile is
//! limited. While nobody asks, nothing is sent.
use super::{
    Left, Links, Miss, access, link_error, miss,
    store::{Level, Peer},
    wire::{Answer, Ask, AskError, Batch, HOLD, Message, Session, Watch},
};
use crate::{Engine, EngineError, engine::Inner};
use rivulet_control::{
    DeviceAway, DeviceThere, ErrorCode, Event, EventKind, EventSubscription, Notice, ReasonCode,
    Requester, RpcError, Update,
};
use rivulet_core::{cancel::CancellationToken, reason::Reason};
use rivulet_tls::device::DeviceId;
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

/// What waits for a device that does not take it, at most; older events make
/// room, and the device is told that it missed some.
const WAITS: usize = 256 << 10;
/// A batch is complete at this size.
const BATCH: usize = 128 << 10;
/// What one of the other device can be at most, as it is and in updates: it
/// takes many times the room here.
const LONGEST_BATCH: usize = 2 * WAITS;
const MOST_UPDATES: usize = 8192;
/// What happens together goes together.
const TOGETHER: Duration = Duration::from_millis(30);
/// Who does not ask again within this has gone: what happened since is not
/// kept any longer.
const KEPT: Duration = Duration::from_secs(120);
/// Rows of questions of one device at a time: its app's windows, and a
/// terminal.
const MOST: usize = 8;
/// As many ended ones are remembered, of all devices.
const ENDED: usize = 64;

/// Those that devices ask for.
#[derive(Default)]
pub(super) struct Feeds(Mutex<Rows>);

#[derive(Default)]
struct Rows {
    feeds: HashMap<(DeviceId, u64), Feed>,
    /// Those that ended last: a question on its way when its row ended may
    /// arrive after that, and does not begin it again.
    ended: VecDeque<(DeviceId, u64)>,
}

struct Feed {
    kinds: Vec<EventKind>,
    /// Leave to look, as it was when this began.
    done: CancellationToken,
    asked: Instant,
    /// Ends the wait of the last question.
    turn: CancellationToken,
    told: Arc<tokio::sync::Mutex<Told>>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.turn.cancel();
    }
}

struct Told {
    events: EventSubscription,
    /// The last batch, until the next question says that it arrived.
    last: Option<(bool, Vec<u8>)>,
    batch: u64,
    /// The last total told was that nothing moves.
    still: bool,
}

impl Told {
    /// Whether an update says nothing new: each second without traffic is as
    /// the one before.
    fn known(&mut self, update: &Update) -> bool {
        let Update::Event(Notice {
            event: Event::TrafficTotal(point),
            ..
        }) = update
        else {
            return false;
        };
        let still = point.total.is_zero();
        std::mem::replace(&mut self.still, still) && still
    }
}

impl Feeds {
    /// It may begin anew.
    fn drop(&self, device: DeviceId, feed: u64) {
        self.0.lock().unwrap().feeds.remove(&(device, feed));
    }

    /// Nobody asks any more.
    pub fn end(&self, device: DeviceId, feed: u64) {
        let mut rows = self.0.lock().unwrap();
        rows.feeds.remove(&(device, feed));
        rows.ended.push_back((device, feed));
        if rows.ended.len() > ENDED {
            rows.ended.pop_front();
        }
    }

    /// The row of questions that `watch` goes on with or begins, and what
    /// ends the wait for this one.
    fn go_on(
        &self,
        inner: &Arc<Inner>,
        peer: Peer,
        watch: &Watch,
        kinds: Vec<EventKind>,
        done: &CancellationToken,
    ) -> Result<(Arc<tokio::sync::Mutex<Told>>, CancellationToken), RpcError> {
        let key = (peer.0, watch.feed);
        let Rows { feeds, ended } = &mut *self.0.lock().unwrap();
        if ended.contains(&key) {
            return Err(RpcError::new(ErrorCode::InvalidRequest, "it ended"));
        }
        let turn = CancellationToken::new();
        if let Some(feed) = feeds.get_mut(&key)
            && feed.kinds == kinds
            && !feed.done.is_cancelled()
        {
            std::mem::replace(&mut feed.turn, turn.clone()).cancel();
            feed.asked = Instant::now();
            return Ok((feed.told.clone(), turn));
        }
        feeds.remove(&key);
        if feeds.keys().filter(|(device, _)| *device == peer.0).count() >= MOST {
            return Err(RpcError::new(
                ErrorCode::InvalidParams,
                "this device is watched as often as it lets another device already",
            ));
        }
        let told = Told {
            events: inner.events.subscribe_within(&kinds, WAITS),
            // What came before is not told.
            last: Some((true, Vec::new())),
            batch: watch.after + 1,
            still: false,
        };
        let told = Arc::new(tokio::sync::Mutex::new(told));
        let feed = Feed {
            kinds,
            done: done.clone(),
            asked: Instant::now(),
            turn: turn.clone(),
            told: told.clone(),
        };
        feeds.insert(key, feed);
        tokio::spawn(forget(Arc::downgrade(inner), key, Arc::downgrade(&told)));
        Ok((told, turn))
    }
}

/// Drops a row of questions once nobody has asked for a while.
async fn forget(inner: Weak<Inner>, key: (DeviceId, u64), told: Weak<tokio::sync::Mutex<Told>>) {
    let mut until = Instant::now() + KEPT;
    loop {
        tokio::time::sleep_until(until).await;
        let Some(inner) = inner.upgrade() else { return };
        let feeds = &mut inner.link.feeds.0.lock().unwrap().feeds;
        let Some(feed) = feeds.get(&key) else { return };
        if !std::ptr::eq(Arc::as_ptr(&feed.told), told.as_ptr()) {
            return;
        }
        until = feed.asked + KEPT;
        if until <= Instant::now() {
            feeds.remove(&key);
            return;
        }
    }
}

/// Answers the device at the other end of `session`, which asks what happens
/// here.
pub(super) async fn told(inner: Option<Arc<Inner>>, session: &Session, watch: Watch) -> Answer {
    let peer = session.peer;
    let looks = access::looks(inner, peer, watch.viewer.clone())?;
    let (inner, name, done) = (&looks.inner, &looks.name, &looks.done);
    let named = |name: &String| serde_json::from_value(Value::String(name.clone())).ok();
    let kinds: Vec<EventKind> = watch.kinds.iter().filter_map(named).collect();
    // None at all would stand for the usual ones.
    let told = rivulet_control::watchable(&kinds);
    if kinds.is_empty() || told.is_empty() {
        return Err(RpcError::new(
            ErrorCode::InvalidParams,
            "nothing of this is told to other devices",
        ));
    }
    let (row, turn) = inner.link.feeds.go_on(inner, peer, &watch, told, done)?;
    tokio::select! {
        biased;
        // Taken back meanwhile: so is everything that waits.
        () = done.cancelled() => {
            inner.link.feeds.drop(peer.0, watch.feed);
            Err(access::not_allowed(name))
        }
        () = turn.cancelled() => Err(RpcError::new(ErrorCode::InvalidRequest, "asked anew")),
        () = session.closed.cancelled() => {
            Err(RpcError::new(ErrorCode::Unreachable, "the connection ended"))
        }
        answer = next(inner, peer, &watch, &row) => answer,
    }
}

/// The batch after the one that arrived last. Stopping in between loses
/// nothing: what is taken from the queue is kept at once.
async fn next(inner: &Inner, peer: Peer, watch: &Watch, row: &tokio::sync::Mutex<Told>) -> Answer {
    let mut told = row.lock().await;
    if watch.after != told.batch && watch.after + 1 != told.batch {
        // Neither the last one nor the one before: it counts from elsewhere.
        told.batch = watch.after + 1;
        told.last = Some((true, Vec::new()));
        told.still = false;
    }
    if watch.after == told.batch {
        told.last = None;
        let until = Instant::now() + HOLD;
        let mut bytes = Vec::new();
        while bytes.is_empty() {
            if tokio::time::timeout_at(until, told.events.ready())
                .await
                .is_err()
            {
                return answer(told.batch, false, bytes);
            }
            tokio::time::sleep(TOGETHER).await;
            while bytes.len() < BATCH
                && let Some(update) = told.events.take()
            {
                let manages = inner.link.level(peer.0) >= Level::Manage;
                if !told.known(&update)
                    && let Some(update) = rivulet_control::tell(update, manages)
                {
                    bytes.push(if bytes.is_empty() { b'[' } else { b',' });
                    let _ = serde_json::to_writer(&mut bytes, &update);
                }
            }
        }
        bytes.push(b']');
        told.batch += 1;
        told.last = Some((false, bytes));
    }
    let (missed, bytes) = told.last.clone().unwrap_or_default();
    answer(told.batch, missed, bytes)
}

fn answer(batch: u64, missed: bool, bytes: Vec<u8>) -> Answer {
    let batch = serde_json::to_value(Batch { batch, missed })
        .map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))?;
    Ok((batch, bytes))
}

/// How long after a device could not be reached it is tried again, in
/// seconds: somebody looks at it.
const PAUSES: [u64; 6] = [1, 2, 5, 10, 30, 60];

impl Engine {
    /// `events.subscribe` for a paired device.
    pub(crate) fn watch_device(
        &self,
        device: &str,
        kinds: Vec<EventKind>,
    ) -> Result<EventSubscription, EngineError> {
        let id = self.inner.link.find(device)?[0].id;
        let name = |kind| super::wire_name(kind);
        let requester = Requester::current();
        let watch = Watch {
            feed: crate::remote::random(),
            kinds: kinds.into_iter().map(name).collect(),
            after: 0,
            viewer: requester.account.or(requester.actor),
        };
        let (updates, subscription) = EventSubscription::fed();
        let watcher = Watcher {
            inner: Arc::downgrade(&self.inner),
            device: id,
            watch,
            updates,
        };
        tokio::spawn(watcher.run());
        Ok(subscription)
    }
}

/// Asks a device for what happens there, for as long as somebody here wants
/// to know.
struct Watcher {
    inner: Weak<Inner>,
    device: DeviceId,
    watch: Watch,
    updates: mpsc::Sender<Update>,
}

impl Watcher {
    async fn run(mut self) {
        let updates = self.updates.clone();
        let mut session = None;
        tokio::select! {
            () = self.go_on(&mut session) => {}
            () = updates.closed() => {}
        }
        if let Some(session) = session {
            let feed = self.watch.feed;
            let _ = session.send(&Message::Unwatch { feed }, &[]).await;
        }
    }

    /// Returns when the kernel here stops, or nobody listens any more.
    async fn go_on(&mut self, last: &mut Option<Arc<Session>>) {
        // Whether it was said that the device is there, or why it is not.
        let mut there = false;
        let mut said = None;
        let mut failed = 0;
        loop {
            let Some(engine) = self.engine() else { return };
            let mut wakes = engine.inner.link.wakes.subscribe();
            drop(engine);
            let soonest = Instant::now() + TOGETHER;
            let Some(asked) = self.ask(last).await else {
                return;
            };
            let error = match asked {
                Ok((batch, updates)) => {
                    failed = 0;
                    if !there || batch.missed {
                        let missed = DeviceThere {
                            missed: batch.missed,
                        };
                        if self.updates.send(Update::There(missed)).await.is_err() {
                            return;
                        }
                    }
                    (there, said) = (true, None);
                    for update in updates {
                        if self.updates.send(update).await.is_err() {
                            return;
                        }
                    }
                    // Only now: whoever is slow here gets no more meanwhile.
                    self.watch.after = batch.batch;
                    // As the other side does, whatever it does.
                    tokio::time::sleep_until(soonest).await;
                    continue;
                }
                Err(e) => e.to_rpc(),
            };
            there = false;
            if said.as_ref() != Some(&error.reason_code) {
                said = Some(error.reason_code.clone());
                let params = error.params.unwrap_or_default();
                let away = DeviceAway {
                    message: error.message,
                    details: error.reason_code.map(|code| Reason { code, params }),
                };
                if self.updates.send(Update::Away(away)).await.is_err() {
                    return;
                }
            }
            wakes.borrow_and_update();
            let pause = Duration::from_secs(PAUSES[failed.min(PAUSES.len() - 1)]);
            failed += 1;
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                changed = wakes.changed() => if changed.is_err() { return },
            }
        }
    }

    /// The kernel here, unless it stops.
    fn engine(&self) -> Option<Engine> {
        let inner = self.inner.upgrade()?;
        (!inner.link.retired.load(Ordering::Relaxed)).then_some(Engine { inner })
    }

    /// The next batch, or nothing when the kernel here stops. A connection
    /// that breaks is made anew once before it is told: what happens
    /// meanwhile waits there.
    async fn ask(
        &self,
        last: &mut Option<Arc<Session>>,
    ) -> Option<Result<(Batch, Vec<Update>), EngineError>> {
        let mut again = last.is_some();
        loop {
            let answer = match self.session(&self.engine()?).await {
                Ok(session) => {
                    *last = Some(session.clone());
                    session.ask(Ask::Watch(self.watch.clone())).await
                }
                // Between batches the connection can be gone before the
                // reader records the goodbye. Retry as for a lost answer.
                Err(EngineError::Link(e))
                    if again && e.reason_code == Some(ReasonCode::LinkNotConnected) =>
                {
                    Err(AskError::Lost)
                }
                Err(e) => return Some(Err(e)),
            };
            let engine = self.engine()?;
            match answer {
                Err(AskError::Lost) if again => {
                    *last = None;
                    drop(engine);
                    // Why it left arrives just before the end.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    again = false;
                }
                answer => return Some(self.read(&engine.inner.link, answer)),
            }
        }
    }

    /// A connection to ask over, if the device lets this one look.
    async fn session(&self, engine: &Engine) -> Result<Arc<Session>, EngineError> {
        let links = &engine.inner.link;
        let id = super::id_text(self.device);
        let (session, _) = engine.reach(&links.find(&id)?).await?;
        // It may have said so while it was called.
        access::lets(links, &links.find(&id)?[0], Level::Look)?;
        Ok(session)
    }

    fn read(
        &self,
        links: &Links,
        answer: Result<(Value, Vec<u8>), AskError>,
    ) -> Result<(Batch, Vec<Update>), EngineError> {
        let ways = links.find(&super::id_text(self.device))?;
        let unread = || link_error(miss(Miss::Version, ways[0].called()));
        match answer {
            Ok((batch, bytes)) => {
                let batch = serde_json::from_value(batch).map_err(|_| unread())?;
                Ok((batch, read(&bytes).ok_or_else(unread)?))
            }
            Err(AskError::Lost | AskError::TooLarge) => {
                Err(access::absent(links, &ways, Left::Lost))
            }
            Err(AskError::Refused(e)) => Err(match e.reason_code {
                Some(ReasonCode::LinkAccessOff) => {
                    links.lets(self.device, Level::Off.into());
                    access::access_off(links, &ways[0])
                }
                // One of an earlier version knows no such question.
                _ if e.code == ErrorCode::Unsupported as i32 => unread(),
                _ => link_error(e),
            }),
        }
    }
}

/// The updates of a batch. One this version cannot read counts as missed.
fn read(bytes: &[u8]) -> Option<Vec<Update>> {
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if bytes.len() > LONGEST_BATCH {
        return None;
    }
    let updates: Vec<Value> = serde_json::from_slice(bytes).ok()?;
    if updates.len() > MOST_UPDATES {
        return None;
    }
    let read = |mut update| {
        rivulet_control::plain(&mut update);
        serde_json::from_value(update).unwrap_or(Update::Lost(1))
    };
    Some(updates.into_iter().map(read).collect())
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Leave, platform, store::Device},
        *,
    };
    use crate::{EngineOptions, Registry};
    use rivulet_control::types::{LinkRole, TrafficPoint};
    use tempfile::TempDir;

    const PEER: Peer = (DeviceId([7; 32]), LinkRole::Guest);

    /// A kernel that `laptop` may look at.
    async fn looked_at() -> (TempDir, Engine) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rivulet.jsonc");
        std::fs::write(&file, r#"{"final": "direct"}"#).unwrap();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.config_file = Some(file);
        let engine = Engine::start_from_file(Registry::new(), options)
            .await
            .unwrap();
        let device = Device::new(PEER.0, PEER.1, "laptop".into(), platform());
        let links = &engine.inner.link;
        links.change(|book| book.add(device)).unwrap();
        links.allowed("laptop", Leave::Look, true).unwrap();
        (dir, engine)
    }

    fn session() -> Arc<Session> {
        Session::new(PEER, tokio::io::duplex(64).0, Instant::now()).0
    }

    #[tokio::test]
    async fn a_phone_that_leaves_between_batches_says_why() {
        use super::super::{End, Farewell};

        let (_dir, engine) = looked_at().await;
        let links = &engine.inner.link;
        links.lets(PEER.0, Level::Look.into());
        let session = session();
        links.connected_now(&session);
        let mut last = Some(session.clone());
        let watcher = Watcher {
            inner: Arc::downgrade(&engine.inner),
            device: PEER.0,
            watch: Watch {
                feed: 1,
                kinds: vec![],
                after: 1,
                viewer: None,
            },
            updates: EventSubscription::fed().0,
        };
        // Read the next batch after the connection closes, just before
        // the task that read the goodbye records it.
        session.closed.cancel();
        let (answer, ()) = tokio::join!(
            biased;
            watcher.ask(&mut last),
            async { links.ended(&session, End::Bye(Farewell::Asleep)) },
        );
        let error = answer.unwrap().unwrap_err().to_rpc();
        assert_eq!(error.reason_code, Some(ReasonCode::LinkDeviceAsleep));
    }

    async fn ask(
        engine: &Engine,
        session: &Session,
        kinds: &[&str],
        after: u64,
    ) -> Result<(Batch, String), RpcError> {
        let watch = Watch {
            feed: 1,
            kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            after,
            viewer: None,
        };
        let (batch, bytes) = told(Some(engine.inner.clone()), session, watch).await?;
        let batch = serde_json::from_value(batch).unwrap();
        Ok((batch, String::from_utf8(bytes).unwrap()))
    }

    const SETS: &[&str] = &["rule_set_updated"];

    fn happens(engine: &Engine, name: &str) {
        engine.inner.publish(Event::RuleSetUpdated(name.into()));
    }

    /// What would take much more room here than on its way.
    #[test]
    fn a_batch_longer_than_any_is_not_read() {
        assert_eq!(read(b"[1, 2]").map(|updates| updates.len()), Some(2));
        let many = vec!["0"; MOST_UPDATES + 1].join(",");
        assert!(read(format!("[{many}]").as_bytes()).is_none());
        let long = "x".repeat(LONGEST_BATCH);
        assert!(read(format!("[\"{long}\"]").as_bytes()).is_none());
    }

    /// The names told, in order.
    fn names(text: &str) -> Vec<String> {
        let updates = read(text.as_bytes()).unwrap();
        let name = |update| match update {
            Update::Event(notice) => match notice.event {
                Event::RuleSetUpdated(name) => name,
                event => panic!("{event:?}"),
            },
            Update::Lost(_) => "lost".into(),
            update => panic!("{update:?}"),
        };
        updates.into_iter().map(name).collect()
    }

    #[tokio::test]
    async fn a_connection_that_breaks_loses_and_repeats_nothing() {
        let (_dir, engine) = looked_at().await;
        happens(&engine, "before");
        let first = session();
        let (batch, text) = ask(&engine, &first, SETS, 0).await.unwrap();
        assert!(batch.batch == 1 && batch.missed && text.is_empty());

        happens(&engine, "one");
        happens(&engine, "two");
        let (batch, text) = ask(&engine, &first, SETS, 1).await.unwrap();
        assert!(batch.batch == 2 && !batch.missed);
        assert_eq!(names(&text), ["one", "two"]);

        // It did not arrive, and more happens before the next connection.
        first.closed.cancel();
        happens(&engine, "three");
        let second = session();
        let (batch, again) = ask(&engine, &second, SETS, 1).await.unwrap();
        assert!(batch.batch == 2 && !batch.missed);
        assert_eq!(again, text);
        let (batch, text) = ask(&engine, &second, SETS, 2).await.unwrap();
        assert_eq!((batch.batch, names(&text)), (3, vec!["three".to_owned()]));

        // One that breaks while it waits takes nothing along, whether that is
        // known here already or not.
        for known in [true, false] {
            let after = if known { 3 } else { 4 };
            let old = session();
            let waits = {
                let (engine, old) = (
                    Engine {
                        inner: engine.inner.clone(),
                    },
                    old.clone(),
                );
                tokio::spawn(async move { ask(&engine, &old, SETS, after).await })
            };
            tokio::time::sleep(Duration::from_millis(50)).await;
            if known {
                old.closed.cancel();
            }
            let new = session();
            let (told, waited, ()) = tokio::join!(ask(&engine, &new, SETS, after), waits, async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                happens(&engine, "four");
            });
            assert!(waited.unwrap().is_err());
            assert_eq!(names(&told.unwrap().1), ["four"]);
        }
        engine.shutdown();
    }

    #[tokio::test]
    async fn who_is_slow_does_not_fill_this_device() {
        let (_dir, engine) = looked_at().await;
        let session = session();
        ask(&engine, &session, SETS, 0).await.unwrap();
        for _ in 0..2000 {
            happens(&engine, &"x".repeat(1000));
        }
        let (mut after, mut bytes, mut all) = (1, 0, Vec::new());
        happens(&engine, "last");
        while all.last().is_none_or(|name| name != "last") {
            let (batch, text) = ask(&engine, &session, SETS, after).await.unwrap();
            assert!(text.len() < BATCH + 2000);
            (after, bytes) = (batch.batch, bytes + text.len());
            all.extend(names(&text));
        }
        assert!(bytes < WAITS + 4096, "{bytes}");
        assert_eq!(all.iter().filter(|name| *name == "lost").count(), 1);
        assert_eq!(all[0], "lost");
        engine.shutdown();
    }

    #[tokio::test]
    async fn seconds_without_traffic_are_told_once() {
        let (_dir, engine) = looked_at().await;
        let session = session();
        let kinds = &["traffic_total", "rule_set_updated"];
        ask(&engine, &session, kinds, 0).await.unwrap();
        for bytes in [0, 0, 5, 0, 0] {
            let mut point = TrafficPoint::default();
            point.total.downloaded_bytes = bytes;
            engine.inner.publish(Event::TrafficTotal(point));
        }
        let (batch, text) = ask(&engine, &session, kinds, 1).await.unwrap();
        assert_eq!(read(text.as_bytes()).unwrap().len(), 3, "{text}");

        // More of them do not even answer the question.
        let (told, ()) = tokio::join!(ask(&engine, &session, kinds, batch.batch), async {
            let still = Event::TrafficTotal(TrafficPoint::default());
            engine.inner.publish(still);
            tokio::time::sleep(TOGETHER * 3).await;
            happens(&engine, "x");
        });
        assert_eq!(names(&told.unwrap().1), ["x"]);
        engine.shutdown();
    }

    #[tokio::test]
    async fn without_leave_nothing_more_is_told() {
        let (_dir, engine) = looked_at().await;
        let links = engine.inner.link.clone();
        let session = session();
        ask(&engine, &session, SETS, 0).await.unwrap();
        let (told, ()) = tokio::join!(ask(&engine, &session, SETS, 1), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            links.allowed("laptop", Leave::Look, false).unwrap();
        });
        let why = told.unwrap_err().reason_code;
        assert_eq!(why, Some(ReasonCode::LinkAccessOff));
        assert!(!engine.inner.events.wants(EventKind::RuleSetUpdated));

        // Nor afterwards what happened meanwhile, also when it did not ask
        // just then.
        links.allowed("laptop", Leave::Look, true).unwrap();
        let (batch, _) = ask(&engine, &session, SETS, 1).await.unwrap();
        assert!(batch.missed);
        links.allowed("laptop", Leave::Look, false).unwrap();
        happens(&engine, "secret");
        links.allowed("laptop", Leave::Look, true).unwrap();
        let (batch, text) = ask(&engine, &session, SETS, batch.batch).await.unwrap();
        assert!(batch.missed && text.is_empty());

        // What a device may see depends on what it may do when it is told.
        let both = &["profile_list_changed", "rule_set_updated"];
        let list = || Event::ProfileListChanged(rivulet_control::types::Empty {});
        let start = ask(&engine, &session, both, 0).await.unwrap().0;
        engine.inner.publish(list());
        happens(&engine, "x");
        let (batch, text) = ask(&engine, &session, both, start.batch).await.unwrap();
        assert_eq!(names(&text), ["x"]);
        links.allowed("laptop", Leave::Manage, true).unwrap();
        engine.inner.publish(list());
        let (_, text) = ask(&engine, &session, both, batch.batch).await.unwrap();
        assert!(text.contains("profile_list_changed"), "{text}");

        // Connections are nobody's business.
        for kinds in [
            &["flow_opened"][..],
            &["traffic", "link_changed"],
            &["new"],
            &[],
        ] {
            assert!(ask(&engine, &session, kinds, 0).await.is_err());
        }
        engine.shutdown();
    }

    #[tokio::test]
    async fn nothing_is_gathered_for_nobody() {
        let (_dir, engine) = looked_at().await;
        let session = session();
        let wants = || engine.inner.events.wants(EventKind::TrafficTotal);
        let total = &["traffic_total"];
        ask(&engine, &session, total, 0).await.unwrap();
        assert!(wants());
        engine.inner.link.feeds.end(PEER.0, 1);
        assert!(!wants());
        // A question that was still on its way.
        assert!(ask(&engine, &session, total, 1).await.is_err());
        assert!(!wants());

        engine.inner.link.feeds.0.lock().unwrap().ended.clear();
        ask(&engine, &session, total, 0).await.unwrap();
        tokio::time::pause();
        tokio::time::sleep(KEPT / 2).await;
        assert!(wants());
        tokio::time::sleep(KEPT).await;
        assert!(!wants());
        engine.shutdown();
    }
}
