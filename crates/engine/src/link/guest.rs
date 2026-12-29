//! The side that dials: pairing with a scanned code, and following a
//! configuration of a host.
use super::{
    Links, Miss,
    access::GuestSide,
    code::{self, Code, Places},
    fail,
    follow::{self, Check, Fetched, Trouble},
    host::in_tailnet,
    link_error, miss, platform,
    store::{Device, Left, Level},
    wire::{self, Ask, AskError, Card, End, FIRST, Farewell, Message, Offer, Session},
};
use crate::{
    Engine, EngineError,
    engine::{ControlGuard, Inner},
    layers::{Edit, FileLayer, now_ms},
    network::NetworkChange,
    snapshot::Role,
};
use rivulet_control::{
    ErrorCode, Event, ReasonCode, RpcError,
    types::{
        FollowStart, FollowState, FollowStatus, HistorySource, LinkJoin, LinkPath, LinkProfile,
        LinkRole, LinkedDevice, ProfileSelection,
    },
};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    compat,
    component::{BoxFuture, Dialer},
    flow::{FlowContext, Network},
    generation::Generation,
    reason::Reason,
    tag::Tag,
};
use rivulet_tls::{
    TlsStream,
    device::{DeviceError, DeviceId, DeviceKey},
};
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::Instant,
};

/// The host's own network answers within this, or not at all.
const LAN_PATIENCE: Duration = Duration::from_secs(4);
/// A tailnet may have to find a path first.
const TAILNET_PATIENCE: Duration = Duration::from_secs(12);
/// The way through it is taken when the host's own network has not answered
/// by then.
pub(super) const LAN_FIRST: Duration = Duration::from_secs(1);
/// Between checks nothing else causes.
const PERIOD: Duration = Duration::from_secs(30 * 60);
/// The same on a computer, which has the battery for it.
const COMPUTER: Duration = Duration::from_secs(5 * 60);
/// A host that was not reached is tried again after these: a tailnet may take
/// a while to be up on a new network.
const SOON: [Duration; 2] = [Duration::from_secs(15), Duration::from_secs(60)];
/// A network that just changed settles first.
const SETTLE: Duration = Duration::from_secs(2);

pub(super) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
type Stream = TlsStream<Box<dyn Io>>;

/// How this device opens connections of its own: around its tunnel and the
/// user's rules.
pub(super) enum Road {
    Engine(Arc<Inner>),
    /// No kernel runs, so there is no tunnel to stay out of.
    System,
}

impl Road {
    async fn lan(&self, to: SocketAddr) -> Option<Box<dyn Io>> {
        match self {
            Self::System => {
                let stream = tokio::net::TcpStream::connect(to).await.ok()?;
                let _ = stream.set_nodelay(true);
                Some(Box::new(stream))
            }
            Self::Engine(inner) => {
                let dialer = inner.snapshot.load().base_dialer.clone();
                connect(dialer.as_ref(), &inner.env.pool, to).await
            }
        }
    }

    /// The ways into the tailnets this device is in: the Tailscale endpoints
    /// that run here, and the interfaces of another Tailscale client.
    fn tailnets(&self) -> Vec<Arc<dyn Dialer>> {
        let Self::Engine(inner) = self else {
            return Vec::new();
        };
        let found = inner.found_addresses();
        let mut interfaces: Vec<_> = found
            .iter()
            .filter(|(ip, _)| in_tailnet(*ip))
            .filter_map(|(ip, _)| rivulet_transport::interface_of(*ip))
            .collect();
        interfaces.sort_unstable();
        interfaces.dedup();
        let interfaces = interfaces.into_iter();
        inner
            .snapshot
            .load()
            .components
            .values()
            .filter(|instance| instance.protocol == crate::control::TAILSCALE)
            .filter_map(|instance| match &instance.role {
                Role::Endpoint(endpoint) => Some(endpoint.clone() as Arc<dyn Dialer>),
                _ => None,
            })
            .chain(interfaces.map(|interface| inner.env.interface_dialer(interface)))
            .collect()
    }
}

async fn connect(
    dialer: &(impl Dialer + ?Sized),
    pool: &BufPool,
    to: SocketAddr,
) -> Option<Box<dyn Io>> {
    let target = Target::Socket(to);
    let ctx = FlowContext::new(
        Network::Tcp,
        Tag::new("link").expect("static tag"),
        SocketAddr::from(([0, 0, 0, 0], 0)),
        target.clone(),
        Generation(0),
    );
    let stream = dialer.connect(&ctx, &target).await.ok()?;
    Some(Box::new(compat::into_tokio(stream, pool.clone())))
}

/// Whether a name on the local network may stand for this address: a name
/// server that makes up answers does not know the host.
fn local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_private(),
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

/// The addresses a place stands for.
async fn resolve(place: &str, port: u16) -> Vec<SocketAddr> {
    if let Ok(ip) = place.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    let found = tokio::time::timeout(LAN_PATIENCE, crate::os::addresses(place, port)).await;
    let found = found.ok().and_then(Result::ok).unwrap_or_default();
    let found = found.into_iter().filter(|to| local(to.ip()));
    found.take(4).collect()
}

type Way<'a> = BoxFuture<'a, Result<(Stream, LinkPath), Miss>>;

/// One host to dial, and as whom.
struct Dial<'a> {
    road: &'a Road,
    key: &'a DeviceKey,
    host: DeviceId,
    port: u16,
    protocol: &'static [u8],
}

impl Dial<'_> {
    async fn handshake(&self, stream: Option<Box<dyn Io>>) -> Result<Stream, Miss> {
        let stream = stream.ok_or(Miss::Unreachable)?;
        self.key
            .connect(stream, self.host, self.protocol)
            .await
            .map_err(|e| match e {
                DeviceError::Identity => Miss::Identity,
                DeviceError::Protocol => Miss::Version,
                // Whoever refuses before it proved its key is not known to
                // be the host; the host refuses after.
                DeviceError::Refused | DeviceError::Tls(_) => Miss::Unreachable,
            })
    }

    async fn lan(&self, place: &str) -> Result<Stream, Miss> {
        let mut last = Miss::Unreachable;
        for to in resolve(place, self.port).await {
            let attempt = async { self.handshake(self.road.lan(to).await).await };
            match tokio::time::timeout(LAN_PATIENCE, attempt).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(miss)) => last = miss,
                Err(_) => {}
            }
        }
        Err(last)
    }

    async fn tailnet(&self, dialer: Arc<dyn Dialer>, to: IpAddr) -> Result<Stream, Miss> {
        let Road::Engine(inner) = self.road else {
            return Err(Miss::Unreachable);
        };
        let to = SocketAddr::new(to, self.port);
        let attempt = async {
            self.handshake(connect(dialer.as_ref(), &inner.env.pool, to).await)
                .await
        };
        tokio::time::timeout(TAILNET_PATIENCE, attempt)
            .await
            .unwrap_or(Err(Miss::Unreachable))
    }
}

/// Dials every place and keeps the first where the host proves its key; its
/// own network a little before its tailnet.
async fn dial(
    road: &Road,
    key: &DeviceKey,
    host: DeviceId,
    places: &Places,
    protocol: &'static [u8],
) -> Result<(Stream, LinkPath), Miss> {
    let dial = Dial {
        road,
        key,
        host,
        port: places.port,
        protocol,
    };
    let mut worst = Miss::Unreachable;
    let mut ways: Vec<Way<'_>> = Vec::new();
    let dial = &dial;
    for place in &places.lan {
        ways.push(Box::pin(async move {
            Ok((dial.lan(place).await?, LinkPath::Lan))
        }));
    }
    let wait = if ways.is_empty() {
        Duration::ZERO
    } else {
        LAN_FIRST
    };
    for dialer in road.tailnets() {
        for ip in places.tailnet.iter().filter_map(|place| place.parse().ok()) {
            let dialer = dialer.clone();
            ways.push(Box::pin(async move {
                tokio::time::sleep(wait).await;
                Ok((dial.tailnet(dialer, ip).await?, LinkPath::Tailnet))
            }));
        }
    }
    first(ways, &mut worst).await.ok_or(worst)
}

/// Runs all at once; the first that succeeds. `worst` keeps what says the
/// most about why none did.
async fn first(ways: Vec<Way<'_>>, worst: &mut Miss) -> Option<(Stream, LinkPath)> {
    use futures_util::StreamExt;
    let mut ways: futures_util::stream::FuturesUnordered<_> = ways.into_iter().collect();
    while let Some(result) = ways.next().await {
        match result {
            Ok(found) => return Some(found),
            Err(miss) => {
                if *worst == Miss::Unreachable {
                    *worst = miss;
                }
            }
        }
    }
    None
}

fn own_card(name: String) -> Card {
    Card {
        name,
        platform: platform(),
        places: None,
    }
}

/// Whether a profile here follows the device that made a pairing code.
pub(super) fn follows_code(
    code: &str,
    followed: &[(String, rivulet_config::follow::Source)],
) -> bool {
    let host = Code::parse(code).map(|code| code::id_text(code.key));
    followed
        .iter()
        .any(|(_, source)| Some(&source.device) == host.as_ref())
}

/// Pairs with the host that shows the code, and asks what it has to follow.
pub(super) async fn join(
    links: &Links,
    road: &Road,
    request: LinkJoin,
) -> Result<(LinkedDevice, Vec<Offer>), EngineError> {
    let invalid = || {
        fail(
            ErrorCode::InvalidParams,
            "this is not a Rivulet pairing code",
            Reason::link_code_invalid(),
        )
    };
    let code = Code::parse(&request.code).ok_or_else(invalid)?;
    let key = links.own_key()?;
    if code.key == key.id() {
        return Err(invalid());
    }
    let unreachable = |why| link_error(miss(why, &code.name));
    let (mut stream, via) = dial(road, &key, code.key, &code.places, wire::PAIR)
        .await
        .map_err(|why| match why {
            Miss::Version => fail(
                ErrorCode::InvalidParams,
                "the pairing code has expired",
                Reason::link_code_expired(),
            ),
            why => unreachable(why),
        })?;
    let own_name = request.name.as_deref().and_then(code::clean_name);
    let card = own_card(own_name.clone().unwrap_or_else(|| links.called()));
    let ask = Message::Pair {
        secret: code.secret.text(),
        card,
        follow: request.follow,
    };
    let exchange = async {
        wire::write(&mut stream, &ask, &[]).await?;
        tokio::time::timeout(wire::PATIENCE, wire::read(&mut stream, FIRST)).await?
    };
    let answer = exchange
        .await
        .map_err(|_| unreachable(Miss::Unreachable))?
        .0;
    let host = match answer {
        Message::Welcome { card, .. } => card,
        Message::Refused { error } => return Err(link_error(error)),
        _ => return Err(unreachable(Miss::Version)),
    };
    let name = code::clean_name(&host.name).unwrap_or_else(|| code.name.clone());
    let device = Device {
        paired_at_ms: now_ms(),
        last_seen_ms: Some(now_ms()),
        via: Some(via),
        places: Some(host.places.map_or(code.places, Places::checked)),
        ..Device::new(code.key, LinkRole::Host, name, host.platform)
    };
    links.change(|book| {
        book.add(device.clone());
        if own_name.is_some() {
            book.own_name = own_name;
        }
    })?;
    let offers = if request.follow {
        profiles(links, road, &device).await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let device = links
        .device((code.key, LinkRole::Host))
        .ok_or_else(|| EngineError::NotFound("paired device".into()))?;
    Ok((device, offers))
}

/// What a host has to follow.
pub(super) async fn profiles(
    links: &Links,
    road: &Road,
    device: &Device,
) -> Result<Vec<Offer>, EngineError> {
    let failed = |why| link_error(miss(why, device.called()));
    let answer = errand(links, road, device.id, None, |session| async move {
        session.ask(Ask::Profiles {}).await
    })
    .await
    .map_err(failed)?;
    let (offers, _) = answer.map_err(|e| match e {
        AskError::Lost | AskError::TooLarge => failed(Miss::Unreachable),
        AskError::Refused(error) => link_error(refusal(links, device.called(), error)),
    })?;
    let mut offers: Vec<Offer> =
        serde_json::from_value(offers).map_err(|_| failed(Miss::Version))?;
    offers.retain(|offer| rivulet_config::valid_profile_name(&offer.name));
    Ok(offers)
}

/// What a host said, in this device's words where it is about the two.
fn refusal(links: &Links, host: &str, error: RpcError) -> RpcError {
    if error.reason_code == Some(ReasonCode::FollowNotAllowed) {
        not_allowed(host, &links.called())
    } else {
        error
    }
}

/// `host` does not let the device it calls `guest` follow it.
pub(super) fn not_allowed(host: &str, guest: &str) -> RpcError {
    RpcError::new(
        ErrorCode::Forbidden,
        format!("'{host}' does not let this device follow it; allow it there"),
    )
    .with_reason(Reason::follow_not_allowed(host.into(), guest.into()))
}

/// A connection to a host, for one errand.
pub(super) struct Visit<'a> {
    links: &'a Links,
    pub session: Arc<Session>,
    /// It was there already and stays.
    kept: bool,
    ended: Option<tokio::task::JoinHandle<()>>,
    /// Its turn among the errands to this host ([`Links::dialing`]).
    _turn: Option<tokio::sync::OwnedMutexGuard<()>>,
}
impl Visit<'_> {
    /// Ends a connection made for this, unless something else needs it by
    /// now.
    pub async fn done(self) {
        if self.kept {
            return;
        }
        self.links.let_go(self.session.peer).await;
        if self.session.closed.is_cancelled()
            && let Some(ended) = self.ended
        {
            let _ = ended.await;
        }
    }
}

/// Connects to a host, or uses the connection there is. `follows` is the
/// host's profile this is about; without one the host hears what this device
/// follows of it, as far as that is known.
pub(super) async fn visit<'a>(
    links: &'a Links,
    road: &Road,
    host: DeviceId,
    follows: Option<String>,
) -> Result<Visit<'a>, Miss> {
    let there = || {
        links.session((host, LinkRole::Host)).map(|session| Visit {
            links,
            session,
            kept: true,
            ended: None,
            _turn: None,
        })
    };
    if let Some(visit) = there() {
        return Ok(visit);
    }
    let asked = Instant::now();
    let turns = {
        let mut dialing = links.dialing.lock().unwrap();
        dialing.entry(host).or_default().clone()
    };
    let turn = turns.lock_owned().await;
    if let Some(visit) = there() {
        return Ok(visit);
    }
    // Whoever called it meanwhile heard as much as this would.
    let missed = links.state().missed.get(&host).copied();
    if let Some((_, why)) = missed.filter(|(at, _)| *at >= asked) {
        return Err(why);
    }
    let result = open(links, road, host, follows).await.map(|visit| Visit {
        _turn: Some(turn),
        ..visit
    });
    match &result {
        Err(Miss::Removed) => {
            links.left((host, LinkRole::Host), Left::Unpaired, 0);
            if let Road::Engine(inner) = road {
                inner.pairing_changed().await;
            }
        }
        Err(_) => links.missed(host),
        Ok(_) => {}
    }
    if let Err(why) = &result {
        links.state().missed.insert(host, (Instant::now(), *why));
    }
    result
}

/// A connection to a host begun after `newer`: the one there is, or one that
/// takes its place once it works.
pub(super) async fn anew(
    links: &Links,
    road: &Road,
    host: DeviceId,
    newer: Instant,
) -> Result<Arc<Session>, Miss> {
    let there = || {
        let session = links.session((host, LinkRole::Host));
        session.filter(|session| session.since > newer)
    };
    let turns = {
        let mut dialing = links.dialing.lock().unwrap();
        dialing.entry(host).or_default().clone()
    };
    let _turn = turns.lock().await;
    if let Some(session) = there() {
        return Ok(session);
    }
    let visit = open(links, road, host, None).await?;
    Ok(visit.session)
}

/// Calls the hosts there is no connection to, to learn how they stand: one
/// that removed this device could not say so.
pub(super) async fn survey(links: &Links, road: &Road) {
    if links.away().is_some() || links.retired.load(Ordering::Relaxed) {
        return;
    }
    let hosts: Vec<_> = {
        let state = links.state();
        let hosts = state.book.devices.iter();
        hosts
            .filter(|device| device.role == LinkRole::Host && device.left != Left::Unpaired)
            .map(Device::peer)
            .collect()
    };
    let calls = hosts
        .into_iter()
        .filter(|host| links.session(*host).is_none())
        .map(|(host, _)| async move {
            if let Ok(visit) = visit(links, road, host, None).await {
                visit.done().await;
            }
        });
    futures_util::future::join_all(calls).await;
}

/// Connects to a host for what `run` does there.
async fn errand<T, E, F: Future<Output = Result<T, E>>>(
    links: &Links,
    road: &Road,
    host: DeviceId,
    follows: Option<&str>,
    run: impl Fn(Arc<Session>) -> F,
) -> Result<Result<T, E>, Miss> {
    loop {
        let visit = visit(links, road, host, follows.map(str::to_owned)).await?;
        let result = run(visit.session.clone()).await;
        // The connection there was may end at any time for reasons of its
        // own, such as nobody being let look any more.
        let again = result.is_err() && visit.kept && visit.session.closed.is_cancelled();
        visit.done().await;
        if !again {
            return Ok(result);
        }
    }
}

/// Asks a host for a profile, which says to it that this device follows it.
async fn fetch(
    links: &Links,
    road: &Road,
    device: DeviceId,
    host: &str,
    profile: &str,
    have: Option<&str>,
    dir: &std::path::Path,
) -> Result<Result<(String, Fetched), Trouble>, Miss> {
    let fetched = errand(links, road, device, Some(profile), |session| async move {
        follow::fetch(&session, host, profile, have, dir).await
    })
    .await?;
    if let Ok((name, _)) = &fetched {
        links.told(device, name);
    }
    Ok(fetched.map_err(|trouble| match trouble.state {
        FollowState::NotAllowed => Trouble {
            problem: super::problem_of(not_allowed(host, &links.called())),
            ..trouble
        },
        _ => trouble,
    }))
}

async fn open<'a>(
    links: &'a Links,
    road: &Road,
    host: DeviceId,
    follows: Option<String>,
) -> Result<Visit<'a>, Miss> {
    let key = links.own_key().map_err(|_| Miss::Unreachable)?;
    let peer = (host, LinkRole::Host);
    let (places, name) = {
        let state = links.state();
        let known = state.book.get(peer);
        // It said so: whoever answers there now does not know this device.
        let device = known
            .filter(|device| device.left != Left::Unpaired)
            .ok_or(Miss::Removed)?;
        let places = device.places.clone().ok_or(Miss::Unreachable)?;
        (places, state.book.called())
    };
    let since = Instant::now();
    let (stream, via) = dial(road, &key, host, &places, wire::LINK).await?;
    let (session, mut reader) = Session::new(peer, stream, since);
    let follows = match (follows, road) {
        (None, Road::Engine(inner)) => inner.follows(host).await,
        (follows, _) => follows,
    };
    let level = links.level(host);
    session.allow(level);
    let hello = Message::Hello {
        card: own_card(name),
        via,
        follows: follows.clone(),
        lets: level.into(),
    };
    // Being refused shows only in reading, even if writing fails by then.
    let _ = session.send(&hello, &[]).await;
    let welcome = tokio::time::timeout(wire::PATIENCE, wire::read(&mut reader, FIRST)).await;
    let (card, lets) = match welcome {
        Ok(Ok((Message::Welcome { card, lets }, _))) => (card, lets),
        Ok(Ok(_)) => return Err(Miss::Version),
        Ok(Err(e)) if rivulet_tls::device::refused(&e) => return Err(Miss::Removed),
        _ => return Err(Miss::Unreachable),
    };
    let known = links.change(|book| {
        book.met(host, code::clean_name(&card.name), card.platform);
        for way in book.ways(host) {
            way.says(lets);
        }
        let device = book.get_mut(peer)?;
        if let Some(places) = card.places {
            device.places = Some(places.checked());
        }
        device.via = Some(via);
        device.leave(Left::Idle);
        device.last_seen_ms = Some(now_ms());
        device.told = follows.or(device.told.take());
        Some(())
    });
    match known {
        Ok(Some(())) => {}
        Ok(None) => return Err(Miss::Removed),
        Err(_) => return Err(Miss::Unreachable),
    }
    if let Some(before) = links.connected_now(&session) {
        before.closed.cancel();
    }
    let running = session.clone();
    let inner = match road {
        Road::Engine(inner) => Arc::downgrade(inner),
        Road::System => Weak::new(),
    };
    let ended = tokio::spawn(async move {
        let side = Arc::new(GuestSide(inner.clone()));
        let end = running.run(reader, side).await;
        if let Some(inner) = inner.upgrade() {
            inner.link.ended(&running, end);
            inner.pairing_changed().await;
            // One that was to stay is made again, unless this side ended it.
            if end != End::Here && inner.link.stays(peer) {
                let links = inner.link.clone();
                drop(inner);
                tokio::time::sleep(SETTLE).await;
                links.due.store(true, Ordering::Relaxed);
                links.guest.notify_one();
            }
        }
    });
    Ok(Visit {
        links,
        session,
        kept: false,
        ended: Some(ended),
        _turn: None,
    })
}

/// Tells a device just removed, if it can be reached: it may still have a
/// connection, or listen.
pub(super) fn part(inner: Arc<Inner>, ways: Vec<Device>) {
    tokio::spawn(async move {
        let links = &inner.link;
        for way in &ways {
            let session = links.state().sessions.remove(&way.peer());
            let told = match session {
                Some(session) => session.leave(Farewell::Unpaired).await,
                None => false,
            };
            if !told {
                tell_removed(links, &Road::Engine(inner.clone()), way).await;
            }
        }
        inner.links_changed();
    });
}

/// Tells a host that it was removed here, if it can be reached now.
pub(super) async fn tell_removed(links: &Links, road: &Road, device: &Device) {
    if device.role != LinkRole::Host {
        return;
    }
    let (Some(places), Ok(key)) = (&device.places, links.own_key()) else {
        return;
    };
    let Ok((mut stream, via)) = dial(road, &key, device.id, places, wire::LINK).await else {
        return;
    };
    let name = links.called();
    let hello = Message::Hello {
        card: own_card(name),
        via,
        follows: None,
        lets: Level::Off.into(),
    };
    let why = Farewell::Unpaired;
    let _ = wire::write(&mut stream, &hello, &[]).await;
    let _ = tokio::time::timeout(wire::PATIENCE, wire::read(&mut stream, FIRST)).await;
    let _ = wire::write(&mut stream, &Message::Bye { why }, &[]).await;
}

/// Checks what is followed when something suggests a new version, and
/// otherwise now and then.
pub(super) async fn run(weak: Weak<Inner>) {
    let Some(inner) = weak.upgrade() else { return };
    let links = inner.link.clone();
    let root = inner.env.root.clone();
    let mut network = inner.env.network.announced.subscribe();
    drop(inner);
    let mut next = Instant::now() + SETTLE;
    let mut missed = 0;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(next) => links.due.store(true, Ordering::Relaxed),
            () = links.guest.notified() => {}
            change = network.recv() => match change {
                Ok(NetworkChange::Interface | NetworkChange::Address | NetworkChange::Resumed)
                | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // A connection from before may never say that it is dead.
                    links.hang_up();
                    links.back();
                    next = Instant::now() + SETTLE;
                    missed = 0;
                    continue;
                }
                Err(_) => return,
            },
            () = root.cancelled() => return,
        }
        let Some(inner) = weak.upgrade() else { return };
        if inner.is_retired() {
            next = Instant::now() + PERIOD;
            continue;
        }
        if links.due.swap(false, Ordering::Relaxed) {
            let period = if links.phone { PERIOD } else { COMPUTER };
            let mut pause = period;
            let followed = inner.follow_status().await;
            let host = followed.as_ref().map(|status| &status.source.device);
            links.hold(host.and_then(|id| code::parse_id(id))).await;
            if followed.is_some() {
                let status = check(&inner).await;
                if status.is_ok_and(|status| status.state == FollowState::Unreachable) {
                    pause = SOON.get(missed).copied().unwrap_or(period);
                    missed += 1;
                } else {
                    missed = 0;
                }
            } else {
                inner.link_sweep().await;
            }
            next = Instant::now() + pause;
        }
    }
}

impl Inner {
    /// How following goes for the profile in use.
    pub(crate) async fn follow_status(&self) -> Option<FollowStatus> {
        let ctl = self.control.lock().await;
        self.link.follow_status(&ctl.layers)
    }

    /// Publishes what a change of the pairings, or their connections, means
    /// for them and for what is followed.
    pub(crate) async fn pairing_changed(&self) {
        self.links_changed();
        self.follow_changed(&self.control.lock().await.layers);
    }

    /// The profile of `host` this device follows, the one in use before
    /// others; empty for none, and nothing where that cannot be told.
    async fn follows(&self, host: DeviceId) -> Option<String> {
        let host = code::id_text(host);
        // The one in use comes last.
        let sources = self.followed_sources().await.ok()?;
        let of_host = sources.into_iter().rfind(|source| source.device == host);
        Some(of_host.map(|source| source.profile).unwrap_or_default())
    }

    /// What a host was not told yet of what this device follows of it, as
    /// it is now. One that was never told anything believes the right thing.
    async fn untold(&self, host: DeviceId) -> Option<String> {
        let told = {
            let state = self.link.state();
            let device = state.book.get((host, LinkRole::Host))?;
            if device.left == Left::Unpaired {
                return None;
            }
            device.told.clone()?
        };
        self.follows(host).await.filter(|follows| *follows != told)
    }

    /// Tells the hosts that believe something else what is followed of them.
    async fn tell_followed(self: &Arc<Self>) {
        let hosts: Vec<_> = {
            let state = self.link.state();
            let devices = state.book.devices.iter();
            devices
                .filter(|device| device.role == LinkRole::Host)
                .map(|device| device.id)
                .collect()
        };
        for host in hosts {
            if self.untold(host).await.is_none() {
                continue;
            }
            let inner = self.clone();
            tokio::spawn(async move {
                let (links, road) = (&inner.link, Road::Engine(inner.clone()));
                // Not between asking for a profile and having it here.
                let _one = links.following.lock().await;
                loop {
                    // A connection made for it says it at once.
                    let Ok(visit) = visit(links, &road, host, None).await else {
                        return;
                    };
                    let mut said = true;
                    // It may change again before it is said, or while it is.
                    while said && let Some(profile) = inner.untold(host).await {
                        let say = Message::Follows {
                            profile: profile.clone(),
                        };
                        said = visit.session.send(&say, &[]).await.is_ok();
                        if said {
                            links.told(host, &profile);
                        }
                    }
                    // The connection there was may just have ended.
                    let again = !said && visit.kept;
                    visit.done().await;
                    if !again {
                        break;
                    }
                }
                inner.links_changed();
            });
        }
    }

    /// Publishes how following goes, if that changed.
    pub(crate) fn follow_changed(&self, layers: &crate::layers::Layers) {
        let status = self.link.follow_status(layers);
        // When it was checked last changes all the time.
        let timeless = |status: &Option<FollowStatus>| {
            status.clone().map(|status| FollowStatus {
                checked_at_ms: None,
                ..status
            })
        };
        let changed = {
            let mut published = self.link.published.lock().unwrap();
            let changed = timeless(&published.1) != timeless(&status);
            published.1.clone_from(&status);
            changed
        };
        if let Some(status) = status.filter(|_| changed) {
            self.publish(Event::FollowChanged(Box::new(status)));
        }
    }
}

fn nothing_followed() -> EngineError {
    EngineError::NotFound("the configuration in use follows no other device".into())
}

/// Asks the host for a newer version of the profile in use and puts it into
/// effect. That it cannot be had or used is in the answer.
pub(super) async fn check(inner: &Arc<Inner>) -> Result<FollowStatus, EngineError> {
    let links = &inner.link;
    let _one = links.following.lock().await;
    let entry = inner
        .control
        .lock()
        .await
        .layers
        .file
        .follow
        .clone()
        .ok_or_else(nothing_followed)?;
    let source = entry.source().clone();
    let have = entry.saved.as_ref().map(|saved| saved.version.id.clone());
    let mut check = Check::default();
    let mut changed = None;
    match links.source(&source.device) {
        None => check.state = Some(FollowState::Unpaired),
        Some(device) => {
            let host = device.called().to_owned();
            let fetched = async {
                let road = Road::Engine(inner.clone());
                let (host, profile) = (&host, &source.profile);
                let (have, dir) = (have.as_deref(), links.store.dir());
                fetch(links, &road, device.id, host, profile, have, dir)
                    .await
                    .map_err(|why| Trouble {
                        state: match why {
                            Miss::Removed => FollowState::Unpaired,
                            _ => FollowState::Unreachable,
                        },
                        problem: super::problem(&why, host),
                    })?
            }
            .await;
            inner.links_changed();
            match fetched {
                Ok((name, fetched)) => {
                    check.state = Some(FollowState::Current);
                    check.at_ms = Some(now_ms());
                    let renamed = (name != source.profile).then_some(name);
                    match fetched {
                        Fetched::New(saved) => changed = Some((saved, renamed)),
                        Fetched::Same => {
                            if let (Some(saved), Some(_)) = (&entry.saved, &renamed) {
                                changed = Some((saved.clone(), renamed));
                            }
                        }
                    }
                }
                Err(trouble) => {
                    if !matches!(
                        trouble.state,
                        FollowState::Unreachable | FollowState::Unpaired
                    ) {
                        check.at_ms = Some(now_ms());
                    }
                    check.state = Some(trouble.state);
                    check.problem = Some(trouble.problem);
                }
            }
            check.at_ms = check.at_ms.or(entry.check.at_ms);
            if changed.is_none()
                && check.state == Some(FollowState::Unreachable)
                && entry.check.state == Some(FollowState::Refused)
            {
                // What is known to be refused still is.
                check.refused.clone_from(&entry.check.refused);
            }
            if let Some((saved, renamed)) = changed.take()
                && let Err(error) = inner
                    .accept(&source, saved.clone(), renamed, check.clone(), &host)
                    .await
            {
                let error = match &error {
                    EngineError::Invalid(diagnostics) => follow::first(diagnostics),
                    error => error.to_string(),
                };
                check.state = Some(FollowState::Refused);
                check.problem = Some(follow::invalid(error));
                check.refused = Some(saved.version.clone());
            }
        }
    }
    let mut ctl = inner.control.lock().await;
    if let Some(entry) = &mut ctl.layers.file.follow
        && entry.source().device == source.device
    {
        entry.check = check;
        if !inner.is_retired()
            && let Err(e) = entry.save_check()
        {
            inner.log(rivulet_control::types::LogLevel::Warn, || {
                format!("cannot save how following goes: {e}")
            });
        }
    }
    inner.follow_changed(&ctl.layers);
    let status = inner.link.follow_status(&ctl.layers);
    drop(ctl);
    inner.link_sweep().await;
    status.ok_or_else(nothing_followed)
}

impl Inner {
    /// Puts a version that arrived into effect, unless the profile in use
    /// follows something else by now.
    async fn accept(
        &self,
        source: &rivulet_config::follow::Source,
        saved: Arc<follow::Saved>,
        renamed: Option<String>,
        check: Check,
        host: &str,
    ) -> Result<(), EngineError> {
        let mut ctl = self.control.lock().await;
        let entry = ctl
            .layers
            .file
            .follow
            .clone()
            .filter(|entry| entry.source() == source)
            .ok_or_else(nothing_followed)?;
        let mut file = ctl.layers.file.clone();
        let mut entry = entry.with(saved, check);
        let mut write = None;
        if let (Some(name), Some(text)) = (renamed, file.text.clone()) {
            // The host calls it something else now: so does the file here.
            let place = [("/follow/profile".to_owned(), name)].into();
            let text =
                rivulet_config::follow::with_files(&text, &place).map_err(EngineError::Invalid)?;
            let device = entry.local.device().to_string();
            let local =
                rivulet_config::parse_config_with_device(&text, &device, &self.env.registry)
                    .map_err(EngineError::Invalid)?;
            entry.local = Arc::new(local);
            file = FileLayer::from_text(entry.local.clone(), &text);
            write = Some(text);
        }
        let file = file.with_follow(entry, &self.env.registry)?;
        let current = self.snapshot.load_full();
        let proposal = self
            .propose(&ctl, &current, Edit::Followed(file, write))
            .await?;
        self.preview_proposal(&ctl, &current, &proposal, current.base_dir.as_deref())
            .await?;
        self.commit(
            &mut ctl,
            proposal,
            current.base_dir.clone(),
            None,
            Some(host.to_owned()).into(),
            HistorySource::FollowUpdate,
        )
        .await?;
        Ok(())
    }

    /// Deletes kept versions nothing follows any more, and tells the hosts
    /// that nothing does.
    pub(crate) async fn link_sweep(self: &Arc<Self>) {
        if self.is_retired() {
            return;
        }
        let state_dir = &self.env.options.state_dir;
        if follow::any(state_dir)
            && let Ok(sources) = self.followed_sources().await
        {
            let in_use = self.control.lock().await.layers.file.follow.clone();
            let in_use = in_use.and_then(|entry| entry.saved);
            follow::sweep(state_dir, &sources, in_use.as_deref(), |message| {
                self.log(rivulet_control::types::LogLevel::Warn, || message)
            });
        }
        self.tell_followed().await;
    }
}

impl Engine {
    /// The host's profiles, with the ones here that follow them.
    pub(super) fn offered(
        &self,
        host: &str,
        offers: Vec<Offer>,
    ) -> Result<Vec<LinkProfile>, EngineError> {
        let followed = self.followed_profiles()?;
        Ok(list(host, offers, &followed))
    }

    /// Downloads a host's profile, checks it here and adds it.
    pub(super) async fn follow_start(
        &self,
        request: FollowStart,
        guard: ControlGuard,
    ) -> Result<FollowStatus, EngineError> {
        let inner = &self.inner;
        let links = &inner.link;
        let device = links.find_host(&request.device)?;
        let name = local_name(&request, &device);
        self.profile_destination(&name).await?;
        {
            let _one = links.following.lock().await;
            let road = Road::Engine(inner.clone());
            let started = start(links, &road, &device, &request.profile).await;
            inner.links_changed();
            let started = started?;
            started.keep(links)?;
            let added = self.add_followed(&name, &started.text, guard).await;
            // The host believes that it is followed now.
            inner.link_sweep().await;
            added?;
        }
        if request.select {
            let selection = ProfileSelection {
                name: name.clone(),
                actor: rivulet_control::Requester::current().actor,
                account: rivulet_control::Requester::current().account,
            };
            if let Err(error) = self.switch_profile(selection, guard).await {
                let _ = self.delete_profile(&name).await;
                return Err(error);
            }
            return inner.follow_status().await.ok_or_else(nothing_followed);
        }
        let entry = self.followed_entry(&name).await?;
        Ok(entry.status(&name, Some(&device)))
    }

    /// Makes a profile that follows an ordinary one with the content it has.
    pub(super) async fn follow_stop(
        &self,
        name: &str,
        guard: ControlGuard,
    ) -> Result<(), EngineError> {
        let _one = self.inner.link.following.lock().await;
        self.unfollow(name, guard).await?;
        self.inner.link_sweep().await;
        // A connection held for it is not needed any more.
        self.inner.link.due.store(true, Ordering::Relaxed);
        self.inner.link.guest.notify_one();
        Ok(())
    }
}

/// `link.profiles`' answer.
pub(super) fn list(
    host: &str,
    offers: Vec<Offer>,
    followed: &[(String, rivulet_config::follow::Source)],
) -> Vec<LinkProfile> {
    offers
        .into_iter()
        .map(|offer| LinkProfile {
            followed_by: followed
                .iter()
                .find(|(_, source)| source.device == host && source.profile == offer.name)
                .map(|(name, _)| name.clone()),
            name: offer.name,
            current: offer.current,
            modified_at_ms: offer.modified_at_ms,
        })
        .collect()
}

/// What a followed profile is called here: as there, but for a startup
/// profile without a name, which is called the same on every device.
pub(super) fn local_name(request: &FollowStart, device: &Device) -> String {
    match &request.name {
        Some(name) => name.clone(),
        None if request.profile == crate::profiles::DEFAULT => device
            .called()
            .replace(['/', '\\', ':'], " ")
            .trim_start_matches('.')
            .trim()
            .to_owned(),
        None => request.profile.clone(),
    }
}

/// A profile to follow, downloaded.
pub(super) struct Started {
    source: rivulet_config::follow::Source,
    saved: Arc<follow::Saved>,
    /// The file of the new profile.
    pub text: String,
}
impl Started {
    pub fn keep(&self, links: &Links) -> Result<(), EngineError> {
        let check = Check {
            state: Some(FollowState::Current),
            at_ms: Some(now_ms()),
            ..Check::default()
        };
        follow::write_disk(
            links.store.dir(),
            &self.source,
            Some(self.saved.clone()),
            check,
        )?;
        Ok(())
    }
}

pub(super) async fn start(
    links: &Links,
    road: &Road,
    device: &Device,
    profile: &str,
) -> Result<Started, EngineError> {
    if !rivulet_config::valid_profile_name(profile) {
        return Err(EngineError::InvalidRequest("invalid profile name".into()));
    }
    let host = device.called();
    let dir = links.store.dir();
    let fetched = fetch(links, road, device.id, host, profile, None, dir)
        .await
        .map_err(|why| link_error(miss(why, host)))?;
    let (name, fetched) = fetched.map_err(|trouble| {
        let error = RpcError::new(
            match trouble.state {
                FollowState::Unreachable => ErrorCode::Unreachable,
                FollowState::Gone => ErrorCode::NotFound,
                FollowState::NotAllowed => ErrorCode::Forbidden,
                _ => ErrorCode::InvalidConfig,
            },
            trouble.problem.error,
        );
        link_error(match trouble.problem.details {
            Some(reason) => error.with_reason(reason),
            None => error,
        })
    })?;
    let Fetched::New(saved) = fetched else {
        return Err(link_error(miss(Miss::Version, host)));
    };
    let source = rivulet_config::follow::Source {
        device: code::id_text(device.id),
        profile: name,
    };
    let text = serde_json::json!({
        "follow": {"device": source.device, "profile": source.profile},
    });
    let mut text = serde_json::to_string_pretty(&text).expect("profile JSON");
    text.push('\n');
    Ok(Started {
        source,
        saved,
        text,
    })
}

/// A version this device cannot use, as `follow.start` refuses it.
pub(super) fn unusable(error: EngineError) -> EngineError {
    let text = match &error {
        EngineError::Invalid(diagnostics) => follow::first(diagnostics),
        EngineError::Link(_) => return error,
        error => error.to_string(),
    };
    let problem = follow::invalid(text);
    let answer = RpcError::new(ErrorCode::InvalidConfig, problem.error);
    link_error(match problem.details {
        Some(reason) => answer.with_reason(reason),
        None => answer,
    })
}

#[cfg(test)]
mod tests {
    use super::{super::Leave, *};
    use crate::{EngineOptions, Registry};
    use rivulet_control::{Handler, methods::Request};
    use serde_json::{Value, json};

    async fn engine(dir: &tempfile::TempDir) -> Engine {
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        let file = dir.path().join("rivulet.jsonc");
        std::fs::write(&file, r#"{"final": "direct"}"#).unwrap();
        options.config_file = Some(file);
        Engine::start_from_file(Registry::new(), options)
            .await
            .unwrap()
    }
    async fn call(engine: &Engine, method: &str, params: Value) -> Value {
        let request = Request::parse(method, params).unwrap();
        let reply = engine.handle(request).await.unwrap();
        reply.encode(method).unwrap()
    }

    /// What is told while following begins would arrive in any order.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_host_is_told_between_changes_of_what_is_followed() {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let (host, guest) = (engine(&dirs[0]).await, engine(&dirs[1]).await);
        let code = host.inner.pair(None).await.unwrap().code;
        let join = json!({"code": code, "follow": true});
        let device = call(&guest, "link.join", join).await["device"]["id"].clone();
        let start = json!({"device": device, "profile": "默认", "name": "there"});
        call(&guest, "follow.start", start).await;
        let follows = || host.inner.link.status().devices[0].follows.clone();
        assert_eq!(follows().as_deref(), Some("默认"));

        let changing = guest.inner.link.following.lock().await;
        call(&guest, "profile.delete", json!({"name": "there"})).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(follows().as_deref(), Some("默认"));
        drop(changing);
        let told = async {
            while follows().is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), told)
            .await
            .expect("the host hears");
        host.shutdown();
        guest.shutdown();
    }

    /// What is said over a connection that is just ending is said again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_host_is_told_though_the_connection_ends() {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let (host, guest) = (engine(&dirs[0]).await, engine(&dirs[1]).await);
        let code = host.inner.pair(None).await.unwrap().code;
        let join = json!({"code": code, "follow": true});
        let device = call(&guest, "link.join", join).await["device"]["id"].clone();
        let start = json!({"device": device, "profile": "默认", "name": "there"});
        call(&guest, "follow.start", start).await;
        let links = guest.inner.link.clone();
        let id = links.state().book.devices[0].id;
        let road = Road::Engine(guest.inner.clone());
        // An errand's connection, which nobody else makes a new one of.
        let errand = visit(&links, &road, id, None).await.ok().unwrap();
        let session = errand.session.clone();
        drop(errand);

        let changing = links.following.lock().await;
        call(&guest, "profile.delete", json!({"name": "there"})).await;
        // It has the connection, but not yet what to say.
        let control = guest.inner.control.lock().await;
        drop(changing);
        tokio::time::sleep(Duration::from_millis(300)).await;
        session.leave(Farewell::Idle).await;
        drop(control);
        let told = async {
            while host.inner.link.status().devices[0].follows.is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), told)
            .await
            .expect("the host hears");
        host.shutdown();
        guest.shutdown();
    }

    /// The host may be looking over the connection an errand made: ending it
    /// would tell the host that it may not look any more.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_errand_leaves_its_connection_to_a_host_that_may_look() {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let (host, guest) = (engine(&dirs[0]).await, engine(&dirs[1]).await);
        let code = host.inner.pair(None).await.unwrap().code;
        call(&guest, "link.join", json!({"code": code})).await;
        let links = guest.inner.link.clone();
        let id = links.state().book.devices[0].id;
        let road = Road::Engine(guest.inner.clone());
        // Allowed after the errand said hello, and nobody else connects.
        let errand = visit(&links, &road, id, None).await.ok().unwrap();
        let device = code::id_text(id);
        links.allowed(&device, Leave::Look, true).unwrap();
        errand.done().await;
        assert!(links.session((id, LinkRole::Host)).is_some(), "it stays");
        let looks = async {
            while !host.inner.link.status().devices[0].lets_look {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), looks)
            .await
            .expect("the host hears that it may look");

        // One that was being made while the system went to sleep does not stay,
        // and says why.
        links.leave(Farewell::Asleep).await;
        let errand = visit(&links, &road, id, None).await.ok().unwrap();
        // The host can ask a question before the errand ends.
        errand.session.view();
        errand.done().await;
        assert!(links.session((id, LinkRole::Host)).is_none(), "asleep");
        let asleep = async {
            while host.inner.link.state().book.devices[0].left != Left::Asleep {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), asleep)
            .await
            .expect("the host hears that it sleeps");

        links.back();
        links.allowed(&device, Leave::Look, false).unwrap();
        let errand = visit(&links, &road, id, None).await.ok().unwrap();
        errand.done().await;
        assert!(
            links.session((id, LinkRole::Host)).is_none(),
            "nobody may look"
        );
        host.shutdown();
        guest.shutdown();
    }

    /// A host may ask as soon as this device is there, before it said so.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn being_asked_at_once_does_not_end_the_connection() {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let (host, guest) = (engine(&dirs[0]).await, engine(&dirs[1]).await);
        let code = host.inner.pair(None).await.unwrap().code;
        let join = json!({"code": code, "follow": true});
        let device = call(&guest, "link.join", join).await["device"]["id"].clone();
        let links = host.inner.link.clone();
        let id = links.state().book.devices[0].id;
        // The host gets no further than knowing that the device is there.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (held, holds) = tokio::sync::oneshot::channel();
        let (holding, runtime) = (links.clone(), tokio::runtime::Handle::current());
        let holder = std::thread::spawn(move || {
            let _published = holding.published.lock().unwrap();
            held.send(()).unwrap();
            // This blocks a worker of the runtime, maybe the one that would
            // have kept its time: something to do makes another take over.
            let pause = Duration::from_millis(20);
            while wait.recv_timeout(pause) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                runtime.spawn(async {});
            }
        });
        holds.await.unwrap();
        call(&guest, "link.allow", json!({"device": device})).await;
        let there = async {
            let guest = (id, LinkRole::Guest);
            let lets_look = || links.state().book.devices[0].lets_look;
            while links.session(guest).is_none() || !lets_look() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), there)
            .await
            .expect("a connection");
        let query = json!({"device": code::id_text(id), "method": "daemon.info"});
        let query = Request::parse("link.query", query).unwrap();
        let asking = {
            let inner = host.inner.clone();
            tokio::spawn(async move { Engine { inner }.handle(query).await.map(|_| ()) })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(go);
        holder.join().unwrap();
        asking.await.unwrap().expect("an answer");
        host.shutdown();
        guest.shutdown();
    }
}
