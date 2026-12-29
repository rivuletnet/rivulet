//! Paired devices: how two of them come to know each other, a configuration
//! followed from one to the other, and looking at one from the other.
//!
//! One is the host, a computer: it listens, and only while a device is
//! paired with it or a pairing code holds. The other, the guest, dials it
//! and never listens. They know each other by the keys they recorded when
//! they paired; nothing else gets past the TLS handshake.
//!
//! Who may look at whom has nothing to do with that: each device allows the
//! other or not. A guest that allows it keeps a connection, since it cannot
//! be called; a host is called when somebody looks. Only following goes one
//! way, from a host to its guests, and the host allows it for each.
mod access;
mod code;
pub(crate) mod follow;
mod guest;
mod host;
pub(crate) mod journal;
pub(crate) mod manage;
pub(crate) mod offline;
mod store;
mod watch;
mod wire;

use crate::{
    Engine, EngineError,
    engine::{ControlGuard, Inner},
    layers::now_ms,
};
pub(crate) use access::Looked;
use code::{Places, Secret, id_text};
use rivulet_control::{
    ErrorCode, Event, RpcError,
    methods::{Reply, Request},
    types::{
        Empty, FollowStatus, LinkAccess, LinkListener, LinkPairing, LinkPairingState, LinkPath,
        LinkPlatform, LinkProblem, LinkRole, LinkState, LinkStatus, LinkedDevice, TailscaleStatus,
    },
};
use rivulet_core::{cancel::CancellationToken, reason::Reason};
use rivulet_tls::device::{DeviceId, DeviceKey};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use store::{Book, Device, Left, Level, Peer, Store};
use tokio::{
    sync::{Notify, watch as latest},
    time::Instant,
};
pub(crate) use wire::Farewell;
use wire::{Card, End, Session};

/// A pairing code holds this long by default.
const CODE_TTL_S: u32 = 300;
/// How it ended is told this long, here and to who still shows up with it.
const CODE_REMEMBERED: Duration = Duration::from_secs(600);
/// Wrong secrets a code survives.
const WRONG_TRIES: u8 = 5;
/// A device that was removed is told so this long, if it shows up.
const PARTED: Duration = CODE_REMEMBERED;
/// Programs that ask about the paired devices have them tried again at most
/// this often.
const NUDGES: Duration = Duration::from_secs(15);
/// Whoever looks how the paired devices are has them called at most this
/// often: for the list and then one of them once, but again for a page opened
/// anew.
const SURVEYS: Duration = Duration::from_secs(3);

fn link_error(error: RpcError) -> EngineError {
    EngineError::Link(Box::new(error))
}

/// A failure with its error code and reason.
fn fail(code: ErrorCode, message: impl Into<String>, reason: Reason) -> EngineError {
    link_error(RpcError::new(code, message).with_reason(reason))
}

fn pending() -> EngineError {
    fail(
        ErrorCode::InvalidParams,
        "no version of the followed configuration has arrived yet",
        Reason::follow_pending(),
    )
}

fn local_only() -> EngineError {
    EngineError::Forbidden("this is only available on the local control socket".into())
}

/// Why a paired device was not reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Miss {
    /// Nothing answers at its addresses.
    Unreachable,
    /// Something else answers there.
    Identity,
    /// It does not speak this version of the protocol, or for a pairing
    /// code: it has none now.
    Version,
    /// It does not know this device any more.
    Removed,
}

fn miss(miss: Miss, name: &str) -> RpcError {
    let device = || name.to_owned();
    let (message, reason) = match miss {
        Miss::Unreachable => (
            format!("'{name}' cannot be reached on this network"),
            Reason::link_host_unreachable(device()),
        ),
        Miss::Identity => (
            format!("another device answers at the addresses of '{name}'"),
            Reason::link_identity_mismatch(device()),
        ),
        Miss::Version => (
            format!("'{name}' runs a version that cannot talk to this one"),
            Reason::link_version(device()),
        ),
        Miss::Removed => (
            format!("'{name}' is not paired with this device any more; pair again"),
            Reason::link_removed(device(), role_name(LinkRole::Host)),
        ),
    };
    RpcError::new(ErrorCode::Unreachable, message).with_reason(reason)
}

fn wire_name(value: impl serde::Serialize) -> String {
    let value = serde_json::to_value(value).ok();
    let name = value.as_ref().and_then(serde_json::Value::as_str);
    name.unwrap_or_default().to_owned()
}

fn role_name(role: LinkRole) -> String {
    wire_name(role)
}

fn platform_name(platform: LinkPlatform) -> String {
    wire_name(platform)
}

fn path_name(path: LinkPath) -> String {
    wire_name(path)
}

fn problem(why: &Miss, name: &str) -> LinkProblem {
    problem_of(miss(*why, name))
}

/// What another device or this one gave as the reason of a failure.
fn problem_of(error: RpcError) -> LinkProblem {
    LinkProblem {
        details: error.reason_code.map(|code| Reason {
            code,
            params: error.params.unwrap_or_default(),
        }),
        error: error.message,
    }
}

fn platform() -> LinkPlatform {
    if cfg!(target_os = "ios") {
        LinkPlatform::Ios
    } else if cfg!(target_os = "android") {
        LinkPlatform::Android
    } else if cfg!(target_os = "macos") {
        LinkPlatform::Macos
    } else if cfg!(windows) {
        LinkPlatform::Windows
    } else {
        LinkPlatform::Linux
    }
}

/// The system's name for this device, without its domain.
fn own_name() -> String {
    let name = crate::os::host_name();
    code::clean_name(name.split('.').next().unwrap_or_default())
        .unwrap_or_else(|| "Rivulet".to_owned())
}

/// Whether `pause` passed since `last`, which is now from then on.
fn again(last: &Mutex<Option<Instant>>, pause: Duration) -> bool {
    let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
    let again = last.is_none_or(|at| at.elapsed() >= pause);
    if again {
        *last = Some(Instant::now());
    }
    again
}

/// The pairing code made last.
struct Pairing {
    secret: Secret,
    state: LinkPairingState,
    until: Instant,
    expires_ms: u64,
    wrong: u8,
    /// The one it paired, once that is saved.
    device: Option<DeviceId>,
    /// It paired to follow a configuration.
    follow: bool,
}

/// A device that may look at this one, as long as it may.
#[derive(Default)]
struct Access {
    level: Level,
    viewed_at_ms: Option<u64>,
    /// What it asked and is being answered: while it watches there is always
    /// something.
    open: usize,
    /// What was last told here of its looking.
    told: access::Looked,
    /// Ends what it is being answered.
    done: CancellationToken,
}

#[derive(Default)]
struct State {
    /// The devices' file as it was at `stamp`.
    book: Book,
    stamp: Option<store::Stamp>,
    key: Option<DeviceKey>,
    /// Why the devices could not be read; they are not written then.
    unreadable: Option<String>,
    pairing: Option<Pairing>,
    /// Until when this device is there to refuse guests that were removed:
    /// what one was told as its connection ended may not have arrived.
    parted: Option<Instant>,
    listener: Option<LinkListener>,
    /// Those the devices' file says may look at this one ([`State::admit`]).
    access: HashMap<DeviceId, Access>,
    /// The last time a host could not be reached.
    missed: HashMap<DeviceId, (Instant, Miss)>,
    sessions: HashMap<Peer, Arc<Session>>,
    /// On a computer: the host that the configuration in use follows. The
    /// connection to it stays, so that a change there arrives at once; a
    /// phone asks now and then instead, for its battery's sake.
    held: Option<DeviceId>,
    /// The system sleeps or the kernel stops: no connection is kept, and this
    /// is what each hears as it ends.
    away: Option<Farewell>,
    /// Devices where a change made from here is being confirmed.
    confirming: HashMap<DeviceId, usize>,
}

impl State {
    fn level(&self, id: DeviceId) -> Level {
        self.access
            .get(&id)
            .map_or(Level::Off, |access| access.level)
    }

    /// Follows what the devices' file says about who may look at this one;
    /// whether that is anything new.
    fn admit(&mut self) -> bool {
        let may: HashMap<_, _> = self.book.viewers().collect();
        let before = self.access.len();
        self.access.retain(|id, access| {
            let stays = may.contains_key(id);
            if !stays {
                access.done.cancel();
            }
            stays
        });
        let mut news = self.access.len() != before;
        for (id, level) in may {
            let access = self.access.entry(id).or_default();
            news |= std::mem::replace(&mut access.level, level) != level;
        }
        news
    }
}

/// This device's side of all its pairings.
pub(crate) struct Links {
    store: Store,
    /// A phone: it never listens.
    phone: bool,
    state: Mutex<State>,
    /// Wakes the listener: what it should do may have changed.
    host: Notify,
    /// Wakes the guest: something may have to be asked now.
    guest: Notify,
    /// The profile in use follows something else than before, or should be
    /// checked at once.
    due: AtomicBool,
    /// Wakes whoever keeps connections to hosts.
    wakes: latest::Sender<access::Wakes>,
    /// When somebody at this device last asked for that.
    nudged: Mutex<Option<Instant>>,
    /// When somebody here last looked how the paired devices are.
    surveyed: Mutex<Option<Instant>>,
    retired: AtomicBool,
    /// One errand to a host at a time: it keeps one connection to a device.
    dialing: Mutex<HashMap<DeviceId, Arc<tokio::sync::Mutex<()>>>>,
    /// One check, or change of what is followed, at a time, or telling a host
    /// of one.
    following: tokio::sync::Mutex<()>,
    published: Mutex<(LinkStatus, Option<FollowStatus>)>,
    changes: Mutex<manage::Changes>,
    /// What devices that look at this one are told as it happens.
    feeds: watch::Feeds,
}

impl Links {
    fn called(&self) -> String {
        self.state().book.called()
    }
    pub fn new(state_dir: &Path, phone: bool) -> Self {
        let store = Store::new(state_dir);
        let mut state = State {
            stamp: store.stamp(),
            ..State::default()
        };
        match store.load().and_then(|book| Ok((book, store.key()?))) {
            Ok((book, key)) => {
                state.book = book;
                state.key = key;
            }
            Err(e) => state.unreadable = Some(e.to_string()),
        }
        state.admit();
        let links = Self {
            store,
            phone,
            state: Mutex::new(state),
            host: Notify::new(),
            guest: Notify::new(),
            due: true.into(),
            wakes: latest::Sender::default(),
            nudged: Mutex::default(),
            surveyed: Mutex::default(),
            retired: false.into(),
            dialing: Mutex::default(),
            following: tokio::sync::Mutex::default(),
            published: Mutex::default(),
            changes: Mutex::default(),
            feeds: watch::Feeds::default(),
        };
        links.published.lock().unwrap().0 = links.status();
        links
    }

    /// What is known now, with what another process changed about the
    /// devices.
    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stamp = self.store.stamp();
        if stamp != state.stamp {
            state.stamp = stamp;
            self.reload(&mut state);
        }
        state
    }

    fn reload(&self, state: &mut State) {
        let read = self
            .store
            .load()
            .and_then(|book| Ok((book, self.store.key()?)));
        let (book, key) = match read {
            Ok(read) => read,
            Err(e) => {
                state.unreadable = Some(e.to_string());
                return;
            }
        };
        let peers = |book: &Book| -> HashSet<_> { book.devices.iter().map(Device::peer).collect() };
        if peers(&book) != peers(&state.book) {
            self.due.store(true, Ordering::Relaxed);
            self.host.notify_one();
            self.guest.notify_one();
        }
        state.unreadable = None;
        state.key = key.or(state.key.take());
        state.book = book;
        // Whoever removed a device there says goodbye to it.
        for session in state.sessions.values() {
            if state.book.get(session.peer).is_none() {
                session.closed.cancel();
            }
        }
        if state.admit() {
            self.tell_access(state);
            self.retry();
        }
    }

    /// Lets what keeps connections to hosts try again at once.
    fn retry(&self) {
        self.wakes.send_modify(|wakes| wakes.again += 1);
    }

    /// Somebody does something about the paired devices here: a good time to
    /// try again. Not each time a program asks, as often as it likes.
    fn nudge(&self) {
        if again(&self.nudged, NUDGES) {
            self.retry();
        }
    }

    /// Tells the devices that are connected what they may do with this one. A connection made later says so itself.
    fn tell_access(&self, state: &State) {
        for session in state.sessions.values() {
            if session.allow(state.level(session.peer.0)) {
                let session = session.clone();
                tokio::spawn(async move { session.tell_access().await });
            }
        }
    }

    /// Takes in a new connection, in place of the one there was. What it said
    /// about looking at this device may be old by now.
    fn connected_now(&self, session: &Arc<Session>) -> Option<Arc<Session>> {
        let mut state = self.state();
        let before = state.sessions.insert(session.peer, session.clone());
        state.missed.remove(&session.peer.0);
        self.tell_access(&state);
        drop(state);
        // Whoever keeps connections looks whether this is one, or whether a
        // device that calls can be called too.
        match session.peer.1 {
            LinkRole::Host => self.wakes.send_modify(|wakes| wakes.met += 1),
            LinkRole::Guest => self.retry(),
        }
        before
    }

    fn own_key(&self) -> Result<DeviceKey, EngineError> {
        let mut state = self.state();
        if let Some(why) = &state.unreadable {
            return Err(io::Error::other(format!("cannot read the paired devices: {why}")).into());
        }
        if let Some(key) = &state.key {
            return Ok(key.clone());
        }
        let key = self.store.own_key()?;
        state.key = Some(key.clone());
        Ok(key)
    }

    /// Changes the devices and saves them.
    fn change<T>(&self, change: impl FnOnce(&mut Book) -> T) -> io::Result<T> {
        let mut state = self.state();
        if state.unreadable.is_some() {
            return Err(io::Error::other("cannot read the paired devices"));
        }
        if self.retired.load(Ordering::Relaxed) {
            return Err(io::Error::other("another process has taken over"));
        }
        let (book, stamp, result) = self.store.change(change)?;
        (state.book, state.stamp) = (book, stamp);
        if state.admit() {
            self.tell_access(&state);
            self.retry();
        }
        Ok(result)
    }

    /// What a device may do with this one.
    fn level(&self, id: DeviceId) -> Level {
        self.state().level(id)
    }

    /// A device, each way it is paired.
    fn find(&self, target: &str) -> Result<Vec<Device>, EngineError> {
        let found: Vec<_> = self
            .state()
            .book
            .named(target)
            .into_iter()
            .cloned()
            .collect();
        if found.is_empty() {
            return Err(EngineError::NotFound(format!("paired device '{target}'")));
        }
        Ok(found)
    }

    fn find_host(&self, target: &str) -> Result<Device, EngineError> {
        let mut ways = self.find(target)?;
        if let Some(host) = ways.iter().position(|way| way.role == LinkRole::Host) {
            return Ok(ways.swap_remove(host));
        }
        Err(EngineError::InvalidRequest(format!(
            "'{}' connects to this device, not the other way round; enter a pairing code of \
             that device here first",
            ways[0].called()
        )))
    }

    /// How following goes for the profile of `layers`.
    pub(crate) fn follow_status(&self, layers: &crate::layers::Layers) -> Option<FollowStatus> {
        let entry = layers.file.follow.as_ref()?;
        let name = layers.profile().unwrap_or(crate::profiles::DEFAULT);
        let device = self.source(&entry.source().device);
        Some(entry.status(name, device.as_ref()))
    }

    /// The device a profile follows, by the identifier in its file.
    fn source(&self, id: &str) -> Option<Device> {
        let id = code::parse_id(id)?;
        self.state().book.get((id, LinkRole::Host)).cloned()
    }

    /// What a paired device is called here.
    pub fn name_of(&self, id: &str) -> Option<String> {
        self.source(id).map(|device| device.called().to_owned())
    }

    fn session(&self, peer: Peer) -> Option<Arc<Session>> {
        self.state()
            .sessions
            .get(&peer)
            .filter(|session| !session.closed.is_cancelled())
            .cloned()
    }

    fn device(&self, peer: Peer) -> Option<LinkedDevice> {
        let state = self.state();
        state
            .book
            .get(peer)
            .map(|device| wire_device(&state, device))
    }

    pub fn status(&self) -> LinkStatus {
        let state = self.state();
        LinkStatus {
            id: state.key.as_ref().map(|key| id_text(key.id())),
            listener: state.listener.clone(),
            pairing: state
                .pairing
                .as_ref()
                .filter(|p| p.remembered())
                .map(|p| LinkPairing {
                    state: p.now(),
                    expires_ms: p.expires_ms,
                    device: p.device.map(id_text),
                    follow: p.follow,
                }),
            devices: state
                .book
                .devices
                .iter()
                .map(|device| wire_device(&state, device))
                .collect(),
        }
    }

    /// Whether a device may connect for a protocol; asked in the handshake.
    fn admits(&self, protocol: &[u8], id: Option<DeviceId>) -> bool {
        let state = self.state();
        if protocol == wire::PAIR {
            return state.pairing.as_ref().is_some_and(Pairing::remembered);
        }
        let guest = |id| state.book.get((id, LinkRole::Guest)).is_some();
        id.is_none_or(guest)
    }

    /// The process hands over, or goes on after all: only one of the two
    /// keeps connections and writes.
    pub fn retire(&self, on: bool) {
        self.retired.store(on, Ordering::Relaxed);
        if on {
            for session in self.state().sessions.values() {
                session.closed.cancel();
            }
        } else {
            self.retry();
        }
        self.host.notify_one();
    }

    /// Something was heard that can change what guests follow.
    pub fn heard(&self, event: &Event) {
        if matches!(
            event,
            Event::ConfigApplied(_)
                | Event::RuleSetUpdated(_)
                | Event::ProfileChanged(_)
                | Event::ProfileListChanged(_)
        ) {
            if matches!(event, Event::ProfileChanged(_)) {
                self.due.store(true, Ordering::Relaxed);
                self.guest.notify_one();
            }
            let state = self.state();
            for session in state.sessions.values() {
                let device = state.book.get(session.peer);
                if !device.is_some_and(Device::follows_here) {
                    continue;
                }
                let session = session.clone();
                tokio::spawn(async move { session.send(&wire::Message::Changed {}, &[]).await });
            }
        }
    }

    /// The kernel stops, or the system sleeps: tells the other devices.
    pub async fn leave(&self, why: Farewell) {
        // At once: a connection being made is either among these or sees that
        // it is not to be kept.
        let sessions: Vec<_> = {
            let mut state = self.state();
            state.away = Some(why);
            state.sessions.values().cloned().collect()
        };
        let leave = sessions.iter().map(|session| session.leave(why));
        futures_util::future::join_all(leave).await;
    }

    /// The system does not sleep any more.
    pub fn back(&self) {
        let was = self.state().away.take();
        if was.is_some() {
            self.retry();
            // Of the connection that stays as well.
            self.due.store(true, Ordering::Relaxed);
            self.guest.notify_one();
        }
    }

    /// A tailnet says who is there: a host that came back is called again.
    pub fn tailnet(&self, before: Option<&TailscaleStatus>, now: &TailscaleStatus) {
        let there = |status: &TailscaleStatus, id: &str| {
            let mut peers = status.peers.iter();
            peers.any(|peer| peer.id == id && peer.online == Some(true))
        };
        let back: Vec<_> = now
            .peers
            .iter()
            .filter(|peer| there(now, &peer.id))
            .filter(|peer| !before.is_some_and(|before| there(before, &peer.id)))
            .flat_map(|peer| &peer.addresses)
            .collect();
        if back.is_empty() {
            return;
        }
        let known = {
            let state = self.state();
            let mut places = state.book.devices.iter().filter_map(|d| d.places.as_ref());
            places.any(|places| places.tailnet.iter().any(|ip| back.contains(&ip)))
        };
        if known {
            self.retry();
        }
    }

    fn away(&self) -> Option<Farewell> {
        self.state().away
    }

    /// What a device hears when a connection to it is not needed any more.
    fn farewell(&self, peer: Peer) -> Farewell {
        let state = self.state();
        if state.book.get(peer).is_none() {
            Farewell::Unpaired
        } else {
            state.away.unwrap_or(Farewell::Idle)
        }
    }

    /// Whether the connection to a host is to stay once it is made: it may
    /// look at this device, or this computer follows it.
    fn stays(&self, host: Peer) -> bool {
        let state = self.state();
        host.1 == LinkRole::Host
            && state.away.is_none()
            && (state.held == Some(host.0) || state.access.contains_key(&host.0))
    }

    /// The configuration in use follows this host now, or none.
    async fn hold(&self, host: Option<DeviceId>) {
        if self.phone {
            return;
        }
        let before = std::mem::replace(&mut self.state().held, host);
        let Some(before) = before.filter(|before| host != Some(*before)) else {
            return;
        };
        self.let_go((before, LinkRole::Host)).await;
    }

    /// Ends the connection to a host unless something still needs it.
    async fn let_go(&self, host: Peer) {
        if let Some(session) = self.session(host)
            && !self.stays(host)
            // A query on a connection made during sleep must not keep it
            // open after the device has said it is going away.
            && (!session.lingers() || self.away().is_some())
        {
            session.leave(self.farewell(host)).await;
        }
    }

    /// Whether any device is connected.
    pub fn connected(&self) -> bool {
        !self.state().sessions.is_empty()
    }

    /// Ends the connections to hosts, to make them anew.
    fn hang_up(&self) {
        let state = self.state();
        for session in state.sessions.values() {
            if session.peer.1 == LinkRole::Host {
                session.closed.cancel();
            }
        }
        drop(state);
        self.retry();
    }

    /// Notes that a host was told what this device follows of it.
    fn told(&self, host: DeviceId, follows: &str) {
        let _ = self.change(|book| {
            if let Some(device) = book.get_mut((host, LinkRole::Host)) {
                device.told = Some(follows.to_owned());
            }
        });
    }

    /// Notes that a host was called and did not answer. What it said as it
    /// left still tells the most.
    fn missed(&self, host: DeviceId) {
        let _ = self.change(|book| {
            if let Some(device) = book.get_mut((host, LinkRole::Host))
                && device.left == Left::Idle
            {
                device.leave(Left::Lost);
            }
        });
    }

    /// Notes how a connection to a device ended.
    fn ended(&self, session: &Arc<Session>, end: End) {
        let peer = session.peer;
        {
            let mut state = self.state();
            if !state
                .sessions
                .get(&peer)
                .is_some_and(|now| Arc::ptr_eq(now, session))
            {
                return;
            }
            state.sessions.remove(&peer);
        }
        // One that said nothing any more was there until it last did.
        let silent_ms = match end {
            End::Lost => session.silent_for().as_millis() as u64,
            _ => 0,
        };
        self.left(peer, host::left(end), silent_ms);
        if end == End::Bye(Farewell::Unpaired) {
            // Whoever removes a device removes it both ways.
            let other = match peer.1 {
                LinkRole::Host => LinkRole::Guest,
                LinkRole::Guest => LinkRole::Host,
            };
            self.left((peer.0, other), Left::Unpaired, 0);
        }
    }

    /// Notes how the device left, `silent_ms` ago.
    fn left(&self, peer: Peer, left: Left, silent_ms: u64) {
        let _ = self.change(|book| {
            if left == Left::Unpaired {
                // Whatever it was allowed is for the pairing that is over.
                for way in book.ways(peer.0) {
                    way.start_over();
                    way.may_follow = way.may_follow.map(|_| false);
                }
            }
            if let Some(device) = book.get_mut(peer) {
                device.leave(left);
                device.last_seen_ms = Some(now_ms().saturating_sub(silent_ms));
            }
        });
    }
}

impl Pairing {
    fn remembered(&self) -> bool {
        self.until + CODE_REMEMBERED > Instant::now()
    }

    /// Whether to be there for who shows up with it: also to say that it is
    /// too late, which cannot be told from nobody answering. Once a device
    /// is paired and saved, listening is that device's matter.
    fn answered(&self) -> bool {
        self.device.is_none() && self.remembered()
    }

    /// Its state by now: nobody has to be there to see it expire.
    fn now(&self) -> LinkPairingState {
        if self.state == LinkPairingState::Waiting && self.until <= Instant::now() {
            LinkPairingState::Expired
        } else {
            self.state
        }
    }
}

fn wire_device(state: &State, device: &Device) -> LinkedDevice {
    let connected = state
        .sessions
        .get(&device.peer())
        .is_some_and(|session| !session.closed.is_cancelled());
    LinkedDevice {
        id: id_text(device.id),
        name: device.called().to_owned(),
        platform: device.platform,
        role: device.role,
        paired_at_ms: device.paired_at_ms,
        state: match device.left {
            _ if connected => LinkState::Connected,
            Left::Idle => LinkState::Idle,
            Left::Asleep => LinkState::Asleep,
            Left::Stopped => LinkState::Stopped,
            Left::Unpaired => LinkState::Removed,
            Left::Lost => LinkState::Lost,
        },
        last_seen_ms: if connected {
            Some(now_ms())
        } else {
            device.last_seen_ms
        },
        via: device.via,
        follows: device.follows.clone(),
        access: state.access.get(&device.id).map(|access| LinkAccess {
            manage: access.level >= Level::Manage,
            viewed_at_ms: access.viewed_at_ms,
        }),
        lets_look: device.lets_look,
        lets_manage: device.lets_look && device.lets_manage == Some(true),
        confirming: state.confirming.contains_key(&device.id),
        may_follow: device.may_follow == Some(true),
    }
}

impl Inner {
    /// Publishes what changed about the paired devices, if anything did.
    pub(crate) fn links_changed(&self) {
        let status = self.link.status();
        // When it was seen last changes all the time.
        let timeless = |status: &LinkStatus| {
            let mut status = status.clone();
            for device in &mut status.devices {
                device.last_seen_ms = None;
                if let Some(access) = &mut device.access {
                    access.viewed_at_ms = access.viewed_at_ms.map(|_| 0);
                }
            }
            status
        };
        let mut published = self
            .link
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if timeless(&published.0) == timeless(&status) {
            return;
        }
        published.0 = status.clone();
        drop(published);
        self.publish(Event::LinkChanged(status));
    }

    /// This device as it presents itself to another.
    fn card(&self) -> Card {
        Card {
            name: self.link.called(),
            platform: platform(),
            places: self.places(),
        }
    }

    /// The addresses of this device's interfaces but those of the kernel's
    /// tunnel, as [`rivulet_transport::interface_addresses`] has them.
    fn found_addresses(&self) -> Vec<(std::net::IpAddr, bool)> {
        let snapshot = self.snapshot.load();
        let own = snapshot.tun.as_ref();
        let own = own.map_or(&[][..], |tun| tun.addresses());
        let mut found = rivulet_transport::interface_addresses();
        found.retain(|(ip, _)| !own.iter().any(|net| net.contains(ip)));
        found
    }

    /// Where the listener can be reached now.
    fn places(&self) -> Option<Places> {
        let port = self.link.state().listener.as_ref()?.port?;
        let snapshot = self.snapshot.load();
        let default = self.env.network.current_routes().addresses;
        let (tailnet, lan) = host::told_places(&self.found_addresses(), &default);
        let mut lan: Vec<_> = lan.iter().take(4).map(ToString::to_string).collect();
        lan.push(format!("{}.local", own_name()));
        let mut tailnet: Vec<_> = tailnet.iter().map(ToString::to_string).collect();
        for instance in snapshot.components.values() {
            if instance.protocol == crate::control::TAILSCALE
                && let crate::snapshot::Role::Endpoint(endpoint) = &instance.role
                && let Some(status) = crate::control::tailscale_status(
                    &self.env,
                    instance.component.tag.as_str(),
                    endpoint.as_ref(),
                )
                && let Some(node) = status.node
            {
                tailnet.extend(node.addresses);
            }
        }
        Some(Places { port, lan, tailnet }.checked())
    }

    fn note(&self, message: impl FnOnce() -> String) {
        self.log(rivulet_control::types::LogLevel::Info, message);
    }
}

/// Starts what runs as long as the engine does.
pub(crate) fn start(inner: &Arc<Inner>) {
    tokio::spawn(host::run(Arc::downgrade(inner)));
    tokio::spawn(access::run(Arc::downgrade(inner)));
    tokio::spawn(guest::run(Arc::downgrade(inner)));
}

/// What a paired device can be allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
    /// 「允许接入」, to look and no more.
    Look,
    /// 「允许接入」, to manage as well.
    Manage,
    /// 「允许跟随」.
    Follow,
}

/// Whether a request changes who is paired with this device or what they may
/// do: only somebody at this device can, never an account or another device.
fn changes_pairings(request: &Request) -> bool {
    matches!(
        request,
        Request::LinkPairMethod(_)
            | Request::LinkCancelPairing(_)
            | Request::LinkJoinMethod(_)
            | Request::LinkRenameMethod(_)
            | Request::LinkRemove(_)
            | Request::LinkAllow(_)
            | Request::LinkAllowManage(_)
            | Request::LinkDisallow(_)
            | Request::LinkAllowFollow(_)
            | Request::LinkDisallowFollow(_)
    )
}

impl Leave {
    fn log(self, on: bool, name: &str) -> String {
        match (self, on) {
            (Self::Look, true) => format!("lets '{name}' look at this device"),
            (Self::Look | Self::Manage, false) => {
                format!("stopped letting '{name}' look at this device")
            }
            (Self::Manage, true) => format!("lets '{name}' manage this device"),
            (Self::Follow, true) => format!("lets '{name}' follow this device"),
            (Self::Follow, false) => format!("stopped letting '{name}' follow this device"),
        }
    }
}

impl Engine {
    fn allowed(&self, target: &str, leave: Leave, on: bool) -> Result<LinkedDevice, EngineError> {
        let device = self.inner.link.allowed(target, leave, on)?;
        self.inner.log_request(&leave.log(on, &device.name));
        self.inner.links_changed();
        Ok(device)
    }

    /// Tells the paired devices that this one stops, before
    /// [`Engine::shutdown`]; takes two seconds at most.
    pub async fn leave_links(&self) {
        self.inner.link.leave(Farewell::Stopped).await;
    }

    /// Answers the `link.*` and `follow.*` requests.
    pub(crate) async fn link_request(
        &self,
        request: Request,
        guard: ControlGuard,
    ) -> Result<Reply, EngineError> {
        let inner = &self.inner;
        let links = &inner.link;
        let local = || match guard {
            ControlGuard::Open => Ok(()),
            ControlGuard::Locked => Err(local_only()),
        };
        if changes_pairings(&request) {
            local()?;
        }
        if guard == ControlGuard::Locked && rivulet_control::asks_a_device(&request) {
            return Err(link_error(rivulet_control::only_this_device()));
        }
        if guard == ControlGuard::Open {
            links.nudge();
        }
        Ok(match request {
            Request::LinkStatusMethod(_) => {
                // What is found arrives as `link_changed`.
                if guard == ControlGuard::Open && again(&links.surveyed, SURVEYS) {
                    let inner = inner.clone();
                    tokio::spawn(async move {
                        guest::survey(&inner.link, &guest::Road::Engine(inner.clone())).await;
                        inner.links_changed();
                    });
                }
                Reply::LinkStatusMethod(links.status())
            }
            Request::LinkPairMethod(request) => {
                Reply::LinkPairMethod(inner.pair(request.ttl_s).await?)
            }
            Request::LinkCancelPairing(_) => {
                links.state().pairing = None;
                links.host.notify_one();
                inner.links_changed();
                Reply::LinkCancelPairing(Empty {})
            }
            Request::LinkJoinMethod(mut request) => {
                // What follows it already goes on.
                let followed = self.followed_profiles().unwrap_or_default();
                request.follow |= guest::follows_code(&request.code, &followed);
                let joined = guest::join(links, &guest::Road::Engine(inner.clone()), request).await;
                inner.links_changed();
                let (device, profiles) = joined?;
                // What followed it before does again.
                links.due.store(true, Ordering::Relaxed);
                links.guest.notify_one();
                inner.log_request(&format!("paired with '{}'", device.name));
                Reply::LinkJoinMethod(rivulet_control::types::LinkJoined {
                    profiles: self.offered(&device.id, profiles)?,
                    device,
                })
            }
            Request::LinkRenameMethod(request) => {
                let device = links.rename(&request.device, &request.name)?;
                inner.links_changed();
                Reply::LinkRenameMethod(device)
            }
            Request::LinkRemove(target) => {
                let ways = links.remove(&target.device)?;
                inner.log_request(&format!("unpaired '{}'", ways[0].called()));
                inner.links_changed();
                links.host.notify_one();
                links.guest.notify_one();
                inner.pairing_changed().await;
                guest::part(inner.clone(), ways);
                Reply::LinkRemove(Empty {})
            }
            Request::LinkProfiles(target) => {
                let device = links.find_host(&target.device)?;
                let road = guest::Road::Engine(inner.clone());
                let offers = guest::profiles(links, &road, &device).await;
                inner.links_changed();
                Reply::LinkProfiles(self.offered(&id_text(device.id), offers?)?)
            }
            Request::FollowStartMethod(request) => {
                Reply::FollowStartMethod(self.follow_start(request, guard).await?)
            }
            Request::FollowStatusMethod(_) => {
                Reply::FollowStatusMethod(inner.follow_status().await)
            }
            Request::FollowUpdate(_) => {
                if inner.follow_status().await.is_none() {
                    return Err(EngineError::NotFound(
                        "the configuration in use follows no other device".into(),
                    ));
                }
                Reply::FollowUpdate(guest::check(inner).await?)
            }
            Request::FollowStop(name) => {
                self.follow_stop(&name.name, guard).await?;
                Reply::FollowStop(Empty {})
            }
            Request::LinkAllow(target) => {
                Reply::LinkAllow(self.allowed(&target.device, Leave::Look, true)?)
            }
            Request::LinkAllowManage(target) => {
                Reply::LinkAllowManage(self.allowed(&target.device, Leave::Manage, true)?)
            }
            Request::LinkDisallow(target) => {
                Reply::LinkDisallow(self.allowed(&target.device, Leave::Look, false)?)
            }
            Request::LinkAllowFollow(target) => {
                Reply::LinkAllowFollow(self.allowed(&target.device, Leave::Follow, true)?)
            }
            Request::LinkDisallowFollow(target) => {
                Reply::LinkDisallowFollow(self.allowed(&target.device, Leave::Follow, false)?)
            }
            Request::LinkQueryMethod(request) => Reply::LinkQueryMethod(self.query(request).await?),
            Request::LinkChangeMethod(request) => {
                Reply::LinkChangeMethod(self.change(request).await?)
            }
            _ => unreachable!("only link and follow requests come here"),
        })
    }
}

impl Links {
    /// A configuration of this device has another name: the guests that
    /// follow it still do.
    pub fn profile_renamed(&self, old: &str, new: &str) {
        let followed = {
            let state = self.state();
            let mut devices = state.book.devices.iter();
            devices.any(|device| device.role == LinkRole::Guest)
        };
        if followed {
            let _ = self.change(|book| book.profile_renamed(old, new));
        }
    }

    fn rename(&self, target: &str, name: &str) -> Result<LinkedDevice, EngineError> {
        let found = self.find(target)?.swap_remove(0);
        let id = found.id;
        let name = if name.is_empty() {
            None
        } else {
            let name = code::clean_name(name)
                .ok_or_else(|| EngineError::InvalidRequest("invalid device name".into()))?;
            let taken = |book: &Book| {
                book.devices
                    .iter()
                    .any(|d| d.id != id && d.called() == name)
            };
            if taken(&self.state().book) {
                return Err(EngineError::InvalidRequest(format!(
                    "another paired device is called '{name}'"
                )));
            }
            Some(name)
        };
        self.change(|book| {
            for device in book.devices.iter_mut().filter(|d| d.id == id) {
                device.name = name.clone().filter(|name| *name != device.own_name);
            }
        })?;
        self.device(found.peer())
            .ok_or_else(|| EngineError::NotFound("paired device".into()))
    }

    /// Forgets a device, each way it is paired; from here on it is refused.
    fn remove(&self, target: &str) -> Result<Vec<Device>, EngineError> {
        let ways = self.find(target)?;
        let id = ways[0].id;
        self.change(|book| book.devices.retain(|d| d.id != id))?;
        if ways.iter().any(|way| way.role == LinkRole::Guest) {
            self.state().parted = Some(Instant::now() + PARTED);
        }
        Ok(ways)
    }

    /// Lets a device do something here, or not any more. It takes effect at
    /// once, also for what is being answered and over connections there are.
    fn allowed(&self, target: &str, leave: Leave, on: bool) -> Result<LinkedDevice, EngineError> {
        let ways = self.find(target)?;
        let guest = ways.iter().find(|way| way.role == LinkRole::Guest);
        let device = match (leave, guest) {
            (Leave::Look | Leave::Manage, _) => &ways[0],
            (Leave::Follow, Some(guest)) => guest,
            (Leave::Follow, None) => {
                return Err(EngineError::InvalidRequest(format!(
                    "'{}' cannot follow this device: it has not entered a pairing code of this \
                     one",
                    ways[0].called()
                )));
            }
        };
        if on && device.left == Left::Unpaired {
            return Err(link_error(miss(Miss::Removed, device.called())));
        }
        self.change(|book| {
            for way in book.ways(device.id) {
                match leave {
                    Leave::Look | Leave::Manage if !on => way.allow(Level::Off),
                    Leave::Look => way.allow(Level::Look),
                    Leave::Manage => way.allow(Level::Manage),
                    Leave::Follow => way.may_follow = way.may_follow.map(|_| on),
                }
            }
        })?;
        if leave == Leave::Follow
            && let Some(session) = self.session(device.peer())
        {
            // It asks again, and hears how it stands.
            tokio::spawn(async move { session.send(&wire::Message::Changed {}, &[]).await });
        }
        self.device(device.peer())
            .ok_or_else(|| EngineError::NotFound("paired device".into()))
    }
}
