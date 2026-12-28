use crate::batch_udp::BatchUdp;
#[cfg(not(target_os = "macos"))]
use crate::batch_udp::{Datagrams, Run, Sending, Way};
use quinn::{AsyncUdpSocket, UdpPoller, udp};
use rivulet_core::component::{DirectSocket, DirectUdp};
use std::{
    any::Any,
    fmt,
    future::Future,
    io::{self, IoSliceMut},
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};
#[cfg(not(target_os = "macos"))]
use std::{collections::VecDeque, sync::OnceLock};

/// A per-connection UDP transform below the QUIC driver, such as obfuscation.
///
/// Wrappers should preserve destination, source, readiness and buffer semantics;
/// advertise one segment if they need to handle datagrams individually.
pub trait SocketLayer: Send + Sync + 'static {
    /// Whether the wrapper sends to or receives from multiple peer addresses.
    fn changes_peer(&self) -> bool {
        false
    }

    /// Wraps a bound socket before Quinn starts sending or receiving.
    fn wrap(&self, socket: Arc<dyn AsyncUdpSocket>) -> io::Result<Arc<dyn AsyncUdpSocket>>;
}

/// A connection's UDP socket.
///
/// While the connection has full batches to send, a task of their own sends
/// them (see [`crate::batch_udp::sending`]): packing and encrypting the next
/// ones goes on meanwhile. Other packets leave at once, unless some of those
/// still wait, which they then follow. On macOS every send stays here.
pub(super) struct Socket {
    inner: Arc<Inner>,
    #[cfg(not(target_os = "macos"))]
    sending: OnceLock<Sending>,
}

struct Inner {
    batch: BatchUdp,
    egress: Arc<dyn DirectUdp>,
    reported: std::sync::Once,
    receiver: futures_util::task::AtomicWaker,
    #[cfg(target_os = "macos")]
    apple: super::apple::Socket,
    _guard: Option<Box<dyn Any + Send + Sync>>,
}

impl fmt::Debug for Socket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicUdpSocket")
            .field("batch", &self.inner.batch)
            .finish_non_exhaustive()
    }
}

/// The receive buffer asked for: what arrives while the connection is busy
/// with the packets before must fit, or the peer slows down for nothing.
#[cfg(not(target_vendor = "apple"))]
const RECEIVE_BUFFER: usize = 7 << 20;

/// Datagrams in one send that say more follow: quinn packs at most ten.
#[cfg(not(target_os = "macos"))]
const FULL: usize = 10;

#[cfg(not(target_os = "macos"))]
impl Drop for Socket {
    fn drop(&mut self) {
        // The last packet, which closes the connection, may still wait.
        if let Some(sending) = self.sending.take() {
            sending.finish();
        }
    }
}

#[cfg(not(target_os = "macos"))]
struct Direct(Arc<Inner>);

#[cfg(not(target_os = "macos"))]
impl Way for Direct {
    async fn send(&self, runs: &mut VecDeque<Run>) {
        for run in runs.drain(..) {
            let transmit = quinn_udp::Transmit {
                destination: run.to,
                ecn: run.ecn,
                contents: &run.data,
                segment_size: (run.segment < run.data.len()).then_some(run.segment),
                src_ip: run.from,
            };
            // It has no room: whatever else fails is lost.
            while self.0.send(&transmit).is_err() {
                if self.0.batch.writable().await.is_err() {
                    break;
                }
            }
        }
    }
}

impl Inner {
    fn report_failure(&self) {
        self.reported
            .call_once(|| self.egress.socket_failed("quic.udp"));
        self.receiver.wake();
    }

    // A send error would stop Quinn's connection driver without waking all
    // live streams. Fail the endpoint's receive side instead: losing the
    // endpoint makes the connection driver terminate *and notify* its waiters.
    fn send_result(&self, result: io::Result<()>) -> io::Result<()> {
        match result {
            Err(e) if crate::batch_udp::socket_is_dead(&e) => {
                self.report_failure();
                Ok(())
            }
            other => other,
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn send(&self, transmit: &quinn_udp::Transmit<'_>) -> io::Result<()> {
        self.accept(self.batch.try_send_transmit(transmit), transmit.destination)
    }

    /// A packet the system refused is lost, as on the way: no route or no
    /// address while the network changes, a probe over the interface's MTU,
    /// a full queue, a route without GSO. Quinn sends it again, or gives the
    /// connection up in time; an error would stop the connection's driver
    /// for good and leave its streams waiting.
    fn accept(&self, sent: io::Result<()>, to: SocketAddr) -> io::Result<()> {
        match self.send_result(sent) {
            Err(error) if error.kind() != io::ErrorKind::WouldBlock => {
                tracing::debug!(%to, %error, "QUIC send failed");
                Ok(())
            }
            result => result,
        }
    }

    fn new(socket: DirectSocket, egress: Arc<dyn DirectUdp>) -> io::Result<Self> {
        let batch = BatchUdp::new(socket.socket)?;
        // Apple's default holds four times what Linux's does.
        #[cfg(not(target_vendor = "apple"))]
        batch.set_receive_buffer_size(RECEIVE_BUFFER);
        #[cfg(target_os = "macos")]
        let apple = super::apple::Socket::new(&batch, egress.clone());
        Ok(Self {
            batch,
            egress,
            reported: std::sync::Once::new(),
            receiver: futures_util::task::AtomicWaker::new(),
            #[cfg(target_os = "macos")]
            apple,
            _guard: socket.guard,
        })
    }
}

impl Socket {
    pub(super) fn new(socket: DirectSocket, egress: Arc<dyn DirectUdp>) -> io::Result<Self> {
        Ok(Self {
            inner: Arc::new(Inner::new(socket, egress)?),
            #[cfg(not(target_os = "macos"))]
            sending: OnceLock::new(),
        })
    }
}

impl AsyncUdpSocket for Socket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(Writable {
            socket: self,
            wait: None,
        })
    }

    #[cfg(target_os = "macos")]
    fn try_send(&self, transmit: &udp::Transmit<'_>) -> io::Result<()> {
        self.inner.accept(
            self.inner.apple.try_send(self.inner.batch.io(), transmit),
            transmit.destination,
        )
    }

    #[cfg(not(target_os = "macos"))]
    fn try_send(&self, transmit: &udp::Transmit<'_>) -> io::Result<()> {
        let segment = transmit.segment_size.unwrap_or(transmit.contents.len());
        let ecn = transmit
            .ecn
            .and_then(|ecn| quinn_udp::EcnCodepoint::from_bits(ecn as u8));
        let full = transmit.contents.len() >= segment.saturating_mul(FULL).max(1);
        let sending = if full {
            Some(
                self.sending
                    .get_or_init(|| Sending::start(Direct(self.inner.clone()))),
            )
        } else {
            self.sending.get().filter(|sending| !sending.is_idle())
        };
        let Some(sending) = sending else {
            return self.inner.send(&quinn_udp::Transmit {
                destination: transmit.destination,
                ecn,
                contents: transmit.contents,
                segment_size: transmit.segment_size,
                src_ip: transmit.src_ip,
            });
        };
        if !sending.has_room() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        sending.copy(
            &Datagrams {
                to: transmit.destination,
                from: transmit.src_ip,
                ecn,
                segment,
                data: transmit.contents,
            },
            self.inner.batch.max_segments(),
        );
        Ok(())
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        buffers: &mut [IoSliceMut<'_>],
        metadata: &mut [udp::RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.inner.receiver.register(cx.waker());
        if self.inner.reported.is_completed() {
            return Poll::Ready(Err(io::ErrorKind::NotConnected.into()));
        }
        // Quinn 0.11 exposes quinn-udp 0.5's metadata; the actual socket
        // uses the same 0.6 offload layer as the other Rivulet protocols.
        let mut received = [quinn_udp::RecvMeta::default(); crate::batch_udp::BATCH_SIZE];
        let count = buffers.len().min(metadata.len()).min(received.len());
        let buffers = &mut buffers[..count];
        let received = &mut received[..count];
        #[cfg(target_os = "macos")]
        let result = ready!(
            self.inner
                .apple
                .poll_recv(&self.inner.batch, cx, buffers, received)
        );
        #[cfg(not(target_os = "macos"))]
        let result = ready!(self.inner.batch.poll_recv_meta(cx, buffers, received));
        let n = result.inspect_err(|e| {
            if crate::batch_udp::socket_is_dead(e) {
                self.inner.report_failure();
            }
        })?;
        for (out, packet) in metadata.iter_mut().zip(&received[..n]) {
            *out = udp::RecvMeta {
                addr: packet.addr,
                len: packet.len,
                stride: packet.stride,
                ecn: packet
                    .ecn
                    .and_then(|ecn| udp::EcnCodepoint::from_bits(ecn as u8)),
                dst_ip: packet.dst_ip,
            };
        }
        Poll::Ready(Ok(n))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.batch.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        #[cfg(target_os = "macos")]
        return self.inner.apple.max_segments();
        #[cfg(not(target_os = "macos"))]
        self.inner.batch.max_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.batch.gro_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner.batch.may_fragment()
    }
}

struct Writable {
    socket: Arc<Socket>,
    wait: Option<Pin<Box<dyn Future<Output = io::Result<()>> + Send + Sync>>>,
}

impl fmt::Debug for Writable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicWritable").finish_non_exhaustive()
    }
}

impl UdpPoller for Writable {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let result = ready!(
            this.wait
                .get_or_insert_with(|| {
                    let socket = this.socket.clone();
                    Box::pin(async move {
                        #[cfg(not(target_os = "macos"))]
                        if let Some(sending) = socket.sending.get()
                            && !sending.has_room()
                        {
                            sending.room().await;
                            return Ok(());
                        }
                        socket.inner.batch.writable().await
                    })
                })
                .as_mut()
                .poll(cx)
        );
        this.wait = None;
        Poll::Ready(this.socket.inner.send_result(result))
    }
}
