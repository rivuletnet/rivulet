//! DNS over TCP and TLS: one reused connection with pipelined queries (RFC 7766).
use super::{Common, IDLE_TIMEOUT, Transport, flow, random_id};
use crate::{
    message::{self, Question},
    upstream::{Exchange, ServerContext, ServerInfo, Upstream},
};
use hickory_proto::op::Message;
use ipnet::IpNet;
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    compat,
    component::{BoxFuture, Dialer},
    error::{FlowError, FlowErrorKind},
    flow::Network,
    stream::Duplex,
    tag::Tag,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
    time::{Instant, sleep_until},
};

type Reply = oneshot::Sender<Result<(u16, Message), FlowError>>;
struct Request {
    frame: Vec<u8>,
    reply: Reply,
}
struct Connection {
    egress: Option<String>,
    requests: mpsc::Sender<Request>,
    alive: Arc<AtomicBool>,
    /// The `epoch` the connection was started in.
    epoch: u64,
}

pub(crate) struct StreamUpstream {
    common: Common,
    transport: Arc<Transport>,
    connection: tokio::sync::Mutex<Option<Connection>>,
    /// Bumped by [`Upstream::reset`]; connections from an earlier epoch are
    /// not reused, even one that was still connecting during the reset.
    epoch: AtomicU64,
    cancel: CancellationToken,
}
impl StreamUpstream {
    pub(crate) fn new(common: Common, transport: Transport, ctx: &ServerContext) -> Self {
        Self {
            common,
            transport: Arc::new(transport),
            connection: tokio::sync::Mutex::new(None),
            epoch: AtomicU64::new(0),
            cancel: ctx.build.cancel.child_token(),
        }
    }
    // Returns a live connection's request queue and whether it was just opened.
    async fn requests(&self) -> Result<(mpsc::Sender<Request>, bool), FlowError> {
        let mut slot = self.connection.lock().await;
        let epoch = self.epoch.load(Ordering::Acquire);
        if let Some(c) = slot.as_ref()
            && c.alive.load(Ordering::Acquire)
            && c.epoch == epoch
        {
            if let Some(tag) = &c.egress {
                super::observe_egress(tag);
            }
            return Ok((c.requests.clone(), false));
        }
        let stream = self.transport.connect().await?;
        let (requests, receiver) = mpsc::channel(64);
        let alive = Arc::new(AtomicBool::new(true));
        tokio::spawn(drive(
            compat::into_tokio(stream, self.transport.pool.clone()),
            receiver,
            alive.clone(),
            self.cancel.clone(),
        ));
        *slot = Some(Connection {
            egress: super::observed_egress(),
            requests: requests.clone(),
            alive,
            epoch,
        });
        Ok((requests, true))
    }
    async fn send(&self, question: &Question) -> Result<Message, FlowError> {
        let frame = frame(&question.to_query(0, self.common.subnet))?;
        // A reused connection may have been closed by the server while idle; retry once.
        for _ in 0..2 {
            let (requests, fresh) = self.requests().await?;
            let (reply, response) = oneshot::channel();
            let sent = requests
                .send(Request {
                    frame: frame.clone(),
                    reply,
                })
                .await
                .is_ok();
            let result = match sent {
                true => response.await.unwrap_or_else(|_| Err(closed())),
                false => Err(closed()),
            };
            match result {
                Ok((id, m)) => {
                    question.check(id, &m)?;
                    return Ok(m);
                }
                Err(e) if fresh || e.kind == FlowErrorKind::Protocol => return Err(e),
                Err(_) => continue,
            }
        }
        Err(closed())
    }
}
impl Upstream for StreamUpstream {
    fn info(&self) -> &ServerInfo {
        &self.common.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        Box::pin(self.common.bounded(self.send(question)))
    }
    /// Stops reusing the connection, including one being opened right now
    /// (for example on the old network): queries already sent on it get
    /// their answers, later ones open a new connection.
    fn reset(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut slot) = self.connection.try_lock() {
            *slot = None;
        }
    }
}
impl Drop for StreamUpstream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn closed() -> FlowError {
    FlowError::new(FlowErrorKind::Io, "DNS connection closed")
}

// Length-prefixed message (RFC 1035 section 4.2.2).
fn frame(message: &Message) -> Result<Vec<u8>, FlowError> {
    let bytes = message::encode(message)?;
    let len = u16::try_from(bytes.len()).map_err(|_| message::protocol("query too long"))?;
    let mut frame = Vec::with_capacity(bytes.len() + 2);
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&bytes);
    Ok(frame)
}

async fn read_frame<R: AsyncRead + Unpin>(mut read: R) -> (R, std::io::Result<Vec<u8>>) {
    let result = async {
        let len = read.read_u16().await?;
        let mut buf = vec![0; len.into()];
        read.read_exact(&mut buf).await?;
        Ok(buf)
    }
    .await;
    (read, result)
}

// Owns the connection: writes queries with unique ids and routes answers back.
async fn drive(
    io: compat::TokioStream,
    mut requests: mpsc::Receiver<Request>,
    alive: Arc<AtomicBool>,
    cancel: CancellationToken,
) {
    let (read, mut write) = tokio::io::split(io);
    let pending: Mutex<HashMap<u16, Reply>> = Mutex::default();
    let mut reading = Box::pin(read_frame(read));
    let mut idle_since = Some(Instant::now());
    let error = loop {
        let deadline = idle_since.map(|t| t + IDLE_TIMEOUT);
        tokio::select! {
            _ = cancel.cancelled() => break closed(),
            _ = async { sleep_until(deadline.unwrap()).await }, if deadline.is_some() => break closed(),
            (read, frame) = &mut reading => {
                let bytes = match frame {
                    Ok(bytes) => bytes,
                    Err(e) => break FlowError::new(FlowErrorKind::Io, e),
                };
                reading = Box::pin(read_frame(read));
                let Ok(m) = message::decode(&bytes) else { continue };
                let id = m.metadata.id;
                let mut map = pending.lock().unwrap();
                if let Some(reply) = map.remove(&id) {
                    let _ = reply.send(Ok((id, m)));
                }
                if map.is_empty() {
                    idle_since = Some(Instant::now());
                }
            }
            request = requests.recv() => {
                let Some(mut request) = request else { break closed() };
                let id = {
                    let mut map = pending.lock().unwrap();
                    let mut id = random_id();
                    while map.contains_key(&id) {
                        id = random_id();
                    }
                    request.frame[2..4].copy_from_slice(&id.to_be_bytes());
                    map.insert(id, request.reply);
                    id
                };
                idle_since = None;
                // The stream adapter buffers writes until flushed.
                let written = async {
                    write.write_all(&request.frame).await?;
                    write.flush().await
                };
                if let Err(e) = written.await {
                    if let Some(reply) = pending.lock().unwrap().remove(&id) {
                        let _ = reply.send(Err(FlowError::new(FlowErrorKind::Io, e)));
                    }
                    break closed();
                }
            }
        }
    };
    alive.store(false, Ordering::Release);
    requests.close();
    let kind = error.kind;
    let text = error.to_string();
    for (_, reply) in pending.lock().unwrap().drain() {
        let _ = reply.send(Err(FlowError::new(kind, text.clone())));
    }
    while let Ok(request) = requests.try_recv() {
        let _ = request.reply.send(Err(closed()));
    }
    let _ = write.shutdown().await;
}

/// Sends one question over a new TCP connection, used when a UDP answer was truncated.
pub(crate) async fn exchange_once(
    dialer: &dyn Dialer,
    tag: &Tag,
    target: &Target,
    question: &Question,
    subnet: Option<IpNet>,
    pool: &BufPool,
) -> Result<Message, FlowError> {
    let id = random_id();
    exchange_message(
        dialer,
        tag,
        target,
        question,
        &question.to_query(id, subnet),
        pool,
    )
    .await
}

pub(crate) async fn exchange_message(
    dialer: &dyn Dialer,
    tag: &Tag,
    target: &Target,
    question: &Question,
    request: &Message,
    pool: &BufPool,
) -> Result<Message, FlowError> {
    let stream: Duplex = dialer
        .connect(&flow(Network::Tcp, tag, target.clone()), target)
        .await?;
    let mut io = compat::into_tokio(stream, pool.clone());
    let id = request.metadata.id;
    let io_error = |e| FlowError::new(FlowErrorKind::Io, e);
    io.write_all(&frame(request)?).await.map_err(io_error)?;
    io.flush().await.map_err(io_error)?;
    let (_, bytes) = read_frame(&mut io).await;
    let m = message::decode(&bytes.map_err(io_error)?)?;
    question.check(id, &m)?;
    Ok(m)
}
