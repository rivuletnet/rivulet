//! A WebSocket connection's two halves.
//!
//! Every chunk sent is one binary frame; the client masks it in place and
//! writes the header into the chunk's headroom. Received frames are cut
//! out of the chunks below without copying (the server unmasks in place).
//! Text, binary and continuation frames are all stream data. A ping is
//! answered with a pong and a close with a close, by the receive half
//! when the application is not writing, so the sending side is shared
//! (one lock per chunk, uncontended outside those replies).
//!
//! With early data, the opening handshake waits for the first write
//! (see [`Upgrade`]): the request carries the start of it, and the frames
//! after it wait for the server's `101`, since servers built on gorilla
//! (Xray) drop a connection whose client sent data before the handshake
//! completed. Whichever half needs the answer first reads it, so a writer
//! that writes on before reading does not stall.
use super::frame::{self, Decoder, Event};
use crate::{
    lazy::{self, RECV, SEND, Wakers},
    mux::Failure,
};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::VecDeque,
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker, ready},
};
use tokio::time::{Sleep, sleep};

/// Frames held for the `101` before writes wait.
const HOLD: usize = 256 << 10;
/// Chunks waiting for the stream below before reading stops: a peer that
/// pings and takes no answers gets no more of them.
const REPLIES: usize = 64;

/// Which end of the connection this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// Masks what it sends; expects unmasked frames.
    Client,
    /// Sends unmasked; expects masked frames.
    Server,
}

/// The client's opening handshake, when it goes with the first write.
pub(crate) trait Upgrade: Send + 'static {
    /// How many bytes of the first write the request may carry.
    fn max_early_data(&self) -> usize;
    /// The request head carrying `early` (possibly empty).
    fn request(&mut self, early: &[u8]) -> Vec<u8>;
    /// Checks the response head (complete, up to the empty line).
    fn response(&mut self, head: &[u8]) -> io::Result<()>;
}

enum Phase {
    /// The request waits for the first write.
    Early(Box<dyn Upgrade>),
    /// The request went out; frames wait for the answer.
    Waiting(Box<dyn Upgrade>),
    Open,
}

struct Out {
    role: Role,
    /// `None` once the send half aborted.
    lower: Option<Pin<Box<dyn SendStream>>>,
    /// Chunks for `lower`, in order.
    queue: VecDeque<Buf>,
    /// Frames waiting for the answer.
    held: VecDeque<Buf>,
    held_bytes: usize,
    phase: Phase,
    /// The stream below's receive half while the answer is read.
    handshake: Option<Pin<Box<dyn RecvStream>>>,
    received: Vec<u8>,
    /// What came after the answer, for the receive half.
    leftover: Option<Buf>,
    /// The receive half may take `handshake` back.
    answered: bool,
    /// Something went below since the last flush.
    dirty: bool,
    /// The failure, and whether it is a refused handshake.
    failure: Option<(Failure, bool)>,
    close_sent: bool,
    /// The peer closed: writing is over.
    peer_closed: bool,
    pool: BufPool,
    wakers: Arc<Wakers>,
    waker: Waker,
}

fn lock(out: &Mutex<Out>) -> MutexGuard<'_, Out> {
    out.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Out {
    fn check(&self) -> io::Result<()> {
        match &self.failure {
            Some((f, true)) => Err(lazy::rejection(f.error())),
            Some((f, false)) => Err(f.error()),
            None => Ok(()),
        }
    }

    fn fail(&mut self, error: &io::Error) {
        self.failure.get_or_insert_with(|| {
            let rejected = lazy::is_rejection(error);
            let inner = error
                .get_ref()
                .and_then(|e| e.source())
                .map_or_else(|| error.to_string(), |s| s.to_string());
            let message = if rejected { inner } else { error.to_string() };
            (Failure::new(error.kind(), &message), rejected)
        });
        self.queue.clear();
        self.held.clear();
        std::task::Wake::wake_by_ref(&self.wakers);
    }

    fn headroom(&self) -> usize {
        self.lower.as_ref().map_or(0, |l| l.headroom()) + frame::MAX_HEADER
    }

    /// `buf` as one frame: masked (client) in place, the header in front.
    fn frame(&self, opcode: u8, mut buf: Buf) -> Buf {
        let len = buf.as_slice().len();
        let mask = (self.role == Role::Client).then(|| {
            let m = rivulet_tls::crypto::random_u64().to_ne_bytes();
            [m[0], m[1], m[2], m[3]]
        });
        if let Some(mask) = mask {
            frame::apply_mask(buf.as_mut_slice(), mask, 0);
        }
        let (header, n) = frame::header(opcode, len, mask);
        if buf.prepend(&header[..n]) {
            return buf;
        }
        let lower = self.lower.as_ref();
        let mut copy = self.pool.allocate(
            lower.map_or(0, |l| l.headroom()),
            n + len,
            lower.map_or(0, |l| l.tailroom()),
        );
        copy.append(&header[..n]);
        copy.append(buf.as_slice());
        copy
    }

    /// A control frame with `payload`.
    fn control(&self, opcode: u8, payload: &[u8]) -> Buf {
        let mut buf = self.pool.allocate(self.headroom(), payload.len(), 0);
        buf.append(payload);
        self.frame(opcode, buf)
    }

    /// Hands queued chunks below, with the waker of both halves.
    fn drain(&mut self, side: usize, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.wakers.register(side, cx.waker());
        let waker = self.waker.clone();
        let mut cx = Context::from_waker(&waker);
        let lower = self
            .lower
            .as_mut()
            .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionAborted))?;
        while let Some(chunk) = self.queue.pop_front() {
            match lower.as_mut().poll_ready(&mut cx) {
                Poll::Ready(Ok(())) => {
                    lower.as_mut().start_send(chunk)?;
                    self.dirty = true;
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => {
                    self.queue.push_front(chunk);
                    return Poll::Pending;
                }
            }
        }
        Poll::Ready(Ok(()))
    }

    /// Drains and flushes below.
    fn flush(&mut self, side: usize, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(side, cx))?;
        let waker = self.waker.clone();
        let mut cx = Context::from_waker(&waker);
        let lower = self.lower.as_mut().expect("drain checked");
        ready!(lower.as_mut().poll_flush(&mut cx))?;
        self.dirty = false;
        Poll::Ready(Ok(()))
    }

    /// Sends the request with up to its limit of `early` in it; the rest
    /// of `early` waits for the answer.
    fn send_request(&mut self, early: Option<Buf>) {
        let Phase::Early(mut upgrade) = std::mem::replace(&mut self.phase, Phase::Open) else {
            unreachable!("early");
        };
        let max = upgrade.max_early_data();
        let mut rest = None;
        let request = match early {
            Some(mut buf) => {
                let len = buf.as_slice().len();
                let request = upgrade.request(&buf.as_slice()[..len.min(max)]);
                if len > max {
                    buf.advance(max);
                    rest = Some(buf);
                }
                request
            }
            None => upgrade.request(&[]),
        };
        let lower = self.lower.as_ref();
        let mut buf = self.pool.allocate(
            lower.map_or(0, |l| l.headroom()),
            request.len(),
            lower.map_or(0, |l| l.tailroom()),
        );
        buf.append(&request);
        self.queue.push_back(buf);
        self.phase = Phase::Waiting(upgrade);
        if let Some(rest) = rest {
            self.hold(frame::BINARY, rest);
        }
    }

    fn hold(&mut self, opcode: u8, buf: Buf) {
        let frame = self.frame(opcode, buf);
        self.held_bytes += frame.as_slice().len();
        self.held.push_back(frame);
    }

    /// Reads and checks the answer once the request is out. `Ready` once
    /// the connection is open.
    fn poll_answer(&mut self, side: usize, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Phase::Open = self.phase {
            return Poll::Ready(Ok(()));
        }
        if let Phase::Early(_) = self.phase {
            // Nothing to read before the request.
            self.wakers.register(side, cx.waker());
            return Poll::Pending;
        }
        ready!(self.flush(side, cx))?;
        let waker = self.waker.clone();
        let mut inner = Context::from_waker(&waker);
        loop {
            let recv = self.handshake.as_mut().expect("handshaking");
            let chunk = match ready!(recv.as_mut().poll_recv(&mut inner)) {
                Ok(Some(chunk)) => chunk,
                Ok(None) => {
                    return Poll::Ready(Err(lazy::rejection(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the server closed before answering the WebSocket handshake",
                    ))));
                }
                Err(e) => return Poll::Ready(Err(e)),
            };
            let start = self.received.len().saturating_sub(3);
            self.received.extend_from_slice(chunk.as_slice());
            let Some(at) = self.received[start..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
            else {
                if self.received.len() > crate::http1::MAX_HEAD {
                    return Poll::Ready(Err(lazy::rejection(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the WebSocket handshake response is too long",
                    ))));
                }
                continue;
            };
            let end = start + at + 4;
            let Phase::Waiting(upgrade) = &mut self.phase else {
                unreachable!("waiting");
            };
            upgrade.response(&self.received[..end])?;
            let extra = self.received.len() - end;
            if extra > 0 {
                let mut chunk = chunk;
                let len = chunk.as_slice().len();
                chunk.advance(len - extra);
                self.leftover = Some(chunk);
            }
            self.received = Vec::new();
            self.phase = Phase::Open;
            self.answered = true;
            self.queue.extend(self.held.drain(..));
            self.held_bytes = 0;
            std::task::Wake::wake_by_ref(&self.wakers);
            return Poll::Ready(Ok(()));
        }
    }
}

/// The halves of an open connection over `lower`, with `leftover` read
/// past the handshake.
pub(crate) fn open(lower: Duplex, role: Role, leftover: Option<Buf>, pool: BufPool) -> Duplex {
    build(lower, role, Phase::Open, leftover, pool)
}

/// The client's halves before the handshake: `upgrade` goes out with the
/// first write (or alone after [`lazy::DELAY`] when the application reads
/// first).
pub(crate) fn early(lower: Duplex, upgrade: Box<dyn Upgrade>, pool: BufPool) -> Duplex {
    build(lower, Role::Client, Phase::Early(upgrade), None, pool)
}

fn build(lower: Duplex, role: Role, phase: Phase, leftover: Option<Buf>, pool: BufPool) -> Duplex {
    let wakers = Arc::new(Wakers::default());
    let local = lower.send.local_addr();
    let handshaking = !matches!(phase, Phase::Open);
    let (recv_lower, handshake) = if handshaking {
        (None, Some(lower.recv))
    } else {
        (Some(lower.recv), None)
    };
    let out = Arc::new(Mutex::new(Out {
        role,
        lower: Some(lower.send),
        queue: VecDeque::new(),
        held: VecDeque::new(),
        held_bytes: 0,
        phase,
        handshake,
        received: Vec::new(),
        leftover: None,
        answered: false,
        dirty: false,
        failure: None,
        close_sent: false,
        peer_closed: false,
        pool,
        waker: Waker::from(wakers.clone()),
        wakers,
    }));
    Duplex {
        recv: Box::pin(WsRecv {
            out: out.clone(),
            lower: recv_lower,
            chunk: leftover,
            decoder: Decoder::new(role == Role::Server),
            kick: if handshaking { Kick::Idle } else { Kick::Done },
            ended: false,
        }),
        send: Box::pin(WsSend {
            out,
            local,
            closed: false,
        }),
    }
}

struct WsSend {
    out: Arc<Mutex<Out>>,
    local: Option<SocketAddr>,
    /// `poll_close` completed.
    closed: bool,
}

impl WsSend {
    fn ended(out: &Out) -> io::Result<()> {
        out.check()?;
        if out.close_sent || out.peer_closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(())
    }
}

impl SendStream for WsSend {
    fn headroom(&self) -> usize {
        lock(&self.out).headroom()
    }
    fn tailroom(&self) -> usize {
        lock(&self.out).lower.as_ref().map_or(0, |l| l.tailroom())
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut out = lock(&self.out);
        Self::ended(&out)?;
        let result = match out.phase {
            // The first chunk goes with the request.
            Phase::Early(_) => return Poll::Ready(Ok(())),
            Phase::Waiting(_) => match out.poll_answer(SEND, cx) {
                Poll::Pending if out.held_bytes < HOLD => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
                Poll::Ready(r) => r,
            },
            Phase::Open => Ok(()),
        };
        if let Err(e) = result {
            out.fail(&e);
            return Poll::Ready(Err(e));
        }
        let result = ready!(out.drain(SEND, cx));
        if let Err(e) = result {
            out.fail(&e);
            return Poll::Ready(Err(e));
        }
        let waker = out.waker.clone();
        let mut inner = Context::from_waker(&waker);
        let lower = out.lower.as_mut().expect("drain checked");
        match ready!(lower.as_mut().poll_ready(&mut inner)) {
            Ok(()) => Poll::Ready(Ok(())),
            Err(e) => {
                out.fail(&e);
                Poll::Ready(Err(e))
            }
        }
    }
    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let mut out = lock(&self.out);
        Self::ended(&out)?;
        match out.phase {
            Phase::Early(_) => out.send_request(Some(buf)),
            Phase::Waiting(_) => out.hold(frame::BINARY, buf),
            Phase::Open if buf.as_slice().is_empty() => {}
            Phase::Open => {
                let frame = out.frame(frame::BINARY, buf);
                if out.queue.is_empty() {
                    let lower = out.lower.as_mut().expect("checked");
                    if let Err(e) = lower.as_mut().start_send(frame) {
                        out.fail(&e);
                        return Err(e);
                    }
                    out.dirty = true;
                } else {
                    out.queue.push_back(frame);
                }
            }
        }
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut out = lock(&self.out);
        out.check()?;
        if let Phase::Early(_) = out.phase {
            return Poll::Ready(Ok(()));
        }
        let result = ready!(out.poll_answer(SEND, cx));
        let result = match result {
            Ok(()) => ready!(out.flush(SEND, cx)),
            Err(e) => Err(e),
        };
        if let Err(e) = &result {
            out.fail(e);
        }
        Poll::Ready(result)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closed {
            return Poll::Ready(Ok(()));
        }
        let mut out = lock(&self.out);
        out.check()?;
        if !out.close_sent && !out.peer_closed {
            if let Phase::Early(_) = out.phase {
                out.send_request(None);
            }
            let payload = frame::NORMAL_CLOSURE.to_be_bytes();
            let close = out.control(frame::CLOSE, &payload);
            match out.phase {
                Phase::Open => out.queue.push_back(close),
                _ => {
                    out.held_bytes += close.as_slice().len();
                    out.held.push_back(close);
                }
            }
            out.close_sent = true;
        }
        let result = ready!(out.poll_answer(SEND, cx));
        let result = match result {
            Ok(()) => ready!(out.flush(SEND, cx)),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            out.fail(&e);
            return Poll::Ready(Err(e));
        }
        // WebSocket has no half-close: the stream below ends too.
        let waker = out.waker.clone();
        let mut inner = Context::from_waker(&waker);
        out.wakers.register(SEND, cx.waker());
        let lower = out.lower.as_mut().expect("flushed");
        if let Err(e) = ready!(lower.as_mut().poll_close(&mut inner)) {
            out.fail(&e);
            return Poll::Ready(Err(e));
        }
        drop(out);
        self.closed = true;
        Poll::Ready(Ok(()))
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
}

impl Drop for WsSend {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        // Dropping the stream below without closing aborts it.
        let mut out = lock(&self.out);
        let lower = out.lower.take();
        out.fail(&io::Error::from(io::ErrorKind::ConnectionAborted));
        drop(out);
        drop(lower);
    }
}

enum Kick {
    Idle,
    Waiting(Pin<Box<Sleep>>),
    Done,
}

struct WsRecv {
    out: Arc<Mutex<Out>>,
    /// The stream below's receive half, once the handshake is over.
    lower: Option<Pin<Box<dyn RecvStream>>>,
    chunk: Option<Buf>,
    decoder: Decoder,
    kick: Kick,
    ended: bool,
}

impl WsRecv {
    /// Waits for the answer, sending the request alone if the
    /// application keeps quiet for [`lazy::DELAY`].
    fn poll_handshake(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut out = lock(&self.out);
        out.check()?;
        if let Phase::Early(_) = out.phase {
            let timer = match &mut self.kick {
                Kick::Waiting(timer) => timer,
                _ => {
                    self.kick = Kick::Waiting(Box::pin(sleep(lazy::DELAY)));
                    let Kick::Waiting(timer) = &mut self.kick else {
                        unreachable!()
                    };
                    timer
                }
            };
            if timer.as_mut().poll(cx).is_pending() {
                out.wakers.register(RECV, cx.waker());
                return Poll::Pending;
            }
            self.kick = Kick::Done;
            out.send_request(None);
        }
        if !out.answered
            && let Err(e) = ready!(out.poll_answer(RECV, cx))
        {
            out.fail(&e);
            return Poll::Ready(Err(e));
        }
        self.lower = out.handshake.take();
        self.chunk = out.leftover.take();
        Poll::Ready(Ok(()))
    }

    /// Queues a reply and pushes it out as far as the stream below takes.
    fn reply(&mut self, cx: &mut Context<'_>, frame: Option<(u8, Vec<u8>)>) -> io::Result<()> {
        let mut out = lock(&self.out);
        if let Some((opcode, payload)) = frame {
            let buf = out.control(opcode, &payload);
            out.queue.push_back(buf);
        }
        if out.queue.is_empty() && !out.dirty {
            return Ok(());
        }
        match out.flush(RECV, cx) {
            Poll::Ready(Err(e)) => Err(e),
            _ => Ok(()),
        }
    }
}

impl RecvStream for WsRecv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        if this.ended {
            return Poll::Ready(Ok(None));
        }
        if this.lower.is_none() {
            ready!(this.poll_handshake(cx))?;
        }
        loop {
            {
                let mut out = lock(&this.out);
                out.check()?;
                if out.queue.len() >= REPLIES
                    && let Err(e) = ready!(out.drain(RECV, cx))
                {
                    out.fail(&e);
                    return Poll::Ready(Err(e));
                }
            }
            match this.decoder.next(&mut this.chunk)? {
                Some(Event::Data(buf)) => return Poll::Ready(Ok(Some(buf))),
                Some(Event::Ping(payload)) => {
                    let closing = lock(&this.out).close_sent;
                    if !closing {
                        this.reply(cx, Some((frame::PONG, payload)))?;
                    }
                    continue;
                }
                Some(Event::Pong) => continue,
                Some(Event::Close(code)) => {
                    let echo = {
                        let mut out = lock(&this.out);
                        out.peer_closed = true;
                        let echo = !out.close_sent;
                        out.close_sent = true;
                        echo
                    };
                    if echo {
                        let payload = code.map(|c| c.to_be_bytes().to_vec()).unwrap_or_default();
                        let _ = this.reply(cx, Some((frame::CLOSE, payload)));
                    }
                    this.ended = true;
                    return Poll::Ready(Ok(None));
                }
                None => {}
            }
            // Push out a reply the stream below could not take before.
            this.reply(cx, None)?;
            let lower = this.lower.as_mut().expect("handshake done");
            match ready!(lower.as_mut().poll_recv(cx)) {
                Ok(Some(buf)) => this.chunk = Some(buf),
                Ok(None) if this.decoder.between_frames() => {
                    // A server that closes without a close frame ends the
                    // stream all the same.
                    this.ended = true;
                    return Poll::Ready(Ok(None));
                }
                Ok(None) => {
                    let e = io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the WebSocket connection ended inside a frame",
                    );
                    lock(&this.out).fail(&e);
                    return Poll::Ready(Err(e));
                }
                Err(e) => {
                    lock(&this.out).fail(&e);
                    return Poll::Ready(Err(e));
                }
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        if let Some(lower) = self.lower.as_mut() {
            lower.as_mut().set_alloc_hint(hint);
        }
    }
}
