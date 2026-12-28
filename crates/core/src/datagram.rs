//! Peer-addressed datagram sessions.
//!
//! A session of an ICMP flow ([`crate::flow::Network::Icmp`]) carries echo
//! messages: the peer is the pinged address with port 0, the payload the
//! sequence number (two bytes, big endian) followed by the echo data. The
//! identifier belongs to each hop: the side that writes the packets picks it.
//!
//! A session of another IP protocol ([`crate::flow::Network::Ip`]) carries
//! IP payloads: the peer is the other host with port 0, the payload what
//! follows the IP header.
use crate::{
    addr::Target,
    buf::{AllocHint, Buf},
};
/// One message and its per-packet peer.
#[derive(Debug)]
pub struct Datagram {
    /// Source when receiving, destination when sending.
    pub peer: Target,
    /// Message bytes, possibly empty.
    pub payload: Buf,
}
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
/// Receives complete datagrams, including empty datagrams.
pub trait RecvDatagrams: Send + 'static {
    /// Waits for data, or None after session end.
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Datagram>>>;
    /// Takes the next already buffered datagram only if its peer matches.
    /// Never reads the socket, waits for more data or skips another peer.
    fn take_buffered_for(self: Pin<&mut Self>, _peer: &Target) -> Option<Datagram> {
        None
    }
    /// Completes a pending single-destination route decision. A refusal lets
    /// the inbound report an error for the original packet. Multiplexed
    /// protocols without per-destination replies need no action.
    fn finish_route(self: Pin<&mut Self>, _refusal: Option<crate::error::FlowErrorKind>) {}
    /// Reserves the hinted framing space in payload buffers allocated after
    /// this call, so datagrams can be handed to the peer sender without moving
    /// the payload.
    ///
    /// Purely an optimization: datagrams already allocated or queued are not
    /// affected, and a receiver that cannot honor the hint may ignore it.
    /// The default implementation does nothing.
    fn set_alloc_hint(self: Pin<&mut Self>, hint: AllocHint) {
        let _ = hint;
    }
}
/// Sends owned payload datagrams with explicit backpressure.
pub trait SendDatagrams: Send + 'static {
    /// Recommended space for lower-layer headers.
    fn headroom(&self) -> usize;
    /// Recommended space for lower-layer trailers.
    fn tailroom(&self) -> usize;
    /// Waits for capacity to accept one datagram.
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Takes ownership after a successful poll_ready.
    fn start_send(self: Pin<&mut Self>, packet: Datagram) -> io::Result<()>;
    /// Waits for all queued datagrams to flush.
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Flushes and closes only the sending direction.
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
}
/// Independently movable halves of one session.
pub struct DatagramSession {
    /// Incoming data.
    pub recv: Pin<Box<dyn RecvDatagrams>>,
    /// Outgoing data.
    pub send: Pin<Box<dyn SendDatagrams>>,
}
impl std::fmt::Debug for DatagramSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatagramSession").finish_non_exhaustive()
    }
}
