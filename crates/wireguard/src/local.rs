//! Traffic of a stack endpoint that does not take the routing rules:
//! connections from peers to the endpoint's own address go straight to the
//! same port on loopback, as an operating system delivers them; and (for a
//! Tailscale exit node with `exit_node_allow_lan_access`) UDP to local
//! networks leaves through the engine's direct outbound while the rest of
//! the session goes through the tailnet.
use rivulet_core::{
    addr::Target,
    buf::AllocHint,
    component::Dialer,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    flow::FlowContext,
    offer::{AcceptReply, DatagramOffer, StreamOffer},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    future::poll_fn,
    io,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

/// Copies one direction of a stream until its end, then closes the other
/// side's sending half.
async fn pump(
    mut from: Pin<Box<dyn RecvStream>>,
    mut to: Pin<Box<dyn SendStream>>,
) -> io::Result<()> {
    while let Some(buf) = poll_fn(|cx| from.as_mut().poll_recv(cx)).await? {
        poll_fn(|cx| to.as_mut().poll_ready(cx)).await?;
        to.as_mut().start_send(buf)?;
        poll_fn(|cx| to.as_mut().poll_flush(cx)).await?;
    }
    poll_fn(|cx| to.as_mut().poll_close(cx)).await
}

/// Relays two streams until both directions ended, or one failed.
pub async fn relay(a: Duplex, b: Duplex) {
    let up = pump(a.recv, b.send);
    let down = pump(b.recv, a.send);
    tokio::pin!(up, down);
    tokio::select! {
        result = &mut up => if result.is_ok() { let _ = down.await; },
        result = &mut down => if result.is_ok() { let _ = up.await; },
    }
}

/// Delivers a TCP connection from the tailnet to `ctx`'s target (loopback)
/// with `dialer`: a refused port refuses the tailnet client too.
pub async fn deliver_stream(
    offer: Box<dyn StreamOffer>,
    ctx: FlowContext,
    dialer: Arc<dyn Dialer>,
) {
    let target = ctx.original_target().clone();
    let local = match dialer.connect(&ctx, &target).await {
        Ok(local) => local,
        Err(error) => {
            tracing::debug!(?target, %error, "local service refused a tailnet connection");
            offer.reject(error).await;
            return;
        }
    };
    let Ok(client) = offer.accept(AcceptReply::new()).await else {
        return;
    };
    relay(client, local).await;
}

/// Copies datagrams one way until the source ends.
async fn pump_datagrams(
    from: &mut Pin<Box<dyn RecvDatagrams>>,
    to: &mut Pin<Box<dyn SendDatagrams>>,
) -> io::Result<()> {
    while let Some(datagram) = poll_fn(|cx| from.as_mut().poll_recv(cx)).await? {
        poll_fn(|cx| to.as_mut().poll_ready(cx)).await?;
        to.as_mut().start_send(datagram)?;
        poll_fn(|cx| to.as_mut().poll_flush(cx)).await?;
    }
    Ok(())
}

/// Delivers a UDP session from the tailnet to loopback with `dialer`,
/// until the tailnet side ends (the stack's idle timeout) or either side
/// fails.
pub async fn deliver_datagrams(
    offer: Box<dyn DatagramOffer>,
    ctx: FlowContext,
    dialer: Arc<dyn Dialer>,
) {
    let local = match dialer.open_datagrams(&ctx).await {
        Ok(local) => local,
        Err(error) => {
            offer.reject(error).await;
            return;
        }
    };
    let Ok(client) = offer.accept(AcceptReply::new()).await else {
        return;
    };
    let (mut client_recv, mut client_send) = (client.recv, client.send);
    let (mut local_recv, mut local_send) = (local.recv, local.send);
    tokio::select! {
        _ = pump_datagrams(&mut client_recv, &mut local_send) => {}
        _ = pump_datagrams(&mut local_recv, &mut client_send) => {}
    }
}

/// Says which destinations take the second session.
pub type Bypass = Arc<dyn Fn(IpAddr) -> bool + Send + Sync>;

/// One datagram session over two: destinations `bypass` picks go to the
/// second, the rest to the first; what either receives comes out of one.
pub fn split(first: DatagramSession, second: DatagramSession, bypass: Bypass) -> DatagramSession {
    DatagramSession {
        recv: Box::pin(Merged {
            sessions: [first.recv, second.recv],
            next: 0,
        }),
        send: Box::pin(Split {
            sessions: [first.send, second.send],
            bypass,
        }),
    }
}

struct Merged {
    sessions: [Pin<Box<dyn RecvDatagrams>>; 2],
    /// Which one to poll first, alternating for fairness.
    next: usize,
}

impl RecvDatagrams for Merged {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let this = &mut *self;
        let first = this.next;
        this.next = 1 - this.next;
        let mut ended = 0;
        for i in [first, 1 - first] {
            match this.sessions[i].as_mut().poll_recv(cx) {
                Poll::Ready(Ok(Some(datagram))) => return Poll::Ready(Ok(Some(datagram))),
                Poll::Ready(Ok(None)) => ended += 1,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => {}
            }
        }
        // Either side ending ends the session, as the tailnet side does on
        // its idle timeout.
        if ended > 0 {
            return Poll::Ready(Ok(None));
        }
        Poll::Pending
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        for session in &mut self.sessions {
            session.as_mut().set_alloc_hint(hint);
        }
    }
}

struct Split {
    sessions: [Pin<Box<dyn SendDatagrams>>; 2],
    bypass: Bypass,
}

impl Split {
    fn index(&self, peer: &Target) -> usize {
        match peer {
            Target::Socket(addr) if (self.bypass)(addr.ip()) => 1,
            _ => 0,
        }
    }
}

impl SendDatagrams for Split {
    fn headroom(&self) -> usize {
        self.sessions
            .iter()
            .map(|s| s.headroom())
            .max()
            .unwrap_or(0)
    }
    fn tailroom(&self) -> usize {
        self.sessions
            .iter()
            .map(|s| s.tailroom())
            .max()
            .unwrap_or(0)
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // The next destination is unknown: both must take a datagram.
        for session in &mut self.sessions {
            ready!(session.as_mut().poll_ready(cx))?;
        }
        Poll::Ready(Ok(()))
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let i = self.index(&packet.peer);
        self.sessions[i].as_mut().start_send(packet)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        for session in &mut self.sessions {
            ready!(session.as_mut().poll_flush(cx))?;
        }
        Poll::Ready(Ok(()))
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        for session in &mut self.sessions {
            ready!(session.as_mut().poll_close(cx))?;
        }
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::buf::BufPool;
    use std::{collections::VecDeque, sync::Mutex};

    /// A session that records what it sends and yields what it was given.
    #[derive(Clone, Default)]
    struct Fake {
        sent: Arc<Mutex<Vec<Target>>>,
        incoming: Arc<Mutex<VecDeque<Datagram>>>,
    }

    impl RecvDatagrams for Fake {
        fn poll_recv(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<io::Result<Option<Datagram>>> {
            match self.incoming.lock().unwrap().pop_front() {
                Some(d) => Poll::Ready(Ok(Some(d))),
                None => Poll::Pending,
            }
        }
    }
    impl SendDatagrams for Fake {
        fn headroom(&self) -> usize {
            0
        }
        fn tailroom(&self) -> usize {
            0
        }
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn start_send(self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
            self.sent.lock().unwrap().push(packet.peer);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    fn session(fake: &Fake) -> DatagramSession {
        DatagramSession {
            recv: Box::pin(fake.clone()),
            send: Box::pin(fake.clone()),
        }
    }

    #[tokio::test]
    async fn lan_destinations_take_the_second_session() {
        let pool = BufPool::new(1 << 16);
        let (tailnet, lan) = (Fake::default(), Fake::default());
        let bypass: Bypass = Arc::new(|ip: IpAddr| match ip {
            IpAddr::V4(v4) => v4.is_private(),
            IpAddr::V6(_) => false,
        });
        let mut split = split(session(&tailnet), session(&lan), bypass);
        for to in ["192.168.1.10:53", "203.0.113.7:53"] {
            let datagram = Datagram {
                peer: Target::Socket(to.parse().unwrap()),
                payload: pool.allocate(0, 4, 0),
            };
            poll_fn(|cx| split.send.as_mut().poll_ready(cx))
                .await
                .unwrap();
            split.send.as_mut().start_send(datagram).unwrap();
        }
        assert_eq!(
            *lan.sent.lock().unwrap(),
            [Target::Socket("192.168.1.10:53".parse().unwrap())]
        );
        assert_eq!(
            *tailnet.sent.lock().unwrap(),
            [Target::Socket("203.0.113.7:53".parse().unwrap())]
        );
        lan.incoming.lock().unwrap().push_back(Datagram {
            peer: Target::Socket("192.168.1.10:53".parse().unwrap()),
            payload: pool.allocate(0, 4, 0),
        });
        let got = poll_fn(|cx| split.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.peer, Target::Socket("192.168.1.10:53".parse().unwrap()));
    }
}
