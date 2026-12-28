//! The client side of a UDP association: datagrams framed with the SOCKS5
//! UDP request header (RFC 1928 section 7) and exchanged with the server's
//! relay over the lower dialer's datagram session.
//!
//! The association lives as long as its TCP control connection. It ends
//! when the server closes that connection, when the outbound instance is
//! cancelled, or when both halves are dropped; whichever happens first
//! closes the control connection.
use crate::codec::{self, MAX_UDP_HEADER};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, BufPool},
    cancel::CancellationToken,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    stream::Duplex,
};
use std::{
    future::{Future, poll_fn},
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};

/// How long closing the control connection may wait for the layer below.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Where datagrams for the server's relay go: `BND.ADDR` and `BND.PORT`
/// from the reply, except that the configured server's host takes the
/// place of
///
/// - an unspecified address (`0.0.0.0` or `::`), which many servers send
///   to mean "the address you reached me at";
/// - a loopback address when the server is not on loopback: a server
///   listening on loopback behind a port forward or NAT (an emulator
///   reaching its host as `10.0.2.2`, a container's published port) names
///   its own loopback, where this side would only reach itself.
pub(crate) fn relay_target(bound: Target, server: &Target) -> Target {
    let Target::Socket(addr) = bound else {
        return bound;
    };
    let ip = addr.ip().to_canonical();
    let replace = ip.is_unspecified() || (ip.is_loopback() && !on_loopback(server));
    if !replace {
        return bound;
    }
    match server {
        Target::Socket(server) => Target::Socket((server.ip(), addr.port()).into()),
        Target::Domain(name, _) => Target::Domain(name.clone(), addr.port()),
    }
}

/// Whether the configured server is on this machine's loopback, by address
/// or by the name `localhost`.
fn on_loopback(server: &Target) -> bool {
    match server {
        Target::Socket(addr) => addr.ip().to_canonical().is_loopback(),
        Target::Domain(name, _) => {
            let name = name.as_str().trim_end_matches('.');
            name.eq_ignore_ascii_case("localhost")
                || name.to_ascii_lowercase().ends_with(".localhost")
        }
    }
}

/// Whether a datagram from `from` came from the relay. A relay named by a
/// domain is recognised by its port alone, since the lower session reports
/// the address the name resolved to.
fn from_relay(relay: &Target, from: &Target) -> bool {
    match (relay, from) {
        (Target::Socket(relay), Target::Socket(from)) => {
            relay.port() == from.port() && relay.ip().to_canonical() == from.ip().to_canonical()
        }
        (Target::Domain(_, port), Target::Socket(from)) => *port == from.port(),
        (relay, from) => relay == from,
    }
}

/// Cancels the association when the last half is dropped.
struct EndOnDrop(CancellationToken);
impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Starts the association: watches `control` until it closes and returns the
/// halves exchanging datagrams with `relay` over `lower`.
pub(crate) fn session(
    control: Duplex,
    lower: DatagramSession,
    relay: Target,
    pool: BufPool,
    end: CancellationToken,
) -> DatagramSession {
    tokio::spawn(watch(control, end.clone()));
    let guard = Arc::new(EndOnDrop(end.clone()));
    let relay = Arc::new(relay);
    DatagramSession {
        recv: Box::pin(Receiver {
            lower: lower.recv,
            relay: relay.clone(),
            ended: Box::pin(end.clone().cancelled_owned()),
            _guard: guard.clone(),
        }),
        send: Box::pin(Sender {
            lower: lower.send,
            relay,
            pool,
            end,
            _guard: guard,
        }),
    }
}

/// Holds the control connection open until the server closes it or the
/// association ends, then closes it.
async fn watch(mut control: Duplex, end: CancellationToken) {
    // The server sends nothing more on the control connection; read only to
    // notice when it closes.
    let closed = poll_fn(|cx| {
        loop {
            match ready!(control.recv.as_mut().poll_recv(cx)) {
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return Poll::Ready(()),
            }
        }
    });
    tokio::select! {
        () = closed => end.cancel(),
        () = end.cancelled() => {}
    }
    let close = poll_fn(|cx| control.send.as_mut().poll_close(cx));
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, close).await;
}

struct Receiver {
    lower: Pin<Box<dyn RecvDatagrams>>,
    relay: Arc<Target>,
    ended: Pin<Box<dyn Future<Output = ()> + Send>>,
    _guard: Arc<EndOnDrop>,
}

impl RecvDatagrams for Receiver {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let this = &mut *self;
        if this.ended.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(None));
        }
        loop {
            let Some(mut datagram) = ready!(this.lower.as_mut().poll_recv(cx))? else {
                return Poll::Ready(Ok(None));
            };
            if !from_relay(&this.relay, &datagram.peer) {
                continue;
            }
            // Fragments (reassembly is not supported) and malformed headers
            // are dropped like any lost datagram.
            let Ok(Some((peer, header))) = codec::parse_udp_header(datagram.payload.as_slice())
            else {
                continue;
            };
            datagram.payload.advance(header);
            datagram.peer = peer;
            return Poll::Ready(Ok(Some(datagram)));
        }
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        // The lower session reserves the hint in front of the SOCKS5
        // header, so it is still there once the header is skipped.
        self.lower.as_mut().set_alloc_hint(hint);
    }
}

struct Sender {
    lower: Pin<Box<dyn SendDatagrams>>,
    relay: Arc<Target>,
    pool: BufPool,
    end: CancellationToken,
    _guard: Arc<EndOnDrop>,
}

impl Sender {
    fn check(&self) -> io::Result<()> {
        if self.end.is_cancelled() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(())
    }
}

impl SendDatagrams for Sender {
    fn headroom(&self) -> usize {
        MAX_UDP_HEADER + self.lower.headroom()
    }

    fn tailroom(&self) -> usize {
        self.lower.tailroom()
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check()?;
        self.lower.as_mut().poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        self.check()?;
        let mut header = [0; MAX_UDP_HEADER];
        let len = codec::encode_udp_header(&mut header, &packet.peer);
        let mut payload = packet.payload;
        if !payload.prepend(&header[..len]) {
            // The caller did not reserve the advertised headroom; copy once.
            let lower = self.lower.headroom();
            let mut framed =
                self.pool
                    .allocate(lower, len + payload.as_slice().len(), self.lower.tailroom());
            framed.append(&header[..len]);
            framed.append(payload.as_slice());
            payload = framed;
        }
        let peer = (*self.relay).clone();
        self.lower.as_mut().start_send(Datagram { peer, payload })
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::DomainName;

    fn socket(s: &str) -> Target {
        Target::Socket(s.parse().unwrap())
    }

    #[test]
    fn unspecified_relay_is_the_server() {
        let domain = Target::Domain(DomainName::new("proxy.example").unwrap(), 1080);
        assert_eq!(
            relay_target(socket("0.0.0.0:4000"), &socket("192.0.2.1:1080")),
            socket("192.0.2.1:4000")
        );
        assert_eq!(
            relay_target(socket("[::]:4000"), &socket("[2001:db8::1]:1080")),
            socket("[2001:db8::1]:4000")
        );
        assert_eq!(
            relay_target(socket("0.0.0.0:4000"), &domain),
            Target::Domain(DomainName::new("proxy.example").unwrap(), 4000)
        );
        assert_eq!(
            relay_target(socket("198.51.100.7:4000"), &domain),
            socket("198.51.100.7:4000")
        );
    }

    #[test]
    fn loopback_relay_of_a_remote_server_is_the_server() {
        // Behind a port forward: reached as 10.0.2.2, listening on loopback.
        assert_eq!(
            relay_target(socket("127.0.0.1:4000"), &socket("10.0.2.2:1080")),
            socket("10.0.2.2:4000")
        );
        assert_eq!(
            relay_target(socket("[::1]:4000"), &socket("192.0.2.1:1080")),
            socket("192.0.2.1:4000")
        );
        let domain = Target::Domain(DomainName::new("proxy.example").unwrap(), 1080);
        assert_eq!(
            relay_target(socket("127.0.0.1:4000"), &domain),
            Target::Domain(DomainName::new("proxy.example").unwrap(), 4000)
        );
        // A server on loopback really has its relay there.
        for server in [
            socket("127.0.0.1:1080"),
            socket("[::1]:1080"),
            Target::Domain(DomainName::new("localhost").unwrap(), 1080),
        ] {
            assert_eq!(
                relay_target(socket("127.0.0.1:4000"), &server),
                socket("127.0.0.1:4000"),
                "{server:?}"
            );
        }
    }

    #[test]
    fn recognises_the_relay() {
        let relay = socket("192.0.2.1:4000");
        assert!(from_relay(&relay, &socket("192.0.2.1:4000")));
        assert!(from_relay(&relay, &socket("[::ffff:192.0.2.1]:4000")));
        assert!(!from_relay(&relay, &socket("192.0.2.1:4001")));
        assert!(!from_relay(&relay, &socket("192.0.2.2:4000")));
        let named = Target::Domain(DomainName::new("relay").unwrap(), 4000);
        assert!(from_relay(&named, &socket("203.0.113.9:4000")));
        assert!(!from_relay(&named, &socket("203.0.113.9:53")));
    }
}
