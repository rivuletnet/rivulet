//! Changing something on a paired device: choosing a node, the route rules,
//! which configuration is in use. What can be asked for is
//! [`rivulet_control::manageable`]'s matter; whether it may happen now is
//! asked here, under the engine's change lock.
//!
//! A change can cut the two off from each other, and then nobody is there to
//! undo it. So it stays only when the device that made it says so over a
//! connection begun after it took effect: the one it was asked over goes on
//! across many changes that let no other be made. Without that word within
//! [`CONFIRM`] it is taken back, as it is when the kernel ends before or the
//! device may not manage this one any more. A device says it by itself.
use super::{
    Links, Miss,
    access::{absent, access_off, lets, manage_off, not_allowed},
    code, fail,
    guest::{self, Road},
    id_text, link_error, miss, platform, platform_name,
    store::{Device, Left, Lets, Level, Peer},
    wire::{Answer, Ask, AskError, Change, Session, Stands},
};
use crate::{
    Engine, EngineError,
    apply::ControlState,
    engine::{Inner, check_generation},
    layers::{Layers, Proposal},
    snapshot::{Role, Snapshot},
};
use rivulet_config::Config;
use rivulet_control::{
    ErrorCode, FromDevice, Manageable, ReasonCode, Requester, RpcError,
    methods::Request,
    types::{HistorySource, LinkChange, LinkRole, LogLevel},
};
use rivulet_core::{reason::Reason, tag::Tag};
use rivulet_tls::device::DeviceId;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::time::Instant;

/// A change that is in effect waits this long to be confirmed. Where the two
/// can reach each other at once it takes milliseconds. The slowest that still
/// gets there is a tailnet joined anew: 4 seconds next to its control server
/// and 10 with 800 ms to it and back, which leaves room for a call that fails
/// first ([`guest::anew`] gives up after 13).
pub(crate) const CONFIRM: Duration = Duration::from_secs(30);
/// Then what became of it is asked for this long, before nobody can tell.
const AFTER: Duration = Duration::from_secs(20);
/// Between tries to reach the other side.
const AGAIN: Duration = Duration::from_millis(500);
/// One that cannot be taken back now is tried this often, and that far apart.
const TRIES: usize = 5;
const APART: Duration = Duration::from_secs(5);
/// What a device can ask for within [`WINDOW`]: a change costs one, one that
/// is taken back [`WASTED`] more.
const BUDGET: u32 = 60;
const WINDOW: Duration = Duration::from_secs(600);
const WASTED: u32 = 9;
/// Changes of one device whose outcome is remembered.
const REMEMBERED: usize = 16;
/// The longest name of a change.
const LONGEST_NAME: usize = 64;

/// Where a change stands that a paired device asked for.
#[derive(Clone, Debug)]
enum Now {
    Working,
    /// In effect since then.
    Waiting(Instant, Value),
    Over(Result<Value, RpcError>),
}

/// What paired devices asked to change here.
#[derive(Default)]
pub(super) struct Changes {
    known: VecDeque<(DeviceId, String, Now)>,
    spent: HashMap<DeviceId, VecDeque<(Instant, u32)>>,
}
impl Changes {
    fn get(&self, device: DeviceId, change: &str) -> Option<&Now> {
        let mut known = self.known.iter();
        let found = known.find(|(of, name, _)| *of == device && name == change);
        found.map(|(_, _, now)| now)
    }

    fn begin(&mut self, device: DeviceId, change: &str, now: Now) {
        // One that is not settled is still needed, to be taken back.
        let over =
            |(of, _, now): &(DeviceId, String, Now)| *of == device && matches!(now, Now::Over(_));
        if self.known.iter().filter(|known| over(known)).count() >= REMEMBERED
            && let Some(oldest) = self.known.iter().position(over)
        {
            self.known.remove(oldest);
        }
        self.known.push_back((device, change.to_owned(), now));
    }

    /// Whether the device asked for such a change.
    fn set(&mut self, device: DeviceId, change: &str, now: Now) -> bool {
        let mut known = self.known.iter_mut();
        let found = known.rfind(|(of, name, _)| *of == device && name == change);
        found.map(|(_, _, slot)| *slot = now).is_some()
    }

    fn charge(&mut self, device: DeviceId, cost: u32) {
        let spent = self.spent.entry(device).or_default();
        spent.push_back((Instant::now(), cost));
    }

    /// Lets a device ask for one more change, or says in how many minutes it
    /// can.
    fn admit(&mut self, device: DeviceId) -> Result<(), u64> {
        let spent = self.spent.entry(device).or_default();
        spent.retain(|(at, _)| at.elapsed() < WINDOW);
        let mut over = (spent.iter().map(|(_, cost)| cost).sum::<u32>() + 1).saturating_sub(BUDGET);
        for (at, cost) in spent.iter() {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(*cost);
            if over == 0 {
                let left = WINDOW.saturating_sub(at.elapsed()).as_secs();
                return Err(left.div_ceil(60).max(1));
            }
        }
        self.charge(device, 1);
        Ok(())
    }
}

/// What a change is about to do.
pub(crate) enum Wants<'a> {
    /// Another member of a group.
    Member(&'a Tag),
    /// Other layers of the configuration.
    Layers(&'a Proposal, HistorySource),
    /// To put back what it did.
    Undo,
}

pub(crate) fn not_last() -> EngineError {
    fail(
        ErrorCode::Forbidden,
        "another device can only undo the last change it made",
        Reason::link_not_last_change(),
    )
}

fn beyond_rules() -> EngineError {
    fail(
        ErrorCode::Forbidden,
        "another device can only change the route rules of the configuration in use",
        Reason::link_rules_only(),
    )
}

impl Inner {
    /// Whether the paired device that makes a change, if one does, may make
    /// it now. The caller holds the change lock, which every change is made
    /// under: what is found here still holds when it is made.
    pub(crate) fn admit_device(
        &self,
        ctl: &mut ControlState,
        wants: Wants<'_>,
    ) -> Result<(), EngineError> {
        let Some(from) = Requester::current().device else {
            return Ok(());
        };
        if from.taken_back {
            return Ok(());
        }
        self.link.may_manage(&from)?;
        if let Some((device, change)) = ctl.agents.waiting()
            && (device, change) != (&from.id, &from.change)
        {
            let by = self.link.name(device).unwrap_or_default();
            return Err(fail(
                ErrorCode::Forbidden,
                format!("a change by '{by}' is not confirmed yet"),
                Reason::link_change_waiting(by),
            ));
        }
        let current = self.snapshot.load_full();
        check_generation(Some(from.base_generation), &current)?;
        match wants {
            Wants::Member(group) => same_member(&current, group, from.base_member.as_deref())?,
            // Another of the configurations there are, as it is.
            Wants::Layers(_, HistorySource::ProfileSwitch) | Wants::Undo => {}
            Wants::Layers(proposal, _) => rules_alone(&ctl.layers, &current, proposal)?,
        }
        self.brace(ctl, &from)
    }
}

/// The member the device saw in use must still be.
fn same_member(current: &Snapshot, group: &Tag, seen: Option<&str>) -> Result<(), EngineError> {
    let selector = match current.routable(group).map(|instance| &instance.role) {
        Some(Role::Selector(selector)) => selector,
        // Says itself why not.
        _ => return Ok(()),
    };
    let seen = seen.ok_or_else(|| {
        EngineError::InvalidRequest("choosing a member needs the one in use before".into())
    })?;
    match selector.current() {
        Some((member, _)) if member.as_str() != seen => Err(fail(
            ErrorCode::GenerationConflict,
            format!("group '{group}' uses '{member}' by now"),
            Reason::link_member_changed(group.to_string(), member.to_string()),
        )),
        _ => Ok(()),
    }
}

/// Whether a proposal differs from what there is in route rules and nothing
/// else, whatever its operations said, and leaves the temporary
/// modifications of others alone.
fn rules_alone(
    layers: &Layers,
    current: &Snapshot,
    proposal: &Proposal,
) -> Result<(), EngineError> {
    if let Some(dropped) = proposal.invalidated.first() {
        return Err(fail(
            ErrorCode::Forbidden,
            format!(
                "temporary modification {} would no longer apply",
                dropped.overlay.id
            ),
            Reason::link_drops_overlay(dropped.overlay.id),
        ));
    }
    let of_rules = |id: u64| {
        let entry = layers.overlays.iter().find(|entry| entry.wire.id == id);
        entry.is_some_and(|entry| entry.ops.iter().all(rivulet_control::changes_rules))
    };
    let same = |a: &Config, b: &Config| {
        let rest = |config: &Config| {
            let mut value = config.value().clone();
            value.as_object_mut().map(|value| value.remove("rules"));
            value
        };
        a.device() == b.device() && rest(a) == rest(b)
    };
    let alone = proposal.removed.iter().all(|overlay| of_rules(overlay.id))
        && same(&current.config, &proposal.config)
        && same(layers.file.local(), proposal.layers.file.local())
        && layers.path == proposal.layers.path;
    if alone { Ok(()) } else { Err(beyond_rules()) }
}

impl Links {
    /// What a paired device is called here, by its identifier.
    fn name(&self, id: &str) -> Option<String> {
        let id = code::parse_id(id)?;
        let state = self.state();
        let mut devices = state.book.devices.iter();
        let device = devices.find(|device| device.id == id);
        device.map(|device| device.called().to_owned())
    }

    /// Whether the device may manage this one, at this moment.
    fn may_manage(&self, from: &FromDevice) -> Result<(), EngineError> {
        let level = code::parse_id(&from.id).map_or(Level::Off, |id| self.level(id));
        if level >= Level::Manage {
            return Ok(());
        }
        let name = self.name(&from.id).unwrap_or_default();
        Err(if level >= Level::Look {
            manage_off(self.called(), platform_name(platform()), name)
        } else {
            link_error(not_allowed(&name))
        })
    }

    fn changes(&self) -> std::sync::MutexGuard<'_, Changes> {
        let changes = self.changes.lock();
        changes.unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Where a change stands, for the device that asked for it.
    fn stands(&self, device: DeviceId, change: &str) -> Answer {
        let now = self.changes().get(device, change).cloned();
        let stands = match now {
            None => {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    "no such change arrived here",
                ));
            }
            Some(Now::Working) => Stands::Working {},
            Some(Now::Waiting(since, _)) => Stands::Waiting {
                within_ms: CONFIRM.saturating_sub(since.elapsed()).as_millis() as u64,
            },
            Some(Now::Over(result)) => Stands::Made { value: result? },
        };
        let stands = serde_json::to_value(stands);
        let stands = stands.map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))?;
        Ok((stands, Vec::new()))
    }

    /// The change stays, though it was not confirmed: somebody here changed
    /// the same since.
    pub(crate) fn change_left(&self, device: &str, change: &str) {
        if let Some(device) = code::parse_id(device) {
            self.over(device, change, Err(kept(&self.called())));
        }
    }

    /// The change was not confirmed.
    pub(crate) fn change_taken_back(&self, device: &str, change: &str, why: Reason) {
        if let Some(device) = code::parse_id(device)
            && self.over(device, change, Err(not_kept(why)))
        {
            self.changes().charge(device, WASTED);
        }
    }

    fn over(&self, device: DeviceId, change: &str, result: Result<Value, RpcError>) -> bool {
        self.changes().set(device, change, Now::Over(result))
    }

    /// Remembers what became of a change by the kernel before this one.
    pub(crate) fn change_interrupted(&self, device: &str, change: &str, taken_back: bool) {
        if let Some(device) = code::parse_id(device) {
            let error = if taken_back {
                not_kept(Reason::link_change_interrupted())
            } else {
                kept(&self.called())
            };
            self.changes().begin(device, change, Now::Over(Err(error)));
        }
    }
}

fn kept(device: &str) -> RpcError {
    RpcError::new(
        ErrorCode::GenerationConflict,
        "the change was not confirmed, but something else changed since, so it was left",
    )
    .with_reason(Reason::link_change_kept(device.to_owned()))
}

/// The change was taken back.
fn not_kept(why: Reason) -> RpcError {
    RpcError::new(
        ErrorCode::Unreachable,
        "the change was not confirmed and was taken back",
    )
    .with_reason(why)
}

/// Makes a change the device at the other end of a connection asks for, and
/// says where it stands then. Asked again, it is not made again.
pub(super) async fn made(inner: Option<Arc<Inner>>, peer: Peer, change: Change) -> Answer {
    let inner = inner.ok_or_else(|| not_allowed(""))?;
    let links = inner.link.clone();
    let from = FromDevice {
        id: id_text(peer.0),
        viewer: change.viewer.as_deref().and_then(code::clean_name),
        base_generation: change.base_generation,
        base_member: change.base_member,
        change: change.change.clone(),
        taken_back: false,
    };
    links.may_manage(&from).map_err(|e| e.to_rpc())?;
    let name = {
        let state = links.state();
        let device = state.book.get(peer);
        device.map(|device| device.called().to_owned())
    };
    let name = name.ok_or_else(|| not_allowed(""))?;
    let id = change.change;
    if id.is_empty() || id.len() > LONGEST_NAME {
        return Err(RpcError::new(
            ErrorCode::InvalidParams,
            "invalid change identifier",
        ));
    }
    {
        let mut changes = links.changes();
        if changes.get(peer.0, &id).is_some() {
            drop(changes);
            return links.stands(peer.0, &id);
        }
        changes.admit(peer.0).map_err(|minutes| {
            RpcError::new(
                ErrorCode::Forbidden,
                format!("too many changes; try again in {minutes} min"),
            )
            .with_reason(Reason::link_change_limit(minutes))
        })?;
        changes.begin(peer.0, &id, Now::Working);
    }
    // On its own: a change that began is made as a whole, also when the
    // connection it came over ends.
    let (method, params, making) = (change.method, change.params, id.clone());
    let making = tokio::spawn(async move {
        make(inner, peer, &making, &name, from, &method, params).await;
    });
    if making.await.is_err() {
        let error = RpcError::new(ErrorCode::Internal, "the change failed");
        links.over(peer.0, &id, Err(error));
    }
    links.stands(peer.0, &id)
}

async fn make(
    inner: Arc<Inner>,
    peer: Peer,
    change: &str,
    name: &str,
    from: FromDevice,
    method: &str,
    params: Value,
) {
    let links = inner.link.clone();
    let device = from.id.clone();
    let engine = Engine {
        inner: inner.clone(),
    };
    let result = rivulet_control::manage(&engine, name, from, method, params).await;
    let mut ctl = inner.control.lock().await;
    let waits = inner.needs_confirming(&mut ctl, &device, change);
    let value = match result {
        Ok(value) if waits => value,
        Ok(value) => {
            links.over(peer.0, change, Ok(value));
            return;
        }
        Err(error) => {
            // Part of it was made before the rest failed.
            if waits {
                let why = Reason::link_change_unconfirmed(links.called());
                let _ = engine.take_back(&mut ctl, &device, change, why).await;
            }
            links.over(peer.0, change, Err(error));
            return;
        }
    };
    links
        .changes()
        .set(peer.0, change, Now::Waiting(Instant::now(), value));
    drop(ctl);
    let weak = Arc::downgrade(&inner);
    tokio::spawn(wait(weak.clone(), peer.0, change.to_owned()));
    if peer.1 == LinkRole::Host {
        // Only this side can make a connection.
        tokio::spawn(call_again(weak, peer.0, change.to_owned()));
    }
}

/// Takes the change back unless it is confirmed in time.
async fn wait(weak: Weak<Inner>, device: DeviceId, change: String) {
    let Some(inner) = weak.upgrade() else { return };
    let (links, root) = (inner.link.clone(), inner.env.root.clone());
    drop(inner);
    let until = Instant::now() + CONFIRM;
    let mut wakes = links.wakes.subscribe();
    let why = loop {
        if !matches!(links.changes().get(device, &change), Some(Now::Waiting(..))) {
            return;
        }
        if links.level(device) < Level::Manage {
            break Reason::link_change_withdrawn();
        }
        tokio::select! {
            () = tokio::time::sleep_until(until) => {
                break Reason::link_change_unconfirmed(links.called());
            }
            // Also what it may do here changed, or it is not paired any more.
            _ = wakes.changed() => {}
            // The next kernel does it.
            () = root.cancelled() => return,
        }
    };
    for _ in 0..TRIES {
        let Some(inner) = weak.upgrade() else { return };
        let engine = Engine {
            inner: inner.clone(),
        };
        let mut ctl = inner.control.lock().await;
        match engine
            .take_back(&mut ctl, &id_text(device), &change, why.clone())
            .await
        {
            Ok(_) => return,
            Err(e) => inner.log(LogLevel::Error, || {
                format!("cannot take back a change that was not confirmed: {e}")
            }),
        }
        drop(ctl);
        drop(inner);
        tokio::time::sleep(APART).await;
    }
    if let Some(inner) = weak.upgrade() {
        let mut ctl = inner.control.lock().await;
        inner.give_up_change(&mut ctl, &id_text(device), &change);
    }
}

/// Connects to a host anew after a change it made here, for it to confirm.
async fn call_again(weak: Weak<Inner>, host: DeviceId, change: String) {
    let since = Instant::now();
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let links = &inner.link;
        if !matches!(links.changes().get(host, &change), Some(Now::Waiting(..))) {
            return;
        }
        if guest::anew(links, &Road::Engine(inner.clone()), host, since)
            .await
            .is_ok()
        {
            return;
        }
        drop(inner);
        tokio::time::sleep(AGAIN).await;
    }
}

/// The device says over `session` that it still gets through after a change
/// it made, and hears where the change stands. Over a connection from before
/// the change it only hears that.
pub(super) async fn confirmed(
    inner: Option<Arc<Inner>>,
    session: &Session,
    change: &str,
) -> Answer {
    let inner = inner.ok_or_else(|| not_allowed(""))?;
    let links = &inner.link;
    let device = session.peer.0;
    let now = links.changes().get(device, change).cloned();
    if let Some(Now::Waiting(since, value)) = now
        && session.since > since
    {
        let mut ctl = inner.control.lock().await;
        // Only now: managing can be turned off while it waits for the lock.
        if links.level(device) >= Level::Manage {
            let stays = inner.confirm_change(&mut ctl, &id_text(device), change);
            if stays.map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))? {
                links.over(device, change, Ok(value));
            }
        }
    }
    links.stands(device, change)
}

impl Engine {
    /// `link.change`: a change to make on a paired device. Answers once it is
    /// known to stay.
    pub(super) async fn change(&self, mut request: LinkChange) -> Result<Value, EngineError> {
        let links = &self.inner.link;
        let ways = links.find(&request.device)?;
        if request.params.is_null() {
            request.params = json!({});
        }
        // One this version does not know is for the other to judge.
        if let Ok(known) = Request::parse(&request.method, request.params.clone()) {
            let of = rivulet_control::manageable(&request.method, &known).map_err(link_error)?;
            if of == Manageable::Reads {
                return Err(EngineError::InvalidRequest(
                    "that changes nothing: ask with link.query".into(),
                ));
            }
        }
        let (session, _) = self.reach(&ways).await?;
        // It may have said so while it was called.
        let ways = links.find(&id_text(ways[0].id))?;
        let device = &ways[0];
        lets(links, device, Level::Manage)?;
        let requester = Requester::current();
        let id = code::Secret::random().text();
        let change = Change {
            change: id.clone(),
            method: request.method,
            params: request.params,
            base_generation: request.base_generation,
            base_member: request.base_member,
            viewer: requester.account.or(requester.actor),
        };
        let _confirming = Confirming::new(&self.inner, device.id);
        let known = match session.ask(Ask::Change(change)).await {
            Ok((value, _)) => match stands(value, device)? {
                Stands::Made { value } => return Ok(value),
                Stands::Waiting { within_ms } => Some(Duration::from_millis(within_ms)),
                _ => Some(CONFIRM),
            },
            Err(AskError::TooLarge) => {
                return Err(EngineError::InvalidRequest(
                    "the parameters are too large".into(),
                ));
            }
            // It may be in effect, and what broke the connection.
            Err(AskError::Lost) => None,
            Err(AskError::Refused(e)) => return Err(self.refused(device, e)),
        };
        drop(session);
        self.confirm(device, &id, known).await
    }

    /// Reaches the device anew and hears what became of the change. `known`
    /// tells that it is in effect, and how long it waits.
    async fn confirm(
        &self,
        device: &Device,
        change: &str,
        known: Option<Duration>,
    ) -> Result<Value, EngineError> {
        let links = &self.inner.link;
        let mut since = Instant::now();
        // Whatever the other says: it can say forever that the change waits.
        let end = since + CONFIRM * 3 + AFTER;
        let mut until = since + known.unwrap_or(CONFIRM).min(CONFIRM * 2);
        let mut arrived = known.is_some();
        let mut wakes = links.wakes.subscribe();
        loop {
            let ways = links.find(&id_text(device.id))?;
            let left = |way: &Device| way.left == Left::Unpaired;
            if ways.iter().all(left) {
                return Err(absent(links, &ways, Left::Lost));
            }
            // What became of it can be heard over any connection.
            let newer = (Instant::now() < until).then_some(since);
            let session = self.again(&ways, newer).await;
            let answer = match session {
                Some(session) => {
                    let change = change.to_owned();
                    session.ask(Ask::Confirm { change }).await
                }
                None => Err(AskError::Lost),
            };
            match answer {
                Ok((value, _)) => match stands(value, device)? {
                    Stands::Made { value } => return Ok(value),
                    Stands::Waiting { within_ms } => {
                        arrived = true;
                        let within = Duration::from_millis(within_ms).min(CONFIRM * 2);
                        until = Instant::now() + within;
                        // It says so over one begun before that.
                        since = Instant::now();
                    }
                    Stands::Working {} | Stands::Unknown => arrived = true,
                },
                Err(AskError::Refused(e)) if e.code == ErrorCode::NotFound as i32 => {
                    return Err(if arrived {
                        unknown(device)
                    } else {
                        // Lost on its way: it was not made.
                        absent(links, &ways, Left::Lost)
                    });
                }
                Err(AskError::Refused(e)) if e.code != ErrorCode::Internal as i32 => {
                    return Err(self.refused(device, e));
                }
                Err(_) => {}
            }
            if Instant::now() > end.min(until + AFTER) {
                return Err(unknown(device));
            }
            tokio::select! {
                () = tokio::time::sleep(AGAIN) => {}
                // Also a device that calls this one is there.
                _ = wakes.changed() => {}
            }
        }
    }

    /// A connection to the device begun after `newer`, if it is given: made
    /// anew where this side can, or else the one there is.
    async fn again(&self, ways: &[Device], newer: Option<Instant>) -> Option<Arc<Session>> {
        let links = &self.inner.link;
        let there = || ways.iter().find_map(|way| links.session(way.peer()));
        let fresh = |session: &Arc<Session>| newer.is_none_or(|newer| session.since > newer);
        if let Some(session) = there().filter(fresh) {
            return Some(session);
        }
        let host = ways.iter().find(|way| way.role == LinkRole::Host);
        if let Some(host) = host {
            let road = Road::Engine(self.inner.clone());
            let newer = newer.unwrap_or_else(Instant::now);
            if let Ok(session) = guest::anew(links, &road, host.id, newer).await {
                self.look_over(&session);
                return Some(session);
            }
        }
        there()
    }

    /// A device said no, which can be news about what it lets this one do.
    fn refused(&self, device: &super::store::Device, error: RpcError) -> EngineError {
        let links = &self.inner.link;
        let (name, platform) = (device.called().to_owned(), platform_name(device.platform));
        match error.reason_code {
            Some(ReasonCode::LinkAccessOff) => {
                links.lets(device.id, Level::Off.into());
                access_off(links, device)
            }
            Some(ReasonCode::LinkManageOff) => {
                links.lets(device.id, Level::Look.into());
                manage_off(name, platform, links.called())
            }
            // It does not know the question.
            None if error.code == ErrorCode::Unsupported as i32 => {
                let lets = Lets {
                    manages: None,
                    ..device.said()
                };
                links.lets(device.id, lets);
                link_error(miss(Miss::Version, &name))
            }
            _ => link_error(error),
        }
    }
}

fn unknown(device: &Device) -> EngineError {
    let name = device.called().to_owned();
    fail(
        ErrorCode::Unreachable,
        format!("the connection to '{name}' broke: whether the change is in effect is not known"),
        Reason::link_change_unknown(name),
    )
}

fn stands(value: Value, device: &Device) -> Result<Stands, EngineError> {
    serde_json::from_value(value).map_err(|_| link_error(miss(Miss::Version, device.called())))
}

/// Shows on the device that a change made there is being confirmed.
struct Confirming(Arc<Inner>, DeviceId);
impl Confirming {
    fn new(inner: &Arc<Inner>, device: DeviceId) -> Self {
        *inner.link.state().confirming.entry(device).or_default() += 1;
        inner.links_changed();
        Self(inner.clone(), device)
    }
}
impl Drop for Confirming {
    fn drop(&mut self) {
        {
            let mut state = self.0.link.state();
            if let Some(count) = state.confirming.get_mut(&self.1) {
                *count -= 1;
                if *count == 0 {
                    state.confirming.remove(&self.1);
                }
            }
        }
        self.0.links_changed();
    }
}

#[cfg(test)]
mod tests;
