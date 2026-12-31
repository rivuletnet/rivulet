//! UDP sockets that move several datagrams per system call where the
//! system can: on Linux, segmentation offload for sending (one `sendmsg`
//! carries a run of equal-size datagrams to one address, which the kernel
//! splits as late as it can), `sendmmsg` for several queued runs, and
//! `recvmmsg` with receive offload (coalesced
//! datagrams arrive in one buffer). The shared path uses one datagram per
//! call on Apple platforms; QUIC can opt into a separate batched path.
//!
//! Sending never waits by itself: [`BatchUdp::try_send`] reports a full
//! socket buffer as `WouldBlock`, and [`BatchUdp::send`] waits for room.
//! [`Outbox`] queues datagrams so that runs of equal ones share a send,
//! holds the rest back while a socket buffer is full, and under load sends
//! on a task of its own, so that preparing and sending datagrams overlap.
use quinn_udp::{RecvMeta, Transmit, UdpSocketState};
use rivulet_core::cancel::CancellationToken;
use rustix::io::Errno;
use std::{
    collections::VecDeque,
    io::{self, IoSliceMut},
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

#[cfg(not(target_os = "macos"))]
pub use quinn_udp::BATCH_SIZE;
/// Number of receive buffers filled by the shared Apple socket path.
#[cfg(target_os = "macos")]
pub const BATCH_SIZE: usize = 1;

/// Largest datagram run one send carries, in bytes (the UDP length limit).
pub const MAX_SEND: usize = 65_000;

/// A UDP socket with batched sending and receiving.
#[derive(Debug)]
pub struct BatchUdp {
    socket: Socket,
    state: UdpSocketState,
    failed: CancellationToken,
}

/// Where the datagrams of one receive buffer came from and how they are cut.
#[derive(Clone, Copy, Debug)]
pub struct Received {
    /// The sender.
    pub from: SocketAddr,
    /// Bytes in the buffer.
    pub len: usize,
    /// Size of each datagram in it; the last may be shorter.
    pub stride: usize,
}

impl Default for Received {
    fn default() -> Self {
        Self {
            from: SocketAddr::from(([0, 0, 0, 0], 0)),
            len: 0,
            stride: 0,
        }
    }
}

impl Received {
    /// The datagrams in `buf`, the buffer this describes.
    pub fn datagrams<'a>(&self, buf: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
        buf[..self.len.min(buf.len())].chunks(self.stride.max(1))
    }
}

impl BatchUdp {
    /// Takes over a bound socket; must be called within a tokio runtime.
    pub fn new(socket: std::net::UdpSocket) -> io::Result<Self> {
        Self::with_failure_signal(socket, CancellationToken::new())
    }

    /// Signals the owner when this generation of its sockets can no longer do I/O.
    pub fn with_failure_signal(
        socket: std::net::UdpSocket,
        failed: CancellationToken,
    ) -> io::Result<Self> {
        let state = UdpSocketState::new((&socket).into())?;
        let socket = Socket::new(socket)?;
        Ok(Self {
            socket,
            state,
            failed,
        })
    }

    fn observe_failure(&self, error: &io::Error) {
        if socket_is_dead(error) {
            self.failed.cancel();
        }
    }

    /// The local address.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// How many datagrams one send may carry.
    pub fn max_segments(&self) -> usize {
        self.state.max_gso_segments()
    }

    /// How many datagrams one receive buffer may hold; buffers should be at
    /// least this many times the largest datagram.
    pub fn gro_segments(&self) -> usize {
        self.state.gro_segments()
    }

    pub(crate) fn may_fragment(&self) -> bool {
        self.state.may_fragment()
    }

    pub(crate) async fn writable(&self) -> io::Result<()> {
        self.socket.writable().await
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn io(&self) -> &tokio::net::UdpSocket {
        &self.socket
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn try_send_transmit(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        self.socket
            .try_send(|| self.state.try_send((&*self.socket).into(), transmit))
    }

    /// Lets the system fragment datagrams larger than the path allows, as
    /// it does by default. quinn-udp forbids fragmentation (QUIC probes the
    /// path MTU itself); a protocol with fixed-size datagrams that relies on
    /// fragmentation on narrow paths (WireGuard) turns it back on. IPv6
    /// keeps `IPV6_DONTFRAG`, so an oversized datagram fails to send there
    /// instead of vanishing.
    pub fn allow_fragmentation(&self) {
        #[cfg(target_os = "linux")]
        {
            use rustix::net::sockopt;
            let _ =
                sockopt::set_ip_mtu_discover(&*self.socket, sockopt::Ipv4PathMtuDiscovery::WANT);
            let _ =
                sockopt::set_ipv6_mtu_discover(&*self.socket, sockopt::Ipv6PathMtuDiscovery::WANT);
        }
        #[cfg(target_vendor = "apple")]
        {
            use std::os::fd::AsRawFd;
            let off: libc::c_int = 0;
            // SAFETY: the descriptor is this socket's, open for as long as
            // `self`; the option value is a live `c_int` of the size given.
            unsafe {
                libc::setsockopt(
                    self.socket.as_raw_fd(),
                    libc::IPPROTO_IP,
                    libc::IP_DONTFRAG,
                    (&raw const off).cast(),
                    size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }
    }

    /// Asks the system for socket buffers of `bytes` each way, best effort.
    pub fn set_buffer_sizes(&self, bytes: usize) {
        let _ = self
            .state
            .set_send_buffer_size((&*self.socket).into(), bytes);
        self.set_receive_buffer_size(bytes);
    }

    /// Asks the system for a receive buffer of `bytes`, best effort.
    pub fn set_receive_buffer_size(&self, bytes: usize) {
        let _ = self
            .state
            .set_recv_buffer_size((&*self.socket).into(), bytes);
        #[cfg(target_os = "linux")]
        {
            use rustix::net::sockopt;
            // Linux reports twice the requested size and silently clamps an
            // ordinary request to rmem_max. A process with CAP_NET_ADMIN can
            // reserve the requested receive headroom on this socket.
            if sockopt::socket_recv_buffer_size(&*self.socket)
                .is_ok_and(|actual| actual < bytes.saturating_mul(2))
            {
                let _ = sockopt::set_socket_recv_buffer_size_force(&*self.socket, bytes);
            }
        }
    }

    fn transmit<'a>(to: SocketAddr, contents: &'a [u8], segment: usize) -> Transmit<'a> {
        Transmit {
            destination: to,
            ecn: None,
            contents,
            segment_size: (segment < contents.len()).then_some(segment),
            src_ip: None,
        }
    }

    /// Sends `contents` to `to` without waiting: datagrams of `segment`
    /// bytes each (the last may be shorter), at most
    /// [`BatchUdp::max_segments`] of them and [`MAX_SEND`] bytes. A full
    /// socket buffer is `WouldBlock`.
    pub fn try_send(&self, to: SocketAddr, contents: &[u8], segment: usize) -> io::Result<()> {
        // Straight to the system: tokio's readiness only knows about sends
        // made through it, and is empty until its reactor first sees the
        // socket.
        self.state
            .try_send(
                (&*self.socket).into(),
                &Self::transmit(to, contents, segment),
            )
            .inspect_err(|error| self.observe_failure(error))
    }

    /// Like [`BatchUdp::try_send`], waiting while the socket buffer is full.
    pub async fn send(&self, to: SocketAddr, contents: &[u8], segment: usize) -> io::Result<()> {
        let transmit = Self::transmit(to, contents, segment);
        loop {
            let sent = self
                .socket
                .try_send(|| self.state.try_send((&*self.socket).into(), &transmit));
            match sent {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.socket.writable().await?;
                }
                sent => return sent.inspect_err(|error| self.observe_failure(error)),
            }
        }
    }

    /// Receives into `bufs`, one [`Received`] per filled buffer in `meta`.
    /// Returns how many buffers were filled.
    pub fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [Received],
    ) -> Poll<io::Result<usize>> {
        let mut raw = [RecvMeta::default(); BATCH_SIZE];
        let max = meta.len().min(bufs.len()).min(BATCH_SIZE);
        let n = std::task::ready!(self.poll_recv_meta(cx, &mut bufs[..max], &mut raw[..max]))?;
        for (out, got) in meta.iter_mut().zip(&raw[..n]) {
            *out = Received {
                from: got.addr,
                len: got.len,
                stride: got.stride,
            };
        }
        Poll::Ready(Ok(n))
    }

    pub(crate) fn poll_recv_meta(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.poll_recv_with(cx, |socket| self.state.recv(socket.into(), bufs, meta))
    }

    pub(crate) fn poll_recv_with(
        &self,
        cx: &mut Context<'_>,
        recv: impl FnMut(&<Socket as std::ops::Deref>::Target) -> io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        self.socket
            .poll_recv(cx, recv)
            .map(|result| result.inspect_err(|error| self.observe_failure(error)))
    }

    /// Waits for datagrams; see [`BatchUdp::poll_recv`].
    pub async fn recv(
        &self,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [Received],
    ) -> io::Result<usize> {
        std::future::poll_fn(|cx| self.poll_recv(cx, bufs, meta)).await
    }
}

/// A permanent error on an owned, bound socket. ICMP and routing errors
/// describe a destination and must not invalidate every peer's socket.
pub fn socket_is_dead(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::NotConnected
    ) || matches!(
        Errno::from_io_error(error),
        Some(Errno::BADF | Errno::NOTSOCK | Errno::SHUTDOWN)
    )
}

#[cfg(target_os = "linux")]
mod linux_send;
#[cfg(target_os = "linux")]
pub use linux_send::send_connected;
#[cfg(target_os = "linux")]
mod plain;
#[cfg(target_os = "linux")]
pub use plain::{poll_recv_packets, tune_recv_buffer};

#[cfg(any(target_os = "linux", target_os = "android"))]
mod readiness;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
#[path = "batch_udp/runtime.rs"]
mod readiness;
pub(crate) use readiness::Socket;

mod sending;
pub(crate) use sending::Run;
pub(crate) use sending::{Datagrams, Sending, Way};

/// The sockets datagrams leave through, one for each address family.
#[derive(Clone, Debug, Default)]
pub struct Sockets {
    /// For IPv4 addresses, also when written as IPv6 ones.
    pub v4: Option<Arc<BatchUdp>>,
    /// For IPv6 addresses.
    pub v6: Option<Arc<BatchUdp>>,
}

impl Sockets {
    /// The socket for datagrams to `to`.
    pub fn get(&self, to: SocketAddr) -> Option<&Arc<BatchUdp>> {
        if to.ip().to_canonical().is_ipv4() {
            self.v4.as_ref()
        } else {
            self.v6.as_ref()
        }
    }

    /// Sends `runs` in order until a socket buffer is full, which it tells.
    fn send(&self, runs: &mut VecDeque<Run>) -> bool {
        while let Some(run) = runs.front() {
            let Some(socket) = self.get(run.to) else {
                runs.pop_front();
                continue;
            };
            #[cfg(target_os = "linux")]
            if runs.len() > 1 {
                match linux_send::send_runs(&socket.socket, runs) {
                    Ok(sent) if sent > 0 => {
                        runs.drain(..sent);
                        continue;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        return true;
                    }
                    // Retry the first run through the normal send path, which
                    // handles routes without offload and socket failure.
                    _ => {}
                }
            }
            match socket.try_send(run.to, &run.data, run.segment) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return true;
                }
                Err(error) if run.count() > 1 => {
                    // Some systems refuse segmentation offload for some
                    // routes: send the datagrams one by one.
                    tracing::debug!(to = %run.to, %error, "batched UDP send failed");
                    for datagram in run.data.chunks(run.segment) {
                        let _ = socket.try_send(run.to, datagram, datagram.len());
                    }
                }
                Err(error) => tracing::debug!(to = %run.to, %error, "UDP send failed"),
            }
            runs.pop_front();
        }
        false
    }
}

impl Way for Sockets {
    async fn send(&self, runs: &mut VecDeque<Run>) {
        while Sockets::send(self, runs) {
            if let Some(run) = runs.pop_front()
                && let Some(socket) = self.get(run.to)
                && let Err(error) = socket.send(run.to, &run.data, run.segment).await
            {
                tracing::debug!(to = %run.to, %error, "UDP send failed");
            }
        }
    }
}

/// Datagrams waiting to be sent, in order, a run of equal ones to one
/// address in one send. The owner queues with [`Outbox::push`] and sends
/// with [`Outbox::flush`]; when there is no room the rest waits for
/// [`Outbox::wait`], and the owner should take in nothing new meanwhile.
///
/// While the owner has more to prepare, its batches go to a task that only
/// sends, so that both go on at the same time. Datagrams still leave in the
/// order they were queued: that task sends one batch after the other, and the
/// owner sends by itself only when the task has nothing left. Then a lone
/// datagram leaves at once, without waking anything.
#[derive(Debug, Default)]
pub struct Outbox {
    sockets: Sockets,
    runs: VecDeque<Run>,
    blocked: Option<Blocked>,
    sending: Option<Sending>,
}

/// Why an [`Outbox`] holds its runs.
#[derive(Clone, Copy, Debug)]
enum Blocked {
    /// The first run met a full socket buffer.
    Socket,
    /// The sending task's queue is full.
    Queue,
}

/// What a blocked [`Outbox`] waits for; see [`Outbox::wait`].
pub struct Wait(WaitFor);

impl std::fmt::Debug for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wait").finish_non_exhaustive()
    }
}

enum WaitFor {
    /// Room in a socket buffer, for this send.
    Socket {
        socket: Arc<BatchUdp>,
        to: SocketAddr,
        segment: usize,
        data: Vec<u8>,
    },
    /// The sending task taking more.
    Queue(Pin<Box<dyn Future<Output = ()> + Send + Sync>>),
}

impl Wait {
    /// Waits for room, and sends the run that met a full socket buffer.
    pub async fn ready(&mut self) -> io::Result<()> {
        match &mut self.0 {
            WaitFor::Socket {
                socket,
                to,
                segment,
                data,
            } => socket.send(*to, data, *segment).await,
            WaitFor::Queue(room) => {
                room.await;
                Ok(())
            }
        }
    }
}

impl Outbox {
    /// An empty outbox that sends through `sockets`.
    pub fn new(sockets: Sockets) -> Self {
        Self {
            sockets,
            ..Self::default()
        }
    }

    /// The sockets it sends through.
    pub fn sockets(&self) -> &Sockets {
        &self.sockets
    }

    /// Queues a datagram to `to`; one the size of the one before it, to
    /// the same address, joins its run. Without a socket for the address
    /// the datagram is dropped.
    pub fn push(&mut self, to: SocketAddr, data: &[u8]) {
        let Some(socket) = self.sockets.get(to) else {
            return;
        };
        // A run being waited on is not added to: the wait sends a copy.
        let joinable = !(self.blocked.is_some() && self.runs.len() == 1);
        let next = Datagrams {
            to,
            from: None,
            ecn: None,
            segment: data.len(),
            data,
        };
        if joinable
            && let Some(run) = self.runs.back_mut()
            && run.join(&next, socket.max_segments())
        {
            return;
        }
        self.runs.push_back(next.to_run());
    }

    /// Runs queued and neither sent nor handed to the sending task.
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// Whether the queue waits for room.
    pub fn is_blocked(&self) -> bool {
        self.blocked.is_some()
    }

    /// Sends what is queued until there is no more room. `more` says that
    /// the owner has datagrams to prepare right away: the sending task then
    /// sends these meanwhile. Returns whether that task has to start on
    /// them, for which the owner should let another thread take it: see
    /// [`make_way`].
    pub fn flush(&mut self, more: bool) -> bool {
        if self.blocked.is_some() || self.runs.is_empty() {
            return false;
        }
        let idle = self.sending.as_ref().is_none_or(Sending::is_idle);
        if idle && !more {
            if self.sockets.send(&mut self.runs) {
                self.blocked = Some(Blocked::Socket);
            }
            return false;
        }
        let sending = self
            .sending
            .get_or_insert_with(|| Sending::start(self.sockets.clone()));
        if !sending.has_room() {
            self.blocked = Some(Blocked::Queue);
            return false;
        }
        sending.hand(&mut self.runs)
    }

    /// What to wait for while blocked: room in the sending task's queue, or
    /// in a socket buffer for the first held run, with a copy of its data.
    pub fn wait(&self) -> Option<Wait> {
        let wait = match self.blocked? {
            Blocked::Queue => WaitFor::Queue(Box::pin(self.sending.as_ref()?.room())),
            Blocked::Socket => {
                let run = self.runs.front()?;
                WaitFor::Socket {
                    socket: self.sockets.get(run.to)?.clone(),
                    to: run.to,
                    segment: run.segment,
                    data: run.data.clone(),
                }
            }
        };
        Some(Wait(wait))
    }

    /// The wait ended with `result`: sends the rest.
    pub fn resumed(&mut self, result: io::Result<()>) {
        if let Err(error) = result {
            tracing::debug!(%error, "UDP send failed");
        }
        if let Some(Blocked::Socket) = self.blocked.take() {
            // It went out with the wait, or failed for good.
            self.runs.pop_front();
        }
        self.flush(false);
    }
}

/// Lets another thread of the runtime take the task this one just woke.
///
/// A woken task runs next on the thread that woke it, and no other thread
/// may take it from there. Waking itself puts the calling task in that place
/// instead: the woken one moves to the queue idle threads take from, and the
/// caller goes on here.
pub async fn make_way() {
    let mut woken = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut woken, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pair() -> (BatchUdp, BatchUdp) {
        let a = BatchUdp::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap()).unwrap();
        let b = BatchUdp::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap()).unwrap();
        (a, b)
    }

    async fn receive(socket: &BatchUdp, want: usize) -> Vec<(SocketAddr, Vec<u8>)> {
        let mut storage = vec![vec![0u8; 65_536]; BATCH_SIZE];
        let mut got = Vec::new();
        while got.len() < want {
            let mut bufs: Vec<IoSliceMut<'_>> =
                storage.iter_mut().map(|b| IoSliceMut::new(b)).collect();
            let mut meta = [Received::default(); BATCH_SIZE];
            let n = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                socket.recv(&mut bufs, &mut meta),
            )
            .await
            .expect("datagrams arrive")
            .unwrap();
            drop(bufs);
            for (m, buf) in meta[..n].iter().zip(&storage) {
                got.extend(m.datagrams(buf).map(|d| (m.from, d.to_vec())));
            }
        }
        got
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn shut_down_sender_notifies_only_its_generation() {
        let peer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = peer.local_addr().unwrap();
        let raw = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        raw.connect(to).unwrap();
        let handle = raw.try_clone().unwrap();
        let failed = CancellationToken::new();
        let socket = BatchUdp::with_failure_signal(raw, failed.clone()).unwrap();
        socket2::SockRef::from(&handle)
            .shutdown(std::net::Shutdown::Write)
            .unwrap();
        let error = socket.try_send(to, b"x", 1).unwrap_err();
        assert!(socket_is_dead(&error));
        assert!(failed.is_cancelled());
        assert!(!socket_is_dead(&io::Error::from(Errno::CONNREFUSED)));
    }

    #[tokio::test]
    async fn a_run_of_datagrams_arrives_as_sent() {
        let (a, b) = pair().await;
        let to = b.local_addr().unwrap();
        let segments = a.max_segments().min(8);
        // Equal datagrams and a shorter last one, in one send where the
        // system can.
        let mut contents = Vec::new();
        for i in 0..segments {
            let len = if i + 1 == segments { 300 } else { 1200 };
            contents.extend(std::iter::repeat_n(i as u8, len));
        }
        a.send(to, &contents, 1200).await.unwrap();
        let got = receive(&b, segments).await;
        assert_eq!(got.len(), segments);
        for (i, (from, datagram)) in got.iter().enumerate() {
            assert_eq!(*from, a.local_addr().unwrap());
            let len = if i + 1 == segments { 300 } else { 1200 };
            assert_eq!(datagram, &vec![i as u8; len], "datagram {i}");
        }
    }

    #[tokio::test]
    async fn the_outbox_sends_in_order_with_equal_datagrams_together() {
        let (a, b) = pair().await;
        let (a, to) = (Arc::new(a), b.local_addr().unwrap());
        let max = a.max_segments();
        let sockets = Sockets {
            v4: Some(a),
            v6: None,
        };
        // Five of one size, a shorter one ending the run, then another size.
        let sent: Vec<Vec<u8>> = (0..5u8)
            .map(|i| vec![i; 1200])
            .chain([vec![5; 700], vec![6; 900], vec![7; 900]])
            .collect();
        let mut outbox = Outbox::new(sockets);
        for datagram in &sent {
            outbox.push(to, datagram);
        }
        assert_eq!(outbox.len(), if max > 1 { 2 } else { sent.len() });
        assert!(!outbox.flush(false));
        assert!(outbox.is_empty() && !outbox.is_blocked());
        let got: Vec<_> = receive(&b, sent.len())
            .await
            .into_iter()
            .map(|(_, d)| d)
            .collect();
        assert_eq!(got, sent);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_sends_multiple_udp_runs_in_one_call() {
        let (a, b) = pair().await;
        let to = b.local_addr().unwrap();
        let a = Arc::new(a);
        let datagrams = [vec![1; 1200], vec![2; 1200], vec![3; 900], vec![4; 1200]];
        let mut outbox = Outbox::new(Sockets {
            v4: Some(a.clone()),
            v6: None,
        });
        for data in &datagrams {
            outbox.push(to, data);
        }
        let sent = linux_send::send_runs(&a.socket, &outbox.runs).unwrap();
        assert_eq!(sent, outbox.len());
        let got: Vec<_> = receive(&b, datagrams.len())
            .await
            .into_iter()
            .map(|(_, data)| data)
            .collect();
        assert_eq!(got, datagrams);
    }

    fn numbered(n: u32) -> Vec<u8> {
        // Sizes that end runs and start others.
        let mut datagram = vec![0; 1000 + (n as usize / 5 % 3) * 40];
        datagram[..4].copy_from_slice(&n.to_be_bytes());
        datagram
    }

    /// The owner goes back and forth between sending by itself and handing
    /// over, and meets a full queue: nothing overtakes and nothing is lost.
    #[tokio::test]
    async fn datagrams_stay_in_order_between_the_owner_and_the_sending_task() {
        const BURSTS: u32 = 400;
        let (a, b) = pair().await;
        a.set_buffer_sizes(1 << 20);
        b.set_buffer_sizes(1 << 20);
        let to = b.local_addr().unwrap();
        let mut outbox = Outbox::new(Sockets {
            v4: Some(Arc::new(a)),
            v6: None,
        });
        let (mut next, mut read, mut waited, mut inline) = (0, 0, 0, 0);
        for burst in 0..BURSTS {
            // Batches that overrun the queue, then a few lone ones. Their
            // number decides whether the task has some left by then.
            let more = burst % 2 == 0;
            for _ in 0..if more { 17 + burst % 5 } else { 3 } {
                for _ in 0..if more { 8 } else { 1 } {
                    outbox.push(to, &numbered(next));
                    next += 1;
                }
                let alone = outbox.sending.as_ref().is_none_or(Sending::is_idle);
                if outbox.flush(more) && burst % 8 == 0 {
                    make_way().await;
                }
                inline += u32::from(alone && !more);
                while let Some(mut wait) = outbox.wait() {
                    waited += 1;
                    let result = wait.ready().await;
                    outbox.resumed(result);
                }
            }
            // The receiver's buffer holds a burst.
            if !more {
                for (_, datagram) in receive(&b, (next - read) as usize).await {
                    assert_eq!(datagram, numbered(read));
                    read += 1;
                }
            }
        }
        assert_eq!(read, next);
        assert!(inline > 0, "the owner never sent by itself");
        assert!(waited > 0, "the queue was never full");
    }

    #[tokio::test]
    async fn lone_datagrams_start_no_task_and_the_task_goes_with_the_outbox() {
        let (a, b) = pair().await;
        let to = b.local_addr().unwrap();
        let a = Arc::new(a);
        let mut outbox = Outbox::new(Sockets {
            v4: Some(a.clone()),
            v6: None,
        });
        outbox.push(to, b"alone");
        assert!(!outbox.flush(false));
        assert!(outbox.sending.is_none() && outbox.is_empty());
        outbox.push(to, b"with more to come");
        assert!(outbox.flush(true));
        assert_eq!(receive(&b, 2).await.len(), 2);
        drop(outbox);
        // The port is free for the next sockets.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while Arc::strong_count(&a) > 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the sending task lets go of the socket");
    }

    #[tokio::test]
    async fn single_datagrams_go_straight_out() {
        let (a, b) = pair().await;
        let to = b.local_addr().unwrap();
        for i in 0..3u8 {
            a.try_send(to, &[i; 10], 10).unwrap();
        }
        let got: Vec<_> = receive(&b, 3).await.into_iter().map(|(_, d)| d).collect();
        assert_eq!(got, [vec![0; 10], vec![1; 10], vec![2; 10]]);
    }
}
