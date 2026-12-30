//! DNS over TCP and TLS: one reused connection with pipelined queries (RFC 7766).
use super::{Common, IDLE_TIMEOUT, Transport, flow, random_id};
use crate::{
    message::{self, Question},
    upstream::{Exchange, ServerContext, ServerInfo, Upstream},
};
use bytes::Bytes;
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
    future::poll_fn,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::Poll,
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
            && !c.requests.is_closed()
            && c.epoch == epoch
        {
            if let Some(tag) = &c.egress {
                super::observe_egress(tag);
            }
            return Ok((c.requests.clone(), false));
        }
        let stream = self.transport.connect().await?;
        let (requests, receiver) = mpsc::channel(MAX_PENDING);
        tokio::spawn(drive(
            compat::into_tokio(stream, self.transport.pool.clone()),
            receiver,
            connection_ids(random_id),
            self.cancel.clone(),
        ));
        *slot = Some(Connection {
            egress: super::observed_egress(),
            requests: requests.clone(),
            epoch,
        });
        Ok((requests, true))
    }
    async fn send(&self, question: &Question) -> Result<Message, FlowError> {
        let frame = frame(&question.to_query(0, self.common.subnet))?;
        // Retry once if the reused connection was idle-closed or ran out of ids.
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
        Box::pin(self.common.bounded(async {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => Err(FlowError::new(FlowErrorKind::Cancelled, "DNS server stopped")),
                result = self.send(question) => result,
            }
        }))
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

// Backpressure also bounds the work to check for cancelled callers.
const MAX_PENDING: usize = 64;

// Never reuse an id on the same stream, even after cancellation or a duplicate
// answer. Rotate early on repeated collisions instead of searching a full set.
fn connection_ids(mut next: impl FnMut() -> u16) -> impl Iterator<Item = u16> {
    let mut used = vec![0u64; 1024];
    std::iter::from_fn(move || {
        (0..16).find_map(|_| {
            let id = next();
            let word = &mut used[usize::from(id / 64)];
            let mask = 1 << (id % 64);
            let available = *word & mask == 0;
            *word |= mask;
            available.then_some(id)
        })
    })
}

struct Writing {
    id: u16,
    bytes: Bytes,
    // The peer can reply before the stream adapter finishes flushing.
    answer: Option<Message>,
}

// Owns the connection: writes queries with unique ids and routes answers back.
async fn drive(
    io: compat::TokioStream,
    requests: mpsc::Receiver<Request>,
    mut ids: impl Iterator<Item = u16>,
    cancel: CancellationToken,
) {
    let (read, mut write) = tokio::io::split(io);
    let mut pending = HashMap::<u16, Reply>::new();
    let mut writing: Option<Writing> = None;
    let mut reading = Box::pin(read_frame(read));
    let mut idle_since = Some(Instant::now());
    let mut requests = Some(requests);
    let error = loop {
        if pending.is_empty() {
            if requests.is_none() {
                break closed();
            }
            idle_since.get_or_insert_with(Instant::now);
        }
        let deadline = idle_since.map(|t| t + IDLE_TIMEOUT);
        tokio::select! {
            _ = cancel.cancelled() => break closed(),
            _ = async { sleep_until(deadline.unwrap()).await }, if deadline.is_some() => break closed(),
            // Both an exchange timeout and dropping a losing group member
            // close its receiver. A partial frame cannot be abandoned in place.
            id = poll_fn(|cx| {
                for (&id, reply) in &mut pending {
                    if reply.poll_closed(cx).is_ready() {
                        return Poll::Ready(id);
                    }
                }
                Poll::Pending
            }) => {
                pending.remove(&id);
                if writing.as_ref().is_some_and(|w| w.id == id) {
                    break closed();
                }
            }
            result = async {
                // write_all_buf advances the buffer across select cancellations.
                write.write_all_buf(&mut writing.as_mut().unwrap().bytes).await?;
                write.flush().await
            }, if writing.is_some() => {
                if let Err(e) = result {
                    break FlowError::new(FlowErrorKind::Io, e);
                }
                let w = writing.take().unwrap();
                if let Some(answer) = w.answer {
                    let _ = pending.remove(&w.id).unwrap().send(Ok((w.id, answer)));
                }
            }
            (read, frame) = &mut reading => {
                let bytes = match frame {
                    Ok(bytes) => bytes,
                    Err(e) => break FlowError::new(FlowErrorKind::Io, e),
                };
                reading = Box::pin(read_frame(read));
                let Ok(m) = message::decode(&bytes) else { continue };
                let id = m.metadata.id;
                if let Some(w) = writing.as_mut().filter(|w| w.id == id) {
                    w.answer.get_or_insert(m);
                } else if let Some(reply) = pending.remove(&id) {
                    let _ = reply.send(Ok((id, m)));
                }
            }
            request = async { requests.as_mut().unwrap().recv().await },
                if requests.is_some() && writing.is_none() && pending.len() < MAX_PENDING => {
                let Some(mut request) = request else {
                    requests = None;
                    continue;
                };
                if request.reply.is_closed() {
                    continue;
                }
                let Some(id) = ids.next() else {
                    // Queued callers retry on a new connection. Keep reading
                    // answers to the requests already sent on this one.
                    requests = None;
                    continue;
                };
                request.frame[2..4].copy_from_slice(&id.to_be_bytes());
                pending.insert(id, request.reply);
                idle_since = None;
                writing = Some(Writing { id, bytes: request.frame.into(), answer: None });
            }
        }
    };
    drop(requests);
    let kind = error.kind;
    let text = error.to_string();
    for reply in pending.into_values() {
        let _ = reply.send(Err(FlowError::new(kind, text.clone())));
    }
    // Drop both halves: shutdown would flush again on a stalled transport.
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

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::{
        op::ResponseCode,
        rr::{Name, RecordType},
    };
    use tokio::{
        io::DuplexStream,
        time::{Duration, timeout},
    };

    type Response = oneshot::Receiver<Result<(u16, Message), FlowError>>;

    fn start(
        capacity: usize,
        ids: impl Iterator<Item = u16> + Send + 'static,
    ) -> (
        mpsc::Sender<Request>,
        DuplexStream,
        CancellationToken,
        tokio::task::JoinHandle<()>,
    ) {
        let (io, peer) = tokio::io::duplex(capacity);
        let pool = BufPool::new(65536);
        let io = compat::into_tokio(compat::from_tokio(io, pool.clone()), pool);
        let (requests, receiver) = mpsc::channel(MAX_PENDING);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(drive(io, receiver, ids, cancel.clone()));
        (requests, peer, cancel, task)
    }

    fn question() -> Question {
        Question::new(&Name::from_ascii("site.test").unwrap(), RecordType::A)
    }

    async fn submit(requests: &mpsc::Sender<Request>) -> Response {
        let (reply, response) = oneshot::channel();
        requests
            .send(Request {
                frame: frame(&question().to_query(0, None)).unwrap(),
                reply,
            })
            .await
            .unwrap();
        response
    }

    async fn receive(peer: &mut DuplexStream) -> Message {
        let (_, bytes) = read_frame(peer).await;
        message::decode(&bytes.unwrap()).unwrap()
    }

    async fn answer(peer: &mut DuplexStream, request: &Message, code: ResponseCode) {
        let mut m = Message::response(request.metadata.id, request.metadata.op_code);
        m.metadata.response_code = code;
        m.add_query(request.queries[0].clone());
        peer.write_all(&frame(&m).unwrap()).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn exhausted_ids_retire_the_stream_and_drain_live_answers() {
        let mut attempts = 0;
        let ids = connection_ids(move || {
            attempts += 1;
            assert!(attempts <= 18, "allocation must stop after 16 collisions");
            attempts % 2
        });
        let (requests, mut peer, _, task) = start(4096, ids);
        let lost = submit(&requests).await;
        let old = receive(&mut peer).await;
        assert!(timeout(Duration::from_secs(1), lost).await.is_err());
        let live = submit(&requests).await;
        let new = receive(&mut peer).await;
        assert_ne!(old.metadata.id, new.metadata.id);
        assert!(submit(&requests).await.await.is_err());
        assert!(requests.is_closed());
        answer(&mut peer, &old, ResponseCode::NXDomain).await;
        answer(&mut peer, &new, ResponseCode::NoError).await;
        let (id, message) = live.await.unwrap().unwrap();
        question().check(id, &message).unwrap();
        assert_eq!(message.metadata.response_code, ResponseCode::NoError);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_callers_release_capacity_and_allow_idle_expiry() {
        let (requests, mut peer, _, task) = start(4096, 0..=u16::MAX);
        let mut held = Vec::new();
        for id in 0..MAX_PENDING {
            held.push(submit(&requests).await);
            assert_eq!(usize::from(receive(&mut peer).await.metadata.id), id);
        }
        let extra = submit(&requests).await;
        assert!(
            timeout(Duration::from_secs(1), peer.read_u8())
                .await
                .is_err()
        );
        held.pop();
        assert_eq!(
            usize::from(receive(&mut peer).await.metadata.id),
            MAX_PENDING
        );
        drop((extra, held));
        timeout(IDLE_TIMEOUT * 2, task).await.unwrap().unwrap();
        assert!(requests.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn blocked_flush_allows_reads_and_can_be_cancelled() {
        for cancel_driver in [false, true] {
            let (requests, mut peer, cancel, task) = start(4, connection_ids(random_id));
            let first = submit(&requests).await;
            let request = receive(&mut peer).await;
            let blocked = submit(&requests).await;
            peer.read_u16().await.unwrap();
            // The peer no longer reads. The second frame cannot finish.
            answer(&mut peer, &request, ResponseCode::NoError).await;
            assert_eq!(first.await.unwrap().unwrap().0, request.metadata.id);
            if cancel_driver {
                cancel.cancel();
            } else {
                drop(blocked);
            }
            timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
            assert!(requests.is_closed());
        }
    }
}
