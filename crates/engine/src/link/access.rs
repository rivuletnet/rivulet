//! Looking at a paired device: each side answers the other's read-only
//! requests while it allows it, whichever of the two dialled. A device that
//! cannot be called, a guest, keeps a connection to those it allows; a host
//! is called when somebody looks.
use super::{
    Links, Miss, fail,
    guest::{self, Road},
    link_error, miss, path_name, platform, platform_name, role_name,
    store::{Device, Left, Lets, Level, Peer},
    wire::{Answer, Ask, AskError, Message, Session, Side},
};
use crate::{Engine, EngineError, engine::Inner};
use rivulet_control::{
    ErrorCode, Event, Manageable, ReasonCode, Requester, RpcError,
    methods::Request,
    types::{LinkQuery, LinkRole, LinkViewed},
};
use rivulet_core::{cancel::CancellationToken, component::BoxFuture, reason::Reason};
use rivulet_tls::device::DeviceId;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::time::Instant;

/// A host that is not reached is called again after these pauses, in
/// seconds: soon at first, then no more often than what is followed is
/// checked.
const PAUSES: [u64; 10] = [2, 5, 15, 30, 60, 120, 300, 600, 1200, 1800];
/// A connection that ended sooner than this did not work either.
const STEADY: Duration = Duration::from_secs(60);

/// Somebody who looks waits this long for a host to answer, and for one that
/// was away when it was last heard of.
const CALL: Duration = Duration::from_secs(8);
const AWAY: Duration = Duration::from_secs(3);

/// What may let connections be made that could not be.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Wakes {
    /// Something changed: calling again starts over.
    pub again: u64,
    /// A host was connected to for another reason.
    pub met: u64,
}

/// A device that has asked nothing for this long stopped looking.
const STOPPED_MS: u64 = 60_000;
/// That it looked is told until this long after it last did.
const TOLD_MS: u64 = 5 * 60_000;

/// Whether a paired device looks at this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Looked {
    Now,
    /// Not any more, since then (Unix milliseconds).
    Lately(u64),
    /// Not for so long that it is over, or it may not. When it last did, if
    /// that is known.
    Over(Option<u64>),
}

impl Default for Looked {
    fn default() -> Self {
        Self::Over(None)
    }
}

impl Links {
    /// Notes that a device begins to be answered. What ends that, and what
    /// was told of its looking until now; nothing when it may not look.
    fn viewed(&self, viewer: DeviceId, now: u64) -> Option<(CancellationToken, Looked)> {
        let mut state = self.state();
        let access = state.access.get_mut(&viewer)?;
        let told = std::mem::replace(&mut access.told, Looked::Now);
        let last = access.viewed_at_ms.replace(now);
        let over = access.open == 0 && last.is_none_or(|at| now.saturating_sub(at) >= TOLD_MS);
        access.open += 1;
        Some((
            access.done.clone(),
            if over { Looked::Over(last) } else { told },
        ))
    }

    /// Whether a device looks at this one, which is told now, and when that
    /// is next to be asked (Unix milliseconds).
    pub(crate) fn looked(&self, id: &str, now: u64) -> (Looked, u64) {
        let mut state = self.state();
        let access = super::code::parse_id(id).and_then(|id| state.access.get_mut(&id));
        let Some(access) = access else {
            return (Looked::Over(None), 0);
        };
        let last = match access.viewed_at_ms {
            _ if access.open > 0 => now,
            Some(last) => last,
            None => return (Looked::Over(None), 0),
        };
        let since = now.saturating_sub(last);
        let (looked, due) = if since < STOPPED_MS {
            (Looked::Now, last + STOPPED_MS)
        } else if since < TOLD_MS {
            (Looked::Lately(last), last + TOLD_MS)
        } else {
            (Looked::Over(Some(last)), last + TOLD_MS)
        };
        access.told = looked;
        (looked, due)
    }

    /// Notes what a device lets this one do with it.
    pub(super) fn lets(&self, id: DeviceId, lets: Lets) {
        let known = |device: &Device| device.id != id || device.said() == lets;
        if self.state().book.devices.iter().all(known) {
            return;
        }
        let _ = self.change(|book| {
            for way in book.ways(id) {
                way.says(lets);
            }
        });
        // Whoever waits for that asks again.
        self.wakes.send_modify(|wakes| wakes.met += 1);
    }

    /// Whether a connection to a host is to be there all the time: it may
    /// look at this device and has no other way to reach it.
    fn keeps(&self, host: DeviceId) -> bool {
        let state = self.state();
        let device = state.book.get((host, LinkRole::Host));
        device.is_some_and(|device| device.access && device.left != Left::Unpaired)
    }

    fn kept(&self) -> Vec<DeviceId> {
        let hosts: Vec<_> = {
            let state = self.state();
            let devices = state.book.devices.iter();
            devices
                .filter(|device| device.role == LinkRole::Host)
                .map(|device| device.id)
                .collect()
        };
        hosts.into_iter().filter(|host| self.keeps(*host)).collect()
    }
}

/// What a device shows in one answer: a phone holds it in memory.
const LARGEST_ANSWER: usize = 4 << 20;

fn too_large() -> RpcError {
    RpcError::new(
        ErrorCode::MessageTooLarge,
        "the answer is too large; ask for less",
    )
}

pub(super) fn not_allowed(viewer: &str) -> RpcError {
    RpcError::new(
        ErrorCode::Forbidden,
        "this device does not let the other look at it",
    )
    .with_reason(Reason::link_access_off(
        super::own_name(),
        platform_name(platform()),
        viewer.to_owned(),
    ))
}

/// A paired device that looks at this one, until this is dropped.
pub(super) struct Looks {
    pub inner: Arc<Inner>,
    viewer: DeviceId,
    /// What it is called here.
    pub name: String,
    /// Fires when it may not any more.
    pub done: CancellationToken,
}

impl Drop for Looks {
    fn drop(&mut self) {
        let now = self.inner.now_ms();
        let mut state = self.inner.link.state();
        // What it was allowed since does not count this one.
        if !self.done.is_cancelled()
            && let Some(access) = state.access.get_mut(&self.viewer)
        {
            access.open -= 1;
            access.viewed_at_ms = Some(now);
        }
    }
}

/// Lets a device look at this one, if it may, and tells whoever is here when
/// it only starts to, or does again.
pub(super) fn looks(
    inner: Option<Arc<Inner>>,
    peer: Peer,
    viewer: Option<String>,
) -> Result<Looks, RpcError> {
    let inner = inner.ok_or_else(|| not_allowed(""))?;
    let links = &inner.link;
    let device = links.state().book.get(peer).cloned();
    let device = device.ok_or_else(|| not_allowed(""))?;
    let name = device.called().to_owned();
    // The last time is over first, if nobody noticed yet.
    inner.attention_tick();
    let viewed = links.viewed(peer.0, inner.now_ms());
    let (done, told) = viewed.ok_or_else(|| not_allowed(&name))?;
    let looks = Looks {
        inner,
        viewer: peer.0,
        name,
        done,
    };
    let inner = &looks.inner;
    match told {
        Looked::Now => {}
        Looked::Lately(_) => inner.attention_now(),
        Looked::Over(_) => {
            inner.publish(Event::LinkViewed(LinkViewed {
                device: super::id_text(device.id),
                name: looks.name.clone(),
                viewer: viewer.and_then(|viewer| super::code::clean_name(&viewer)),
            }));
            inner.links_changed();
        }
    }
    Ok(looks)
}

/// Answers a question the device at the other end of `session` asks about
/// this one.
pub(super) async fn show(
    inner: Option<Arc<Inner>>,
    peer: Peer,
    method: &str,
    params: Value,
    viewer: Option<String>,
) -> Answer {
    let looks = looks(inner, peer, viewer)?;
    let (inner, name, done) = (&looks.inner, &looks.name, &looks.done);
    let engine = Engine {
        inner: inner.clone(),
    };
    let manages = inner.link.level(peer.0) >= Level::Manage;
    let value = tokio::select! {
        value = rivulet_control::view(&engine, name, manages, method, params) => value?,
        // Taken back meanwhile: so is the answer.
        () = done.cancelled() => return Err(not_allowed(name)),
    };
    let bytes = serde_json::to_vec(&value)
        .map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))?;
    if bytes.len() > LARGEST_ANSWER {
        return Err(too_large());
    }
    Ok((Value::Null, bytes))
}

/// What a guest does with what its host says.
pub(super) struct GuestSide(pub Weak<Inner>);

impl Side for GuestSide {
    fn answer<'a>(&'a self, session: &'a Session, ask: Ask) -> BoxFuture<'a, Answer> {
        Box::pin(async move {
            let inner = self.0.upgrade();
            match ask {
                Ask::Query {
                    method,
                    params,
                    viewer,
                } => show(inner, session.peer, &method, params, viewer).await,
                Ask::Watch(watch) => super::watch::told(inner, session, watch).await,
                Ask::Change(change) => super::manage::made(inner, session.peer, change).await,
                Ask::Confirm { change } => super::manage::confirmed(inner, session, &change).await,
                Ask::Profiles {} | Ask::Follow { .. } | Ask::File { .. } | Ask::Unknown => Err(
                    RpcError::new(ErrorCode::Forbidden, "a host cannot ask this of a device"),
                ),
            }
        })
    }

    fn told(&self, session: &Arc<Session>, message: Message) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        match message {
            Message::Changed {} => {
                inner.link.due.store(true, Ordering::Relaxed);
                inner.link.guest.notify_one();
            }
            Message::Access { lets } => {
                inner.link.lets(session.peer.0, lets);
                inner.links_changed();
            }
            Message::Unwatch { feed } => inner.link.feeds.end(session.peer.0, feed),
            _ => {}
        }
    }
}

impl Engine {
    /// `link.query`: a read-only request to a paired device.
    pub(super) async fn query(&self, mut request: LinkQuery) -> Result<Value, EngineError> {
        let links = &self.inner.link;
        let mut ways = links.find(&request.device)?;
        if request.params.is_null() {
            request.params = json!({});
        }
        // One this version does not know is for the other to judge.
        let level = match Request::parse(&request.method, request.params.clone()) {
            Ok(known) if !rivulet_control::viewable(&known) => {
                match rivulet_control::manageable(&request.method, &known) {
                    Ok(Manageable::Reads) => Level::Manage,
                    _ => {
                        let error = rivulet_control::not_from_a_device(&request.method);
                        return Err(link_error(error));
                    }
                }
            }
            _ => Level::Look,
        };
        let requester = Requester::current();
        let viewer = requester.account.or(requester.actor);
        let id = ways[0].id;
        let mut again = true;
        loop {
            let (session, called) = self.reach(&ways).await?;
            // It may have said so while it was called.
            ways = links.find(&super::id_text(id))?;
            lets(links, &ways[0], level)?;
            let ask = Ask::Query {
                method: request.method.clone(),
                params: request.params.clone(),
                viewer: viewer.clone(),
            };
            match session.ask(ask).await {
                Ok((_, bytes)) => {
                    if bytes.len() > LARGEST_ANSWER {
                        return Err(link_error(too_large()));
                    }
                    let mut value = serde_json::from_slice(&bytes)
                        .map_err(|_| link_error(miss(Miss::Version, ways[0].called())))?;
                    rivulet_control::plain(&mut value);
                    return Ok(value);
                }
                Err(AskError::Lost) => {
                    // Why it left arrives just before the end.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    ways = links.find(&super::id_text(id))?;
                    // A connection that was there may just have ended for
                    // reasons of its own; a host can be called once more.
                    let host = ways.iter().any(|way| way.role == LinkRole::Host);
                    if !(host && again && !called) {
                        return Err(absent(links, &ways, Left::Lost));
                    }
                    again = false;
                }
                Err(AskError::TooLarge) => {
                    return Err(EngineError::InvalidRequest(
                        "the parameters are too large".into(),
                    ));
                }
                Err(AskError::Refused(e)) if e.reason_code == Some(ReasonCode::LinkAccessOff) => {
                    links.lets(id, Level::Off.into());
                    return Err(access_off(links, &ways[0]));
                }
                Err(AskError::Refused(e)) => return Err(link_error(e)),
            }
        }
    }

    /// A connection to look at a device over: the one there is, or else a new
    /// one to a host, which stays while somebody goes on looking. Also
    /// whether it was made for this.
    pub(super) async fn reach(&self, ways: &[Device]) -> Result<(Arc<Session>, bool), EngineError> {
        let links = &self.inner.link;
        let there = ways.iter().find_map(|way| links.session(way.peer()));
        let called = there.is_none();
        let session = match there {
            Some(session) => session,
            None => {
                let host = ways
                    .iter()
                    .find(|way| way.role == LinkRole::Host && way.left != Left::Unpaired)
                    .ok_or_else(|| absent(links, ways, Left::Idle))?;
                let road = Road::Engine(self.inner.clone());
                // One that said it was leaving, or was lost, is hardly back.
                let patience = if host.left == Left::Idle { CALL } else { AWAY };
                let visit = guest::visit(links, &road, host.id, None);
                let visit = tokio::time::timeout(patience, visit).await;
                let visit = visit.unwrap_or(Err(Miss::Unreachable));
                self.inner.links_changed();
                let visit = visit.map_err(|why| {
                    let ways = links.find(&super::id_text(host.id));
                    let ways = ways.as_deref().unwrap_or(ways_of(host));
                    let said = |way: &Device| matches!(way.left, Left::Asleep | Left::Stopped);
                    match why {
                        Miss::Unreachable => absent(links, ways, Left::Idle),
                        // It said why it left; who has its address now is
                        // no news about it.
                        Miss::Identity if ways.iter().any(said) => absent(links, ways, Left::Idle),
                        why => link_error(miss(why, host.called())),
                    }
                })?;
                visit.session.view();
                visit.session.clone()
            }
        };
        self.look_over(&session);
        Ok((session, called))
    }

    /// Notes that somebody here looks at a device over a connection; one made
    /// for that ends some time after the last did.
    pub(super) fn look_over(&self, session: &Arc<Session>) {
        session.view();
        if session.peer.1 == LinkRole::Host {
            let (links, session) = (self.inner.link.clone(), session.clone());
            tokio::spawn(async move {
                if session.linger().await {
                    links.let_go(session.peer).await;
                }
            });
        }
    }
}

fn ways_of(device: &Device) -> &[Device] {
    std::slice::from_ref(device)
}

/// Whether `device` lets this one go as far as `level`, by what it said last.
pub(super) fn lets(links: &Links, device: &Device, level: Level) -> Result<(), EngineError> {
    let name = || device.called().to_owned();
    match device.said() {
        said if !said.allows => Err(access_off(links, device)),
        _ if level < Level::Manage => Ok(()),
        Lets {
            manages: Some(true),
            ..
        } => Ok(()),
        Lets {
            manages: Some(false),
            ..
        } => Err(manage_off(
            name(),
            platform_name(device.platform),
            links.called(),
        )),
        Lets { manages: None, .. } => Err(link_error(miss(Miss::Version, &name()))),
    }
}

/// Leave to look at `device` is not leave for this.
pub(super) fn manage_off(device: String, platform: String, here: String) -> EngineError {
    fail(
        ErrorCode::Forbidden,
        format!("'{device}' lets this device look at it, not manage it; allow it there"),
        Reason::link_manage_off(device, platform, here),
    )
}

pub(super) fn access_off(links: &Links, device: &Device) -> EngineError {
    let name = device.called().to_owned();
    fail(
        ErrorCode::Forbidden,
        format!("'{name}' does not let this device look at it; allow it there"),
        Reason::link_access_off(name, platform_name(device.platform), links.called()),
    )
}

/// Why a device cannot be asked now, as far as that can be told. `now` is
/// what just happened to it: [`Left::Lost`] for a connection that broke,
/// [`Left::Idle`] when there was none.
pub(super) fn absent(links: &Links, ways: &[Device], now: Left) -> EngineError {
    let there = |way: &&Device| way.left != Left::Unpaired;
    let latest = |way: &&Device| way.last_seen_ms;
    let Some(device) = ways.iter().filter(there).max_by_key(latest) else {
        let device = &ways[0];
        let mut error = miss(Miss::Removed, device.called());
        error = error.with_reason(Reason::link_removed(
            device.called().to_owned(),
            role_name(device.role),
        ));
        return link_error(error);
    };
    // One that calls this device says so as soon as it allows it.
    let calls = ways.iter().all(|way| way.role == LinkRole::Guest);
    if calls && !device.lets_look {
        return access_off(links, device);
    }
    let name = device.called().to_owned();
    let platform = platform_name(device.platform);
    let (seen, path) = (device.last_seen_ms, device.via.map(path_name));
    let gone = |message: String, reason| fail(ErrorCode::Unreachable, message, reason);
    let left = match device.left {
        // There again already: it did not leave by itself.
        _ if ways.iter().any(|way| links.session(way.peer()).is_some()) => Left::Lost,
        Left::Idle => now,
        // A host that is called and does not answer was not lost just now.
        Left::Lost if !calls => now,
        left => left,
    };
    match left {
        Left::Asleep => gone(
            format!("'{name}' is asleep"),
            Reason::link_device_asleep(name, seen),
        ),
        Left::Stopped => gone(
            format!("Rivulet is off on '{name}'"),
            Reason::link_device_stopped(name, platform, seen),
        ),
        Left::Lost => gone(
            format!(
                "the connection to '{name}' broke: it may be off, asleep or on a network that \
                 does not reach this device; which one cannot be told"
            ),
            Reason::link_device_lost(name, platform, seen, path),
        ),
        Left::Idle | Left::Unpaired if device.lets_look => gone(
            format!("'{name}' lets this device look at it, but cannot be reached now"),
            Reason::link_not_connected(name, platform, seen, path),
        ),
        Left::Idle | Left::Unpaired => link_error(miss(Miss::Unreachable, &name)),
    }
}

/// Keeps a connection to each host that may look at this device.
pub(super) async fn run(weak: Weak<Inner>) {
    let Some(inner) = weak.upgrade() else { return };
    let (links, root) = (inner.link.clone(), inner.env.root.clone());
    drop(inner);
    let mut wakes = links.wakes.subscribe();
    let mut keeping = HashSet::new();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        for host in links.kept() {
            if keeping.insert(host) {
                tasks.spawn(keep(weak.clone(), host));
            }
        }
        tokio::select! {
            changed = wakes.changed() => if changed.is_err() { return },
            Some(ended) = tasks.join_next() => {
                if let Ok(host) = ended {
                    keeping.remove(&host);
                }
            }
            () = root.cancelled() => return,
        }
    }
}

/// Holds a connection to `host` for as long as it may look at this device.
/// While it cannot be reached it is called less and less often; while the
/// system sleeps, not at all.
async fn keep(weak: Weak<Inner>, host: DeviceId) -> DeviceId {
    let peer = (host, LinkRole::Host);
    let Some(mut wakes) = weak.upgrade().map(|inner| inner.link.wakes.subscribe()) else {
        return host;
    };
    let mut again = wakes.borrow().again;
    let mut failed = 0;
    let mut next = Instant::now();
    let mut since = None;
    loop {
        let Some(inner) = weak.upgrade() else {
            return host;
        };
        let links = inner.link.clone();
        // Before looking at what it announces.
        let now = wakes.borrow_and_update().again;
        if std::mem::replace(&mut again, now) != now {
            (failed, next) = (0, Instant::now());
        }
        if !links.keeps(host) {
            links.let_go(peer).await;
            inner.links_changed();
            return host;
        }
        if links.away().is_some() || inner.is_retired() {
            drop(inner);
            if wakes.changed().await.is_err() {
                return host;
            }
            continue;
        }
        if let Some(session) = links.session(peer) {
            drop(inner);
            since.get_or_insert_with(Instant::now);
            tokio::select! {
                () = session.closed.cancelled() => {}
                _ = wakes.changed() => {}
            }
            continue;
        }
        if let Some(since) = since.take() {
            if since.elapsed() >= STEADY {
                (failed, next) = (0, Instant::now());
            } else {
                next = later(&mut failed);
            }
        }
        if next > Instant::now() {
            drop(inner);
            tokio::select! {
                () = tokio::time::sleep_until(next) => {}
                _ = wakes.changed() => {}
            }
            continue;
        }
        let road = Road::Engine(inner.clone());
        match guest::visit(&links, &road, host, None).await {
            Ok(visit) => {
                // Not kept if that ended, or the system sleeps, meanwhile.
                visit.done().await;
                // What the host said meanwhile was not heard.
                links.due.store(true, Ordering::Relaxed);
                links.guest.notify_one();
            }
            Err(_) => next = later(&mut failed),
        }
        inner.links_changed();
    }
}

/// When to call a host again that was missed.
fn later(failed: &mut usize) -> Instant {
    let pause = PAUSES[(*failed).min(PAUSES.len() - 1)];
    *failed += 1;
    Instant::now() + Duration::from_secs(pause)
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Leave, code::Places},
        *,
    };
    use crate::{EngineOptions, Registry, layers::now_ms};
    use rivulet_control::{
        EventKind, EventSource, Handler,
        methods::{NAMES, OperationLevel},
        types::{TailscalePeer, TailscaleStatus},
    };
    use std::sync::atomic::{AtomicU64, AtomicUsize};

    const HOST: Peer = (DeviceId([7; 32]), LinkRole::Host);

    async fn engine(dir: &tempfile::TempDir) -> Engine {
        let options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        Engine::start(Registry::new(), options, r#"{"final": "direct"}"#)
            .await
            .unwrap()
    }

    fn device((id, role): Peer) -> Device {
        Device::new(id, role, "desk".into(), platform())
    }

    fn is_off(answer: Answer) -> bool {
        answer.unwrap_err().reason_code == Some(ReasonCode::LinkAccessOff)
    }

    async fn ask(engine: &Engine, session: &Arc<Session>, method: &str, params: Value) -> Answer {
        let ask = Ask::Query {
            method: method.into(),
            params,
            viewer: None,
        };
        let side = GuestSide(Arc::downgrade(&engine.inner));
        side.answer(session, ask).await
    }

    /// The host checks first what it may ask, but one that does not must be
    /// stopped here.
    #[tokio::test]
    async fn a_host_that_asks_anyway_is_refused_here() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(&dir).await;
        let links = engine.inner.link.clone();
        let (session, _reader) = Session::new(HOST, tokio::io::duplex(64).0, Instant::now());
        let with = async |method: &str, params| ask(&engine, &session, method, params).await;
        let ask = async |method: &str| with(method, json!({})).await;

        assert!(is_off(ask("daemon.info").await), "not paired");
        links.change(|book| book.add(device(HOST))).unwrap();
        assert!(is_off(ask("daemon.info").await), "paired, not allowed");

        links.allowed("desk", Leave::Look, true).unwrap();
        ask("daemon.info").await.unwrap();
        for method in NAMES {
            let Ok(request) = Request::parse(method, json!({})) else {
                continue;
            };
            if request.level() != OperationLevel::ReadOnly {
                let error = ask(method).await.unwrap_err();
                assert_eq!(
                    error.reason_code,
                    Some(ReasonCode::LinkReadOnly),
                    "{method}"
                );
            }
        }
        // Of configurations only the one in use is shown.
        let mut named = 0;
        for method in NAMES {
            let params = json!({"profile": "other"});
            if Request::parse(method, params.clone()).is_ok() {
                let reason = with(method, params).await.unwrap_err().reason_code;
                assert_eq!(reason, Some(ReasonCode::LinkReadOnly), "{method}");
                named += 1;
            }
        }
        assert!(named > 3);
        // Reading, but of a document it brings, which could name files here.
        for (method, params) in [
            ("config.plan", json!({"config": "{}", "base_dir": "/etc"})),
            ("config.convert", json!({"config": "{}"})),
            ("config.import", json!({"text": "{}"})),
            ("route.preview", json!({"config": "{}"})),
            ("subscription.parse", json!({"text": "{}"})),
            ("subscription.preview", json!({"name": "x", "process": []})),
            // Nor does it have this one ask a DNS server.
            (
                "route.explain",
                json!({"destination": "example.com:443", "resolve": true}),
            ),
        ] {
            let answer = with(method, params).await;
            let reason = answer.unwrap_err().reason_code;
            assert_eq!(reason, Some(ReasonCode::LinkReadOnly), "{method}");
        }

        links.allowed("desk", Leave::Look, false).unwrap();
        assert!(
            is_off(ask("daemon.info").await),
            "over a connection there is"
        );
        engine.shutdown();
    }

    /// Taking it back is not only for the next question.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_on_its_way_ends_with_the_permission() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(&dir).await;
        let links = engine.inner.link.clone();
        links.change(|book| book.add(device(HOST))).unwrap();
        links.allowed("desk", Leave::Look, true).unwrap();
        let (session, _reader) = Session::new(HOST, tokio::io::duplex(64).0, Instant::now());
        // What it asks for has to wait.
        let busy = engine.inner.control.lock().await;
        let asking = {
            let engine = Engine {
                inner: engine.inner.clone(),
            };
            tokio::spawn(async move { ask(&engine, &session, "follow.status", json!({})).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!asking.is_finished());
        links.allowed("desk", Leave::Look, false).unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(5), asking).await;
        assert!(is_off(answer.expect("at once").unwrap()));
        drop(busy);
        engine.shutdown();
    }

    /// A device at whose clock a test sits, looked at by [`HOST`].
    struct Seen {
        _dir: tempfile::TempDir,
        engine: Engine,
        now: Arc<AtomicU64>,
        events: rivulet_control::EventSubscription,
    }

    impl Seen {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let now = Arc::new(AtomicU64::new(1_000_000_000_000));
            let clock = now.clone();
            let mut options =
                EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
            options.clock = Some(crate::Clock(Arc::new(move || {
                clock.load(Ordering::Relaxed)
            })));
            let engine = Engine::start(Registry::new(), options, r#"{"final": "direct"}"#)
                .await
                .unwrap();
            let links = &engine.inner.link;
            links.change(|book| book.add(device(HOST))).unwrap();
            links.allowed("desk", Leave::Look, true).unwrap();
            let events = engine.events().subscribe(&[
                EventKind::AttentionRaised,
                EventKind::AttentionUpdated,
                EventKind::AttentionResolved,
            ]);
            Self {
                _dir: dir,
                engine,
                now,
                events,
            }
        }

        fn session() -> Arc<Session> {
            Session::new(HOST, tokio::io::duplex(64).0, Instant::now()).0
        }

        async fn asks(&self) {
            let session = Self::session();
            ask(&self.engine, &session, "daemon.info", json!({}))
                .await
                .unwrap();
        }

        /// So much later, something else happens.
        fn later(&self, seconds: u64) {
            self.now.fetch_add(seconds * 1_000, Ordering::Relaxed);
            let event = Event::RuleSetUpdated("any".into());
            self.engine.inner.publish(event);
        }

        /// What was announced since the last time: with what is held then,
        /// how long ago the device last looked in seconds, if it stopped.
        async fn told(&mut self) -> Vec<String> {
            use rivulet_control::{Update, types::AttentionKind};
            let now = self.now.load(Ordering::Relaxed);
            let mut out = Vec::new();
            while let Ok(Update::Event(notice)) =
                tokio::time::timeout(Duration::from_millis(50), self.events.recv()).await
            {
                let (what, kind) = match notice.event {
                    Event::AttentionRaised(i) if i.quiet => ("quiet", i.kind),
                    Event::AttentionRaised(i) => ("raised", i.kind),
                    Event::AttentionUpdated(i) => ("updated", i.kind),
                    Event::AttentionResolved(r) => {
                        let AttentionKind::DeviceViewing(v) = &r.kind else {
                            panic!("{r:?}")
                        };
                        assert_eq!(v.looked_ms, Some(r.ended_ms));
                        ("resolved", r.kind)
                    }
                    other => panic!("{other:?}"),
                };
                let AttentionKind::DeviceViewing(v) = kind else {
                    panic!("{kind:?}")
                };
                out.push(match v.looked_ms {
                    Some(at) => format!("{what} {}", (now - at) / 1_000),
                    None => what.to_owned(),
                });
            }
            out
        }
    }

    #[tokio::test]
    async fn one_look_is_a_moment_ago_after_a_minute_and_over_after_five() {
        let mut seen = Seen::new().await;
        seen.asks().await;
        assert_eq!(seen.told().await, ["raised"]);
        seen.later(59);
        assert!(seen.told().await.is_empty());
        seen.later(1);
        assert_eq!(seen.told().await, ["updated 60"]);
        // It looks again before that is over: the same notice.
        seen.later(200);
        seen.asks().await;
        assert_eq!(seen.told().await, ["updated"]);
        seen.later(60);
        assert_eq!(seen.told().await, ["updated 60"]);
        seen.later(239);
        assert!(seen.told().await.is_empty());
        seen.later(1);
        assert_eq!(seen.told().await, ["resolved 300"]);
        assert!(seen.engine.inner.attention_list().is_empty());

        // Again within ten minutes: there, without a word.
        seen.later(599);
        seen.asks().await;
        assert_eq!(seen.told().await, ["quiet"]);
        // Nobody notices that it stopped until it looks again, long after.
        seen.now.fetch_add(3_600_000, Ordering::Relaxed);
        seen.asks().await;
        assert_eq!(
            seen.told().await,
            ["updated 3600", "resolved 3600", "raised"]
        );
        // Taken back: over at once.
        seen.later(20);
        let links = &seen.engine.inner.link;
        links.allowed("desk", Leave::Look, false).unwrap();
        seen.engine.inner.links_changed();
        assert_eq!(seen.told().await, ["updated 0", "resolved 0"]);
        seen.engine.shutdown();
    }

    /// While nothing happens a question waits for long; it looks all the same.
    #[tokio::test]
    async fn a_device_that_watches_looks_until_it_stops() {
        let mut seen = Seen::new().await;
        let session = Seen::session();
        let side = GuestSide(Arc::downgrade(&seen.engine.inner));
        let watch = |after| {
            Ask::Watch(super::super::wire::Watch {
                feed: 1,
                kinds: vec!["mode_changed".into()],
                after,
                viewer: None,
            })
        };
        // The first says at once that what came before is not told.
        side.answer(&session, watch(0)).await.unwrap();
        {
            let waits = side.answer(&session, watch(1));
            tokio::pin!(waits);
            for _ in 0..20 {
                let more = tokio::time::timeout(Duration::from_millis(5), &mut waits);
                assert!(more.await.is_err());
                seen.later(45);
            }
            assert_eq!(seen.told().await, ["raised"]);
        }
        seen.later(59);
        assert!(seen.told().await.is_empty());
        seen.later(1);
        assert_eq!(seen.told().await, ["updated 60"]);
        seen.engine.shutdown();
    }

    /// The connection still looks alive when a phone lost its network.
    #[tokio::test]
    async fn a_guest_that_fell_silent_is_lost_and_not_closed_to_us() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(&dir).await;
        let links = engine.inner.link.clone();
        let guest = (HOST.0, LinkRole::Guest);
        links.change(|book| book.add(device(guest))).unwrap();
        links.lets(guest.0, Level::Look.into());
        let (stream, _silent) = tokio::io::duplex(1 << 16);
        let (session, reader) = Session::new(guest, stream, Instant::now());
        links.state().sessions.insert(guest, session.clone());
        let (inner, side) = (engine.inner.clone(), GuestSide(Weak::new()));
        tokio::spawn(async move {
            let end = session.run(reader, Arc::new(side)).await;
            inner.link.ended(&session, end);
        });
        tokio::time::pause();
        let query = || LinkQuery {
            device: "desk".into(),
            method: "daemon.info".into(),
            params: json!({}),
        };
        let error = engine.query(query()).await.unwrap_err().to_rpc();
        assert_eq!(error.reason_code, Some(ReasonCode::LinkDeviceLost));
        // It was last there when it was last heard, not when it was connected.
        let seen = links.state().book.get(guest).unwrap().last_seen_ms.unwrap();
        let silent = now_ms() - seen;
        assert!((7_000..13_000).contains(&silent), "{silent}");
        // Known already the next time: nobody waits for it again.
        let start = Instant::now();
        let error = engine.query(query()).await.unwrap_err().to_rpc();
        assert_eq!(error.reason_code, Some(ReasonCode::LinkDeviceLost));
        assert!(start.elapsed() < Duration::from_secs(1));

        // It is there again before anyone asks why it was lost.
        let (session, _reader) = Session::new(guest, tokio::io::duplex(64).0, Instant::now());
        links.state().sessions.insert(guest, session);
        let why = || {
            let ways = links.find("desk").unwrap();
            absent(&links, &ways, Left::Lost).to_rpc().reason_code
        };
        assert_eq!(why(), Some(ReasonCode::LinkDeviceLost));
        links.lets(guest.0, Level::Off.into());
        assert_eq!(why(), Some(ReasonCode::LinkAccessOff));
        engine.shutdown();
    }

    /// A host that may look at this device and is nowhere: how often it is
    /// called, by the connections made to where it was.
    struct Nowhere {
        _dir: tempfile::TempDir,
        engine: Engine,
        calls: Arc<AtomicUsize>,
    }

    impl Nowhere {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let engine = engine(&dir).await;
            let there = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let places = Places {
                port: there.local_addr().unwrap().port(),
                lan: vec!["127.0.0.1".into()],
                tailnet: vec!["100.64.0.7".into()],
            };
            tokio::spawn({
                let calls = calls.clone();
                async move {
                    while let Ok((stream, _)) = there.accept().await {
                        drop(stream);
                        calls.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
            tokio::time::pause();
            let device = Device {
                places: Some(places),
                access: true,
                ..device(HOST)
            };
            // As another process would write it: it is checked when it comes
            // from elsewhere, not here.
            engine.inner.link.change(|book| book.add(device)).unwrap();
            engine
                .inner
                .link
                .allowed("desk", Leave::Look, true)
                .unwrap();
            Self {
                _dir: dir,
                engine,
                calls,
            }
        }

        /// The calls within `time`.
        async fn calls(&self, time: Duration) -> usize {
            let before = self.calls.load(Ordering::Relaxed);
            tokio::time::sleep(time).await;
            self.calls.load(Ordering::Relaxed) - before
        }
    }

    const HOUR: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn a_host_that_is_not_there_is_called_less_and_less() {
        let nowhere = Nowhere::new().await;
        let links = nowhere.engine.inner.link.clone();
        let first = nowhere.calls(HOUR).await;
        assert!((8..=11).contains(&first), "{first} calls in the first hour");
        let later = nowhere.calls(HOUR * 10).await;
        assert!((19..=21).contains(&later), "{later} calls in ten hours");

        // Each of these is a reason to think that it is there again.
        let soon = Duration::from_secs(20);
        let peer: TailscalePeer = serde_json::from_value(json!({
            "id": "n1", "name": "desk", "hostname": "desk", "addresses": ["100.64.0.7"],
            "online": true, "path": "idle", "subnets_accepted": false, "exit_node": false,
        }))
        .unwrap();
        let mut tailnet: TailscaleStatus =
            serde_json::from_value(json!({"name": "ts", "state": "running"})).unwrap();
        tailnet.peers = vec![peer];
        let causes: [(&str, &dyn Fn()); 3] = [
            ("the network changed", &|| links.hang_up()),
            ("it is in the tailnet again", &|| {
                links.tailnet(None, &tailnet)
            }),
            ("somebody looks here", &|| links.nudge()),
        ];
        for (what, cause) in causes {
            assert_eq!(nowhere.calls(soon).await, 0, "{what}: not by itself");
            cause();
            assert!(nowhere.calls(soon).await >= 3, "{what}");
            let settled = nowhere.calls(HOUR * 3).await;
            assert!(settled < 16, "{what}: {settled}");
        }
        // Whoever stays in the tailnet is no news.
        links.tailnet(Some(&tailnet), &tailnet);
        assert_eq!(nowhere.calls(soon).await, 0);
        nowhere.engine.shutdown();
    }

    #[tokio::test]
    async fn nobody_is_called_while_the_system_sleeps() {
        let nowhere = Nowhere::new().await;
        let links = nowhere.engine.inner.link.clone();
        nowhere.calls(HOUR).await;
        links.leave(super::super::Farewell::Asleep).await;
        assert_eq!(nowhere.calls(HOUR * 24).await, 0);
        links.back();
        assert!(nowhere.calls(Duration::from_secs(20)).await >= 3);
        nowhere.engine.shutdown();
    }

    /// Only what is allowed is worth a call that nobody here asked for.
    #[tokio::test]
    async fn nobody_is_called_who_may_not_look() {
        let nowhere = Nowhere::new().await;
        let links = nowhere.engine.inner.link.clone();
        nowhere.calls(HOUR).await;
        links.allowed("desk", Leave::Look, false).unwrap();
        links.nudge();
        assert_eq!(nowhere.calls(HOUR).await, 0);

        // But once whenever somebody looks how it is, and not by itself after.
        let look = async || {
            let status = Request::parse("link.status", json!({})).unwrap();
            nowhere.engine.handle(status).await.unwrap();
        };
        look().await;
        look().await;
        assert_eq!(nowhere.calls(HOUR).await, 1);
        look().await;
        assert_eq!(nowhere.calls(HOUR).await, 1);
        links.leave(super::super::Farewell::Asleep).await;
        look().await;
        assert_eq!(nowhere.calls(HOUR).await, 0, "asleep");
        nowhere.engine.shutdown();
    }
}
