//! How WireGuard datagrams reach the peers: the engine's direct UDP sockets
//! (several datagrams per system call where the system can, see
//! `rivulet_transport::batch_udp`), or one datagram session through the
//! `detour` outbound.
//!
//! Sending never drops for lack of room: a full socket buffer, or a full
//! queue towards the detour, holds the rest back until there is room, and
//! the data task takes no new packets meanwhile.
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    component::{Dialer, DirectUdp},
    datagram::{Datagram, DatagramSession},
    flow::{FlowContext, Network},
    generation::Generation,
    tag::Tag,
};
use rivulet_transport::batch_udp::{self, BatchUdp, Outbox, Sockets};
use std::{
    any::Any,
    collections::VecDeque,
    future::poll_fn,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle};

/// Receive buffers per read; each holds the datagrams the system coalesced.
const READ_BUFFERS: usize = 4;
/// Socket buffer size asked for each way.
const SOCKET_BUFFER: usize = 7 << 20;
/// Datagrams queued towards the detour's session.
const DETOUR_QUEUE: usize = 1024;

/// A datagram from a peer (or anyone).
#[derive(Debug)]
pub(crate) struct Received {
    pub(crate) from: Target,
    pub(crate) data: Vec<u8>,
}

/// What the transport tells the data task besides datagrams.
#[derive(Debug)]
pub(crate) enum Event {
    Datagram(Received),
    /// The detour's session ended or could not open; open another.
    DetourLost,
    /// A session through the detour is open.
    DetourOpen(DatagramSession),
}

/// The direct sockets and their reader tasks.
pub(crate) struct Direct {
    failed: CancellationToken,
    binder: Arc<dyn DirectUdp>,
    port: u16,
    generation: u64,
    _guards: Vec<Box<dyn Any + Send + Sync>>,
    readers: Vec<JoinHandle<()>>,
    /// Holds the sockets.
    outbox: Outbox,
}

impl Drop for Direct {
    fn drop(&mut self) {
        for reader in &self.readers {
            reader.abort();
        }
    }
}

impl Direct {
    fn open(
        binder: Arc<dyn DirectUdp>,
        port: u16,
        events: &mpsc::Sender<Event>,
    ) -> io::Result<Self> {
        let generation = binder.generation();
        let mut direct = Self {
            failed: CancellationToken::new(),
            binder,
            port,
            generation,
            _guards: Vec::new(),
            readers: Vec::new(),
            outbox: Outbox::default(),
        };
        let mut sockets = Sockets::default();
        for ipv6 in [false, true] {
            let bound = match direct.binder.bind(ipv6, port) {
                Ok(Some(bound)) => bound,
                Ok(None) => continue,
                // No IPv6 is common; IPv4 alone is enough.
                Err(error) if ipv6 => {
                    tracing::debug!(%error, "no IPv6 socket for WireGuard");
                    continue;
                }
                Err(error) => return Err(error),
            };
            let socket = Arc::new(BatchUdp::with_failure_signal(
                bound.socket,
                direct.failed.clone(),
            )?);
            // WireGuard's datagrams have a fixed size and rely on the
            // network fragmenting them on narrow paths.
            socket.allow_fragmentation();
            socket.set_buffer_sizes(SOCKET_BUFFER);
            if let Some(guard) = bound.guard {
                direct._guards.push(guard);
            }
            direct
                .readers
                .push(tokio::spawn(read(socket.clone(), events.clone())));
            if ipv6 {
                sockets.v6 = Some(socket);
            } else {
                sockets.v4 = Some(socket);
            }
        }
        if sockets.v4.is_none() && sockets.v6.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no UDP socket could be opened",
            ));
        }
        direct.outbox = Outbox::new(sockets);
        Ok(direct)
    }
}

/// Reads one socket into the data task.
async fn read(socket: Arc<BatchUdp>, events: mpsc::Sender<Event>) {
    let size = if socket.gro_segments() > 1 {
        65_536
    } else {
        2048
    };
    let mut storage = vec![vec![0; size]; READ_BUFFERS.min(batch_udp::BATCH_SIZE)];
    let mut meta = [batch_udp::Received::default(); READ_BUFFERS];
    loop {
        let mut bufs: Vec<io::IoSliceMut<'_>> =
            storage.iter_mut().map(|b| io::IoSliceMut::new(b)).collect();
        let n = match socket.recv(&mut bufs, &mut meta).await {
            Ok(n) => n,
            Err(error) => {
                if batch_udp::socket_is_dead(&error) {
                    return;
                }
                // ICMP errors of earlier sends surface here on some systems.
                tracing::trace!(%error, "WireGuard socket read failed");
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
        };
        drop(bufs);
        for (got, buf) in meta[..n].iter().zip(&storage) {
            for data in got.datagrams(buf) {
                let datagram = Received {
                    from: Target::Socket(unmap(got.from)),
                    data: data.to_vec(),
                };
                if events.send(Event::Datagram(datagram)).await.is_err() {
                    return;
                }
            }
        }
    }
}

fn unmap(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), v6.port()),
            None => addr,
        },
        v4 => v4,
    }
}

/// The datagram session through the detour, while one is open.
pub(crate) struct Detour {
    dialer: Arc<dyn Dialer>,
    tag: Tag,
    pool: BufPool,
    queue: Option<mpsc::Sender<(Target, Vec<u8>)>>,
    pending: VecDeque<(Target, Vec<u8>)>,
    /// A session is being opened.
    opening: bool,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for Detour {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Detour {
    /// Starts opening a session; [`Event::DetourOpen`] brings it.
    fn open(&mut self, events: &mpsc::Sender<Event>, delay: Duration) {
        if self.opening {
            return;
        }
        self.opening = true;
        let (dialer, tag, events) = (self.dialer.clone(), self.tag.clone(), events.clone());
        self.tasks.retain(|t| !t.is_finished());
        self.tasks.push(tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let unspecified = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
            let mut ctx = FlowContext::new(
                Network::Udp,
                tag,
                unspecified,
                Target::Socket(unspecified),
                Generation::default(),
            );
            ctx.resolve_purpose = rivulet_core::flow::ResolvePurpose::NodeServer;
            let event = match dialer.open_datagrams(&ctx).await {
                Ok(session) => Event::DetourOpen(session),
                Err(error) => {
                    tracing::warn!(%error, "WireGuard: no UDP session through the detour");
                    Event::DetourLost
                }
            };
            let _ = events.send(event).await;
        }));
    }

    /// Runs an open session: a task sending what is queued, a task handing
    /// what arrives to the data task.
    fn opened(&mut self, session: DatagramSession, events: &mpsc::Sender<Event>) {
        self.opening = false;
        for task in self.tasks.drain(..) {
            task.abort();
        }
        let DatagramSession { mut recv, mut send } = session;
        let (queue, mut queued) = mpsc::channel::<(Target, Vec<u8>)>(DETOUR_QUEUE);
        let pool = self.pool.clone();
        let lost = events.clone();
        self.tasks.push(tokio::spawn(async move {
            while let Some((to, data)) = queued.recv().await {
                let mut buf = pool.allocate(send.headroom(), data.len(), send.tailroom());
                buf.append(&data);
                let sent = async {
                    poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
                    send.as_mut().start_send(Datagram {
                        peer: to,
                        payload: buf,
                    })?;
                    // The next handshake or keepalive can be seconds away.
                    if queued.is_empty() {
                        poll_fn(|cx| send.as_mut().poll_flush(cx)).await?;
                    }
                    Ok::<(), io::Error>(())
                };
                if let Err(error) = sent.await {
                    tracing::debug!(%error, "WireGuard: sending through the detour failed");
                    let _ = lost.send(Event::DetourLost).await;
                    return;
                }
            }
        }));
        let events = events.clone();
        self.tasks.push(tokio::spawn(async move {
            loop {
                match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
                    Ok(Some(datagram)) => {
                        let received = Received {
                            from: match datagram.peer {
                                Target::Socket(addr) => Target::Socket(unmap(addr)),
                                name => name,
                            },
                            data: datagram.payload.as_slice().to_vec(),
                        };
                        if events.send(Event::Datagram(received)).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) | Err(_) => {
                        let _ = events.send(Event::DetourLost).await;
                        return;
                    }
                }
            }
        }));
        self.queue = Some(queue);
    }

    fn flush(&mut self) {
        let Some(queue) = &self.queue else {
            // Nothing carries them yet: WireGuard retries.
            self.pending.clear();
            return;
        };
        while let Some(item) = self.pending.pop_front() {
            match queue.try_send(item) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(item)) => {
                    self.pending.push_front(item);
                    return;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.pending.clear();
                    self.queue = None;
                    return;
                }
            }
        }
    }
}

/// The send the transport waits on before taking more: see
/// [`Transport::wait`].
pub(crate) enum Wait {
    Direct(batch_udp::Wait),
    Detour(mpsc::Sender<(Target, Vec<u8>)>),
}

impl Wait {
    /// Waits for room: see [`batch_udp::Wait::ready`] (direct), or the queue
    /// has room again (detour).
    pub(crate) async fn ready(&mut self) -> io::Result<()> {
        match self {
            Wait::Direct(wait) => wait.ready().await,
            Wait::Detour(queue) => match queue.reserve().await {
                Ok(_permit) => Ok(()),
                Err(_) => Err(io::ErrorKind::BrokenPipe.into()),
            },
        }
    }
}

/// Where the data task sends datagrams.
pub(crate) enum Transport {
    Direct(Box<Direct>),
    /// Sockets could not open; tried again on the next network change.
    Closed {
        binder: Arc<dyn DirectUdp>,
        port: u16,
    },
    Detour(Box<Detour>),
}

impl Transport {
    /// Direct sockets bound to `port`.
    pub(crate) fn direct(
        binder: Arc<dyn DirectUdp>,
        port: u16,
        events: &mpsc::Sender<Event>,
    ) -> Self {
        match Direct::open(binder.clone(), port, events) {
            Ok(direct) => Transport::Direct(Box::new(direct)),
            Err(error) => {
                tracing::warn!(%error, port, "WireGuard: no UDP socket");
                Transport::Closed { binder, port }
            }
        }
    }

    /// A session through `dialer`, opened now.
    pub(crate) fn detour(
        dialer: Arc<dyn Dialer>,
        tag: Tag,
        pool: BufPool,
        events: &mpsc::Sender<Event>,
    ) -> Self {
        let mut detour = Detour {
            dialer,
            tag,
            pool,
            queue: None,
            pending: VecDeque::new(),
            opening: false,
            tasks: Vec::new(),
        };
        detour.open(events, Duration::ZERO);
        Transport::Detour(Box::new(detour))
    }

    /// Queues a datagram; [`Transport::flush`] sends it.
    pub(crate) fn push(&mut self, to: Target, data: &[u8]) {
        match self {
            Transport::Direct(direct) => {
                let Target::Socket(to) = to else { return };
                direct.outbox.push(to, data);
            }
            Transport::Detour(detour) => detour.pending.push_back((to, data.to_vec())),
            Transport::Closed { .. } => {}
        }
    }

    /// Runs of datagrams queued and not sent yet.
    pub(crate) fn queued(&self) -> usize {
        match self {
            Transport::Direct(direct) => direct.outbox.len(),
            Transport::Detour(detour) => detour.pending.len(),
            Transport::Closed { .. } => 0,
        }
    }

    /// Sends what is queued until there is no more room; for `more` and the
    /// result see [`Outbox::flush`].
    pub(crate) fn flush(&mut self, more: bool) -> bool {
        match self {
            Transport::Direct(direct) => return direct.outbox.flush(more),
            Transport::Detour(detour) => detour.flush(),
            Transport::Closed { .. } => {}
        }
        false
    }

    /// Whether sending is held back for room.
    pub(crate) fn blocked(&self) -> bool {
        match self {
            Transport::Direct(direct) => direct.outbox.is_blocked(),
            Transport::Detour(detour) => !detour.pending.is_empty() && detour.queue.is_some(),
            Transport::Closed { .. } => false,
        }
    }

    /// What to wait on while blocked.
    pub(crate) fn wait(&self) -> Option<Wait> {
        match self {
            Transport::Direct(direct) => direct.outbox.wait().map(Wait::Direct),
            Transport::Detour(detour) if !detour.pending.is_empty() => {
                detour.queue.clone().map(Wait::Detour)
            }
            _ => None,
        }
    }

    /// The wait ended: sends the rest.
    pub(crate) fn resumed(&mut self, result: io::Result<()>) {
        match self {
            Transport::Direct(direct) => direct.outbox.resumed(result),
            Transport::Detour(detour) => detour.flush(),
            Transport::Closed { .. } => {}
        }
    }

    /// An event of the detour's session.
    pub(crate) fn on_detour(&mut self, event: Event, events: &mpsc::Sender<Event>) {
        let Transport::Detour(detour) = self else {
            return;
        };
        match event {
            Event::DetourOpen(session) => detour.opened(session, events),
            Event::DetourLost => {
                detour.queue = None;
                detour.opening = false;
                detour.open(events, Duration::from_secs(1));
            }
            Event::Datagram(_) => {}
        }
    }

    pub(crate) fn failure_signal(&self) -> Option<CancellationToken> {
        match self {
            Self::Direct(direct) => Some(direct.failed.clone()),
            _ => None,
        }
    }

    pub(crate) fn report_failure(&self) {
        if let Self::Direct(direct) = self {
            direct.binder.socket_failed("wireguard.udp");
        }
    }

    /// Whether sockets bound now would leave differently (a TUN inbound
    /// started, the default route changed): see `DirectUdp::generation`.
    pub(crate) fn stale(&self) -> bool {
        match self {
            Transport::Direct(direct) => direct.binder.generation() != direct.generation,
            _ => false,
        }
    }

    /// Whether the sockets could not open and wait for
    /// [`Transport::retry_closed`].
    pub(crate) fn is_closed(&self) -> bool {
        matches!(self, Transport::Closed { .. })
    }

    /// The port the direct sockets are bound to: the configured one, or
    /// the one the system chose for port 0. `None` through a detour or
    /// while no socket is open.
    pub(crate) fn local_port(&self) -> Option<u16> {
        let Transport::Direct(direct) = self else {
            return None;
        };
        let sockets = direct.outbox.sockets();
        [&sockets.v4, &sockets.v6]
            .into_iter()
            .flatten()
            .find_map(|socket| socket.local_addr().ok())
            .map(|addr| addr.port())
    }

    /// Tries again to open sockets that could not open (the port was still
    /// held, by the instance a reload replaced for example).
    pub(crate) fn retry_closed(&mut self, events: &mpsc::Sender<Event>) {
        if let Transport::Closed { binder, port } = self {
            let (binder, port) = (binder.clone(), *port);
            if let Ok(direct) = Direct::open(binder, port, events) {
                *self = Transport::Direct(Box::new(direct));
            }
        }
    }

    /// The network changed: bind the sockets again (they may leave through
    /// another interface now), or open a new session through the detour.
    pub(crate) fn network_changed(&mut self, events: &mpsc::Sender<Event>) {
        match self {
            Transport::Direct(direct) => {
                let (binder, port) = (direct.binder.clone(), direct.port);
                // The old sockets go first: a fixed port is theirs until then.
                *self = Transport::Closed {
                    binder: binder.clone(),
                    port,
                };
                *self = Transport::direct(binder, port, events);
            }
            Transport::Closed { binder, port } => {
                let (binder, port) = (binder.clone(), *port);
                *self = Transport::direct(binder, port, events);
            }
            Transport::Detour(detour) => {
                detour.queue = None;
                detour.opening = false;
                for task in detour.tasks.drain(..) {
                    task.abort();
                }
                detour.open(events, Duration::ZERO);
            }
        }
    }
}
