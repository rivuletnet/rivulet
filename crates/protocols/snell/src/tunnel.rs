//! A TCP tunnel: one logical connection on a (possibly reused) Snell
//! connection (`specs/snell.md`, "请求层" and "连接复用").
//!
//! The request goes out with the first upstream data in the same record
//! (0-RTT). The send half owns that: the request is sent with the first
//! write or the close. If the application reads first and writes nothing
//! for [`REQUEST_DELAY`], the receive half sends the request alone, so a
//! protocol where the server speaks first does not stall.
//!
//! The server answers only once the target sent its first bytes, so the
//! tunnel is handed out before any answer; an error answer surfaces as an
//! error from the receive half.
//!
//! When both directions ended cleanly (our zero-length record flushed, the
//! server's received) the connection goes back to the pool. If the
//! application drops the receive half before the server's end arrived, the
//! rest is read and discarded first, up to [`DRAIN_LIMIT`] bytes.
use crate::{
    conn::{Conn, Frame, Reader, Writer},
    pool::Pool,
    record::Unit,
    request::{self, Reply, ServerError},
};
use rivulet_core::{
    buf::{AllocHint, Buf},
    error::{FlowError, FlowErrorKind},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    future::poll_fn,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Wake, Waker, ready},
    time::Duration,
};
use tokio::time::{Sleep, sleep};

/// How long the receive half waits for the application's first write before
/// sending the request alone.
pub const REQUEST_DELAY: Duration = Duration::from_millis(20);
/// Downstream bytes read and discarded after the application stopped
/// reading, before the connection is given up instead of reused (Surge's
/// limit).
pub const DRAIN_LIMIT: usize = 0x80001;
/// Time allowed for that drain.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

const SEND: usize = 0;
const RECV: usize = 1;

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

struct State {
    writer: Option<Writer>,
    /// The request, until it is sent.
    request: Option<Vec<u8>>,
    /// Our zero-length record is queued.
    closing: bool,
    /// ... and flushed.
    closed: bool,
    /// The receive half deposited its reader: the server's end arrived
    /// (`false`), or the application stopped reading first (`true`).
    reader: Option<(Reader, bool)>,
    failed: Option<io::ErrorKind>,
    recv_waker: Option<Waker>,
    reuse: Option<Arc<Pool>>,
}

struct Link {
    state: Mutex<State>,
    wakers: Arc<Wakers>,
    waker: Waker,
}

impl Link {
    // Called with the state locked once both directions are done.
    fn reunite(state: &mut State) {
        if !state.closed || state.failed.is_some() {
            return;
        }
        let Some((reader, drain)) = state.reader.take() else {
            return;
        };
        let Some(writer) = state.writer.take() else {
            return;
        };
        let Some(pool) = state.reuse.take() else {
            return;
        };
        let conn = Conn { writer, reader };
        if !drain {
            pool.checkin(conn);
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Ok(Some(conn)) = tokio::time::timeout(DRAIN_TIMEOUT, discard(conn)).await {
                    pool.checkin(conn);
                }
            });
        }
    }

    fn fail(&self, kind: io::ErrorKind) {
        let mut state = self.state.lock().unwrap();
        state.failed.get_or_insert(kind);
        state.writer = None;
        state.reader = None;
        if let Some(waker) = state.recv_waker.take() {
            waker.wake();
        }
    }
}

// Reads until the server's end, discarding at most DRAIN_LIMIT bytes; the
// connection is returned only if the end arrives in time.
async fn discard(mut conn: Conn) -> Option<Conn> {
    let mut discarded = 0;
    loop {
        match poll_fn(|cx| conn.reader.poll_frame(cx)).await.ok()? {
            Frame::End => return Some(conn),
            Frame::Data(buf) => {
                // A logical connection that never got its answer cannot end
                // in a reusable state if the answer was an error.
                if discarded == 0
                    && matches!(request::reply(buf.as_slice()), Some((Reply::Error(_), _)))
                {
                    return None;
                }
                discarded += buf.as_slice().len();
                if discarded >= DRAIN_LIMIT {
                    return None;
                }
            }
        }
    }
}

/// Opens a tunnel on `conn`, to be requested with `request`. The connection
/// returns to `reuse` after a clean end.
pub(crate) fn open(conn: Conn, request: Vec<u8>, reuse: Option<Arc<Pool>>) -> Duplex {
    let Conn { writer, reader } = conn;
    let local = writer.local_addr();
    let wakers = Arc::new(Wakers::default());
    let link = Arc::new(Link {
        state: Mutex::new(State {
            writer: Some(writer),
            request: Some(request),
            closing: false,
            closed: false,
            reader: None,
            failed: None,
            recv_waker: None,
            reuse,
        }),
        waker: Waker::from(wakers.clone()),
        wakers,
    });
    Duplex {
        recv: Box::pin(TunnelRecv {
            link: link.clone(),
            reader: Some(reader),
            answered: false,
            ended: false,
            request_sent: false,
            kicked: false,
            delay: None,
        }),
        send: Box::pin(TunnelSend { link, local }),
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
}

impl TunnelSend {
    // Runs `f` on the writer with the shared waker registered for this half.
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
}

impl SendStream for TunnelSend {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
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
        let result = match state.request.take() {
            Some(mut first) => {
                first.extend_from_slice(buf.as_slice());
                if let Some(waker) = state.recv_waker.take() {
                    waker.wake();
                }
                state
                    .writer
                    .as_mut()
                    .expect("writer while open")
                    .push(&first, Unit::Stream)
            }
            None => state
                .writer
                .as_mut()
                .expect("writer while open")
                .push(buf.as_slice(), Unit::Stream),
        };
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
        // After the target's end was reported as EOF (error 0x65) the server
        // has closed the connection: there is nothing left to end.
        if self.link.state.lock().unwrap().failed == Some(io::ErrorKind::BrokenPipe) {
            return Poll::Ready(Ok(()));
        }
        self.with_writer(cx, |state, cx| {
            if state.closed {
                return Poll::Ready(Ok(()));
            }
            let writer = state.writer.as_mut().expect("writer while open");
            if !state.closing {
                if let Some(first) = state.request.take() {
                    writer.push(&first, Unit::Stream)?;
                    if let Some(waker) = state.recv_waker.take() {
                        waker.wake();
                    }
                }
                writer.push(&[], Unit::End)?;
                state.closing = true;
            }
            ready!(writer.poll_flush(cx))?;
            state.closed = true;
            Link::reunite(state);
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
            self.link.fail(io::ErrorKind::ConnectionAborted);
        }
    }
}

struct TunnelRecv {
    link: Arc<Link>,
    reader: Option<Reader>,
    answered: bool,
    ended: bool,
    request_sent: bool,
    kicked: bool,
    delay: Option<Pin<Box<Sleep>>>,
}

/// Maps an error answer to what the application sees: the server's reply
/// about the target. Error code 0x65 (the target closed before sending
/// anything) is the target's orderly end.
fn answer_error(e: ServerError) -> Option<io::Error> {
    let kind = match e.code {
        ServerError::REMOTE_EOF => return None,
        0x04 => io::ErrorKind::ConnectionReset,
        0x05 => io::ErrorKind::TimedOut,
        0x06 => io::ErrorKind::ConnectionRefused,
        0x02 => io::ErrorKind::NetworkDown,
        0x03 => io::ErrorKind::NetworkUnreachable,
        0x08 => io::ErrorKind::HostUnreachable,
        _ => io::ErrorKind::Other,
    };
    let flow = match kind {
        io::ErrorKind::ConnectionRefused => FlowErrorKind::Refused,
        io::ErrorKind::TimedOut => FlowErrorKind::Timeout,
        _ => FlowErrorKind::Io,
    };
    Some(io::Error::new(
        kind,
        FlowError::new(flow, e).with_destination_reply(),
    ))
}

impl TunnelRecv {
    // Waits until the request is out: sent by the send half, or by this half
    // after REQUEST_DELAY.
    fn poll_request(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut state = self.link.state.lock().unwrap();
        if let Some(kind) = state.failed {
            return Poll::Ready(Err(kind.into()));
        }
        if state.request.is_some() {
            let delay = self
                .delay
                .get_or_insert_with(|| Box::pin(sleep(REQUEST_DELAY)));
            if delay.as_mut().poll(cx).is_pending() {
                state.recv_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let first = state.request.take().expect("checked");
            let pushed = state
                .writer
                .as_mut()
                .expect("writer while the request is pending")
                .push(&first, Unit::Stream);
            if let Err(e) = pushed {
                drop(state);
                self.link.fail(e.kind());
                return Poll::Ready(Err(e));
            }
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
        self.request_sent = true;
        self.delay = None;
        Poll::Ready(Ok(()))
    }

    fn deposit(&mut self, drain: bool) {
        let Some(reader) = self.reader.take() else {
            return;
        };
        let mut state = self.link.state.lock().unwrap();
        if state.failed.is_none() {
            state.reader = Some((reader, drain));
            Link::reunite(&mut state);
        }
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
            && let Err(e) = ready!(this.poll_request(cx))
        {
            this.reader = None;
            return Poll::Ready(Err(e));
        }
        {
            let mut state = this.link.state.lock().unwrap();
            if let Some(kind) = state.failed {
                // Release the connection's receiving side too.
                this.reader = None;
                return Poll::Ready(Err(kind.into()));
            }
            if !state
                .recv_waker
                .as_ref()
                .is_some_and(|w| w.will_wake(cx.waker()))
            {
                state.recv_waker = Some(cx.waker().clone());
            }
        }
        loop {
            let Some(reader) = this.reader.as_mut() else {
                return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
            };
            let frame = match ready!(reader.poll_frame(cx)) {
                Ok(frame) => frame,
                Err(e) => return this.fail(e),
            };
            match frame {
                Frame::Data(mut buf) => {
                    if !this.answered {
                        match request::reply(buf.as_slice()) {
                            Some((Reply::Tunnel, n)) => {
                                this.answered = true;
                                buf.advance(n);
                                if buf.as_slice().is_empty() {
                                    continue;
                                }
                            }
                            Some((Reply::Error(e), _)) => {
                                return match answer_error(e) {
                                    Some(e) => this.fail(e),
                                    None => {
                                        // The server closes the connection
                                        // after an error answer.
                                        this.reader = None;
                                        this.link.fail(io::ErrorKind::BrokenPipe);
                                        this.ended = true;
                                        Poll::Ready(Ok(None))
                                    }
                                };
                            }
                            _ => {
                                return this.fail(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "invalid Snell answer",
                                ));
                            }
                        }
                    }
                    return Poll::Ready(Ok(Some(buf)));
                }
                Frame::End => {
                    if !this.answered {
                        return this.fail(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "the server ended the tunnel without answering",
                        ));
                    }
                    this.ended = true;
                    this.deposit(false);
                    return Poll::Ready(Ok(None));
                }
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        if let Some(reader) = self.reader.as_mut() {
            reader.set_hint(hint);
        }
    }
}

impl Drop for TunnelRecv {
    fn drop(&mut self) {
        if !self.ended {
            self.deposit(true);
        }
    }
}
