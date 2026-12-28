//! Plain (absolute-form) HTTP proxying on an accepted client connection.
//!
//! The receive half yields the rewritten request heads and the request bodies
//! unchanged; the send half rewrites response heads and passes response
//! bodies through. The crate documentation lists when a connection carries
//! another request and when it closes.
use crate::{
    basic,
    body::Framing,
    head::{self, Request, Response},
    settings::{self, User},
};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::VecDeque,
    io,
    net::Shutdown,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker, ready},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
};

/// What the response to the request in flight depends on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InFlight {
    /// The request method was `HEAD`, so the response has no body.
    pub(crate) head: bool,
    /// The client connection ends after this exchange.
    pub(crate) close: bool,
    /// The request asked for a protocol upgrade.
    pub(crate) upgrade: bool,
}

impl InFlight {
    pub(crate) fn new(request: &Request) -> Self {
        Self {
            head: request.method == "HEAD",
            close: !request.keep_alive(),
            upgrade: request.upgrade(),
        }
    }
}

/// What later requests on the connection must match to be forwarded.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) target: Target,
    pub(crate) user: Option<String>,
    pub(crate) users: Arc<[User]>,
}

impl Session {
    /// A later request may omit credentials (the connection is already
    /// authenticated) but must not switch to another user.
    fn admits(&self, request: &Request) -> bool {
        if request.forward.is_none() || request.target != self.target {
            return false;
        }
        match request.values("proxy-authorization").next() {
            Some(value) if !self.users.is_empty() => basic::credentials(value)
                .and_then(|c| settings::authenticate_basic(&self.users, &c))
                .is_some_and(|user| Some(&user.username) == self.user.as_ref()),
            _ => true,
        }
    }
}

/// The first request, already parsed and rewritten during the handshake.
#[derive(Debug)]
pub(crate) struct First {
    pub(crate) head: Vec<u8>,
    pub(crate) framing: Framing,
    pub(crate) in_flight: InFlight,
    pub(crate) session: Session,
}

#[derive(Debug, Default)]
struct Exchange {
    /// The request whose response has not ended yet.
    in_flight: Option<InFlight>,
    /// The client connection ends once no request is in flight.
    closing: bool,
    /// The connection was upgraded to a tunnel.
    tunnel: bool,
    /// The receive half waiting for the response to end.
    waker: Option<Waker>,
}

impl Exchange {
    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

type Shared = Arc<Mutex<Exchange>>;

/// Builds the halves for a client connection whose first request is `first`.
/// `early` holds client bytes read past the first head. Every received chunk
/// reserves the framing space in `hint`.
pub(crate) fn duplex(
    stream: TcpStream,
    first: First,
    early: Vec<u8>,
    pool: BufPool,
    hint: AllocHint,
) -> Duplex {
    let (read, write) = stream.into_split();
    let shared: Shared = Arc::new(Mutex::new(Exchange {
        in_flight: Some(first.in_flight),
        ..Exchange::default()
    }));
    let input = (!early.is_empty()).then(|| copy(&pool, hint, &early));
    Duplex {
        recv: Box::pin(Receiver {
            output: Some(copy(&pool, hint, &first.head)),
            input,
            state: RecvState::Body(first.framing),
            read,
            pool: pool.clone(),
            hint,
            session: first.session,
            shared: shared.clone(),
        }),
        send: Box::pin(Sender {
            write,
            pool,
            queue: VecDeque::new(),
            state: SendState::Idle,
            close_after: false,
            shared,
        }),
    }
}

fn copy(pool: &BufPool, hint: AllocHint, bytes: &[u8]) -> Buf {
    let mut buf = pool.allocate(hint.headroom, bytes.len(), hint.tailroom);
    buf.append(bytes);
    buf
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Storage per read, including any hinted framing space.
const READ_SIZE: usize = 64 * 1024;

#[derive(Debug)]
enum RecvState {
    /// Passing a request body through.
    Body(Framing),
    /// The request is complete; waiting for its response to end.
    AwaitResponse,
    /// Collecting the next request head.
    Head(Vec<u8>),
    /// Upgraded: passing everything through.
    Tunnel,
    /// No more data will be forwarded.
    Done,
}

struct Receiver {
    /// A chunk ready to be returned.
    output: Option<Buf>,
    /// Client bytes read but not processed yet.
    input: Option<Buf>,
    state: RecvState,
    read: OwnedReadHalf,
    pool: BufPool,
    hint: AllocHint,
    session: Session,
    shared: Shared,
}

impl Receiver {
    /// Returns unprocessed input, or reads more from the client. `None` at EOF.
    fn poll_input(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        if let Some(buf) = self.input.take() {
            return Poll::Ready(Ok(Some(buf)));
        }
        let AllocHint {
            headroom, tailroom, ..
        } = self.hint;
        ready!(self.read.as_ref().poll_read_ready(cx))?;
        let payload = READ_SIZE
            .saturating_sub(headroom.saturating_add(tailroom))
            .max(READ_SIZE / 2);
        let mut buf = self.pool.allocate(headroom, payload, tailroom);
        let room = buf.tailroom() - tailroom;
        let mut dst = ReadBuf::new(&mut buf.spare_mut()[..room]);
        ready!(Pin::new(&mut self.read).poll_read(cx, &mut dst))?;
        let n = dst.filled().len();
        buf.commit(n);
        Poll::Ready(Ok((n > 0).then_some(buf)))
    }

    /// Splitting at a message boundary leaves pieces without the hinted
    /// framing space; such a piece is copied once into a buffer that has it.
    fn fit(&self, buf: Buf) -> Buf {
        if buf.headroom() >= self.hint.headroom && buf.tailroom() >= self.hint.tailroom {
            buf
        } else {
            copy(&self.pool, self.hint, buf.as_slice())
        }
    }

    /// Ends the client connection: the client sees EOF and reconnects.
    fn close_client(&mut self) {
        let _ = socket2::SockRef::from(self.read.as_ref()).shutdown(Shutdown::Write);
        let mut shared = self.shared.lock().unwrap();
        shared.closing = true;
        self.state = RecvState::Done;
    }

    /// Handles a complete later request head.
    fn next_request(&mut self, head: &[u8]) {
        let request = match Request::parse(head) {
            Ok(request) if self.session.admits(&request) => request,
            _ => return self.close_client(),
        };
        let Ok(framing) = request.framing() else {
            return self.close_client();
        };
        let in_flight = InFlight::new(&request);
        self.shared.lock().unwrap().in_flight = Some(in_flight);
        self.output = Some(copy(
            &self.pool,
            self.hint,
            &request.encode_forward(in_flight.close),
        ));
        self.state = RecvState::Body(framing);
    }
}

impl RecvStream for Receiver {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        loop {
            if let Some(out) = this.output.take() {
                return Poll::Ready(Ok(Some(out)));
            }
            match &mut this.state {
                RecvState::Done => return Poll::Ready(Ok(None)),
                RecvState::Tunnel => {
                    let chunk = ready!(this.poll_input(cx))?;
                    if chunk.is_none() {
                        this.state = RecvState::Done;
                    }
                    return Poll::Ready(Ok(chunk.map(|c| this.fit(c))));
                }
                RecvState::Body(framing) if framing.is_done() => {
                    this.state = RecvState::AwaitResponse;
                }
                RecvState::Body(_) => {
                    let Some(mut chunk) = ready!(this.poll_input(cx))? else {
                        this.state = RecvState::Done;
                        return Poll::Ready(Ok(None));
                    };
                    let RecvState::Body(framing) = &mut this.state else {
                        unreachable!()
                    };
                    let n = framing
                        .advance(chunk.as_slice())
                        .map_err(|_| invalid("malformed chunked request body"))?;
                    if n < chunk.as_slice().len() {
                        let body = chunk.split_to(n);
                        this.input = Some(chunk);
                        if n > 0 {
                            this.output = Some(this.fit(body));
                        }
                    } else {
                        this.output = Some(this.fit(chunk));
                    }
                }
                RecvState::AwaitResponse => {
                    let mut shared = this.shared.lock().unwrap();
                    if shared.tunnel {
                        drop(shared);
                        this.state = RecvState::Tunnel;
                    } else if shared.in_flight.is_none() {
                        let closing = shared.closing;
                        drop(shared);
                        this.state = if closing {
                            RecvState::Done
                        } else {
                            RecvState::Head(Vec::new())
                        };
                    } else {
                        shared.waker = Some(cx.waker().clone());
                        return Poll::Pending;
                    }
                }
                RecvState::Head(_) => {
                    let Some(mut chunk) = ready!(this.poll_input(cx))? else {
                        this.state = RecvState::Done;
                        return Poll::Ready(Ok(None));
                    };
                    let RecvState::Head(acc) = &mut this.state else {
                        unreachable!()
                    };
                    let old = acc.len();
                    acc.extend_from_slice(chunk.as_slice());
                    match head::request_len(acc) {
                        Ok(None) => {}
                        Ok(Some(end)) => {
                            chunk.advance(end - old);
                            acc.truncate(end);
                            let head = std::mem::take(acc);
                            if !chunk.as_slice().is_empty() {
                                this.input = Some(chunk);
                            }
                            this.next_request(&head);
                        }
                        Err(_) => this.close_client(),
                    }
                }
            }
        }
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}

#[derive(Debug)]
enum SendState {
    /// No response expected until the next request is forwarded.
    Idle,
    /// Collecting a response head.
    Head(Vec<u8>),
    /// Passing a framed response body through.
    Body(Framing),
    /// Passing a body delimited by the server closing through.
    UntilClose,
    /// Upgraded: passing everything through.
    Tunnel,
    /// The last response ended; the client connection closes once it is
    /// flushed.
    Closing,
    /// The client connection is closed for sending.
    Closed,
}

struct Sender {
    write: OwnedWriteHalf,
    pool: BufPool,
    queue: VecDeque<Buf>,
    state: SendState,
    /// The current response ends the connection.
    close_after: bool,
    shared: Shared,
}

impl Sender {
    fn push(&mut self, bytes: &[u8]) {
        self.queue
            .push_back(copy(&self.pool, AllocHint::default(), bytes));
    }

    /// Marks the response in flight as complete.
    fn complete(&mut self) {
        let mut shared = self.shared.lock().unwrap();
        shared.in_flight = None;
        if self.close_after {
            shared.closing = true;
            self.state = SendState::Closing;
        } else {
            self.state = SendState::Idle;
        }
        shared.wake();
    }

    /// Splits server bytes into responses, rewriting heads and queueing the
    /// bytes for the client.
    fn process(&mut self, mut buf: Buf) -> io::Result<()> {
        while !buf.as_slice().is_empty() {
            match &mut self.state {
                SendState::Closed => return Err(io::ErrorKind::BrokenPipe.into()),
                // Bytes after the final response are not for this client.
                SendState::Closing => return Ok(()),
                SendState::Tunnel | SendState::UntilClose => {
                    self.queue.push_back(buf);
                    return Ok(());
                }
                SendState::Idle => {
                    if self.shared.lock().unwrap().in_flight.is_none() {
                        return Err(invalid("response without a request"));
                    }
                    self.state = SendState::Head(Vec::new());
                }
                SendState::Head(acc) => {
                    let old = acc.len();
                    acc.extend_from_slice(buf.as_slice());
                    let Some(end) =
                        head::response_len(acc).map_err(|()| invalid("malformed response head"))?
                    else {
                        return Ok(());
                    };
                    buf.advance(end - old);
                    acc.truncate(end);
                    let head = std::mem::take(acc);
                    self.response(&head)?;
                }
                SendState::Body(framing) => {
                    let n = framing
                        .advance(buf.as_slice())
                        .map_err(|_| invalid("malformed chunked response body"))?;
                    let done = framing.is_done();
                    if n == buf.as_slice().len() {
                        self.queue.push_back(buf);
                        if done {
                            self.complete();
                        }
                        return Ok(());
                    }
                    self.queue.push_back(buf.split_to(n));
                    if done {
                        self.complete();
                    }
                }
            }
        }
        Ok(())
    }

    /// Handles a complete response head.
    fn response(&mut self, head: &[u8]) -> io::Result<()> {
        let in_flight = self
            .shared
            .lock()
            .unwrap()
            .in_flight
            .ok_or_else(|| invalid("response without a request"))?;
        match Response::parse(head, in_flight.head, in_flight.close)
            .map_err(|()| invalid("malformed response head"))?
        {
            Response::Interim(head) => {
                self.push(&head);
                self.state = SendState::Head(Vec::new());
            }
            Response::Switching(head) => {
                if !in_flight.upgrade {
                    return Err(invalid("switching protocols without an upgrade request"));
                }
                self.push(&head);
                self.state = SendState::Tunnel;
                let mut shared = self.shared.lock().unwrap();
                shared.in_flight = None;
                shared.tunnel = true;
                shared.wake();
            }
            Response::Final {
                head,
                framing,
                close,
            } => {
                self.push(&head);
                self.close_after = close;
                match framing {
                    Some(framing) if framing.is_done() => self.complete(),
                    Some(framing) => self.state = SendState::Body(framing),
                    None => self.state = SendState::UntilClose,
                }
            }
        }
        Ok(())
    }

    /// Writes queued bytes; closes the client connection after the last
    /// response once everything is written.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(buf) = self.queue.front_mut() {
            while !buf.as_slice().is_empty() {
                let n = ready!(Pin::new(&mut self.write).poll_write(cx, buf.as_slice()))?;
                if n == 0 {
                    return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                }
                buf.advance(n);
            }
            self.queue.pop_front();
        }
        if matches!(self.state, SendState::Closing) {
            // The receive half may already have shut the socket down.
            let _ = ready!(Pin::new(&mut self.write).poll_shutdown(cx));
            self.state = SendState::Closed;
        }
        Poll::Ready(Ok(()))
    }
}

impl SendStream for Sender {
    fn headroom(&self) -> usize {
        0
    }

    fn tailroom(&self) -> usize {
        0
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        if matches!(self.state, SendState::Closed) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Poll::Ready(Ok(()))
    }

    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        if !self.queue.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.process(buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        Pin::new(&mut self.write).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !matches!(self.state, SendState::Closed) {
            // The server finished: a body delimited by closing ends here, and
            // nothing more can be answered on this connection.
            self.state = SendState::Closing;
            ready!(self.poll_drain(cx))?;
            let mut shared = self.shared.lock().unwrap();
            shared.in_flight = None;
            shared.closing = true;
            shared.wake();
        }
        Poll::Ready(Ok(()))
    }
}
