//! Full-cone UDP associations sharing the connection. There is one reader
//! per connection and a bounded queue per association; slow receivers lose
//! packets rather than blocking unrelated streams.
use crate::{
    settings::Mode,
    wire::{self, Fragment},
};
use bytes::{Bytes, BytesMut};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use quinn::SendDatagramError;
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, BufPool},
    component::BoxFuture,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
};
use rivulet_tls::crypto;
use rivulet_transport::{pool::SessionState, quic::Connection};
use std::{
    collections::{HashMap, hash_map::Entry},
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::{self, Instant},
};

const MAX_ASSEMBLIES: usize = 32;
const EXPIRY: Duration = Duration::from_secs(5);
pub(crate) const MAX_READERS: u32 = 32;
type Packet = (Target, Bytes);

struct Assembly {
    since: Instant,
    peer: Option<Target>,
    parts: Vec<Option<Bytes>>,
    remaining: usize,
    len: usize,
}

#[derive(Default)]
struct Reassembly(HashMap<(u16, u16), Assembly>);

impl Reassembly {
    fn expire(&mut self, now: Instant) {
        self.0.retain(|_, a| now.duration_since(a.since) < EXPIRY);
    }

    fn add(&mut self, fragment: Fragment, now: Instant) -> Option<Packet> {
        let key = (fragment.association, fragment.packet);
        if fragment.count == 1 {
            self.0.remove(&key);
            return Some((fragment.peer?, fragment.payload));
        }
        if let Some(entry) = self.0.get(&key)
            && now.duration_since(entry.since) >= EXPIRY
        {
            self.0.remove(&key);
        }
        let count = usize::from(fragment.count);
        let has_room = self.0.len() < MAX_ASSEMBLIES;
        let a = match self.0.entry(key) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) if has_room => e.insert(Assembly {
                since: now,
                peer: None,
                parts: vec![None; count],
                remaining: count,
                len: 0,
            }),
            Entry::Vacant(_) => return None,
        };
        let index = usize::from(fragment.index);
        if a.parts.len() != count || a.parts[index].is_some() {
            return None;
        }
        a.len += fragment.payload.len();
        if a.len > wire::MAX_PAYLOAD {
            self.0.remove(&key);
            return None;
        }
        if index == 0 {
            a.peer = fragment.peer;
        }
        a.parts[index] = Some(fragment.payload);
        a.remaining -= 1;
        if a.remaining != 0 {
            return None;
        }
        let complete = self.0.remove(&key)?;
        let mut payload = BytesMut::with_capacity(complete.len);
        for part in complete.parts.into_iter().flatten() {
            payload.extend_from_slice(&part);
        }
        Some((complete.peer?, payload.freeze()))
    }
}

struct Routes {
    senders: HashMap<u16, mpsc::Sender<Packet>>,
    next: Option<u16>,
}

type Table = Arc<Mutex<Routes>>;

pub(crate) struct Dispatch {
    table: Table,
    retire: mpsc::UnboundedSender<u16>,
    notify: watch::Sender<SessionState>,
    state: watch::Receiver<SessionState>,
    mode: Mode,
}

impl Dispatch {
    pub(crate) fn start(connection: Connection, mode: Mode, heartbeat: Duration) -> Self {
        let table = Arc::new(Mutex::new(Routes {
            senders: HashMap::new(),
            next: Some(1),
        }));
        let (notify, state) = watch::channel(SessionState::Ready);
        // Every ID is retired at most once. The wire's 16-bit ID space
        // bounds this queue even if the peer stops accepting streams.
        let (retire, mut retired) = mpsc::unbounded_channel();
        let routes = table.clone();
        let status = notify.clone();
        tokio::spawn(async move {
            let conn = connection.quinn();
            tokio::select! {
                _ = status.closed() => {}
                _ = conn.closed() => {}
                _ = receive(&connection, &routes, mode) => {}
                _ = async {
                    let mut interval = time::interval(heartbeat);
                    interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
                    interval.tick().await;
                    loop {
                        interval.tick().await;
                        // A heartbeat may wait for capacity, but must never
                        // displace a packet or block the receive loop.
                        if connection.send_datagram(Bytes::from_static(wire::HEARTBEAT)).await.is_err() {
                            break;
                        }
                    }
                }, if conn.max_datagram_size().is_some() => {}
                _ = async {
                    while let Some(id) = retired.recv().await {
                        let _ = send_uni(conn, &wire::dissociate(id)).await;
                    }
                } => {}
            }
            let mut table = routes.lock().unwrap();
            table.next = None;
            table.senders.clear();
            status.send_replace(SessionState::Closed);
        });
        Self {
            table,
            retire,
            notify,
            state,
            mode,
        }
    }

    pub(crate) fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }

    pub(crate) fn open(
        &self,
        connection: Connection,
        pool: BufPool,
    ) -> Result<DatagramSession, FlowError> {
        if self.mode == Mode::Native && connection.max_datagram_size().is_none() {
            return Err(FlowError::new(
                FlowErrorKind::Unsupported,
                "TUIC server did not negotiate datagrams",
            ));
        }
        let mut routes = self.table.lock().unwrap();
        let id = routes
            .next
            .ok_or_else(|| FlowError::new(FlowErrorKind::Protocol, "TUIC session is retiring"))?;
        if let Some(reason) = connection.quinn().close_reason() {
            return Err(FlowError::new(FlowErrorKind::Protocol, reason));
        }
        // Reusing an ID could deliver a delayed reply to the wrong flow.
        // The pool can open a fresh connection while this one drains.
        routes.next = id.checked_add(1);
        if routes.next.is_none() {
            self.notify.send_replace(SessionState::Draining);
        }
        let (sender, receiver) = mpsc::channel(32);
        routes.senders.insert(id, sender);
        let lease = Arc::new(Association {
            id,
            table: self.table.clone(),
            retire: self.retire.clone(),
        });
        Ok(DatagramSession {
            recv: Box::pin(Receive {
                _lease: lease.clone(),
                receiver,
                pool,
                hint: AllocHint::new(0, 0),
            }),
            send: Box::pin(Transmit {
                lease,
                connection,
                mode: self.mode,
                packet: crypto::random_u64() as u16,
                pending: None,
                closed: false,
            }),
        })
    }
}

struct Association {
    id: u16,
    table: Table,
    retire: mpsc::UnboundedSender<u16>,
}

impl Drop for Association {
    fn drop(&mut self) {
        self.table.lock().unwrap().senders.remove(&self.id);
        let _ = self.retire.send(self.id);
    }
}

async fn receive(connection: &Connection, table: &Table, mode: Mode) {
    let mut assemblies = Reassembly::default();
    let mut sweep = time::interval(EXPIRY);
    sweep.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut streams = FuturesUnordered::new();
    loop {
        let frame = tokio::select! {
            _ = sweep.tick(), if !assemblies.0.is_empty() => {
                assemblies.expire(Instant::now());
                continue;
            }
            datagram = connection.read_datagram() => match datagram {
                Ok(bytes) if mode == Mode::Native => bytes,
                Ok(_) => continue,
                Err(_) => return,
            },
            incoming = connection.quinn().accept_uni(), if mode == Mode::Quic && streams.len() < MAX_READERS as usize => {
                let Ok(mut stream) = incoming else { return };
                streams.push(async move {
                    time::timeout(EXPIRY, stream.read_to_end(wire::MAX_FRAME)).await.ok()?.ok().map(Bytes::from)
                });
                continue;
            }
            frame = streams.next(), if !streams.is_empty() => match frame.flatten() {
                Some(bytes) => bytes,
                None => continue,
            }
        };
        let Some(fragment) = Fragment::decode(frame) else {
            continue;
        };
        let destination = table
            .lock()
            .unwrap()
            .senders
            .get(&fragment.association)
            .cloned();
        if let Some(tx) = destination
            && let Some(packet) = assemblies.add(fragment, Instant::now())
        {
            let _ = tx.try_send(packet);
        }
    }
}

struct Receive {
    _lease: Arc<Association>,
    receiver: mpsc::Receiver<Packet>,
    pool: BufPool,
    hint: AllocHint,
}

impl RecvDatagrams for Receive {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let packet = ready!(self.receiver.poll_recv(cx)).map(|(peer, bytes)| {
            let mut payload =
                self.pool
                    .allocate(self.hint.headroom, bytes.len(), self.hint.tailroom);
            assert!(payload.append(&bytes));
            Datagram { peer, payload }
        });
        Poll::Ready(Ok(packet))
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}

struct Transmit {
    lease: Arc<Association>,
    connection: Connection,
    mode: Mode,
    packet: u16,
    pending: Option<BoxFuture<'static, io::Result<()>>>,
    closed: bool,
}

pub(crate) async fn send_uni(connection: &quinn::Connection, frame: &[u8]) -> io::Result<()> {
    let mut stream = connection.open_uni().await.map_err(io::Error::other)?;
    stream.write_all(frame).await.map_err(io::Error::other)?;
    stream.finish().map_err(io::Error::other)
}

fn datagram_limit(connection: &Connection) -> io::Result<usize> {
    connection
        .max_datagram_size()
        .ok_or_else(|| io::Error::other("TUIC peer has no datagram support"))
}

impl SendDatagrams for Transmit {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.as_mut().poll_flush(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, datagram: Datagram) -> io::Result<()> {
        if self.closed || self.pending.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let id = self.lease.id;
        let packet = self.packet;
        self.packet = packet.wrapping_add(1);
        let payload = datagram.payload.as_slice();
        if self.mode == Mode::Quic {
            let frame = wire::frames(id, packet, &datagram.peer, payload, wire::MAX_FRAME)?
                .next()
                .expect("at least one fragment");
            let conn = self.connection.quinn().clone();
            self.pending = Some(Box::pin(async move { send_uni(&conn, &frame).await }));
            return Ok(());
        }
        let limit = datagram_limit(&self.connection)?;
        // Avoid a boxed send operation for the usual case of one datagram.
        if wire::packet_size(&datagram.peer, payload) <= limit {
            let frame = wire::frames(id, packet, &datagram.peer, payload, limit)?
                .next()
                .expect("one fragment");
            match self.connection.send_datagram(frame).now_or_never() {
                Some(Ok(())) => return Ok(()),
                Some(Err(SendDatagramError::TooLarge)) | None => {}
                Some(Err(e)) => return Err(io::Error::other(e)),
            }
        }
        let connection = self.connection.clone();
        // A path MTU change mid-send requires restarting with a fresh packet ID.
        self.packet = packet.wrapping_add(2);
        self.pending = Some(Box::pin(async move {
            let payload = datagram.payload.as_slice();
            'retry: for attempt in 0..=1 {
                let limit = datagram_limit(&connection)?;
                let frames = wire::frames(
                    id,
                    packet.wrapping_add(attempt),
                    &datagram.peer,
                    payload,
                    limit,
                )?;
                for frame in frames {
                    match connection.send_datagram(frame).await {
                        Ok(()) => {}
                        Err(SendDatagramError::TooLarge) if attempt == 0 => continue 'retry,
                        Err(error) => return Err(io::Error::other(error)),
                    }
                }
                return Ok(());
            }
            unreachable!()
        }));
        Ok(())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(future) = &mut self.pending {
            let result = ready!(future.as_mut().poll(cx));
            self.pending = None;
            return Poll::Ready(result);
        }
        Poll::Ready(Ok(()))
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = ready!(self.as_mut().poll_flush(cx));
        self.closed = true;
        Poll::Ready(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unordered_and_duplicate_fragments_stay_with_their_association() {
        let target = Target::Socket("[::1]:53".parse().unwrap());
        let data = vec![7; 4000];
        let parts: Vec<_> = wire::frames(3, 4, &target, &data, 1200).unwrap().collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[1][10], 0xff);
        assert!(parts.iter().all(|part| part.len() <= 1200));
        let mut state = Reassembly::default();
        let now = Instant::now();
        for part in parts[1..].iter().rev() {
            for _ in 0..2 {
                assert!(
                    state
                        .add(Fragment::decode(part.clone()).unwrap(), now)
                        .is_none()
                );
            }
        }
        let mut other = Fragment::decode(parts[0].clone()).unwrap();
        other.association = 2;
        assert!(state.add(other, now).is_none());
        let (actual, result) = state
            .add(Fragment::decode(parts[0].clone()).unwrap(), now)
            .unwrap();
        assert_eq!(actual, target);
        assert_eq!(&result[..], &data);
        state.expire(now + EXPIRY);
        assert!(state.0.is_empty());
    }
}
