use crate::wire::{MAX_ADDRESS, format_target, parse_target};
use bytes::{Buf as _, BufMut, Bytes, BytesMut};
use futures_util::FutureExt;
use quinn::{SendDatagramError, VarInt};
use quinn_proto::coding::Codec;
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, BufPool},
    component::BoxFuture,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
};
use rivulet_tls::crypto;
use rivulet_transport::quic::Connection;
use std::{
    collections::{HashMap, hash_map::Entry},
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{self, Instant},
};

const MAX_PAYLOAD: usize = 65_535;
const MAX_STANDALONE_PROBE: usize = 1200;
const MAX_ASSEMBLIES: usize = 64;
const REASSEMBLY_TIMEOUT: Duration = Duration::from_secs(5);
const QUEUE: usize = 32;

struct Fragment {
    session: u32,
    packet: u16,
    index: u8,
    count: u8,
    peer: Target,
    payload: Bytes,
}

impl Fragment {
    fn decode(mut bytes: Bytes) -> Option<Self> {
        if bytes.remaining() < 8 {
            return None;
        }
        let session = bytes.get_u32();
        let packet = bytes.get_u16();
        let index = bytes.get_u8();
        let count = bytes.get_u8();
        if count == 0 || (count > 1 && index >= count) {
            return None;
        }
        let length = VarInt::decode(&mut bytes).ok()?.into_inner();
        if length > MAX_ADDRESS as u64 || length as usize > bytes.len() {
            return None;
        }
        let address = bytes.split_to(length as usize);
        let peer = parse_target(std::str::from_utf8(&address).ok()?)?;
        Some(Self {
            session,
            packet,
            index,
            count,
            peer,
            payload: bytes,
        })
    }
}

fn header(session: u32, packet: u16, index: u8, count: u8, address: &str) -> BytesMut {
    let mut bytes = BytesMut::with_capacity(10 + address.len());
    bytes.put_u32(session);
    bytes.put_u16(packet);
    bytes.put_u8(index);
    bytes.put_u8(count);
    VarInt::from_u32(address.len() as u32).encode(&mut bytes);
    bytes.extend_from_slice(address.as_bytes());
    bytes
}

fn encode(prefix: &[u8], packet: u16, index: u8, count: u8, payload: &[u8]) -> Bytes {
    let mut bytes = BytesMut::with_capacity(prefix.len() + payload.len());
    bytes.extend_from_slice(prefix);
    bytes[4..6].copy_from_slice(&packet.to_be_bytes());
    bytes[6] = index;
    bytes[7] = count;
    bytes.extend_from_slice(payload);
    bytes.freeze()
}

fn fragments<'a>(
    prefix: &'a [u8],
    packet: u16,
    payload: &'a [u8],
    max_size: usize,
) -> io::Result<impl DoubleEndedIterator<Item = Bytes> + ExactSizeIterator + 'a> {
    let payload_size = max_size
        .checked_sub(prefix.len())
        .filter(|size| *size != 0)
        .ok_or_else(|| io::Error::other("Hysteria2 datagram limit is too small for its header"))?;
    let count = payload.len().div_ceil(payload_size).max(1);
    let count = u8::try_from(count)
        .map_err(|_| io::Error::other("Hysteria2 datagram needs more than 255 fragments"))?;
    Ok((0..count).map(move |index| {
        let start = usize::from(index) * payload_size;
        let end = start.saturating_add(payload_size).min(payload.len());
        encode(prefix, packet, index, count, &payload[start..end])
    }))
}

struct Assembly {
    start: Instant,
    peer: Target,
    parts: Vec<Option<Bytes>>,
    remaining: usize,
    length: usize,
}

#[derive(Default)]
struct Reassembly {
    pending: HashMap<(u32, u16), Assembly>,
}

impl Reassembly {
    fn expire(&mut self, now: Instant) {
        self.pending
            .retain(|_, packet| now.duration_since(packet.start) < REASSEMBLY_TIMEOUT);
    }

    fn add(&mut self, fragment: Fragment, now: Instant) -> Option<(Target, Bytes)> {
        if fragment.count == 1 {
            return Some((fragment.peer, fragment.payload));
        }
        let key = (fragment.session, fragment.packet);
        if let Some(pending) = self.pending.get(&key)
            && now.duration_since(pending.start) >= REASSEMBLY_TIMEOUT
        {
            self.pending.remove(&key);
        }
        let count = usize::from(fragment.count);
        let has_room = self.pending.len() < MAX_ASSEMBLIES;
        let assembly = match self.pending.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) if has_room => entry.insert(Assembly {
                start: now,
                peer: fragment.peer.clone(),
                parts: vec![None; count],
                remaining: count,
                length: 0,
            }),
            Entry::Vacant(_) => return None,
        };
        if assembly.parts.len() != count || assembly.peer != fragment.peer {
            return None;
        }
        let part = &mut assembly.parts[usize::from(fragment.index)];
        if part.is_some() {
            return None;
        }
        assembly.length += fragment.payload.len();
        if assembly.length > MAX_PAYLOAD {
            self.pending.remove(&key);
            return None;
        }
        *part = Some(fragment.payload);
        assembly.remaining -= 1;
        if assembly.remaining != 0 {
            return None;
        }
        let assembly = self.pending.remove(&key).expect("finished assembly");
        let mut payload = BytesMut::with_capacity(assembly.length);
        for part in assembly.parts.into_iter().flatten() {
            payload.extend_from_slice(&part);
        }
        Some((assembly.peer, payload.freeze()))
    }
}

type Routes = HashMap<u32, mpsc::Sender<(Target, Bytes)>>;

pub(crate) struct Dispatch {
    routes: Arc<Mutex<Routes>>,
    next_id: Mutex<Option<u32>>,
}

impl Dispatch {
    pub(crate) fn new() -> Self {
        Self {
            routes: Arc::default(),
            next_id: Mutex::new(Some(0)),
        }
    }

    pub(crate) async fn run(&self, connection: &Connection) {
        let mut assemblies = Reassembly::default();
        let mut expiry = time::interval(REASSEMBLY_TIMEOUT);
        loop {
            let bytes = tokio::select! {
                _ = expiry.tick() => {
                    assemblies.expire(Instant::now());
                    continue;
                }
                result = connection.read_datagram() => match result {
                    Ok(bytes) => bytes,
                    Err(_) => break,
                }
            };
            let Some(fragment) = Fragment::decode(bytes) else {
                continue;
            };
            let session = fragment.session;
            let sender = self.routes.lock().unwrap().get(&session).cloned();
            if let Some(sender) = sender
                && let Some(packet) = assemblies.add(fragment, Instant::now())
            {
                // A slow flow does not stop other flows on this QUIC connection.
                let _ = sender.try_send(packet);
            }
        }
        self.routes.lock().unwrap().clear();
    }

    pub(crate) fn open(
        &self,
        connection: Connection,
        pool: BufPool,
    ) -> Result<DatagramSession, FlowError> {
        let mut next = self.next_id.lock().unwrap();
        let id = next.ok_or_else(|| {
            FlowError::new(
                FlowErrorKind::Protocol,
                "Hysteria2 UDP session IDs exhausted",
            )
        })?;
        *next = id.checked_add(1);
        let (sender, receiver) = mpsc::channel(QUEUE);
        let mut routes = self.routes.lock().unwrap();
        if connection.quinn().close_reason().is_some() {
            return Err(FlowError::new(
                FlowErrorKind::Protocol,
                "Hysteria2 QUIC connection closed",
            ));
        }
        routes.insert(id, sender);
        Ok(DatagramSession {
            recv: Box::pin(Receive {
                id,
                routes: self.routes.clone(),
                receiver,
                pool,
                hint: AllocHint::new(0, 0),
            }),
            send: Box::pin(Send {
                id,
                packet: crypto::random_u64() as u16,
                connection,
                prefix: None,
                pending: None,
                closed: false,
            }),
        })
    }
}

struct Receive {
    id: u32,
    routes: Arc<Mutex<Routes>>,
    receiver: mpsc::Receiver<(Target, Bytes)>,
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

impl Drop for Receive {
    fn drop(&mut self) {
        self.routes.lock().unwrap().remove(&self.id);
    }
}

struct Send {
    id: u32,
    packet: u16,
    connection: Connection,
    prefix: Option<(Target, Bytes)>,
    pending: Option<BoxFuture<'static, io::Result<()>>>,
    closed: bool,
}

impl SendDatagrams for Send {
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
        if datagram.payload.as_slice().len() > MAX_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "UDP payload is too large",
            ));
        }
        // Most flows keep sending to the same peer. Only the packet ID and
        // fragment fields vary within the cached wire header.
        if self
            .prefix
            .as_ref()
            .is_none_or(|(peer, _)| *peer != datagram.peer)
        {
            let bytes = header(self.id, 0, 0, 1, &format_target(&datagram.peer)).freeze();
            self.prefix = Some((datagram.peer, bytes));
        }
        let packet_id = self.next_packet();
        let prefix = &self.prefix.as_ref().expect("set above").1;
        let payload = datagram.payload.as_slice();
        if prefix.len() + payload.len() <= MAX_STANDALONE_PROBE {
            let frame = encode(prefix, packet_id, 0, 1, payload);
            match self.connection.send_datagram(frame).now_or_never() {
                Some(Ok(())) => return Ok(()),
                Some(Err(SendDatagramError::TooLarge)) | None => {}
                Some(Err(error)) => return Err(io::Error::other(error)),
            }
        }
        // Only backpressure and fragmentation need a saved asynchronous send.
        let prefix = prefix.clone();
        let retry_id = self.next_packet();
        let connection = self.connection.clone();
        self.pending = Some(Box::pin(async move {
            let payload = datagram.payload.as_slice();
            let mut attempt = packet_id;
            loop {
                let max_size = connection
                    .max_datagram_size()
                    .ok_or_else(|| io::Error::other("QUIC peer does not support datagrams"))?;
                let fragments = fragments(&prefix, attempt, payload, max_size)?;
                match send_fragments(&connection, fragments).await {
                    Err(SendDatagramError::TooLarge) if attempt == packet_id => attempt = retry_id,
                    result => return result.map_err(io::Error::other),
                }
            }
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

impl Send {
    fn next_packet(&mut self) -> u16 {
        self.packet = self.packet.wrapping_add(1).max(1);
        self.packet
    }
}

async fn send_fragments(
    connection: &Connection,
    fragments: impl Iterator<Item = Bytes>,
) -> Result<(), SendDatagramError> {
    for fragment in fragments {
        connection.send_datagram(fragment).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments_reassemble_out_of_order_without_duplicates() {
        let prefix = header(3, 0, 0, 1, "example.org:53");
        let packets = fragments(&prefix, 4, b"abcdefghijklmnopqrstuvwxyz", 32).unwrap();
        assert!(packets.len() > 1);
        let now = Instant::now();
        let mut state = Reassembly::default();
        let mut message = None;
        for bytes in packets.rev() {
            let part = Fragment::decode(bytes.clone()).unwrap();
            assert_eq!(part.session, 3);
            assert_eq!(part.packet, 4);
            message = state.add(part, now);
            if message.is_none() {
                assert!(state.add(Fragment::decode(bytes).unwrap(), now).is_none());
            }
        }
        let (peer, payload) = message.unwrap();
        assert_eq!(format_target(&peer), "example.org:53");
        assert_eq!(&payload[..], b"abcdefghijklmnopqrstuvwxyz");
        assert!(state.pending.is_empty());
    }

    #[test]
    fn standalone_datagrams_keep_the_address_and_fit_the_path_limit() {
        let prefix = header(3, 0, 0, 1, "[::1]:53");
        for payload in [b"".as_slice(), b"abc"] {
            let mut encoded = fragments(&prefix, 7, payload, prefix.len() + 3).unwrap();
            let bytes = encoded.next().unwrap();
            assert_eq!(bytes.len(), prefix.len() + payload.len());
            let decoded = Fragment::decode(bytes).unwrap();
            assert_eq!(
                (
                    decoded.session,
                    decoded.packet,
                    decoded.index,
                    decoded.count
                ),
                (3, 7, 0, 1)
            );
            assert_eq!(decoded.peer, Target::Socket("[::1]:53".parse().unwrap()));
            assert_eq!(decoded.payload, payload);
            assert!(encoded.next().is_none());
        }
    }

    #[test]
    fn looks_up_fragment_count_and_expires_pending_packets() {
        let mut standalone = header(1, 0, 255, 1, "[::1]:1");
        standalone.extend_from_slice(b"hello");
        let mut state = Reassembly::default();
        let now = Instant::now();
        let (_, bytes) = state
            .add(Fragment::decode(standalone.freeze()).unwrap(), now)
            .unwrap();
        assert_eq!(&bytes[..], b"hello");
        assert!(Fragment::decode(header(1, 2, 2, 2, "[::1]:1").freeze()).is_none());
        for id in 0..=MAX_ASSEMBLIES as u16 {
            let first = header(1, id, 0, 2, "[::1]:1");
            assert!(
                state
                    .add(Fragment::decode(first.freeze()).unwrap(), now)
                    .is_none()
            );
        }
        assert_eq!(state.pending.len(), MAX_ASSEMBLIES);
        state.expire(now + REASSEMBLY_TIMEOUT);
        assert!(state.pending.is_empty());
    }
}
