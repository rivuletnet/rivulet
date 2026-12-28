//! One packet stream per kind per HTTP session. A single writer owns the
//! stream so cancellation cannot interleave or partially abandon frames.
use crate::wire::{self, Kind, Reply};
use rivulet_core::{
    addr::Target,
    buf::{Buf, BufPool},
    component::{BoxFuture, ResolveStrategy, Resolver},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    flow::{FlowContext, LookupTrace},
    stream::{Duplex, SendStream},
};
use rivulet_transport::framer::Framer;
use std::{
    collections::{HashMap, VecDeque},
    future::poll_fn,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::AbortHandle,
    time::Instant,
};

pub(crate) struct Config {
    pub(crate) resolver: Arc<dyn Resolver>,
    pub(crate) strategy: ResolveStrategy,
    pub(crate) buffers: BufPool,
    pub(crate) compact: bool,
}

struct Queued {
    packet: Datagram,
    _budget: OwnedSemaphorePermit,
}

struct Echo {
    sent: Instant,
    sequence: u16,
    original: Queued,
}

struct Route {
    receiver: mpsc::Sender<Queued>,
    echoes: VecDeque<Echo>,
}

struct Routes {
    next: Option<u16>,
    active: HashMap<u16, Route>,
    budget: Arc<Semaphore>,
}

impl Routes {
    // Charge the storage retained by a frame, including a split chunk.
    // Slow consumers drop packets instead of blocking the shared stream.
    fn queue(&self, peer: SocketAddr, payload: Buf) -> Option<Queued> {
        let size = u32::try_from(payload.storage_len()).ok()?;
        let budget = self.budget.clone().try_acquire_many_owned(size).ok()?;
        Some(Queued {
            packet: Datagram {
                peer: Target::Socket(peer),
                payload,
            },
            _budget: budget,
        })
    }

    fn remember(&mut self, id: u16, sequence: u16, peer: SocketAddr, payload: Buf) -> bool {
        if self.budget.available_permits() < payload.storage_len() {
            // Missing responses must not permanently exhaust the echo budget.
            for route in self.active.values_mut() {
                route.expire();
            }
        }
        let Some(original) = self.queue(peer, payload) else {
            return false;
        };
        let Some(route) = self.active.get_mut(&id) else {
            return false;
        };
        route.expire();
        if route.echoes.len() >= 32 {
            route.echoes.pop_front();
        }
        route.echoes.push_back(Echo {
            sent: Instant::now(),
            sequence,
            original,
        });
        true
    }

    fn deliver(&mut self, reply: Reply, payload: Buf) {
        if let Some(sequence) = reply.sequence {
            // The endpoint echoes only metadata. Accept a positive response
            // once, matched to a live request, and restore the original bytes.
            let Some(route) = self.active.get_mut(&reply.id) else {
                return;
            };
            route.expire();
            let Some(index) = route.echoes.iter().position(|echo| {
                echo.sequence == sequence && echo.original.packet.peer == Target::Socket(reply.peer)
            }) else {
                return;
            };
            let echo = route.echoes.remove(index).expect("matched echo");
            let _ = route.receiver.try_send(echo.original);
        } else if let Some(route) = self.active.get(&reply.id)
            && let Some(packet) = self.queue(reply.peer, payload)
        {
            let _ = route.receiver.try_send(packet);
        }
    }
}

impl Route {
    fn expire(&mut self) {
        while self
            .echoes
            .front()
            .is_some_and(|e| e.sent.elapsed() >= Duration::from_secs(30))
        {
            self.echoes.pop_front();
        }
    }
}

struct Outgoing {
    frame: Buf,
    flushed: oneshot::Sender<()>,
}

type Table = Arc<Mutex<Routes>>;

async fn receive(mut reader: Framer, kind: Kind, table: &Table) -> io::Result<()> {
    while let Some((reply, payload)) =
        poll_fn(|cx| reader.poll_frame(cx, |bytes| kind.measure(bytes))).await?
    {
        if let Some(reply) = reply {
            table.lock().unwrap().deliver(reply, payload);
        }
    }
    Ok(())
}

async fn transmit(
    mut writer: Pin<Box<dyn SendStream>>,
    mut packets: mpsc::Receiver<Outgoing>,
) -> io::Result<()> {
    while let Some(packet) = packets.recv().await {
        poll_fn(|cx| writer.as_mut().poll_ready(cx)).await?;
        writer.as_mut().start_send(packet.frame)?;
        poll_fn(|cx| writer.as_mut().poll_flush(cx)).await?;
        let _ = packet.flushed.send(());
    }
    Ok(())
}

pub(crate) struct Dispatch {
    kind: Kind,
    config: Arc<Config>,
    routes: Table,
    writer: mpsc::Sender<Outgoing>,
    worker: AbortHandle,
}

impl Dispatch {
    pub(crate) fn start(kind: Kind, stream: Duplex, config: Arc<Config>) -> Arc<Self> {
        let routes = Arc::new(Mutex::new(Routes {
            next: Some(1),
            active: HashMap::new(),
            budget: Arc::new(Semaphore::new(if config.compact {
                256 << 10
            } else {
                4 << 20
            })),
        }));
        let table = routes.clone();
        let (writer, packets) = mpsc::channel(if config.compact { 8 } else { 64 });
        let reader = Framer::new(stream.recv, config.buffers.clone());
        let worker = tokio::spawn(async move {
            tokio::select! {
                _ = receive(reader, kind, &table) => {},
                _ = transmit(stream.send, packets) => {},
            }
            let mut routes = table.lock().unwrap();
            routes.next = None;
            routes.active.clear();
        })
        .abort_handle();
        Arc::new(Self {
            kind,
            config,
            routes,
            writer,
            worker,
        })
    }

    pub(crate) fn open(self: &Arc<Self>, flow: Option<&FlowContext>) -> Option<DatagramSession> {
        let mut routes = self.routes.lock().unwrap();
        let id = routes.next?;
        // Never reassign an ID on this stream. Delayed replies from a
        // closed association must not reach a new client.
        routes.next = id.checked_add(1);
        let (sender, receiver) = mpsc::channel(if self.config.compact { 8 } else { 32 });
        routes.active.insert(
            id,
            Route {
                receiver: sender,
                echoes: VecDeque::new(),
            },
        );
        let lease = Arc::new(Association {
            id,
            dispatch: self.clone(),
            trace: flow.and_then(FlowContext::lookup_trace),
        });
        Some(DatagramSession {
            recv: Box::pin(Receive {
                _lease: lease.clone(),
                receiver,
            }),
            send: Box::pin(Transmit {
                lease,
                pending: None,
                closed: false,
            }),
        })
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

struct Association {
    id: u16,
    dispatch: Arc<Dispatch>,
    trace: Option<LookupTrace>,
}

impl Drop for Association {
    fn drop(&mut self) {
        self.dispatch.routes.lock().unwrap().active.remove(&self.id);
    }
}

impl Association {
    async fn send(&self, packet: Datagram) -> io::Result<()> {
        let config = &self.dispatch.config;
        let peer = match packet.peer {
            Target::Socket(addr) => addr,
            Target::Domain(name, port) => {
                // Only this association waits on DNS. The shared stream
                // continues to service its other destinations.
                let answers = config
                    .resolver
                    .resolve_traced(&name, config.strategy, self.trace.clone())
                    .await;
                let Some(ip) = answers.ok().and_then(|ips| ips.into_iter().next()) else {
                    return Ok(());
                };
                SocketAddr::new(ip, port)
            }
        };
        let permit = self
            .dispatch
            .writer
            .reserve()
            .await
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        let frame = match self.dispatch.kind {
            Kind::Udp => wire::udp(&config.buffers, self.id, peer, packet.payload)?,
            Kind::Icmp => {
                let (sequence, frame) = wire::echo(
                    &config.buffers,
                    self.id,
                    peer.ip(),
                    packet.payload.as_slice(),
                )?;
                if !self.dispatch.routes.lock().unwrap().remember(
                    self.id,
                    sequence,
                    peer,
                    packet.payload,
                ) {
                    return Ok(());
                }
                frame
            }
        };
        let (flushed, receipt) = oneshot::channel();
        permit.send(Outgoing { frame, flushed });
        receipt.await.map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

struct Receive {
    _lease: Arc<Association>,
    receiver: mpsc::Receiver<Queued>,
}

impl RecvDatagrams for Receive {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        Poll::Ready(Ok(
            ready!(self.receiver.poll_recv(cx)).map(|entry| entry.packet)
        ))
    }
}

struct Transmit {
    lease: Arc<Association>,
    pending: Option<BoxFuture<'static, io::Result<()>>>,
    closed: bool,
}

impl SendDatagrams for Transmit {
    fn headroom(&self) -> usize {
        self.lease.dispatch.kind.headroom()
    }
    fn tailroom(&self) -> usize {
        0
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closed || self.lease.dispatch.writer.is_closed() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.as_mut().poll_flush(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        if self.closed || self.pending.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let lease = self.lease.clone();
        self.pending = Some(Box::pin(async move { lease.send(packet).await }));
        Ok(())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(future) = &mut self.pending {
            let result = ready!(future.as_mut().poll(cx));
            self.pending = None;
            return Poll::Ready(result);
        }
        Poll::Ready(Ok(()))
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.closed = true;
        self.as_mut().poll_flush(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{addr::DomainName, compat, error::FlowError};
    use std::net::IpAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    struct Example;
    impl Resolver for Example {
        fn resolve<'a>(
            &'a self,
            name: &'a DomainName,
            strategy: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            assert_eq!(name.as_str(), "target.test");
            assert_eq!(strategy, ResolveStrategy::Ipv6Only);
            Box::pin(async { Ok(vec!["2001:db8::42".parse().unwrap()]) })
        }
    }

    fn pair(kind: Kind) -> (Arc<Dispatch>, DuplexStream) {
        let buffers = BufPool::new(1024 * 1024);
        let (client, server) = tokio::io::duplex(4096);
        let config = Config {
            resolver: Arc::new(Example),
            strategy: ResolveStrategy::Ipv6Only,
            buffers: buffers.clone(),
            compact: true,
        };
        (
            Dispatch::start(kind, compat::from_tokio(client, buffers), Arc::new(config)),
            server,
        )
    }

    async fn send(flow: &mut DatagramSession, port: u16, bytes: &[u8]) {
        let mut payload = BufPool::new(512).allocate(0, bytes.len(), 0);
        payload.append(bytes);
        poll_fn(|cx| flow.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        flow.send
            .as_mut()
            .start_send(Datagram {
                peer: Target::Domain(DomainName::new("target.test").unwrap(), port),
                payload,
            })
            .unwrap();
        poll_fn(|cx| flow.send.as_mut().poll_flush(cx))
            .await
            .unwrap();
    }

    async fn receive(flow: &mut DatagramSession) -> Option<Datagram> {
        tokio::time::timeout(
            Duration::from_secs(2),
            poll_fn(|cx| flow.recv.as_mut().poll_recv(cx)),
        )
        .await
        .unwrap()
        .unwrap()
    }

    #[tokio::test]
    async fn a_full_queue_does_not_block_another_flow_to_the_same_peer() {
        let (dispatch, mut peer) = pair(Kind::Udp);
        let mut slow = dispatch.open(None).unwrap();
        let mut fast = dispatch.open(None).unwrap();
        for (session, count, value) in [(&mut slow, 32, 1), (&mut fast, 1, 2)] {
            send(session, 53, &[value]).await;
            let mut request = [0; 42];
            peer.read_exact(&mut request).await.unwrap();
            let reply = [
                &37u32.to_be_bytes()[..],
                &request[22..40],
                &request[4..22],
                &request[41..],
            ]
            .concat();
            peer.write_all(&reply.repeat(count)).await.unwrap();
        }
        let response = receive(&mut fast).await.unwrap();
        assert_eq!(response.payload.as_slice(), &[2]);
        assert_eq!(
            response.peer,
            Target::Socket("[2001:db8::42]:53".parse().unwrap())
        );
        assert_eq!(receive(&mut slow).await.unwrap().payload.as_slice(), &[1]);
        peer.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(receive(&mut fast).await.is_none());
        assert!(dispatch.open(None).is_none());
    }

    #[tokio::test]
    async fn only_a_matching_echo_reply_returns_the_original_data() {
        let (dispatch, mut peer) = pair(Kind::Icmp);
        let mut session = dispatch.open(None).unwrap();
        send(&mut session, 0, &[1, 2, 7, 8, 9]).await;
        let mut request = [0; 23];
        peer.read_exact(&mut request).await.unwrap();
        assert_eq!(&request[18..], &[1, 2, 64, 0, 3]);
        for tail in [[129, 0, 1, 3], [1, 0, 1, 2], [129, 0, 1, 2], [129, 0, 1, 2]] {
            peer.write_all(&request[..18]).await.unwrap();
            peer.write_all(&tail).await.unwrap();
        }
        peer.shutdown().await.unwrap();
        let response = receive(&mut session).await.unwrap();
        assert_eq!(response.payload.as_slice(), &[1, 2, 7, 8, 9]);
        assert!(receive(&mut session).await.is_none());
    }
}
