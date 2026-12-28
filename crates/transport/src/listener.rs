//! Listening sockets that a replacement inbound instance can take over.
//!
//! The bound socket lives in a shared [`Listener`]. Each running instance
//! registers its own duplicate of the descriptor with the runtime, so an old
//! instance that stops accepting closes only its duplicate and never the
//! socket its replacement keeps using. [`Listener::close`] closes the socket
//! for every holder at once, for a graceful shutdown.
use rivulet_core::{
    cancel::CancellationToken,
    component::{Handoff, InheritedSockets},
    error::{FlowError, FlowErrorKind},
};
use rustix::io::Errno;
use std::{
    io,
    net::{SocketAddr, TcpListener as StdListener},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::{TcpListener, TcpStream};

/// Pause after an accept failure (for example descriptor exhaustion) so a
/// persistent error does not spin the loop.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

/// Binds a nonblocking UDP socket for peers that may be gone.
///
/// Every UDP socket that is not made by an [`EgressPolicy`](crate::EgressPolicy)
/// comes from here: on Windows one peer without a listener would otherwise
/// make the next receive fail for all of them.
pub fn bind_udp(addr: SocketAddr) -> io::Result<std::net::UdpSocket> {
    let socket = std::net::UdpSocket::bind(addr)?;
    socket.set_nonblocking(true)?;
    #[cfg(windows)]
    rivulet_windows::socket::ignore_unreachable_peers(rivulet_core::fd::AsFd::as_fd(&socket))?;
    Ok(socket)
}

/// A bound TCP listening socket shared between an inbound and its replacement.
#[derive(Debug)]
pub struct Listener {
    configured: SocketAddr,
    local: SocketAddr,
    /// `None` once closed.
    socket: Mutex<Option<Arc<StdListener>>>,
    /// Fires on close, ending every accept loop and its duplicate descriptor.
    closed: CancellationToken,
}

impl Listener {
    /// Reuses `inherited` when it is a [`Listener`] for the same address and
    /// otherwise binds `addr`.
    ///
    /// The address matches when it equals either the address the inherited
    /// listener was configured with or the address it is actually bound to,
    /// so changing a configured port 0 to the port it resolved to keeps the
    /// socket instead of failing to bind a port that is still in use.
    ///
    /// Sockets from another process ([`InheritedSockets`]) are taken over the
    /// same way.
    pub fn bind_or_inherit(addr: SocketAddr, inherited: Option<&Handoff>) -> io::Result<Arc<Self>> {
        if let Some(listener) = inherited
            .and_then(|resource| Arc::clone(resource).downcast::<Self>().ok())
            .filter(|listener| listener.configured == addr || listener.local == addr)
        {
            return Ok(listener);
        }
        let from_process = inherited
            .and_then(|resource| Arc::clone(resource).downcast::<InheritedSockets>().ok())
            .and_then(|sockets| sockets.take_tcp(addr));
        let socket = match from_process {
            Some(socket) => socket,
            // std enables SO_REUSEADDR on Unix, so a recently closed port rebinds.
            None => StdListener::bind(addr)?,
        };
        Self::from_bound(addr, socket)
    }

    /// Takes ownership of an existing TCP listener, preserving its resolved port.
    pub fn from_bound(addr: SocketAddr, socket: StdListener) -> io::Result<Arc<Self>> {
        socket.set_nonblocking(true)?;
        let local = socket.local_addr()?;
        Ok(Arc::new(Self {
            configured: addr,
            local,
            socket: Mutex::new(Some(Arc::new(socket))),
            closed: CancellationToken::new(),
        }))
    }

    /// The address the listener was configured with.
    pub fn configured_addr(&self) -> SocketAddr {
        self.configured
    }

    /// A duplicate of the listening socket, for another process to take
    /// over ([`InheritedSockets`]); `None` once closed.
    pub fn duplicate(&self) -> io::Result<Option<StdListener>> {
        self.socket
            .lock()
            .unwrap()
            .as_ref()
            .map(|socket| socket.try_clone())
            .transpose()
    }

    /// A weak reference to the currently listening descriptor, if any.
    pub fn socket_handle(&self) -> std::sync::Weak<StdListener> {
        self.socket
            .lock()
            .unwrap()
            .as_ref()
            .map(Arc::downgrade)
            .unwrap_or_default()
    }

    /// The address the socket is bound to, with any port 0 resolved.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Closes the socket for every holder: running accept loops end, later
    /// ones return at once, and the port refuses new connections. Connections
    /// already accepted are not affected.
    pub fn close(&self) {
        self.closed.cancel();
        self.socket.lock().unwrap().take();
    }

    /// Whether [`Listener::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    /// Accepts connections on a duplicate of the shared socket until `cancel`
    /// fires, the listener is closed or the returned future is dropped,
    /// passing each connection with its peer address to `handle`.
    ///
    pub async fn accept_loop(
        &self,
        cancel: &CancellationToken,
        handle: impl FnMut(TcpStream, SocketAddr),
    ) -> Result<(), FlowError> {
        self.accept_loop_observed(cancel, || {}, handle).await
    }

    /// Accepts across socket failures. Reports the loss once per affected
    /// generation, including when multiple reload generations share a port.
    pub async fn accept_loop_observed(
        &self,
        cancel: &CancellationToken,
        mut failed: impl FnMut(),
        mut handle: impl FnMut(TcpStream, SocketAddr),
    ) -> Result<(), FlowError> {
        let run = async {
            loop {
                let socket = {
                    let mut slot = self.socket.lock().unwrap();
                    if self.is_closed() {
                        return Ok(());
                    }
                    if slot.is_none() {
                        let rebound = StdListener::bind(self.local).and_then(|s| {
                            s.set_nonblocking(true)?;
                            Ok(Arc::new(s))
                        });
                        *slot = rebound.ok();
                    }
                    slot.clone()
                };
                let Some(socket) = socket else {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                };
                let own = socket.try_clone()?;
                // On Windows a duplicate starts out blocking.
                own.set_nonblocking(true)?;
                let listener = TcpListener::from_std(own)?;
                #[cfg(target_os = "macos")]
                let mut health = tokio::time::interval(Duration::from_secs(5));
                loop {
                    // A defunct Darwin listener may never become readable,
                    // even with incoming SYNs. XNU clears its receive buffer.
                    #[cfg(target_os = "macos")]
                    let accepted = tokio::select! {
                        _ = health.tick() => {
                            if matches!(socket2::SockRef::from(&listener).recv_buffer_size(), Ok(0)) { break; }
                            continue;
                        }
                        result = listener.accept() => result,
                    };
                    #[cfg(not(target_os = "macos"))]
                    let accepted = listener.accept().await;
                    match accepted {
                        Ok((stream, peer)) => {
                            let _ = stream.set_nodelay(true);
                            handle(stream, peer);
                        }
                        Err(e)
                            if crate::batch_udp::socket_is_dead(&e)
                                || Errno::from_io_error(&e) == Some(Errno::INVAL) =>
                        {
                            break;
                        }
                        Err(_) => tokio::time::sleep(ACCEPT_BACKOFF).await,
                    }
                }
                let removed = {
                    let mut slot = self.socket.lock().unwrap();
                    if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &socket)) {
                        slot.take();
                        true
                    } else {
                        false
                    }
                };
                if removed {
                    failed();
                }
            }
        };
        tokio::select! {
            () = cancel.cancelled() => Ok(()),
            () = self.closed.cancelled() => Ok(()),
            result = run => result.map_err(|e: io::Error| FlowError::new(FlowErrorKind::Io, e)),
        }
    }
}
