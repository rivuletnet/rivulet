//! Admitted flows awaiting the engine's answer.
//!
//! An inbound does not hand the engine an established connection. It hands it
//! an *offer*: the client is still waiting for the inbound protocol's reply
//! (a SOCKS5 reply, an HTTP CONNECT status line, a TCP SYN-ACK). The engine
//! picks an egress and, once the outbound is ready, accepts the offer to obtain
//! the inbound side of the flow, or rejects it with the failure that each
//! inbound translates into its own protocol's error.
//!
//! # Answer contract
//!
//! Every offer is answered at most once, because both [`StreamOffer::accept`]
//! and [`StreamOffer::reject`] consume it. An offer dropped without either call
//! counts as a rejection with [`FlowErrorKind::Io`](crate::error::FlowErrorKind::Io):
//! its implementation must release the client connection from its `Drop`
//! (closing it, plus any error reply it can send without blocking) so that an
//! abandoned offer never leaks a connection. The same holds for the futures
//! returned by `accept` and `reject`: dropping one before it completes releases
//! the connection.
use crate::{
    buf::AllocHint, component::BoxFuture, datagram::DatagramSession, error::FlowError,
    stream::Duplex,
};
use std::net::SocketAddr;

/// What the engine supplies when it accepts an offer.
///
/// Fields may be added; build it with [`AcceptReply::new`] or `Default` and the
/// `with_*` methods.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct AcceptReply {
    /// Local address the outbound actually uses, for protocols whose success
    /// reply carries it (SOCKS5 `BND.ADDR`). `None` when unknown or not
    /// applicable, for example when the engine accepts before an outbound
    /// exists in order to sniff the first bytes.
    pub bound: Option<SocketAddr>,
    /// Framing space the opposite sender needs. The inbound reserves it in the
    /// receive buffers it allocates, starting with the first chunk it returns.
    pub alloc: AllocHint,
    /// Keep the first packet of a single-destination UDP offer for an ICMP
    /// error until the engine reports its routing decision.
    pub pending_datagram_route: bool,
}
impl AcceptReply {
    /// An answer with no bound address and no reserved framing space.
    pub const fn new() -> Self {
        Self {
            bound: None,
            alloc: AllocHint::new(0, 0),
            pending_datagram_route: false,
        }
    }
    /// Sets the outbound's local address.
    pub const fn with_bound(mut self, bound: SocketAddr) -> Self {
        self.bound = Some(bound);
        self
    }
    /// Wait for routing before releasing the packet used to report an ICMP error.
    pub const fn with_pending_datagram_route(mut self, pending: bool) -> Self {
        self.pending_datagram_route = pending;
        self
    }
    /// Sets the framing space to reserve in receive buffers.
    pub const fn with_alloc(mut self, alloc: AllocHint) -> Self {
        self.alloc = alloc;
        self
    }
}

/// A TCP-like connection admitted by an inbound and waiting for the engine's
/// answer. See the [module documentation](self) for the answer contract,
/// including what dropping an offer means.
pub trait StreamOffer: Send + 'static {
    /// Completes the inbound side of the handshake (for example by sending the
    /// protocol's success reply with [`AcceptReply::bound`]) and returns the
    /// established stream.
    ///
    /// The returned receive half already honors [`AcceptReply::alloc`], as if
    /// [`RecvStream::set_alloc_hint`](crate::stream::RecvStream::set_alloc_hint)
    /// had been called before any data was read. Fails if the client went away
    /// or the reply could not be delivered; the connection is released then.
    fn accept(self: Box<Self>, reply: AcceptReply)
    -> BoxFuture<'static, Result<Duplex, FlowError>>;
    /// Refuses the connection. The inbound translates
    /// [`reason.kind`](FlowError::kind) into its protocol's error (a SOCKS5
    /// reply code, an HTTP status, a TCP reset), delivers it on a best-effort
    /// basis and releases the connection. Resolves once that is done; delivery
    /// failures are not reported because the engine has nothing left to do.
    ///
    /// With [`FlowErrorKind::Dropped`](crate::error::FlowErrorKind::Dropped)
    /// nothing is sent: the connection stays open, its input discarded, until
    /// the inbound's handshake deadline, and the future resolves when it is
    /// released. Dropping the future releases it early.
    fn reject(self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()>;
}

/// A datagram session admitted by an inbound and waiting for the engine's
/// answer. See the [module documentation](self) for the answer contract,
/// including what dropping an offer means.
///
/// The inbound owns any relay endpoint its protocol announces on acceptance
/// (the SOCKS5 UDP ASSOCIATE relay address is the inbound's own socket), so
/// [`AcceptReply::bound`] is usually `None` here: datagrams are routed per
/// destination after the session is accepted.
pub trait DatagramOffer: Send + 'static {
    /// Completes the inbound side of the session setup (for example by sending
    /// the SOCKS5 UDP ASSOCIATE reply with the relay address) and returns the
    /// established session.
    ///
    /// The returned receive half already honors [`AcceptReply::alloc`], as if
    /// [`RecvDatagrams::set_alloc_hint`](crate::datagram::RecvDatagrams::set_alloc_hint)
    /// had been called before any datagram was read. Fails if the client went
    /// away or the reply could not be delivered; the session is released then.
    fn accept(
        self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>>;
    /// Refuses the session, translating [`reason.kind`](FlowError::kind) into
    /// the protocol's error on a best-effort basis and releasing the session.
    /// Resolves once that is done; delivery failures are not reported.
    /// [`FlowErrorKind::Dropped`](crate::error::FlowErrorKind::Dropped)
    /// sends nothing, as for [`StreamOffer::reject`].
    fn reject(self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()>;
}
