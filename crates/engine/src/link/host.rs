//! The side that listens: pairing with a code, and what paired guests ask.
use super::{
    CODE_REMEMBERED, CODE_TTL_S, Links, Pairing, WRONG_TRIES, code,
    code::{Code, Secret},
    fail,
    follow::{LARGEST_FILE, first, hex, too_large},
    id_text,
    store::{Device, Left, Lets, MOST_DEVICES},
    wire::{
        self, Answer, Ask, CHUNK, Card, End, Export, ExportFile, FIRST, Farewell, LONGEST_TEXT,
        Message, Offer, Session, Side,
    },
};
use crate::{EngineError, engine::Inner, layers::now_ms, profiles::Exported};
use rivulet_control::{
    ErrorCode, RpcError,
    types::{LinkCode, LinkListener, LinkPairingState, LinkProblem, LinkRole},
};
use rivulet_core::{cancel::CancellationToken, component::BoxFuture, reason::Reason};
use rivulet_tls::{
    TlsStream,
    device::{DeviceAcceptor, DeviceId},
};
use rivulet_transport::Listener;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener as StdListener},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{net::TcpStream, sync::Semaphore, time::Instant};

/// Tried first, so that a firewall rule for it can hold.
const USUAL_PORT: u16 = 27843;
/// A client has this long to prove who it is.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// Clients that have not yet, in total and from one address.
const STRANGERS: usize = 32;
const STRANGERS_FROM_ONE: usize = 8;
/// Pause before listening is tried again.
const AGAIN: Duration = Duration::from_secs(5);

/// Whether other devices could reach this address of an interface.
pub(super) fn reachable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_broadcast()
        }
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or(
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_unicast_link_local()
                && !ip.is_multicast(),
            |ip| reachable(ip.into()),
        ),
    }
}

/// Tailscale's ranges.
pub(super) fn in_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64,
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Which of this device's addresses others are told, those in tailnets and
/// the rest, the ones of the default route first. Addresses of tunnels and
/// of networks within this device, marked in `found`, lead nobody here,
/// unless the tunnel is a tailnet's.
pub(super) fn told_places(
    found: &[(IpAddr, bool)],
    default: &[Ipv4Addr],
) -> (Vec<IpAddr>, Vec<IpAddr>) {
    let first = |ip: &IpAddr| matches!(ip, IpAddr::V4(ip) if default.contains(ip));
    let mut all: Vec<_> = found
        .iter()
        .filter(|(ip, inner)| reachable(*ip) && (!inner || in_tailnet(*ip)))
        .map(|(ip, _)| (!first(ip), ip.is_ipv6(), *ip))
        .collect();
    all.sort_unstable();
    all.dedup();
    let all = all.into_iter().map(|(_, _, ip)| ip);
    all.partition(|ip| in_tailnet(*ip))
}

impl Links {
    /// Whether to listen now. If not, no code made from here on names the
    /// port that is about to close.
    fn wanted(&self) -> bool {
        let mut state = self.state();
        let wanted = !self.phone
            && (state
                .book
                .devices
                .iter()
                .any(|device| device.role == LinkRole::Guest)
                || state.pairing.as_ref().is_some_and(Pairing::answered)
                || state.parted.is_some_and(|until| until > Instant::now()));
        if !wanted {
            state.listener = None;
        }
        wanted
    }

    /// Whether the port can still be another one: no guest knows it.
    fn port_free(&self) -> bool {
        let state = self.state();
        waiting(state.pairing.as_ref())
            || !state
                .book
                .devices
                .iter()
                .any(|device| device.role == LinkRole::Guest)
    }

    fn listening(&self, listener: Option<LinkListener>) {
        self.state().listener = listener;
    }
}

fn waiting(pairing: Option<&Pairing>) -> bool {
    pairing.is_some_and(|p| p.now() == LinkPairingState::Waiting)
}

/// Listens on `port` for both families; IPv6 where there is any.
fn bind(port: u16) -> io::Result<(u16, Vec<Arc<Listener>>)> {
    let v4 = StdListener::bind((Ipv4Addr::UNSPECIFIED, port))?;
    let port = v4.local_addr()?.port();
    let at = |ip: IpAddr| SocketAddr::new(ip, port);
    let mut all = vec![Listener::from_bound(at(Ipv4Addr::UNSPECIFIED.into()), v4)?];
    let v6 = || {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV6, Type::STREAM, None)?;
        socket.set_only_v6(true)?;
        #[cfg(unix)]
        socket.set_reuse_address(true)?;
        socket.bind(&at(Ipv6Addr::UNSPECIFIED.into()).into())?;
        socket.listen(128)?;
        Listener::from_bound(at(Ipv6Addr::UNSPECIFIED.into()), socket.into())
    };
    if let Ok(v6) = v6() {
        all.push(v6);
    }
    Ok((port, all))
}

/// Has the system's firewall let devices in at `port`, and nowhere else.
async fn open(inner: &Arc<Inner>, port: Option<u16>) {
    let engine = inner.clone();
    let opened = tokio::task::spawn_blocking(move || {
        let running = || !engine.env.root.is_cancelled();
        engine.env.network.open_port(port, running)
    });
    // One without a firewall to ask turns nobody away either.
    if let Ok(Err(e)) = opened.await {
        inner.log(rivulet_control::types::LogLevel::Warn, || {
            format!("cannot let paired devices through the firewall: {e}")
        });
    }
}

/// Listens whenever that is wanted, and again after whatever ends it.
pub(super) async fn run(weak: Weak<Inner>) {
    let Some(links) = weak.upgrade().map(|inner| inner.link.clone()) else {
        return;
    };
    let mut failing = 0u32;
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let root = inner.env.root.clone();
        if root.is_cancelled() {
            return;
        }
        // A process that took over needs the port.
        if !links.wanted() || inner.is_retired() {
            open(&inner, None).await;
            links.listening(None);
            inner.links_changed();
            drop(inner);
            tokio::select! {
                () = links.host.notified() => {}
                () = root.cancelled() => return,
            }
            continue;
        }
        let saved = links.state().book.port;
        let free = links.port_free();
        // The process before this one may be about to let go of the port.
        let others = free && (saved.is_none() || failing >= 3);
        let bound = saved
            .map_or_else(|| Err(io::ErrorKind::NotFound.into()), bind)
            .or_else(|e| if others { bind(USUAL_PORT) } else { Err(e) })
            .or_else(|e| if others { bind(0) } else { Err(e) });
        let wake = match bound {
            Err(e) => {
                failing += 1;
                let port = saved.unwrap_or(USUAL_PORT);
                links.listening(Some(LinkListener {
                    port: None,
                    problem: Some(LinkProblem {
                        error: format!("cannot listen on port {port}: {e}"),
                        details: Some(Reason::link_cannot_listen(port)),
                    }),
                }));
                inner.links_changed();
                drop(inner);
                AGAIN
            }
            Ok((port, listeners)) => {
                failing = 0;
                if saved != Some(port) {
                    let _ = links.change(|book| book.port = Some(port));
                }
                open(&inner, Some(port)).await;
                links.listening(Some(LinkListener {
                    port: Some(port),
                    problem: None,
                }));
                inner.links_changed();
                drop(inner);
                serve(&weak, &links, &listeners, &root).await;
                links.listening(None);
                Duration::ZERO
            }
        };
        tokio::select! {
            () = tokio::time::sleep(wake) => {}
            () = links.host.notified() => {}
            () = root.cancelled() => return,
        }
    }
}

/// Accepts until listening is not wanted any more or a socket died.
async fn serve(
    weak: &Weak<Inner>,
    links: &Arc<Links>,
    listeners: &[Arc<Listener>],
    root: &CancellationToken,
) {
    let Ok(key) = links.own_key() else { return };
    let admit = {
        let links = Arc::downgrade(links);
        Arc::new(move |protocol: &[u8], id: Option<DeviceId>| {
            links.upgrade().map(|links| links.admits(protocol, id))
        })
    };
    let Ok(acceptor) = DeviceAcceptor::new(&key, &[wire::LINK, wire::PAIR], admit) else {
        return;
    };
    let door = Arc::new(Door {
        slots: Arc::new(Semaphore::new(STRANGERS)),
        from: Mutex::default(),
    });
    let stop = root.child_token();
    let accept = |listener: Arc<Listener>| {
        let (acceptor, door, stop, weak) =
            (acceptor.clone(), door.clone(), stop.clone(), weak.clone());
        async move {
            let failed = stop.clone();
            let handle = |stream, peer: SocketAddr| {
                if let Some(guest) = Door::enter(&door, peer.ip()) {
                    tokio::spawn(greet(weak.clone(), acceptor.clone(), stream, guest));
                }
            };
            let _ = listener
                .accept_loop_observed(&stop, || failed.cancel(), handle)
                .await;
            stop.cancel();
        }
    };
    let watch = async {
        while !stop.is_cancelled() {
            // A code that expires tells nobody, nor does the end of being
            // there for who was removed.
            let next = {
                let state = links.state();
                let code = match &state.pairing {
                    Some(p) if p.state == LinkPairingState::Waiting => Some(p.until),
                    Some(p) if p.answered() => Some(p.until + CODE_REMEMBERED),
                    _ => None,
                };
                let now = Instant::now();
                let parted = state.parted.filter(|until| *until > now);
                let next = code.into_iter().chain(parted).min();
                next.unwrap_or(now + Duration::from_secs(3600))
            };
            tokio::select! {
                () = links.host.notified() => {}
                () = tokio::time::sleep_until(next) => {
                    if let Some(p) = &mut links.state().pairing {
                        p.state = p.now();
                    }
                }
                () = stop.cancelled() => return,
            }
            let Some(inner) = weak.upgrade() else { break };
            inner.links_changed();
            if !links.wanted() || inner.is_retired() {
                break;
            }
        }
        stop.cancel();
    };
    let second = listeners.get(1).cloned();
    tokio::join!(accept(listeners[0].clone()), watch, async {
        if let Some(second) = second {
            accept(second).await;
        }
    });
    for listener in listeners {
        listener.close();
    }
}

/// Counts the clients that have not proven who they are.
struct Door {
    slots: Arc<Semaphore>,
    from: Mutex<HashMap<IpAddr, usize>>,
}
/// One of them.
struct Stranger {
    door: Arc<Door>,
    from: IpAddr,
    _slot: tokio::sync::OwnedSemaphorePermit,
}
impl Door {
    fn enter(door: &Arc<Self>, ip: IpAddr) -> Option<Stranger> {
        // An IPv6 host has a whole prefix to call from.
        let from = match ip.to_canonical() {
            IpAddr::V6(ip) => {
                let mut segments = ip.segments();
                segments[4..].fill(0);
                IpAddr::V6(segments.into())
            }
            ip => ip,
        };
        let slot = door.slots.clone().try_acquire_owned().ok()?;
        let mut all = door.from.lock().unwrap();
        let count = all.entry(from).or_default();
        if *count >= STRANGERS_FROM_ONE {
            return None;
        }
        *count += 1;
        Some(Stranger {
            door: door.clone(),
            from,
            _slot: slot,
        })
    }
}
impl Drop for Stranger {
    fn drop(&mut self) {
        let mut all = self.door.from.lock().unwrap();
        if let Some(count) = all.get_mut(&self.from) {
            *count -= 1;
            if *count == 0 {
                all.remove(&self.from);
            }
        }
    }
}

type Stream = TlsStream<TcpStream>;

async fn greet(weak: Weak<Inner>, acceptor: DeviceAcceptor, stream: TcpStream, guest: Stranger) {
    let since = Instant::now();
    let first = async {
        let (mut stream, id) = acceptor.accept(stream).await.ok()?;
        let (message, _) = wire::read(&mut stream, FIRST).await.ok()?;
        Some((stream, id, message))
    };
    let Ok(Some((stream, id, message))) = tokio::time::timeout(HANDSHAKE, first).await else {
        return;
    };
    let Some(inner) = weak.upgrade() else { return };
    let pairing = stream.alpn() == Some(wire::PAIR);
    match message {
        Message::Pair {
            secret,
            card,
            follow,
        } if pairing => {
            let _ = inner.pair_with(stream, id, &secret, card, follow).await;
        }
        Message::Hello {
            card,
            via,
            follows,
            lets,
        } if !pairing => {
            drop(guest);
            let session = Hello {
                card,
                via,
                follows,
                lets,
                since,
            };
            inner.welcome(stream, id, session).await;
        }
        _ => {}
    }
}

struct Hello {
    card: Card,
    via: rivulet_control::types::LinkPath,
    follows: Option<String>,
    lets: Lets,
    /// When it connected.
    since: Instant,
}

impl Inner {
    /// Makes a pairing code, once there is something to connect to.
    pub(super) async fn pair(&self, ttl_s: Option<u32>) -> Result<LinkCode, EngineError> {
        let links = &self.link;
        if links.phone {
            return Err(EngineError::Unsupported(
                "a phone scans a pairing code, it does not show one".into(),
            ));
        }
        let ttl = ttl_s.unwrap_or(CODE_TTL_S);
        if !(30..=600).contains(&ttl) {
            return Err(EngineError::InvalidRequest(
                "ttl_s must be between 30 and 600".into(),
            ));
        }
        let key = links.own_key()?;
        if links.state().book.devices.len() >= MOST_DEVICES {
            return Err(EngineError::InvalidRequest(format!(
                "{MOST_DEVICES} devices are paired already; remove one first"
            )));
        }
        let ttl = Duration::from_secs(ttl.into());
        let secret = Secret::random();
        let expires_ms = now_ms() + ttl.as_millis() as u64;
        links.state().pairing = Some(Pairing {
            secret: secret.clone(),
            state: LinkPairingState::Waiting,
            until: Instant::now() + ttl,
            expires_ms,
            wrong: 0,
            device: None,
            follow: false,
        });
        links.host.notify_one();
        let deadline = Instant::now() + AGAIN * 5;
        let places = loop {
            if let Some(places) = self.places() {
                break places;
            }
            let problem = links.state().listener.clone().and_then(|l| l.problem);
            if Instant::now() > deadline {
                links.state().pairing = None;
                links.host.notify_one();
                let port = links.state().book.port.unwrap_or(USUAL_PORT);
                return Err(fail(
                    ErrorCode::Unsupported,
                    problem.map_or_else(|| "cannot listen".into(), |p| p.error),
                    Reason::link_cannot_listen(port),
                ));
            }
            // The listener tries again right away while someone waits.
            if problem.is_some() {
                links.host.notify_one();
                tokio::time::sleep(Duration::from_millis(500)).await;
            } else {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        self.links_changed();
        let code = Code {
            key: key.id(),
            secret,
            places,
            name: links.called(),
        };
        Ok(LinkCode {
            code: code.text(),
            expires_ms,
        })
    }

    /// A device showed a pairing code's secret.
    async fn pair_with(
        &self,
        mut stream: Stream,
        id: DeviceId,
        secret: &str,
        card: Card,
        follow: bool,
    ) -> io::Result<()> {
        use tokio::io::AsyncWriteExt;
        let refusal = |message: &str, reason| {
            Err(RpcError::new(ErrorCode::InvalidParams, message).with_reason(reason))
        };
        let verdict = {
            let mut state = self.link.state();
            let known = state.book.get((id, LinkRole::Guest)).is_some();
            match &mut state.pairing {
                Some(pairing) => match pairing.now() {
                    LinkPairingState::Waiting if pairing.secret.is(secret) => {
                        pairing.state = LinkPairingState::Paired;
                        Ok(())
                    }
                    LinkPairingState::Waiting => {
                        pairing.wrong += 1;
                        if pairing.wrong >= WRONG_TRIES {
                            pairing.state = LinkPairingState::Locked;
                        }
                        refusal("the pairing code is wrong", Reason::link_code_refused())
                    }
                    // Again from the same device: the answer did not reach it. One
                    // removed since needs a new code.
                    LinkPairingState::Paired
                        if known && pairing.device == Some(id) && pairing.secret.is(secret) =>
                    {
                        Ok(())
                    }
                    LinkPairingState::Paired => {
                        refusal("the pairing code has been used", Reason::link_code_used())
                    }
                    LinkPairingState::Locked => refusal(
                        "the pairing code was withdrawn after wrong ones",
                        Reason::link_code_refused(),
                    ),
                    LinkPairingState::Expired => {
                        refusal("the pairing code has expired", Reason::link_code_expired())
                    }
                },
                None => refusal("the pairing code has expired", Reason::link_code_expired()),
            }
        };
        let name = code::clean_name(&card.name).unwrap_or_else(|| id_text(id)[..8].to_owned());
        let verdict = verdict.and_then(|()| {
            let device = Device {
                paired_at_ms: now_ms(),
                last_seen_ms: Some(now_ms()),
                // Said with the code that whoever sits here gave out for it.
                may_follow: Some(follow),
                ..Device::new(id, LinkRole::Guest, name.clone(), card.platform)
            };
            self.link.change(|book| book.add(device)).map_err(|e| {
                RpcError::new(ErrorCode::Internal, format!("cannot save the pairing: {e}"))
            })
        });
        if verdict.is_ok() {
            if let Some(pairing) = &mut self.link.state().pairing
                && pairing.secret.is(secret)
            {
                (pairing.device, pairing.follow) = (Some(id), follow);
            }
            self.note(|| format!("paired with '{name}'"));
        }
        self.links_changed();
        let answer = match verdict {
            Ok(()) => Message::Welcome {
                card: self.card(),
                lets: self.link.level(id).into(),
            },
            Err(error) => Message::Refused { error },
        };
        wire::write(&mut stream, &answer, &[]).await?;
        stream.shutdown().await
    }

    /// A paired device connected.
    async fn welcome(self: &Arc<Self>, stream: Stream, id: DeviceId, hello: Hello) {
        let links = self.link.clone();
        let peer = (id, LinkRole::Guest);
        let (session, reader) = Session::new(peer, stream, hello.since);
        let known = links.change(|book| {
            book.met(id, code::clean_name(&hello.card.name), hello.card.platform);
            for way in book.ways(id) {
                way.says(hello.lets);
            }
            let device = book.get_mut(peer)?;
            device.via = Some(hello.via);
            if let Some(name) = hello.follows {
                device.follow(name);
            }
            device.last_seen_ms = Some(now_ms());
            Some(())
        });
        // Removed since the handshake, or not to be recorded.
        if !matches!(known, Ok(Some(()))) {
            return;
        }
        // It can be asked as soon as it is known, but is welcomed before.
        let mut first = session.first().await;
        // Removed just now.
        if links.state().book.get(peer).is_none() {
            return;
        }
        let level = links.level(id);
        session.allow(level);
        if let Some(before) = links.connected_now(&session) {
            before.closed.cancel();
        }
        if links.away().is_some() {
            // It called while this device was saying goodbye. Not a word: it
            // knows why nobody is here.
            links.ended(&session, End::Here);
            return;
        }
        self.links_changed();
        let card = self.card();
        let side = Arc::new(HostSide {
            inner: Arc::downgrade(self),
            offered: Mutex::default(),
        });
        let lets = level.into();
        let welcomed = wire::write(&mut *first, &Message::Welcome { card, lets }, &[]).await;
        drop(first);
        let end = if welcomed.is_ok() {
            session.run(reader, side).await
        } else {
            End::Lost
        };
        if end != End::Here || links.session(peer).is_none() {
            links.ended(&session, end);
        }
        self.links_changed();
    }
}

/// What the end of a connection says about where the device is.
pub(super) fn left(end: End) -> Left {
    match end {
        End::Bye(Farewell::Idle) => Left::Idle,
        End::Bye(Farewell::Asleep) => Left::Asleep,
        End::Bye(Farewell::Stopped) => Left::Stopped,
        End::Bye(Farewell::Unpaired) | End::Refused => Left::Unpaired,
        End::Lost => Left::Lost,
        // This side ended it.
        End::Here => Left::Idle,
    }
}

/// What a guest is told on one connection.
struct HostSide {
    inner: Weak<Inner>,
    /// The files of the last configuration sent: only these can be asked for.
    offered: Mutex<Offered>,
}
#[derive(Default)]
struct Offered {
    files: HashMap<String, PathBuf>,
    /// The one being sent.
    open: Option<(String, Arc<Vec<u8>>)>,
}

impl Side for HostSide {
    fn answer<'a>(&'a self, session: &'a Session, ask: Ask) -> BoxFuture<'a, Answer> {
        Box::pin(async move {
            let gone = || RpcError::new(ErrorCode::Internal, "stopping");
            let inner = self.inner.upgrade().ok_or_else(gone)?;
            // Removed, and not gone yet.
            let device = inner.link.state().book.get(session.peer).cloned();
            let device = device.ok_or_else(gone)?;
            // Asked each time: it can be taken back between two pieces of a
            // file.
            if matches!(
                ask,
                Ask::Profiles {} | Ask::Follow { .. } | Ask::File { .. }
            ) && !device.follows_here()
            {
                return Err(super::guest::not_allowed(
                    &inner.link.called(),
                    device.called(),
                ));
            }
            let json = |value: serde_json::Result<_>| {
                value.map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))
            };
            match ask {
                Ask::Profiles {} => {
                    let offers = inner.offers(session.peer.0).await.map_err(|e| e.to_rpc())?;
                    Ok((json(serde_json::to_value(offers))?, Vec::new()))
                }
                Ask::Follow {
                    config_format,
                    profile,
                    have,
                } => {
                    if config_format < rivulet_config::structure::PROFILE_FORMAT {
                        return Err(RpcError::new(
                            ErrorCode::Unsupported,
                            "this profile requires a newer version, update Rivulet to follow it",
                        )
                        .with_reason(Reason::link_version(inner.link.called())));
                    }
                    let (export, text, files) = inner
                        .export(&profile, have.as_deref(), session.peer.0)
                        .await?;
                    let _ = inner.link.change(|book| {
                        if let Some(device) = book.get_mut(session.peer) {
                            device.follows = Some(export.profile.clone());
                        }
                    });
                    inner.links_changed();
                    *self.offered.lock().unwrap() = Offered { files, open: None };
                    Ok((json(serde_json::to_value(export))?, text.into_bytes()))
                }
                Ask::File { sha256, offset } => {
                    let bytes = self.piece(&sha256, offset).await?;
                    Ok((serde_json::Value::Null, bytes))
                }
                Ask::Query {
                    method,
                    params,
                    viewer,
                } => super::access::show(Some(inner), session.peer, &method, params, viewer).await,
                Ask::Watch(watch) => super::watch::told(Some(inner), session, watch).await,
                Ask::Change(change) => super::manage::made(Some(inner), session.peer, change).await,
                Ask::Confirm { change } => {
                    super::manage::confirmed(Some(inner), session, &change).await
                }
                Ask::Unknown => Err(RpcError::new(ErrorCode::Unsupported, "unknown request")),
            }
        })
    }

    fn told(&self, session: &Arc<Session>, message: Message) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        match message {
            Message::Access { lets } => inner.link.lets(session.peer.0, lets),
            Message::Unwatch { feed } => {
                return inner.link.feeds.end(session.peer.0, feed);
            }
            Message::Follows { profile } => {
                let _ = inner.link.change(|book| {
                    if let Some(device) = book.get_mut(session.peer) {
                        device.follow(profile);
                    }
                });
            }
            _ => return,
        }
        inner.links_changed();
    }
}

impl HostSide {
    async fn piece(&self, sha256: &str, offset: u64) -> Result<Vec<u8>, RpcError> {
        let unknown = || RpcError::new(ErrorCode::NotFound, "no such file");
        let (path, open) = {
            let offered = self.offered.lock().unwrap();
            let path = offered.files.get(sha256).cloned().ok_or_else(unknown)?;
            let open = offered.open.clone().filter(|(name, _)| name == sha256);
            (path, open)
        };
        let content = match open {
            Some((_, content)) => content,
            None => {
                let content = read(&path).await.map_err(|_| unknown())?;
                if hex(&rivulet_tls::crypto::sha256(&[&content])) != sha256 {
                    return Err(unknown());
                }
                let content = Arc::new(content);
                self.offered.lock().unwrap().open = Some((sha256.into(), content.clone()));
                content
            }
        };
        let start = usize::try_from(offset).map_err(|_| unknown())?;
        let rest = content.get(start..).ok_or_else(unknown)?;
        let piece = rest[..rest.len().min(CHUNK)].to_vec();
        if rest.len() <= CHUNK {
            self.offered.lock().unwrap().open = None;
        }
        Ok(piece)
    }
}

/// Reads a regular file of at most [`LARGEST_FILE`]; `None` says larger.
async fn read(path: &std::path::Path) -> io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await?;
    let meta = file.metadata().await?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(LARGEST_FILE + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > LARGEST_FILE {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

impl Inner {
    /// The configurations here for `guest` to follow. One that follows the
    /// guest itself is the guest's own.
    async fn offers(&self, guest: DeviceId) -> Result<Vec<Offer>, EngineError> {
        let rows = self.profile_rows().await?;
        let guest = id_text(guest);
        let anchor = self.env.options.config_file.as_deref();
        let followed = match anchor {
            Some(anchor) => crate::profiles::followed(anchor, &self.env.registry)?,
            None => Vec::new(),
        };
        let own = |name: &str| {
            let mut followed = followed.iter();
            followed.any(|(follower, source)| follower == name && source.device == guest)
        };
        Ok(rows
            .into_iter()
            .filter(|(name, ..)| !own(name))
            .map(|(name, current, modified_at_ms)| Offer {
                name,
                current,
                modified_at_ms,
            })
            .collect())
    }

    /// A configuration as a guest gets it: its file, or what its file
    /// amounts to when the routing comes from elsewhere, without temporary
    /// modifications and without anything of the device settings.
    async fn export(
        &self,
        profile: &str,
        have: Option<&str>,
        guest: DeviceId,
    ) -> Result<(Export, String, HashMap<String, PathBuf>), RpcError> {
        // One that was renamed is still the one the guest follows.
        let renamed = |name: &str| self.link.state().book.renamed.get(name).cloned();
        let gone = || {
            let message = format!("there is no configuration '{profile}' any more");
            RpcError::new(ErrorCode::NotFound, message)
                .with_reason(Reason::follow_profile_gone(profile.into()))
        };
        let guest = id_text(guest);
        let mut name = profile.to_owned();
        let mut hops = 0;
        let exported = loop {
            match self.export_profile(&name).await {
                // Its name went to one that follows the guest: neither would
                // ever change again.
                Ok(exported) if exported.follows.as_ref() == Some(&guest) => return Err(gone()),
                Err(EngineError::NotFound(_)) if hops < 32 => match renamed(&name) {
                    Some(new) => {
                        name = new;
                        hops += 1;
                    }
                    None => return Err(gone()),
                },
                Err(EngineError::Invalid(diagnostics)) => {
                    let error = first(&diagnostics);
                    return Err(RpcError::new(ErrorCode::InvalidConfig, error.clone())
                        .with_reason(Reason::follow_invalid(error)));
                }
                result => break result.map_err(|e| e.to_rpc())?,
            }
        };
        let Exported {
            text,
            files,
            base_dir,
            modified_at_ms,
            follows: _,
        } = exported;
        if text.len() > LONGEST_TEXT {
            return Err(too_large(&name));
        }
        let mut hash = rivulet_tls::crypto::Sha256::new();
        hash.update(text.as_bytes());
        let mut sent = BTreeMap::new();
        let mut paths = HashMap::new();
        for (pointer, path) in files {
            let full = match &base_dir {
                Some(dir) => dir.join(&path),
                None => PathBuf::from(&path),
            };
            let content = read(&full).await.map_err(|e| {
                if e.kind() == io::ErrorKind::FileTooLarge {
                    return too_large(&path);
                }
                RpcError::new(
                    ErrorCode::NotFound,
                    format!("cannot read the file '{path}' it names"),
                )
                .with_reason(Reason::follow_file_missing(path.clone()))
            })?;
            let sha256 = hex(&rivulet_tls::crypto::sha256(&[&content]));
            hash.update(pointer.as_bytes());
            hash.update(sha256.as_bytes());
            let name = full
                .file_name()
                .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
            paths.insert(sha256.clone(), full);
            sent.insert(
                pointer,
                ExportFile {
                    name,
                    sha256,
                    size: content.len() as u64,
                },
            );
        }
        let version = hex(&hash.finish());
        let unchanged = have == Some(version.as_str());
        let export = Export {
            config_format: rivulet_config::structure::PROFILE_FORMAT,
            profile: name,
            unchanged,
            modified_at_ms,
            files: if unchanged { BTreeMap::new() } else { sent },
            version,
        };
        let text = if unchanged { String::new() } else { text };
        Ok((export, text, paths))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EngineOptions, Registry};
    use rivulet_control::{Handler, ReasonCode, methods::Request};
    use serde_json::json;

    #[test]
    fn others_are_told_only_addresses_that_lead_here() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let found = [
            (ip("127.0.0.1"), false),
            (ip("fe80::1"), false),
            (ip("10.0.0.7"), false),
            (ip("192.168.1.5"), false),
            (ip("fd00::5"), false),
            // Another VPN's, containers', and Tailscale's.
            (ip("172.18.0.1"), true),
            (ip("fdfe:dcba:9876::1"), true),
            (ip("100.100.1.2"), true),
            (ip("fd7a:115c:a1e0::1"), true),
        ];
        let (tailnet, lan) = told_places(&found, &[Ipv4Addr::new(192, 168, 1, 5)]);
        assert_eq!(lan, ["192.168.1.5", "10.0.0.7", "fd00::5"].map(ip));
        assert_eq!(tailnet, ["100.100.1.2", "fd7a:115c:a1e0::1"].map(ip));
    }

    async fn engine(dir: &tempfile::TempDir) -> Engine {
        let options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        Engine::start(Registry::new(), options, r#"{"final": "direct"}"#)
            .await
            .unwrap()
    }

    /// Whatever wakes it while a device that just paired is being saved.
    #[tokio::test(flavor = "multi_thread")]
    async fn it_goes_on_listening_while_a_device_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let host = engine(&dir).await;
        host.inner.pair(None).await.unwrap();
        let links = host.inner.link.clone();
        links.state().pairing.as_mut().unwrap().state = LinkPairingState::Paired;
        links.host.notify_one();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(links.status().listener.is_some());
        host.shutdown();
    }

    /// Nobody is paired any more, but who was may not know yet.
    #[tokio::test(flavor = "multi_thread")]
    async fn it_listens_a_while_for_a_device_that_was_removed() {
        let dir = tempfile::tempdir().unwrap();
        let host = engine(&dir).await;
        let links = host.inner.link.clone();
        let listens = async |on: bool| {
            let wait = async {
                while links.status().listener.is_some() != on {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            let done = tokio::time::timeout(Duration::from_secs(10), wait).await;
            done.unwrap_or_else(|_| panic!("listens: {on}"));
        };
        let id = DeviceId([7; 32]);
        let guest = Device::new(
            id,
            LinkRole::Guest,
            "phone".into(),
            super::super::platform(),
        );
        links.change(|book| book.add(guest)).unwrap();
        links.host.notify_one();
        listens(true).await;
        let remove = Request::parse("link.remove", json!({"device": "phone"})).unwrap();
        host.handle(remove).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        listens(true).await;
        assert!(!links.admits(wire::LINK, Some(id)), "it is refused");

        // It ends by itself.
        let soon = Instant::now() + Duration::from_millis(500);
        links.state().parted = Some(soon);
        links.host.notify_one();
        listens(false).await;
        host.shutdown();
    }

    /// The clocks of the two may differ, so the host has to be there to say
    /// that a code is too old.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_expired_code_is_told_from_a_host_that_is_not_there() {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let (host, guest) = (engine(&dirs[0]).await, engine(&dirs[1]).await);
        let links = host.inner.link.clone();
        // Other tests immediately reuse the usual port when a host leaves.
        links.state().book.port = Some(0);
        let code = host.inner.pair(None).await.unwrap().code;
        let port = links.status().listener.unwrap().port.unwrap();
        let until = |until| {
            links.state().pairing.as_mut().unwrap().until = until;
            links.host.notify_one();
        };
        let refused = async || {
            let join = Request::parse("link.join", json!({"code": code})).unwrap();
            let error = guest.handle(join).await.unwrap_err();
            error.reason_code.unwrap()
        };
        until(Instant::now());
        assert_eq!(refused().await, ReasonCode::LinkCodeExpired);

        // Not for ever.
        until(Instant::now() - CODE_REMEMBERED);
        let closed = async {
            // wanted() stops advertising the port before serve() closes the socket.
            while links.status().listener.is_some()
                || tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                    .await
                    .is_ok()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), closed)
            .await
            .expect("it stops listening");
        // By now the port may be that of a host of another test.
        let gone = [
            ReasonCode::LinkHostUnreachable,
            ReasonCode::LinkIdentityMismatch,
        ];
        let reason = refused().await;
        assert!(gone.contains(&reason), "{reason:?}");
        host.shutdown();
        guest.shutdown();
    }
}
