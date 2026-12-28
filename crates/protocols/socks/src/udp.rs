//! The UDP relay of an accepted UDP ASSOCIATE request.
//!
//! The session ends when the TCP control connection closes, when the inbound
//! instance is cancelled, or when the engine drops both halves; whichever
//! happens first closes the control connection and the relay socket.
use crate::codec::{self, MAX_UDP_HEADER};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, Buf, BufPool},
    cancel::CancellationToken,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
};
use std::{
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll, ready},
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpStream, UdpSocket},
};

/// Largest UDP payload, so no datagram is truncated on receive.
#[cfg(not(target_os = "linux"))]
const MAX_DATAGRAM: usize = 65_535;

/// Decides which datagrams arriving at the relay come from the client.
///
/// The source IP must be the control connection's peer IP. When the request
/// named a nonzero port, the source port must match it; otherwise the relay
/// locks onto the first source that passes the IP check.
#[derive(Debug)]
pub(crate) struct ClientFilter {
    ip: IpAddr,
    port: Option<u16>,
    locked: OnceLock<SocketAddr>,
}

impl ClientFilter {
    pub(crate) fn new(peer: SocketAddr, hint: &Target) -> Self {
        let port = match hint {
            Target::Socket(addr) => addr.port(),
            Target::Domain(_, port) => *port,
        };
        Self {
            ip: peer.ip().to_canonical(),
            port: (port != 0).then_some(port),
            locked: OnceLock::new(),
        }
    }

    fn admit(&self, from: SocketAddr) -> bool {
        if let Some(locked) = self.locked.get() {
            return *locked == from;
        }
        if from.ip().to_canonical() != self.ip || self.port.is_some_and(|p| p != from.port()) {
            return false;
        }
        *self.locked.get_or_init(|| from) == from
    }

    fn client(&self) -> Option<SocketAddr> {
        self.locked.get().copied()
    }
}

/// Cancels the session when the last half is dropped.
#[derive(Debug)]
struct EndOnDrop(CancellationToken);
impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct Shared {
    socket: UdpSocket,
    filter: ClientFilter,
    end: CancellationToken,
    _guard: EndOnDrop,
}

/// Starts the relay: watches `control` until it closes and returns the halves.
pub(crate) fn session(
    mut control: TcpStream,
    socket: UdpSocket,
    filter: ClientFilter,
    pool: BufPool,
    hint: AllocHint,
    end: CancellationToken,
) -> DatagramSession {
    let watched = end.clone();
    tokio::spawn(async move {
        // The client sends nothing more on the control connection; read only
        // to notice when it closes.
        let mut scratch = [0; 512];
        let closed = async { while matches!(control.read(&mut scratch).await, Ok(n) if n > 0) {} };
        tokio::select! {
            () = closed => watched.cancel(),
            () = watched.cancelled() => {}
        }
    });
    let shared = Arc::new(Shared {
        socket,
        filter,
        end: end.clone(),
        _guard: EndOnDrop(end.clone()),
    });
    DatagramSession {
        recv: Box::pin(Receiver {
            shared: shared.clone(),
            ended: Box::pin(end.cancelled_owned()),
            pool: pool.clone(),
            hint,
            #[cfg(target_os = "linux")]
            queued: Default::default(),
            #[cfg(not(target_os = "linux"))]
            spare: None,
        }),
        send: Box::pin(Sender {
            shared,
            pool,
            pending: None,
        }),
    }
}

struct Receiver {
    shared: Arc<Shared>,
    ended: Pin<Box<dyn Future<Output = ()> + Send>>,
    pool: BufPool,
    hint: AllocHint,
    #[cfg(target_os = "linux")]
    queued: std::collections::VecDeque<Datagram>,
    /// A receive buffer kept across polls that found no valid datagram.
    #[cfg(not(target_os = "linux"))]
    spare: Option<Buf>,
}

impl Receiver {
    #[cfg(target_os = "linux")]
    fn poll_packet(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<Datagram>>> {
        while self.queued.is_empty() {
            let result = ready!(rivulet_transport::batch_udp::poll_recv_packets(
                &self.shared.socket,
                cx,
                |from, bytes| {
                    if !self.shared.filter.admit(from) {
                        return;
                    }
                    let Ok(Some((peer, header))) = codec::parse_udp_header(bytes) else {
                        return;
                    };
                    let body = &bytes[header..];
                    let mut payload =
                        self.pool
                            .allocate(self.hint.headroom, body.len(), self.hint.tailroom);
                    payload.append(body);
                    self.queued.push_back(Datagram { peer, payload });
                },
            ));
            ignore_icmp(result)?;
        }
        Poll::Ready(Ok(self.queued.pop_front()))
    }

    #[cfg(not(target_os = "linux"))]
    fn poll_packet(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<Datagram>>> {
        loop {
            let AllocHint {
                headroom, tailroom, ..
            } = self.hint;
            let mut buf = match self.spare.take() {
                Some(buf) => buf,
                None => self.pool.allocate(headroom, MAX_DATAGRAM, tailroom),
            };
            let mut dst = tokio::io::ReadBuf::new(buf.spare_mut());
            let from = match self.shared.socket.poll_recv_from(cx, &mut dst) {
                Poll::Pending => {
                    self.spare = Some(buf);
                    return Poll::Pending;
                }
                Poll::Ready(result) => match ignore_icmp(result)? {
                    Some(from) => from,
                    None => {
                        self.spare = Some(buf);
                        continue;
                    }
                },
            };
            let n = dst.filled().len();
            buf.commit(n);
            let parsed = if self.shared.filter.admit(from) {
                codec::parse_udp_header(buf.as_slice()).ok().flatten()
            } else {
                None
            };
            let Some((peer, header)) = parsed else {
                buf.truncate(0);
                self.spare = Some(buf);
                continue;
            };
            buf.advance(header);
            return Poll::Ready(Ok(Some(Datagram { peer, payload: buf })));
        }
    }
}

/// ICMP errors from earlier replies say nothing about the association.
fn ignore_icmp<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(None)
        }
        result => result.map(Some),
    }
}

impl RecvDatagrams for Receiver {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        if self.ended.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(None));
        }
        self.poll_packet(cx)
    }

    #[cfg(target_os = "linux")]
    fn take_buffered_for(mut self: Pin<&mut Self>, peer: &Target) -> Option<Datagram> {
        if self.shared.end.is_cancelled() {
            return None;
        }
        self.queued.pop_front_if(|packet| &packet.peer == peer)
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
        #[cfg(not(target_os = "linux"))]
        {
            self.spare = None;
        }
    }
}

struct Sender {
    shared: Arc<Shared>,
    pool: BufPool,
    pending: Option<(Buf, SocketAddr)>,
}

impl SendDatagrams for Sender {
    fn headroom(&self) -> usize {
        MAX_UDP_HEADER
    }

    fn tailroom(&self) -> usize {
        0
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.shared.end.is_cancelled() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if let Some((buf, to)) = &self.pending {
            // A datagram the network refuses (too large, no buffer space) is
            // lost like any other datagram; only the session can fail.
            let _ = ready!(self.shared.socket.poll_send_to(cx, buf.as_slice(), *to));
            self.pending = None;
        }
        Poll::Ready(Ok(()))
    }

    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        if self.shared.end.is_cancelled() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if self.pending.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // Until the client has sent a datagram there is nowhere to deliver.
        let Some(to) = self.shared.filter.client() else {
            return Ok(());
        };
        let mut header = [0; MAX_UDP_HEADER];
        let len = codec::encode_udp_header(&mut header, &packet.peer);
        let mut payload = packet.payload;
        if !payload.prepend(&header[..len]) {
            // The engine did not reserve the advertised headroom; copy once.
            let mut framed = self.pool.allocate(0, len + payload.as_slice().len(), 0);
            framed.append(&header[..len]);
            framed.append(payload.as_slice());
            payload = framed;
        }
        self.pending = Some((payload, to));
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.shared.end.is_cancelled() {
            return Poll::Ready(Ok(()));
        }
        self.poll_ready(cx)
    }
}
