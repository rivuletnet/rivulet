//! Resolve named destinations for datagrams sent through the IP stack.
use rivulet_core::{
    addr::{DomainName, Target},
    component::BoxFuture,
    datagram::{Datagram, SendDatagrams},
    error::FlowError,
};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};

/// Resolves a name to the address datagrams go to.
pub type Resolve =
    Arc<dyn Fn(DomainName) -> BoxFuture<'static, Result<IpAddr, FlowError>> + Send + Sync>;

/// How long a resolved name is reused for datagrams.
const NAME_TTL: Duration = Duration::from_secs(30);
/// Names remembered per session.
const NAME_CACHE: usize = 256;

/// A datagram waiting for its name: the lookup, the name, the port and the
/// payload.
type Resolving = (
    BoxFuture<'static, Result<IpAddr, FlowError>>,
    DomainName,
    u16,
    rivulet_core::buf::Buf,
);

/// The send half of a session through the stack, which sends only to
/// addresses: datagrams to a name go to the address it resolves to. While a
/// name resolves, the session takes no further datagram; one whose name
/// does not resolve is dropped, as the network would.
pub struct ResolvingSend {
    inner: Pin<Box<dyn SendDatagrams>>,
    resolve: Resolve,
    cache: HashMap<DomainName, (IpAddr, Instant)>,
    resolving: Option<Resolving>,
    resolved: Option<Datagram>,
}

impl std::fmt::Debug for ResolvingSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvingSend")
            .field("cached", &self.cache.len())
            .finish_non_exhaustive()
    }
}

impl ResolvingSend {
    /// Wraps the send half `inner`, resolving names with `resolve`.
    pub fn new(inner: Pin<Box<dyn SendDatagrams>>, resolve: Resolve) -> Self {
        Self {
            inner,
            resolve,
            cache: HashMap::new(),
            resolving: None,
            resolved: None,
        }
    }

    /// Finishes a pending resolution and hands its datagram on.
    fn poll_pending(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            if self.resolved.is_some() {
                ready!(self.inner.as_mut().poll_ready(cx))?;
                let datagram = self.resolved.take().expect("checked");
                self.inner.as_mut().start_send(datagram)?;
                continue;
            }
            let Some((future, ..)) = &mut self.resolving else {
                return Poll::Ready(Ok(()));
            };
            let result = ready!(future.as_mut().poll(cx));
            let (_, name, port, payload) = self.resolving.take().expect("checked");
            match result {
                Ok(ip) => {
                    if self.cache.len() >= NAME_CACHE {
                        let now = Instant::now();
                        self.cache.retain(|_, (_, until)| *until > now);
                        if self.cache.len() >= NAME_CACHE {
                            self.cache.clear();
                        }
                    }
                    self.cache.insert(name, (ip, Instant::now() + NAME_TTL));
                    self.resolved = Some(Datagram {
                        peer: Target::Socket(SocketAddr::new(ip, port)),
                        payload,
                    });
                }
                Err(error) => {
                    tracing::debug!(name = name.as_str(), %error, "datagram to an unresolved name dropped");
                }
            }
        }
    }
}

impl SendDatagrams for ResolvingSend {
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_pending(cx))?;
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        match packet.peer {
            Target::Socket(_) => self.inner.as_mut().start_send(packet),
            Target::Domain(name, port) => {
                let cached = self
                    .cache
                    .get(&name)
                    .filter(|(_, until)| *until > Instant::now())
                    .map(|(ip, _)| *ip);
                if let Some(ip) = cached {
                    return self.inner.as_mut().start_send(Datagram {
                        peer: Target::Socket(SocketAddr::new(ip, port)),
                        payload: packet.payload,
                    });
                }
                if self.resolving.is_some() || self.resolved.is_some() {
                    return Err(io::Error::other("start_send without a ready poll_ready"));
                }
                let future = (self.resolve)(name.clone());
                self.resolving = Some((future, name, port, packet.payload));
                Ok(())
            }
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_pending(cx))?;
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_pending(cx))?;
        self.inner.as_mut().poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::buf::BufPool;
    use std::{future::poll_fn, sync::Mutex};

    /// A send half that records what it is given.
    struct Record(Arc<Mutex<Vec<Target>>>);
    impl SendDatagrams for Record {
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
            self.0.lock().unwrap().push(packet.peer);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn datagrams_to_names_go_to_their_addresses() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let lookups = Arc::new(Mutex::new(0));
        let counter = lookups.clone();
        let resolve: Resolve = Arc::new(move |name: DomainName| {
            *counter.lock().unwrap() += 1;
            Box::pin(async move {
                match name.as_str() {
                    "peer.tailnet.example" => Ok("100.64.0.2".parse().unwrap()),
                    _ => Err(FlowError::new(
                        rivulet_core::error::FlowErrorKind::Dns,
                        "no such name",
                    )),
                }
            })
        });
        let mut send = Box::pin(ResolvingSend::new(Box::pin(Record(sent.clone())), resolve));
        let pool = BufPool::new(1 << 16);
        let datagram = |peer: Target| Datagram {
            peer,
            payload: pool.allocate(0, 1, 0),
        };
        let name = |n: &str| DomainName::new(n).unwrap();
        for peer in [
            Target::Domain(name("peer.tailnet.example"), 53),
            Target::Domain(name("peer.tailnet.example"), 54),
            Target::Domain(name("gone.example"), 53),
            Target::Socket("100.64.0.3:7".parse().unwrap()),
        ] {
            poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
            send.as_mut().start_send(datagram(peer)).unwrap();
        }
        poll_fn(|cx| send.as_mut().poll_flush(cx)).await.unwrap();
        let sent: Vec<String> = sent
            .lock()
            .unwrap()
            .iter()
            .map(|t| match t {
                Target::Socket(a) => a.to_string(),
                Target::Domain(n, p) => format!("{}:{p}", n.as_str()),
            })
            .collect();
        assert_eq!(sent, ["100.64.0.2:53", "100.64.0.2:54", "100.64.0.3:7"]);
        assert_eq!(
            *lookups.lock().unwrap(),
            2,
            "the second datagram reused the name"
        );
    }
}
