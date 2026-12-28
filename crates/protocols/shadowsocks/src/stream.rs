//! A TCP tunnel: the wire format of [`crate::tcp`] over the lower stream,
//! as independently driven halves.
//!
//! The request goes out with the first upstream data (0-RTT), so the
//! target address never travels alone. If the application reads first and
//! writes nothing for [`REQUEST_DELAY`], the receive half sends the request
//! by itself (with random padding on a 2022 method), so a protocol where
//! the server speaks first does not stall; closing the send half before any
//! write sends it too.
//!
//! Upstream chunks that fit one AEAD chunk and come with the advertised
//! framing room are sealed where they lie and handed to the lower stream
//! without copying. Downstream chunks that lie entirely in one buffer from
//! the lower stream are opened in place and handed out as views of it; a
//! chunk spanning buffers is copied once into a buffer of exactly its size.
//! Over a plain TCP socket the tunnel reads the socket itself, into large
//! buffers that keep chunks whole (see `Reader::poll_read_direct`).
use crate::{
    key::{Keys, TAG_LEN},
    tcp::{Decoder, Encoder, LENGTH_BLOCK, Need, TcpError, unix_now},
};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, Buf, BufPool},
    error::{FlowError, FlowErrorKind},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::VecDeque,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker, ready},
    time::Duration,
};
use tokio::time::{Sleep, sleep};

/// How long the receive half waits for the application's first write before
/// sending the request alone.
pub const REQUEST_DELAY: Duration = Duration::from_millis(20);

/// Size of the buffers a tunnel reads into straight from a kernel socket.
pub const DIRECT_READ: usize = 256 * 1024;
/// Size of those buffers until a read fills one (the lower stream's size):
/// a tunnel that is not moving bulk data keeps no more than other streams.
pub const DIRECT_READ_SMALL: usize = 64 * 1024;

const SEND: usize = 0;
const RECV: usize = 1;

/// A received stream the client refuses. An authentication failure before
/// anything from the server authenticated means the password (or method)
/// is wrong: it carries a [`FlowError`] of kind [`FlowErrorKind::Auth`].
fn protocol_error(e: TcpError, authenticated: bool) -> io::Error {
    if e == TcpError::Authentication && !authenticated {
        return io::Error::new(
            io::ErrorKind::InvalidData,
            FlowError::new(FlowErrorKind::Auth, e),
        );
    }
    io::Error::new(io::ErrorKind::InvalidData, e)
}

/// Wakes whichever halves polled the lower send stream: both may, the
/// receive half only to push out the request.
#[derive(Default)]
struct Wakers(Mutex<[Option<Waker>; 2]>);

impl Wakers {
    fn register(&self, side: usize, waker: &Waker) {
        let mut slots = self.0.lock().unwrap();
        if !slots[side].as_ref().is_some_and(|w| w.will_wake(waker)) {
            slots[side] = Some(waker.clone());
        }
    }
}

impl Wake for Wakers {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        let taken = std::mem::take(&mut *self.0.lock().unwrap());
        taken.into_iter().flatten().for_each(Waker::wake);
    }
}

/// The sending direction: encodes chunks and hands them to the lower
/// stream, queueing them while it is busy.
struct Writer {
    lower: Pin<Box<dyn SendStream>>,
    encoder: Encoder,
    pool: BufPool,
    queue: VecDeque<Buf>,
    // `lower.poll_ready` returned ready and nothing was sent since.
    lower_ready: bool,
}

impl Writer {
    /// Encodes `payload` into a new buffer (with the request while it is
    /// pending).
    fn encode_copy(&mut self, payload: &[u8]) -> Buf {
        let padding = self.encoder.padding_for(payload.len());
        let len = self.encoder.encoded_len(payload.len(), padding);
        let mut buf = self
            .pool
            .allocate(self.lower.headroom(), len, self.lower.tailroom());
        let out = buf.append_zeroed(len).expect("allocated for the length");
        self.encoder.encode_into(payload, padding, unix_now(), out);
        buf
    }

    /// Encodes `buf`'s payload, in place when it fits.
    fn encode(&mut self, mut buf: Buf) -> Buf {
        if buf.headroom() >= LENGTH_BLOCK + self.lower.headroom()
            && buf.tailroom() >= TAG_LEN + self.lower.tailroom()
            && self.encoder.seal_in_place(&mut buf)
        {
            return buf;
        }
        self.encode_copy(buf.as_slice())
    }

    fn push(&mut self, buf: Buf) -> io::Result<()> {
        if self.queue.is_empty() && self.lower_ready {
            self.lower_ready = false;
            self.lower.as_mut().start_send(buf)
        } else {
            self.queue.push_back(buf);
            Ok(())
        }
    }

    /// Hands every queued buffer to the lower stream.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(buf) = self.queue.pop_front() {
            if !self.lower_ready {
                if let Poll::Ready(result) = self.lower.as_mut().poll_ready(cx) {
                    result?;
                } else {
                    self.queue.push_front(buf);
                    return Poll::Pending;
                }
            }
            self.lower_ready = false;
            self.lower.as_mut().start_send(buf)?;
        }
        Poll::Ready(Ok(()))
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        if !self.lower_ready {
            ready!(self.lower.as_mut().poll_ready(cx))?;
            self.lower_ready = true;
        }
        Poll::Ready(Ok(()))
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        self.lower.as_mut().poll_flush(cx)
    }
}

struct State {
    /// `None` once the tunnel failed or the send half was dropped.
    writer: Option<Writer>,
    closing: bool,
    closed: bool,
    failed: Option<io::ErrorKind>,
    /// The receive half, while it waits to send the request itself.
    recv_waker: Option<Waker>,
}

struct Link {
    state: Mutex<State>,
    wakers: Arc<Wakers>,
    waker: Waker,
    /// The request is queued; the receive half stops checking.
    request_sent: AtomicBool,
    /// Mirrors `State::failed` for the receive half's fast path.
    failed: AtomicBool,
}

impl Link {
    fn fail(&self, kind: io::ErrorKind) {
        let mut state = self.state.lock().unwrap();
        state.failed.get_or_insert(kind);
        state.writer = None;
        self.failed.store(true, Ordering::Release);
        if let Some(waker) = state.recv_waker.take() {
            waker.wake();
        }
    }

    fn failure(&self) -> Option<io::Error> {
        if !self.failed.load(Ordering::Acquire) {
            return None;
        }
        self.state.lock().unwrap().failed.map(io::Error::from)
    }
}

/// Opens a tunnel to `target` over `lower`, a fresh connection to the
/// server.
pub(crate) fn open(lower: Duplex, keys: Arc<Keys>, target: &Target, pool: BufPool) -> Duplex {
    let encoder = Encoder::new(keys.clone(), target);
    let decoder = Decoder::new(keys, encoder.salt());
    let local = lower.send.local_addr();
    let headroom = LENGTH_BLOCK + lower.send.headroom();
    let tailroom = TAG_LEN + lower.send.tailroom();
    let wakers = Arc::new(Wakers::default());
    let link = Arc::new(Link {
        state: Mutex::new(State {
            writer: Some(Writer {
                lower: lower.send,
                encoder,
                pool: pool.clone(),
                queue: VecDeque::new(),
                lower_ready: false,
            }),
            closing: false,
            closed: false,
            failed: None,
            recv_waker: None,
        }),
        waker: Waker::from(wakers.clone()),
        wakers,
        request_sent: AtomicBool::new(false),
        failed: AtomicBool::new(false),
    });
    Duplex {
        recv: Box::pin(TunnelRecv {
            link: link.clone(),
            reader: Some(Reader {
                lower: lower.recv,
                decoder,
                chunk: None,
                head: Vec::new(),
                body: None,
                pool,
                hint: AllocHint::default(),
                bulk: false,
            }),
            ended: false,
            request_sent: false,
            kicked: false,
            delay: None,
        }),
        send: Box::pin(TunnelSend {
            link,
            local,
            headroom,
            tailroom,
        }),
    }
}

fn broken() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "the tunnel's sending direction is closed",
    )
}

struct TunnelSend {
    link: Arc<Link>,
    local: Option<SocketAddr>,
    headroom: usize,
    tailroom: usize,
}

impl TunnelSend {
    // Runs `f` on the state with the shared waker registered for this half.
    fn with_writer<T>(
        &self,
        cx: &mut Context<'_>,
        f: impl FnOnce(&mut State, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let mut state = self.link.state.lock().unwrap();
        if let Some(kind) = state.failed {
            return Poll::Ready(Err(kind.into()));
        }
        self.link.wakers.register(SEND, cx.waker());
        let mut shared = Context::from_waker(&self.link.waker);
        let result = f(&mut state, &mut shared);
        if let Poll::Ready(Err(e)) = &result {
            let kind = e.kind();
            drop(state);
            if kind != io::ErrorKind::BrokenPipe {
                self.link.fail(kind);
            }
        }
        result
    }

    fn request_out(&self, state: &mut State) {
        self.link.request_sent.store(true, Ordering::Release);
        if let Some(waker) = state.recv_waker.take() {
            waker.wake();
        }
    }
}

impl SendStream for TunnelSend {
    fn headroom(&self) -> usize {
        self.headroom
    }
    fn tailroom(&self) -> usize {
        self.tailroom
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.with_writer(cx, |state, cx| {
            if state.closing {
                return Poll::Ready(Err(broken()));
            }
            state
                .writer
                .as_mut()
                .expect("writer while open")
                .poll_ready(cx)
        })
    }
    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let mut state = self.link.state.lock().unwrap();
        if let Some(kind) = state.failed {
            return Err(kind.into());
        }
        if state.closing {
            return Err(broken());
        }
        if buf.as_slice().is_empty() {
            return Ok(());
        }
        let writer = state.writer.as_mut().expect("writer while open");
        let first = writer.encoder.request_pending();
        let out = writer.encode(buf);
        let result = writer.push(out);
        if first {
            self.request_out(&mut state);
        }
        drop(state);
        if let Err(e) = &result {
            self.link.fail(e.kind());
        }
        result
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.with_writer(cx, |state, cx| match state.writer.as_mut() {
            Some(writer) => writer.poll_flush(cx),
            None => Poll::Ready(Ok(())),
        })
    }
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &*self;
        this.with_writer(cx, |state, cx| {
            if state.closed {
                return Poll::Ready(Ok(()));
            }
            if !state.closing {
                let writer = state.writer.as_mut().expect("writer while open");
                if writer.encoder.request_pending() {
                    let request = writer.encode_copy(&[]);
                    writer.push(request)?;
                    this.request_out(state);
                }
                state.closing = true;
            }
            let writer = state.writer.as_mut().expect("writer while open");
            ready!(writer.poll_flush(cx))?;
            ready!(writer.lower.as_mut().poll_close(cx))?;
            state.closed = true;
            Poll::Ready(Ok(()))
        })
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
}

impl Drop for TunnelSend {
    fn drop(&mut self) {
        let closed = self.link.state.lock().unwrap().closed;
        if !closed {
            // Dropping the lower send half aborts the connection.
            self.link.fail(io::ErrorKind::ConnectionAborted);
        }
    }
}

/// The receiving direction over the lower stream.
struct Reader {
    lower: Pin<Box<dyn RecvStream>>,
    decoder: Decoder,
    /// The rest of the last buffer from the lower stream.
    chunk: Option<Buf>,
    /// A header being collected across buffers.
    head: Vec<u8>,
    /// A chunk body being collected across buffers.
    body: Option<Buf>,
    pool: BufPool,
    hint: AllocHint,
    /// The last direct read filled its buffer: read into [`DIRECT_READ`]
    /// buffers, else [`DIRECT_READ_SMALL`] ones.
    bulk: bool,
}

impl Reader {
    /// The next nonempty payload, or `None` at the server's orderly end
    /// (between chunks).
    fn poll_payload(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        loop {
            let direct =
                self.head.is_empty() && self.body.is_none() && self.lower.raw_socket().is_some();
            if let Some(payload) = self.step(direct)? {
                return Poll::Ready(Ok(Some(payload)));
            }
            if direct {
                if ready!(self.poll_read_direct(cx))? {
                    continue;
                }
                let partial = self
                    .chunk
                    .as_ref()
                    .is_some_and(|c| !c.as_slice().is_empty());
                return Poll::Ready(self.end(!partial));
            }
            match ready!(self.lower.as_mut().poll_recv(cx))? {
                Some(chunk) => self.chunk = Some(chunk),
                None => {
                    let clean = self.head.is_empty();
                    return Poll::Ready(self.end(clean));
                }
            }
        }
    }

    /// The lower stream ended; `clean` when no partial header or chunk is
    /// buffered.
    fn end(&self, clean: bool) -> io::Result<Option<Buf>> {
        if clean && self.decoder.at_boundary() {
            return Ok(None);
        }
        Err(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "the server closed the connection inside a chunk",
        ))
    }

    /// Reads from the kernel socket under the lower stream into the spare
    /// room of the current buffer, which holds whole chunks so they are
    /// opened in place. A buffer that cannot take the rest of the chunk
    /// being collected is replaced by a new one, into which the partial
    /// chunk is copied: about half a chunk per [`DIRECT_READ`] bytes,
    /// instead of every chunk spanning two reads of the lower stream.
    /// Buffers are [`DIRECT_READ_SMALL`] until a read fills one, and go
    /// back to it when a read takes less than a quarter. Returns false at
    /// EOF.
    fn poll_read_direct(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<bool>> {
        let (Need::Head(need) | Need::Body(need)) = self.decoder.need();
        let socket = self.lower.raw_socket().expect("checked by the caller");
        loop {
            ready!(socket.poll_ready(cx))?;
            let have = self.chunk.as_ref().map_or(0, |c| c.as_slice().len());
            let room = self.chunk.as_mut().map_or(0, |c| c.spare_mut().len());
            if self.chunk.is_none() || room < need - have {
                let AllocHint {
                    headroom, tailroom, ..
                } = self.hint;
                let total = if self.bulk {
                    DIRECT_READ
                } else {
                    DIRECT_READ_SMALL
                };
                let size = total
                    .saturating_sub(headroom + tailroom)
                    .max(need)
                    .max(total / 2);
                let mut fresh = self.pool.allocate(headroom, size, tailroom);
                if let Some(old) = self.chunk.take() {
                    fresh.append(old.as_slice());
                }
                self.chunk = Some(fresh);
            }
            let chunk = self.chunk.as_mut().expect("allocated");
            let spare = chunk.spare_mut();
            let fd = socket.as_fd();
            match socket.try_io(&mut || {
                rustix::net::recv(fd, &mut *spare, rustix::net::RecvFlags::empty())
                    .map(|(n, _)| n)
                    .map_err(io::Error::from)
            }) {
                Ok(0) => return Poll::Ready(Ok(false)),
                Ok(n) => {
                    let room = spare.len();
                    chunk.commit(n);
                    if n == room {
                        self.bulk = true;
                    } else if n < room / 4 {
                        self.bulk = false;
                    }
                    return Poll::Ready(Ok(true));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // The readiness was stale (it stays set after a read
                    // that did not drain the socket): do not hold a buffer
                    // while waiting for the next event.
                    if chunk.as_slice().is_empty() {
                        self.chunk = None;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }

    // An idle tunnel holds no buffer: one used up is dropped, and the next
    // is allocated once the socket is readable (and dropped again if that
    // readiness turns out to be stale).
    fn release_if_empty(&mut self) {
        if self.chunk.as_ref().is_some_and(|c| c.as_slice().is_empty()) {
            self.chunk = None;
        }
    }

    // Advances with the bytes at hand; `None` once they are used up. With
    // `direct`, a header or chunk not yet complete stays in the buffer for
    // more bytes to be read after it; otherwise it is collected aside.
    fn step(&mut self, direct: bool) -> io::Result<Option<Buf>> {
        loop {
            let available = self.chunk.as_ref().map_or(0, |c| c.as_slice().len());
            match self.decoder.need() {
                Need::Head(n) => {
                    let staged = self.head.len();
                    if staged == 0 && available >= n {
                        let chunk = self.chunk.as_mut().expect("available");
                        let parsed = self
                            .decoder
                            .head_with_clock(&chunk.as_slice()[..n], unix_now);
                        chunk.advance(n);
                        parsed.map_err(|e| protocol_error(e, self.decoder.authenticated()))?;
                        continue;
                    }
                    if direct {
                        self.release_if_empty();
                        return Ok(None);
                    }
                    let take = (n - staged).min(available);
                    if take > 0 {
                        let chunk = self.chunk.as_mut().expect("available");
                        self.head.extend_from_slice(&chunk.as_slice()[..take]);
                        chunk.advance(take);
                    }
                    if self.head.len() < n {
                        self.chunk = None;
                        return Ok(None);
                    }
                    let parsed = self.decoder.head_with_clock(&self.head, unix_now);
                    self.head.clear();
                    parsed.map_err(|e| protocol_error(e, self.decoder.authenticated()))?;
                }
                Need::Body(len) => {
                    let mut body = if self.body.is_none() && available >= len {
                        // Keep the whole buffer when there are no following bytes.
                        // Sharing a slab is only needed when some stay in the reader.
                        if available == len {
                            self.chunk.take().expect("available")
                        } else {
                            self.chunk.as_mut().expect("available").split_to(len)
                        }
                    } else if direct {
                        self.release_if_empty();
                        return Ok(None);
                    } else {
                        let body = self.body.get_or_insert_with(|| {
                            self.pool
                                .allocate(self.hint.headroom, len, self.hint.tailroom)
                        });
                        let take = (len - body.as_slice().len()).min(available);
                        if take > 0 {
                            let chunk = self.chunk.as_mut().expect("available");
                            body.append(&chunk.as_slice()[..take]);
                            chunk.advance(take);
                        }
                        if body.as_slice().len() < len {
                            self.chunk = None;
                            return Ok(None);
                        }
                        self.body.take().expect("collected")
                    };
                    let n = self
                        .decoder
                        .open_body(body.as_mut_slice())
                        .map_err(|e| protocol_error(e, self.decoder.authenticated()))?;
                    if n == 0 {
                        continue;
                    }
                    body.truncate(n);
                    return Ok(Some(body));
                }
            }
        }
    }
}

struct TunnelRecv {
    link: Arc<Link>,
    reader: Option<Reader>,
    ended: bool,
    request_sent: bool,
    /// This half queued the request and must see it flushed.
    kicked: bool,
    delay: Option<Pin<Box<Sleep>>>,
}

impl TunnelRecv {
    // Waits until the request is out: sent by the send half, or by this half
    // after REQUEST_DELAY.
    fn poll_request(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut state = self.link.state.lock().unwrap();
        if let Some(kind) = state.failed {
            return Poll::Ready(Err(kind.into()));
        }
        let pending = state
            .writer
            .as_ref()
            .is_some_and(|w| w.encoder.request_pending());
        if pending {
            let delay = self
                .delay
                .get_or_insert_with(|| Box::pin(sleep(REQUEST_DELAY)));
            if delay.as_mut().poll(cx).is_pending() {
                state.recv_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let writer = state.writer.as_mut().expect("checked");
            let request = writer.encode_copy(&[]);
            if let Err(e) = writer.push(request) {
                drop(state);
                self.link.fail(e.kind());
                return Poll::Ready(Err(e));
            }
            self.link.request_sent.store(true, Ordering::Release);
            self.kicked = true;
        }
        // A request this half queued must reach the layer below before
        // waiting for the answer; nothing else may be flushing it.
        if self.kicked
            && let Some(writer) = state.writer.as_mut()
        {
            self.link.wakers.register(RECV, cx.waker());
            let mut shared = Context::from_waker(&self.link.waker);
            match writer.poll_flush(&mut shared) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => {
                    drop(state);
                    self.link.fail(e.kind());
                    return Poll::Ready(Err(e));
                }
                Poll::Ready(Ok(())) => {}
            }
        }
        state.recv_waker = None;
        self.request_sent = true;
        self.delay = None;
        Poll::Ready(Ok(()))
    }

    fn fail(&mut self, e: io::Error) -> Poll<io::Result<Option<Buf>>> {
        self.reader = None;
        self.link.fail(e.kind());
        Poll::Ready(Err(e))
    }
}

impl RecvStream for TunnelRecv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        if this.ended {
            return Poll::Ready(Ok(None));
        }
        if !this.request_sent
            && !(this.link.request_sent.load(Ordering::Acquire) && !this.kicked)
            && let Err(e) = ready!(this.poll_request(cx))
        {
            this.reader = None;
            return Poll::Ready(Err(e));
        }
        this.request_sent = true;
        if let Some(e) = this.link.failure() {
            this.reader = None;
            return Poll::Ready(Err(e));
        }
        let Some(reader) = this.reader.as_mut() else {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        };
        match ready!(reader.poll_payload(cx)) {
            Ok(Some(buf)) => Poll::Ready(Ok(Some(buf))),
            Ok(None) => {
                this.ended = true;
                this.reader = None;
                Poll::Ready(Ok(None))
            }
            Err(e) => this.fail(e),
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        if let Some(reader) = self.reader.as_mut() {
            reader.hint = hint;
            reader.lower.as_mut().set_alloc_hint(hint);
        }
    }
}
