//! Lazy handshakes: a transport's handshake request (a WebSocket or
//! HTTPUpgrade `GET`) goes out with the application's first data, so early
//! data and the protocol's header share one request.
//!
//! The request is sent with the first write, or alone when the application
//! closes its sending direction first. If the application reads first and
//! writes nothing for [`DELAY`] ('s 20 ms, as Snell), the receive half sends
//! the request alone, so a protocol where the server speaks first does not
//! stall.
//!
//! The carrier is handed out before the server answered; the receive half
//! reads the response before any data. A refused handshake (say, a 404)
//! surfaces as an error from the first read, and later writes fail too.
//! [`is_rejection`] recognises it: the server turned the request down before
//! relaying anything, so a caller may retry on a new connection.
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::VecDeque,
    error::Error,
    fmt, io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    task::{Context, Poll, Wake, Waker, ready},
    time::Duration,
};
use tokio::time::{Sleep, sleep};

/// How long the receive half waits for the application's first write
/// before sending the request alone.
pub const DELAY: Duration = Duration::from_millis(20);
/// Longest response [`Response::parse`] is given by default.
pub const RESPONSE_LIMIT: usize = 16 << 10;

/// The client's side of the request.
pub trait Handshake: Send + 'static {
    /// Encodes the request around `early`, the application's first chunk
    /// (`None` when the request goes out alone). Returns the chunks to send
    /// in order: the request, then the rest of `early` the request did not
    /// carry, already encoded like [`Handshake::encode`] would.
    fn request(&mut self, early: Option<Buf>) -> io::Result<Vec<Buf>>;
    /// Encodes one later chunk of application data, for example in a frame.
    /// The default sends it as it is.
    fn encode(&mut self, data: Buf) -> io::Result<Buf> {
        Ok(data)
    }
    /// Header space [`Handshake::encode`] needs on top of the stream's.
    fn headroom(&self) -> usize {
        0
    }
    /// Trailer space [`Handshake::encode`] needs on top of the stream's.
    fn tailroom(&self) -> usize {
        0
    }
}

/// The client's reading of the response.
pub trait Response: Send + 'static {
    /// Examines everything received so far. Returns `Some(n)` once the
    /// response is complete and accepted: its first `n` bytes were the
    /// response and the rest is data. `None` waits for more. An error
    /// refuses the handshake.
    fn parse(&mut self, received: &[u8]) -> io::Result<Option<usize>>;
    /// The longest response accepted.
    fn limit(&self) -> usize {
        RESPONSE_LIMIT
    }
}

/// The server refused the handshake; see [`is_rejection`].
#[derive(Debug)]
pub struct Rejected(io::Error);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the server refused the transport handshake: {}", self.0)
    }
}

impl Error for Rejected {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

/// Whether `error` (from a lazy carrier's read or write) means the server
/// refused the handshake before relaying any data.
pub fn is_rejection(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<Rejected>())
}

pub(crate) fn rejection(error: io::Error) -> io::Error {
    io::Error::new(error.kind(), Rejected(error))
}

/// Defers `handshake` over `lower` until the first data; `response` reads
/// the answer. `pool` holds the data received along with the response.
pub fn connect(
    lower: Duplex,
    handshake: impl Handshake,
    response: impl Response,
    pool: BufPool,
) -> Duplex {
    connect_inner(lower, handshake, Some(Box::new(response)), pool)
}

/// Defers a one-way request (e.g. Trojan) until the first write or the
/// read-first deadline. All received bytes and EOF belong to the tunnel.
pub fn connect_without_response(lower: Duplex, handshake: impl Handshake, pool: BufPool) -> Duplex {
    connect_inner(lower, handshake, None, pool)
}

fn connect_inner(
    lower: Duplex,
    handshake: impl Handshake,
    response: Option<Box<dyn Response>>,
    pool: BufPool,
) -> Duplex {
    let wakers = Arc::new(Wakers::default());
    let shared = Arc::new(Mutex::new(Shared {
        send: Some(lower.send),
        handshake: Box::new(handshake),
        sent: false,
        queue: VecDeque::new(),
        failed: None,
        waker: Waker::from(wakers.clone()),
        wakers,
    }));
    Duplex {
        recv: Box::pin(LazyRecv {
            lower: lower.recv,
            shared: shared.clone(),
            response,
            state: RecvState::Handshaking {
                received: Vec::new(),
                timer: None,
                flushing: false,
            },
            pool,
        }),
        send: Box::pin(LazySend { shared }),
    }
}

pub(crate) const SEND: usize = 0;
pub(crate) const RECV: usize = 1;

/// Wakes whichever halves polled the lower send stream: both may, the
/// receive half only to push out a request it sent.
#[derive(Default)]
pub(crate) struct Wakers(Mutex<[Option<Waker>; 2]>);

impl Wakers {
    pub(crate) fn register(&self, side: usize, waker: &Waker) {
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

struct Shared {
    /// `None` once the send half was dropped.
    send: Option<Pin<Box<dyn SendStream>>>,
    handshake: Box<dyn Handshake>,
    /// The request went out (into `queue`).
    sent: bool,
    /// Chunks accepted but not yet handed to `send`.
    queue: VecDeque<Buf>,
    failed: Option<Failure>,
    wakers: Arc<Wakers>,
    waker: Waker,
}

/// A failure both halves report from then on.
#[derive(Clone)]
struct Failure {
    kind: io::ErrorKind,
    message: String,
    rejected: bool,
}

impl Failure {
    fn new(error: &io::Error) -> Self {
        let rejected = is_rejection(error);
        let message = match error.get_ref().and_then(|e| e.downcast_ref::<Rejected>()) {
            Some(Rejected(inner)) => inner.to_string(),
            None => error.to_string(),
        };
        Self {
            kind: error.kind(),
            message,
            rejected,
        }
    }

    fn error(&self) -> io::Error {
        let error = io::Error::new(self.kind, self.message.clone());
        if self.rejected {
            rejection(error)
        } else {
            error
        }
    }
}

impl Shared {
    fn check(&self) -> io::Result<()> {
        match &self.failed {
            Some(failure) => Err(failure.error()),
            None => Ok(()),
        }
    }

    fn fail(&mut self, error: &io::Error) {
        self.failed.get_or_insert_with(|| Failure::new(error));
        self.queue.clear();
        Wake::wake_by_ref(&self.wakers);
    }

    fn send_request(&mut self, early: Option<Buf>) -> io::Result<()> {
        debug_assert!(!self.sent);
        self.sent = true;
        let chunks = self.handshake.request(early)?;
        self.queue.extend(chunks);
        Ok(())
    }

    /// Hands queued chunks to the lower stream, waking `side` when it can
    /// take more. `Ready` once the queue is empty.
    fn drain(&mut self, side: usize, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.wakers.register(side, cx.waker());
        let waker = self.waker.clone();
        let mut inner = Context::from_waker(&waker);
        let send = self
            .send
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionAborted))?;
        while let Some(chunk) = self.queue.pop_front() {
            match send.as_mut().poll_ready(&mut inner) {
                Poll::Ready(Ok(())) => send.as_mut().start_send(chunk)?,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => {
                    self.queue.push_front(chunk);
                    return Poll::Pending;
                }
            }
        }
        Poll::Ready(Ok(()))
    }

    /// Runs `op` on the lower stream with the combined waker.
    fn lower<T>(
        &mut self,
        side: usize,
        cx: &mut Context<'_>,
        op: impl FnOnce(Pin<&mut dyn SendStream>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        self.wakers.register(side, cx.waker());
        let waker = self.waker.clone();
        let mut inner = Context::from_waker(&waker);
        match self.send.as_mut() {
            Some(send) => op(send.as_mut(), &mut inner),
            None => Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into())),
        }
    }

    /// Records a failure of the lower stream.
    fn track<T>(&mut self, result: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if let Poll::Ready(Err(e)) = &result {
            self.fail(e);
        }
        result
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct LazySend {
    shared: Arc<Mutex<Shared>>,
}

impl SendStream for LazySend {
    fn headroom(&self) -> usize {
        let shared = lock(&self.shared);
        shared.send.as_ref().map_or(0, |s| s.headroom()) + shared.handshake.headroom()
    }
    fn tailroom(&self) -> usize {
        let shared = lock(&self.shared);
        shared.send.as_ref().map_or(0, |s| s.tailroom()) + shared.handshake.tailroom()
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut shared = lock(&self.shared);
        shared.check()?;
        let drained = shared.drain(SEND, cx);
        ready!(shared.track(drained))?;
        if !shared.sent {
            // The first chunk is held for the request.
            return Poll::Ready(Ok(()));
        }
        let result = shared.lower(SEND, cx, |s, cx| s.poll_ready(cx));
        shared.track(result)
    }
    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let mut shared = lock(&self.shared);
        shared.check()?;
        let result = if !shared.sent {
            shared.send_request(Some(buf))
        } else {
            match shared.handshake.encode(buf) {
                // Ready was reported with an empty queue, so the lower
                // stream takes it.
                Ok(chunk) if shared.queue.is_empty() => match shared.send.as_mut() {
                    Some(send) => send.as_mut().start_send(chunk),
                    None => Err(io::ErrorKind::ConnectionAborted.into()),
                },
                Ok(chunk) => {
                    shared.queue.push_back(chunk);
                    Ok(())
                }
                Err(e) => Err(e),
            }
        };
        if let Err(e) = &result {
            shared.fail(e);
        }
        result
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut shared = lock(&self.shared);
        shared.check()?;
        let drained = shared.drain(SEND, cx);
        ready!(shared.track(drained))?;
        let result = shared.lower(SEND, cx, |s, cx| s.poll_flush(cx));
        shared.track(result)
    }
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut shared = lock(&self.shared);
        shared.check()?;
        if !shared.sent
            && let Err(e) = shared.send_request(None)
        {
            shared.fail(&e);
            return Poll::Ready(Err(e));
        }
        let drained = shared.drain(SEND, cx);
        ready!(shared.track(drained))?;
        let result = shared.lower(SEND, cx, |s, cx| s.poll_close(cx));
        shared.track(result)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        lock(&self.shared)
            .send
            .as_ref()
            .and_then(|s| s.local_addr())
    }
}

impl Drop for LazySend {
    fn drop(&mut self) {
        // Dropping the lower send half aborts unless it was closed; the
        // receive half then has nothing more to send.
        let send = lock(&self.shared).send.take();
        drop(send);
    }
}

enum RecvState {
    Handshaking {
        received: Vec<u8>,
        timer: Option<Pin<Box<Sleep>>>,
        /// The receive half sent the request and pushes it out.
        flushing: bool,
    },
    Data(Option<Buf>),
    Failed(Failure),
}

struct LazyRecv {
    lower: Pin<Box<dyn RecvStream>>,
    shared: Arc<Mutex<Shared>>,
    response: Option<Box<dyn Response>>,
    state: RecvState,
    pool: BufPool,
}

impl LazyRecv {
    fn fail(&mut self, error: io::Error) -> io::Error {
        lock(&self.shared).fail(&error);
        self.state = RecvState::Failed(Failure::new(&error));
        error
    }

    // Sends the request alone once the application kept quiet for DELAY,
    // and pushes it out while the send half may not be polled.
    fn drive_request(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        let RecvState::Handshaking {
            timer, flushing, ..
        } = &mut self.state
        else {
            return Ok(());
        };
        let mut shared = lock(&self.shared);
        if !*flushing {
            if shared.sent {
                return Ok(());
            }
            let timer = timer.get_or_insert_with(|| Box::pin(sleep(DELAY)));
            if timer.as_mut().poll(cx).is_pending() {
                return Ok(());
            }
            if shared.send.is_none() {
                return Ok(());
            }
            shared.send_request(None)?;
            *flushing = true;
        }
        match shared.drain(RECV, cx) {
            Poll::Ready(Ok(())) => {}
            Poll::Ready(Err(e)) => return Err(e),
            Poll::Pending => return Ok(()),
        }
        match shared.lower(RECV, cx, |s, cx| s.poll_flush(cx)) {
            Poll::Ready(Ok(())) => *flushing = false,
            Poll::Ready(Err(e)) => return Err(e),
            Poll::Pending => {}
        }
        Ok(())
    }
}

impl RecvStream for LazyRecv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        loop {
            match &mut this.state {
                RecvState::Data(held) => {
                    if let Some(buf) = held.take() {
                        return Poll::Ready(Ok(Some(buf)));
                    }
                    return this.lower.as_mut().poll_recv(cx);
                }
                RecvState::Failed(failure) => return Poll::Ready(Err(failure.error())),
                RecvState::Handshaking { .. } => {}
            }
            if let Err(e) = this.drive_request(cx) {
                return Poll::Ready(Err(this.fail(e)));
            }
            let Some(response) = &mut this.response else {
                // Keep polling a read-first request until it has flushed,
                // even if the peer starts sending while the write is pending.
                if matches!(
                    this.state,
                    RecvState::Handshaking {
                        flushing: false,
                        ..
                    }
                ) && lock(&this.shared).sent
                {
                    this.state = RecvState::Data(None);
                }
                return this.lower.as_mut().poll_recv(cx);
            };
            let chunk = match ready!(this.lower.as_mut().poll_recv(cx)) {
                Ok(Some(chunk)) => chunk,
                Ok(None) => {
                    let e = rejection(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the server closed before answering the handshake",
                    ));
                    return Poll::Ready(Err(this.fail(e)));
                }
                Err(e) => return Poll::Ready(Err(this.fail(e))),
            };
            let RecvState::Handshaking { received, .. } = &mut this.state else {
                unreachable!("handshaking");
            };
            received.extend_from_slice(chunk.as_slice());
            match response.parse(received) {
                Ok(Some(n)) => {
                    let rest = &received[n..];
                    let held = (!rest.is_empty()).then(|| {
                        let mut buf = this.pool.allocate(0, rest.len(), 0);
                        buf.append(rest);
                        buf
                    });
                    this.state = RecvState::Data(held);
                }
                Ok(None) if received.len() > response.limit() => {
                    let e = rejection(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the handshake response is too long",
                    ));
                    return Poll::Ready(Err(this.fail(e)));
                }
                Ok(None) => {}
                Err(e) => {
                    let e = rejection(e);
                    return Poll::Ready(Err(this.fail(e)));
                }
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.lower.as_mut().set_alloc_hint(hint);
    }
}
