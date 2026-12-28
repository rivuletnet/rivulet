//! Independently driven stream halves.
//!
//! # How a stream ends
//!
//! The two halves end independently, following TCP's half-close. Every
//! implementation, whatever it runs over (a kernel socket, the userspace
//! stack, a multiplexed or encrypted stream), behaves as described here and
//! in the method documentation, so a caller relaying between two streams
//! can treat them alike.
//!
//! - **Orderly end of one direction.** [`SendStream::poll_close`] ends the
//!   sending direction after the data already accepted (a TCP FIN, an
//!   HTTP/2 `END_STREAM`); the peer's receive half then returns `None`. The
//!   other direction stays open.
//! - **Abnormal end.** A reset, a peer that stops answering or a local abort
//!   ends both directions: pending and later calls on either half return an
//!   error, of kind [`io::ErrorKind::ConnectionReset`] when the peer reset,
//!   [`io::ErrorKind::TimedOut`] when it stopped answering, and
//!   [`io::ErrorKind::ConnectionAborted`] for a local abort.
//! - **Dropping the send half without a completed `poll_close` aborts the
//!   connection**: unsent data is discarded and the peer sees an abnormal end
//!   (a TCP reset, an HTTP/2 `RST_STREAM`), never an orderly one, so a
//!   stream cut short by a failure cannot pass for a complete one. This is
//!   `close()` with `SO_LINGER` set to zero, not plain `close()`, which would
//!   send a FIN. Dropping it after `poll_close` completed changes nothing.
//! - **Dropping the receive half** is `shutdown(SHUT_RD)`: the peer is not
//!   told, and data arriving afterwards is discarded. A flow-controlled
//!   transport keeps acknowledging (or crediting) it so the peer is not
//!   stalled. Once the sending direction is also closed or dropped, data
//!   that still arrives resets the connection, as for a closed socket that
//!   receives data.
//! - **Dropping both halves** combines the two: after both directions ended
//!   in an orderly way it is a clean close; otherwise it is an abort.
//!
//! # Moving data inside the kernel
//!
//! A half running directly over a kernel TCP socket can say so through
//! [`RecvStream::raw_socket`] and [`SendStream::raw_socket`]. A relay that
//! finds a socket on both ends of a direction may then move that
//! direction's bytes between the two sockets itself (Linux `splice`)
//! instead of calling `poll_recv` and `start_send`, and afterwards end it
//! with [`SendStream::poll_close`] as usual. Every other part of the
//! contract above still applies: dropping the halves afterwards behaves the
//! same as after data moved through them.
use crate::{
    buf::{AllocHint, Buf},
    fd::BorrowedFd,
};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll},
};

/// The kernel TCP socket under a stream half, for moving data without
/// passing it through the half (see the [module documentation](self)).
///
/// Readiness follows the half's direction: readable for a receive half,
/// writable for a send half.
pub trait RawSocket: Sync {
    /// The socket's descriptor. It is nonblocking and stays open while the
    /// half exists; the caller must not close it or change its options.
    fn as_fd(&self) -> BorrowedFd<'_>;
    /// Waits until the socket may be ready for the half's direction.
    /// Readiness can be stale: an operation may still fail with
    /// [`io::ErrorKind::WouldBlock`].
    fn poll_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Runs one nonblocking operation on the socket. If it fails with
    /// [`io::ErrorKind::WouldBlock`] the readiness is cleared, so the next
    /// [`RawSocket::poll_ready`] waits for a new event.
    fn try_io(&self, op: &mut dyn FnMut() -> io::Result<usize>) -> io::Result<usize>;
}
/// The next event when a relay can take over a receive socket.
#[derive(Debug)]
pub enum Receive {
    /// A chunk to forward before taking over the socket.
    Chunk(Buf),
    /// The peer ended the direction in order.
    End,
    /// All buffered bytes have been returned. The kernel socket is now available.
    Raw,
}

/// Receives owned payload chunks. Non-EOF chunks must be nonempty.
///
/// Dropping it stops reception without telling the peer; see the
/// [module documentation](self) for what happens to data arriving later.
pub trait RecvStream: Send + 'static {
    /// Reports a successful connect at handoff. A tunnel handed out before
    /// its proxy's reply instead reports the eventual destination outcome.
    fn observe_connect(self: Pin<&mut Self>, observation: crate::flow::ConnectObservation) {
        observation.complete(true);
    }
    /// Waits for data in order, or `None` after the peer ended its sending
    /// direction in an orderly way and every byte before that was returned.
    ///
    /// After `None` every further call returns `None`. On an abnormal end
    /// (see the [module documentation](self)) it returns the error, after
    /// any chunks the implementation still holds from before the failure,
    /// and keeps returning an error.
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>>;
    /// Like [`RecvStream::poll_recv`], but a half that switches to raw I/O
    /// can report the switch immediately, even when it produced no chunk.
    /// Return [`Receive::Raw`] only when [`RecvStream::raw_socket`] is available.
    fn poll_recv_or_raw(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Receive>> {
        self.poll_recv(cx)
            .map_ok(|chunk| chunk.map_or(Receive::End, Receive::Chunk))
    }
    /// Reserves the hinted framing space in buffers allocated after this call,
    /// so chunks can be handed to the peer sender without moving the payload.
    ///
    /// Purely an optimization: chunks already allocated or queued are not
    /// affected, and a receiver that cannot honor the hint may ignore it.
    /// The default implementation does nothing.
    fn set_alloc_hint(self: Pin<&mut Self>, hint: AllocHint) {
        let _ = hint;
    }
    /// The kernel TCP socket this half reads from, when it reads one
    /// directly and holds none of the received bytes itself: every byte not
    /// yet returned by [`RecvStream::poll_recv`] is still in the socket.
    ///
    /// A half that buffered bytes (for example ones read past a handshake)
    /// returns `None` until it has returned them. Layers that transform the
    /// data (TLS, multiplexing, a userspace stack) always return `None`,
    /// the default.
    fn raw_socket(&self) -> Option<&dyn RawSocket> {
        None
    }
}
/// Tasks sharing the scheduler of a multiplexed transport connection.
pub type RelayGroup = tokio::sync::mpsc::UnboundedSender<crate::component::BoxFuture<'static, ()>>;

/// Sends owned payload chunks with explicit backpressure.
///
/// Dropping it without a completed [`SendStream::poll_close`] aborts the
/// connection; see the [module documentation](self).
pub trait SendStream: Send + 'static {
    /// A scheduler on which relays can access a shared transport without contending with its driver.
    fn relay_group(&self) -> Option<RelayGroup> {
        None
    }
    /// Recommended space for lower-layer headers.
    fn headroom(&self) -> usize;
    /// Recommended space for lower-layer trailers.
    fn tailroom(&self) -> usize;
    /// Waits for capacity to accept one chunk. Fails once the sending
    /// direction is closed or the connection ended abnormally.
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Takes ownership after a successful poll_ready.
    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()>;
    /// Waits until every accepted chunk is handed to the layer below (the
    /// kernel, the device, the stream underneath). It does not wait for the
    /// peer to acknowledge or read the data.
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Ends only the sending direction, in an orderly way, after the data
    /// already accepted (a TCP FIN): the peer's receive half returns `None`.
    /// The receive half keeps working (half-close).
    ///
    /// Completes once the end is handed to the layer below, like
    /// [`SendStream::poll_flush`], without waiting for the peer's
    /// acknowledgment. Afterwards [`SendStream::poll_ready`] and
    /// [`SendStream::start_send`] fail, and calling `poll_close` again
    /// returns `Ok`. Fails if the connection already ended abnormally.
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Local address of the underlying socket, for example the address an
    /// outbound connection is bound to (reported in a SOCKS5 `BND.ADDR`).
    ///
    /// Layers over another stream (TLS, multiplexed sessions) report the
    /// value of the stream below them. The default returns `None`, meaning
    /// unknown or not applicable.
    fn local_addr(&self) -> Option<SocketAddr> {
        None
    }
    /// Drives a pending switch to raw I/O after the last accepted chunk.
    /// The relay calls this when the source is already a raw socket.
    /// Half-streams with no dynamic switch have nothing to do here.
    fn poll_prepare_raw(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    /// The kernel TCP socket this half writes to, when it writes one
    /// directly. Bytes written to it go after every chunk accepted so far
    /// only once [`SendStream::poll_flush`] has completed, so a caller
    /// flushes before using it. Layers that transform the data return
    /// `None`, the default.
    fn raw_socket(&self) -> Option<&dyn RawSocket> {
        None
    }
}
/// Independently movable halves of one connection.
pub struct Duplex {
    /// Incoming data.
    pub recv: Pin<Box<dyn RecvStream>>,
    /// Outgoing data.
    pub send: Pin<Box<dyn SendStream>>,
}
impl std::fmt::Debug for Duplex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Duplex").finish_non_exhaustive()
    }
}
