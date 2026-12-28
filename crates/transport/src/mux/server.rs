//! The server side of sing-box's multiplexing: reads the preface, runs the
//! session and hands each stream's request to a [`Handler`].
//!
//! Only tests use it for now: an inbound that takes multiplexed connections
//! (recognising [`destination`](super::destination)) will build on it, and
//! until then configurations cannot enable it.
use super::{StreamRequest, engine, h2mux, sing};
use crate::pool::UdpAddressing;
use rivulet_core::{
    buf::BufPool,
    component::BoxFuture,
    datagram::DatagramSession,
    stream::{Duplex, RecvStream, SendStream},
};
use std::{fmt, future::poll_fn, io, pin::Pin, sync::Arc};

/// How a server treats sessions.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Buffers for received data.
    pub pool: BufPool,
    /// Refuse sessions without padding, as sing-box's `padding` does.
    pub padding: bool,
}

/// Takes the streams of a session.
pub trait Handler: Send + Sync + 'static {
    /// Handles one stream; it runs on its own task.
    fn stream(&self, incoming: Incoming) -> BoxFuture<'static, ()>;
}

/// A stream whose request was read.
pub struct Incoming {
    request: StreamRequest,
    recv: Pin<Box<dyn RecvStream>>,
    send: Pin<Box<dyn SendStream>>,
    pool: BufPool,
}

impl fmt::Debug for Incoming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Incoming")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl Incoming {
    /// What the client asked for.
    pub fn request(&self) -> &StreamRequest {
        &self.request
    }

    /// Accepts a TCP stream: the success status goes out with the first
    /// data.
    pub fn accept_stream(self) -> Duplex {
        Duplex {
            recv: self.recv,
            send: Box::pin(sing::StatusSend::ok(self.send, self.pool)),
        }
    }

    /// Accepts a UDP stream, addressed as the request says (connected
    /// streams report the request's target as every packet's peer).
    pub fn accept_datagrams(self) -> DatagramSession {
        let addressing = self.request.udp.unwrap_or(UdpAddressing::Connected);
        let send = Box::pin(sing::StatusSend::ok(self.send, self.pool.clone()));
        DatagramSession {
            recv: Box::pin(sing::PacketRecv::new(
                self.recv,
                addressing,
                self.request.target,
                self.pool.clone(),
            )),
            send: Box::pin(sing::PacketSend::new(send, addressing, self.pool)),
        }
    }

    /// Refuses the stream with `message`.
    pub async fn reject(self, message: &str) -> io::Result<()> {
        let mut send: Pin<Box<dyn SendStream>> =
            Box::pin(sing::StatusSend::error(self.send, message, self.pool));
        poll_fn(|cx| send.as_mut().poll_close(cx)).await
    }
}

/// Serves one session over `lower` until it ends.
pub async fn serve(
    mut lower: Duplex,
    options: ServerOptions,
    handler: Arc<dyn Handler>,
) -> io::Result<()> {
    let (preface, leftover) = sing::read_preface(&mut lower.recv).await?;
    if options.padding && !preface.padding {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "non-padded multiplex session refused",
        ));
    }
    let framed = sing::framing(lower, None, preface.padding, leftover, options.pool.clone());
    let pool = options.pool;
    let spawn = |raw: Duplex| {
        let handler = handler.clone();
        let pool = pool.clone();
        tokio::spawn(async move {
            let Duplex { mut recv, send } = raw;
            let Ok((request, leftover)) = sing::read_request(&mut recv).await else {
                return;
            };
            let incoming = Incoming {
                request,
                recv: sing::prepended(leftover, recv),
                send,
                pool,
            };
            handler.stream(incoming).await;
        });
    };
    let kind = match preface.protocol {
        sing::SMUX => engine::Kind::Smux,
        sing::YAMUX => engine::Kind::Yamux,
        sing::H2MUX => return h2mux::serve(framed, pool.clone(), spawn).await,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown multiplex protocol {other}"),
            ));
        }
    };
    let session = engine::Engine::new(kind, false, framed, pool.clone());
    while let Some(raw) = poll_fn(|cx| session.poll_accept(cx)).await {
        spawn(raw);
    }
    Ok(())
}
