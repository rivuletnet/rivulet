//! Stream halves of one CONNECT tunnel: Naive padding, the deferred response
//! check of Fast Open, and write-activity tracking for the idle cleanup.
use crate::{
    h2::{
        conn::{Response, Shared, Split, StreamError},
        frame::HEADER_LEN,
    },
    padding::{self, MAX_PADDING, PaddingType, RECORD_HEADER},
};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    error::{FlowError, FlowErrorKind},
    stream::{RecvStream, SendStream},
};
use std::{
    collections::VecDeque,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, ready},
};
use tokio::time::Instant;

/// Write activity of a tunnel, watched by the outbound's cleanup tick.
#[derive(Debug)]
pub(crate) struct Activity {
    origin: Instant,
    last_write: AtomicU64,
    timed_out: AtomicBool,
    /// Rotation epoch the tunnel was opened in.
    pub(crate) epoch: u64,
    conn: Arc<Shared>,
    id: u32,
}

impl Activity {
    pub(crate) fn new(conn: Arc<Shared>, id: u32, epoch: u64, origin: Instant) -> Arc<Self> {
        let a = Arc::new(Self {
            origin,
            last_write: AtomicU64::new(0),
            timed_out: AtomicBool::new(false),
            epoch,
            conn,
            id,
        });
        a.touch();
        a
    }

    fn touch(&self) {
        let ns = Instant::now().duration_since(self.origin).as_nanos() as u64;
        self.last_write.store(ns, Ordering::Relaxed);
    }

    /// Time of the last write in either direction (`GetLastWriteTime`).
    pub(crate) fn last_write(&self) -> Instant {
        self.origin + std::time::Duration::from_nanos(self.last_write.load(Ordering::Relaxed))
    }

    /// Closes an idle tunnel like `NaiveConnection::Disconnect`: the server
    /// gets padded DATA and RST_STREAM, the application an end of stream.
    pub(crate) fn time_out(&self) {
        self.timed_out.store(true, Ordering::Relaxed);
        self.conn.cancel(self.id);
    }

    fn is_timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Relaxed)
    }
}

/// Fast Open bookkeeping: the tunnel was handed out before the response.
#[derive(Debug)]
pub(crate) struct Pending {
    /// Negotiation cache updated from the late response.
    pub(crate) cache: Arc<Mutex<std::collections::HashMap<String, PaddingType>>>,
    /// Cache key of the server.
    pub(crate) key: String,
}

/// Builds both halves of an established tunnel.
pub(crate) fn halves(
    conn: Arc<Shared>,
    id: u32,
    padding: PaddingType,
    pending: Option<Pending>,
    activity: Arc<Activity>,
    pool: BufPool,
    local: Option<SocketAddr>,
) -> (TunnelRecv, TunnelSend) {
    conn.retain(id);
    let padded = padding == PaddingType::Variant1;
    (
        TunnelRecv {
            conn: conn.clone(),
            id,
            decoder: padded.then(padding::Decoder::default),
            out: VecDeque::new(),
            pending,
            activity: activity.clone(),
        },
        TunnelSend {
            conn,
            id,
            encoder: padded.then(padding::Encoder::default),
            rest: None,
            activity,
            pool,
            local,
        },
    )
}

/// Receiving half of a tunnel.
#[derive(Debug)]
pub(crate) struct TunnelRecv {
    conn: Arc<Shared>,
    id: u32,
    decoder: Option<padding::Decoder>,
    out: VecDeque<Buf>,
    pending: Option<Pending>,
    activity: Arc<Activity>,
}

impl TunnelRecv {
    // With Fast Open the response is checked when it arrives; a failure
    // cancels the tunnel (`OnTunnelHeadersReceived`, `DoProcessResponseCode`).
    fn poll_pending(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Some(pending) = &self.pending else {
            return Poll::Ready(Ok(()));
        };
        let response = match ready!(self.conn.poll_response(self.id, cx)) {
            Ok(r) => r,
            Err(e) => {
                self.pending = None;
                return Poll::Ready(Err(io::Error::new(e.io().kind(), flow_error(e))));
            }
        };
        let outcome = check_response(&response.status, padding::negotiate(&response));
        match outcome {
            Ok(kind) => {
                pending
                    .cache
                    .lock()
                    .unwrap()
                    .insert(pending.key.clone(), kind);
                self.pending = None;
                Poll::Ready(Ok(()))
            }
            Err(e) => {
                self.pending = None;
                self.conn.cancel(self.id);
                Poll::Ready(Err(io::Error::new(e.kind(), response_error(e))))
            }
        }
    }
}

/// Validates a CONNECT response: 200 with a known padding type.
pub(crate) fn check_response(
    status: &u16,
    negotiated: Option<PaddingType>,
) -> io::Result<PaddingType> {
    match (*status, negotiated) {
        (200, Some(kind)) => Ok(kind),
        (200, None) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "server selected an unknown padding type",
        )),
        (407, _) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "proxy authentication failed (407)",
        )),
        (code, _) => Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("proxy refused the tunnel ({code})"),
        )),
    }
}

/// Classifies the CONNECT response, including in the deferred Fast Open path.
pub(crate) fn response_error(error: io::Error) -> FlowError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => FlowError::new(FlowErrorKind::Auth, error),
        io::ErrorKind::ConnectionRefused => {
            FlowError::new(FlowErrorKind::Refused, error).with_destination_reply()
        }
        _ => FlowError::new(FlowErrorKind::Protocol, error),
    }
}

/// Only a valid tunnel or a proxy error attributed to the destination is evidence.
pub(crate) fn destination_outcome(response: &Response) -> Option<bool> {
    match check_response(&response.status, padding::negotiate(response)) {
        Ok(_) => Some(true),
        Err(e) => response_error(e).is_destination_reply().then_some(false),
    }
}

impl RecvStream for TunnelRecv {
    fn observe_connect(self: Pin<&mut Self>, observation: rivulet_core::flow::ConnectObservation) {
        if self.pending.is_some() {
            self.conn.observe_connect(self.id, observation);
        } else {
            observation.complete(true);
        }
    }

    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        ready!(this.poll_pending(cx))?;
        loop {
            if let Some(buf) = this.out.pop_front() {
                this.activity.touch();
                return Poll::Ready(Ok(Some(buf)));
            }
            if this.activity.is_timed_out() {
                return Poll::Ready(Ok(None));
            }
            match ready!(this.conn.poll_data(this.id, cx))? {
                None => return Poll::Ready(Ok(None)),
                Some(buf) => match &mut this.decoder {
                    Some(d) => d.decode(buf, &mut this.out),
                    None => this.out.push_back(buf),
                },
            }
        }
    }

    fn set_alloc_hint(self: Pin<&mut Self>, hint: AllocHint) {
        self.conn.set_hint(self.id, hint);
    }
}

impl Drop for TunnelRecv {
    fn drop(&mut self) {
        self.conn.release(self.id);
    }
}

/// Sending half of a tunnel.
#[derive(Debug)]
pub(crate) struct TunnelSend {
    conn: Arc<Shared>,
    id: u32,
    encoder: Option<padding::Encoder>,
    // The part of a long write that did not fit one record.
    rest: Option<Buf>,
    activity: Arc<Activity>,
    pool: BufPool,
    local: Option<SocketAddr>,
}

impl TunnelSend {
    fn padded(&self) -> bool {
        self.encoder.as_ref().is_some_and(padding::Encoder::active)
    }

    fn write(&mut self, buf: Buf) -> io::Result<()> {
        self.activity.touch();
        if self.padded() {
            let headroom = self.headroom();
            let encoder = self.encoder.as_mut().expect("padded");
            let (record, rest) = encoder.encode(&self.pool, buf, headroom);
            self.rest = rest;
            // Records of 201 to 1023 payload bytes go out in small batches.
            let split = if record.payload > 200 && record.payload < 1024 {
                Split::Batches
            } else {
                Split::Whole
            };
            self.conn.send(self.id, record.buf, split)
        } else {
            self.conn.send(self.id, buf, Split::Whole)
        }
    }

    fn poll_rest(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.rest.is_some() {
            ready!(self.conn.poll_send_ready(self.id, cx))?;
            let rest = self.rest.take().expect("checked");
            self.write(rest)?;
        }
        Poll::Ready(Ok(()))
    }

    fn check_open(&self) -> io::Result<()> {
        if self.activity.is_timed_out() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "tunnel idle timeout",
            ));
        }
        Ok(())
    }
}

impl SendStream for TunnelSend {
    fn headroom(&self) -> usize {
        if self.padded() {
            HEADER_LEN + RECORD_HEADER
        } else {
            HEADER_LEN
        }
    }

    fn tailroom(&self) -> usize {
        if self.padded() { MAX_PADDING } else { 0 }
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check_open()?;
        ready!(self.poll_rest(cx))?;
        self.conn.poll_send_ready(self.id, cx)
    }

    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        self.check_open()?;
        if self.rest.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.write(buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check_open()?;
        ready!(self.poll_rest(cx))?;
        self.conn.poll_send_flushed(self.id, cx)
    }

    /// Like the official client, ending the application's side closes the
    /// whole tunnel: padded empty DATA with END_STREAM, then RST_STREAM.
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.activity.is_timed_out() {
            match ready!(self.as_mut().poll_flush(cx)) {
                Ok(()) | Err(_) => {}
            }
        }
        self.conn.cancel(self.id);
        Poll::Ready(Ok(()))
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
}

impl Drop for TunnelSend {
    fn drop(&mut self) {
        self.conn.release(self.id);
    }
}

/// Maps a stream failure to the flow error reported by `connect`.
pub(crate) fn flow_error(e: StreamError) -> FlowError {
    let kind = match e {
        StreamError::Refused | StreamError::Reset(_) | StreamError::Closed(_) => {
            FlowErrorKind::Protocol
        }
    };
    FlowError::new(kind, e)
}
