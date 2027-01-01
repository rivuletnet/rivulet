//! h2mux: HTTP/2 without TLS (prior knowledge) over the session's stream,
//! as sing-box runs it with Go's `x/net/http2`. Every stream is a
//! `CONNECT` request with authority `localhost`; after the `200`, the
//! request and response bodies carry the stream.
//!
//! The windows follow Go's HTTP/2 client (4 MiB per stream, 1 GiB for the
//! connection), so a stream is not capped at the 64 KiB default per round
//! trip. Received data is copied out of `h2`'s buffers; sent chunks go to
//! `h2` without copying.
use crate::{
    http2::body::{Chunk, h2_io},
    pool::SessionState,
};
use bytes::Bytes;
use h2::{Reason, RecvStream as H2Recv, SendStream as H2Send, client, server};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    compat,
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    future::{Future, poll_fn},
    io,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, ready},
};
use tokio::{sync::watch, time::Sleep};

const STREAM_WINDOW: u32 = 4 << 20;
const CONNECTION_WINDOW: u32 = 1 << 30;
const MAX_FRAME: u32 = 32 << 10;
/// Capacity asked of `h2` before each chunk.
const WANT: usize = 64 << 10;

/// The client side of an h2mux session.
pub(crate) struct Client {
    send: client::SendRequest<Chunk>,
    state: watch::Receiver<SessionState>,
    pool: BufPool,
}

impl Client {
    /// Starts HTTP/2 over `lower`; no round trip is waited for.
    pub(crate) async fn handshake(lower: Duplex, pool: BufPool) -> io::Result<Self> {
        let io = compat::into_tokio(lower, pool.clone());
        let (send, connection) = client::Builder::new()
            .initial_window_size(STREAM_WINDOW)
            .initial_connection_window_size(CONNECTION_WINDOW)
            .max_frame_size(MAX_FRAME)
            .enable_push(false)
            .handshake::<_, Chunk>(io)
            .await
            .map_err(h2_io)?;
        let (state, receiver) = watch::channel(SessionState::Ready);
        tokio::spawn(async move {
            let _ = connection.await;
            state.send_replace(SessionState::Closed);
        });
        Ok(Self {
            send,
            state: receiver,
            pool,
        })
    }

    pub(crate) fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }

    /// Opens a stream whose first data is preceded by `prefix`.
    pub(crate) async fn open(&self, prefix: Option<Vec<u8>>) -> io::Result<Duplex> {
        let mut send = self.send.clone().ready().await.map_err(h2_io)?;
        let request = http::Request::builder()
            .method(http::Method::CONNECT)
            .uri("https://localhost")
            .body(())
            .map_err(io::Error::other)?;
        let (response, stream) = send.send_request(request, false).map_err(h2_io)?;
        let out = Arc::new(Mutex::new(Out {
            stream,
            prefix,
            pool: self.pool.clone(),
        }));
        Ok(Duplex {
            recv: Box::pin(Recv {
                state: RecvState::Head(response),
                out: Some(out.clone()),
                kick: Kick::Idle,
                pool: self.pool.clone(),
                hint: AllocHint::default(),
            }),
            send: Box::pin(Send { out, done: false }),
        })
    }
}

/// The sending side of one stream, shared with the receive half, which
/// may send the prefix alone.
struct Out {
    stream: H2Send<Chunk>,
    prefix: Option<Vec<u8>>,
    pool: BufPool,
}

impl Out {
    fn send_prefix(&mut self) -> io::Result<()> {
        if let Some(prefix) = self.prefix.take() {
            let mut buf = self.pool.allocate(0, prefix.len(), 0);
            buf.append(&prefix);
            self.stream.send_data(Chunk(buf), false).map_err(h2_io)?;
        }
        Ok(())
    }
}

fn lock(out: &Mutex<Out>) -> std::sync::MutexGuard<'_, Out> {
    out.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Send {
    out: Arc<Mutex<Out>>,
    /// The sending direction ended.
    done: bool,
}

impl SendStream for Send {
    fn headroom(&self) -> usize {
        super::MAX_PREFIX
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.done {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let mut out = lock(&self.out);
        loop {
            if out.stream.capacity() > 0 {
                return Poll::Ready(Ok(()));
            }
            out.stream.reserve_capacity(WANT);
            match ready!(out.stream.poll_capacity(cx)) {
                Some(Ok(0)) => continue,
                Some(Ok(_)) => return Poll::Ready(Ok(())),
                Some(Err(e)) => return Poll::Ready(Err(h2_io(e))),
                None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            }
        }
    }
    fn start_send(self: Pin<&mut Self>, mut buf: Buf) -> io::Result<()> {
        if self.done {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let mut out = lock(&self.out);
        if let Some(prefix) = out.prefix.take()
            && !buf.prepend(&prefix)
        {
            let mut copy = out.pool.allocate(0, prefix.len() + buf.as_slice().len(), 0);
            copy.append(&prefix);
            copy.append(buf.as_slice());
            buf = copy;
        }
        if buf.as_slice().is_empty() {
            return Ok(());
        }
        out.stream.send_data(Chunk(buf), false).map_err(h2_io)
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Keep capacity for queued data only, so an idle stream cannot
        // hold the rest of the connection window.
        lock(&self.out).stream.reserve_capacity(0);
        Poll::Ready(Ok(()))
    }
    fn poll_close(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.done {
            return Poll::Ready(Ok(()));
        }
        let mut out = lock(&self.out);
        out.send_prefix()?;
        let empty = out.pool.allocate(0, 0, 0);
        out.stream.send_data(Chunk(empty), true).map_err(h2_io)?;
        drop(out);
        self.done = true;
        Poll::Ready(Ok(()))
    }
}

impl Drop for Send {
    fn drop(&mut self) {
        if !self.done {
            lock(&self.out).stream.send_reset(Reason::CANCEL);
        }
    }
}

enum RecvState {
    Head(client::ResponseFuture),
    Body(H2Recv),
    Done,
}

/// The receive half's wait for a first write (see `engine`'s).
enum Kick {
    Idle,
    Waiting(Pin<Box<Sleep>>),
    Done,
}

struct Recv {
    state: RecvState,
    /// The stream's sending side, to send the prefix alone; `None` on the
    /// server.
    out: Option<Arc<Mutex<Out>>>,
    kick: Kick,
    pool: BufPool,
    hint: AllocHint,
}

impl Recv {
    /// Sends the prefix alone once the application waited
    /// [`crate::lazy::DELAY`] without writing.
    fn poll_kick(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        let Some(out) = &self.out else {
            return Ok(());
        };
        loop {
            match &mut self.kick {
                Kick::Done => return Ok(()),
                Kick::Idle => {
                    if lock(out).prefix.is_none() {
                        self.kick = Kick::Done;
                        return Ok(());
                    }
                    self.kick = Kick::Waiting(Box::pin(tokio::time::sleep(crate::lazy::DELAY)));
                }
                Kick::Waiting(timer) => {
                    if timer.as_mut().poll(cx).is_pending() {
                        return Ok(());
                    }
                    self.kick = Kick::Done;
                    return lock(out).send_prefix();
                }
            }
        }
    }
}

impl RecvStream for Recv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        loop {
            match &mut this.state {
                RecvState::Head(response) => {
                    let polled = Pin::new(response).poll(cx);
                    let response = match polled {
                        Poll::Pending => {
                            this.poll_kick(cx)?;
                            return Poll::Pending;
                        }
                        Poll::Ready(result) => result.map_err(h2_io)?,
                    };
                    if response.status() != http::StatusCode::OK {
                        this.state = RecvState::Done;
                        // The server's reply that it could not reach the
                        // target.
                        return Poll::Ready(Err(crate::lazy::rejection(io::Error::new(
                            io::ErrorKind::ConnectionRefused,
                            rivulet_core::error::FlowError::new(
                                rivulet_core::error::FlowErrorKind::Refused,
                                format!("the h2mux server answered {}", response.status()),
                            )
                            .with_destination_reply(),
                        ))));
                    }
                    this.state = RecvState::Body(response.into_body());
                }
                RecvState::Body(body) => {
                    let Some(chunk) = (match body.poll_data(cx) {
                        Poll::Pending => {
                            this.poll_kick(cx)?;
                            return Poll::Pending;
                        }
                        Poll::Ready(chunk) => chunk,
                    }) else {
                        this.state = RecvState::Done;
                        return Poll::Ready(Ok(None));
                    };
                    let chunk: Bytes = chunk.map_err(h2_io)?;
                    let _ = body.flow_control().release_capacity(chunk.len());
                    if chunk.is_empty() {
                        continue;
                    }
                    let mut buf =
                        this.pool
                            .allocate(this.hint.headroom, chunk.len(), this.hint.tailroom);
                    buf.append(&chunk);
                    return Poll::Ready(Ok(Some(buf)));
                }
                RecvState::Done => return Poll::Ready(Ok(None)),
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}

/// The server side of an h2mux session: hands each `CONNECT` stream to
/// `accept` (only for tests; see the module documentation of `server`).
pub(crate) async fn serve(
    lower: Duplex,
    pool: BufPool,
    mut accept: impl FnMut(Duplex),
) -> io::Result<()> {
    let io = compat::into_tokio(lower, pool.clone());
    let mut connection = server::Builder::new()
        .initial_window_size(STREAM_WINDOW)
        .initial_connection_window_size(CONNECTION_WINDOW)
        .max_frame_size(MAX_FRAME)
        .handshake::<_, Chunk>(io)
        .await
        .map_err(h2_io)?;
    while let Some(next) = poll_fn(|cx| connection.poll_accept(cx)).await {
        let (request, mut respond) = next.map_err(h2_io)?;
        if request.method() != http::Method::CONNECT {
            let response = http::Response::builder()
                .status(http::StatusCode::METHOD_NOT_ALLOWED)
                .body(())
                .map_err(io::Error::other)?;
            let _ = respond.send_response(response, true);
            continue;
        }
        let response = http::Response::builder()
            .status(http::StatusCode::OK)
            .body(())
            .map_err(io::Error::other)?;
        let stream = respond.send_response(response, false).map_err(h2_io)?;
        let out = Arc::new(Mutex::new(Out {
            stream,
            prefix: None,
            pool: pool.clone(),
        }));
        accept(Duplex {
            recv: Box::pin(Recv {
                state: RecvState::Body(request.into_body()),
                out: None,
                kick: Kick::Done,
                pool: pool.clone(),
                hint: AllocHint::default(),
            }),
            send: Box::pin(Send { out, done: false }),
        });
    }
    // Keep serving the streams already accepted until they end.
    poll_fn(|cx| connection.poll_closed(cx))
        .await
        .map_err(h2_io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn flushed_stream_shares_connection_window() {
        crate::http2::body::tests::check_shared_window(|stream, pool| Send {
            out: Arc::new(Mutex::new(Out {
                stream,
                prefix: None,
                pool,
            })),
            done: false,
        })
        .await;
    }
}
