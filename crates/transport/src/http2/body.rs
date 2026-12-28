//! h2 owns each accepted send buffer. Read capacity returns only as the
//! application consumes the response.
use super::Connection;
use h2::{Reason, client::ResponseFuture};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{RecvStream, SendStream},
};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll, ready},
};

/// A chunk handed to `h2` as it is.
pub(crate) struct Chunk(pub(crate) Buf);

impl bytes::Buf for Chunk {
    fn remaining(&self) -> usize {
        self.0.as_slice().len()
    }
    fn chunk(&self) -> &[u8] {
        self.0.as_slice()
    }
    fn advance(&mut self, n: usize) {
        self.0.advance(n);
    }
}

pub(crate) fn h2_io(e: h2::Error) -> io::Error {
    if e.is_io() {
        return e.into_io().expect("checked");
    }
    if let Some(reason) = e.reason()
        && (e.is_reset() || e.is_remote())
        && reason != Reason::NO_ERROR
    {
        return io::Error::new(io::ErrorKind::ConnectionReset, e);
    }
    io::Error::other(e)
}

#[derive(Default)]
pub(super) struct Activity {
    reads: AtomicU64,
    streams: AtomicU64,
}

impl Activity {
    pub(super) fn reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }
    pub(super) fn in_use(&self) -> bool {
        self.streams.load(Ordering::Relaxed) != 0
    }
}

pub(super) struct Outgoing {
    stream: h2::SendStream<Chunk>,
    buffers: BufPool,
    grpc: bool,
    done: bool,
}

impl Outgoing {
    pub(super) fn new(conn: &Connection, stream: h2::SendStream<Chunk>, grpc: bool) -> Self {
        Self::with_buffers(conn.buffers.clone(), stream, grpc)
    }
    pub(super) fn with_buffers(
        buffers: BufPool,
        stream: h2::SendStream<Chunk>,
        grpc: bool,
    ) -> Self {
        Self {
            stream,
            buffers,
            grpc,
            done: false,
        }
    }
}

impl SendStream for Outgoing {
    fn headroom(&self) -> usize {
        if self.grpc { 11 } else { 0 }
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.done {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        while self.stream.capacity() == 0 {
            self.stream.reserve_capacity(64 << 10);
            match ready!(self.stream.poll_capacity(cx)) {
                Some(r) => {
                    r.map_err(h2_io)?;
                }
                None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            }
        }
        Poll::Ready(Ok(()))
    }
    fn start_send(mut self: Pin<&mut Self>, mut buf: Buf) -> io::Result<()> {
        if self.done {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if buf.as_slice().is_empty() {
            return Ok(());
        }
        if self.grpc {
            buf = super::grpc::encode(buf, &self.buffers)?;
        }
        self.stream.send_data(Chunk(buf), false).map_err(h2_io)
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.done {
            let end = self.buffers.allocate(0, 0, 0);
            self.stream.send_data(Chunk(end), true).map_err(h2_io)?;
            self.done = true;
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for Outgoing {
    fn drop(&mut self) {
        if !self.done {
            self.stream.send_reset(Reason::CANCEL);
        }
    }
}

pub(super) fn check_status(status: http::StatusCode) -> io::Result<()> {
    if status != http::StatusCode::OK {
        return Err(crate::lazy::rejection(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("HTTP/2 carrier returned {status}"),
        )));
    }
    Ok(())
}

enum Response {
    Head(ResponseFuture),
    Body(h2::RecvStream),
    Done,
}
impl Response {
    fn poll(&mut self, cx: &mut Context<'_>, grpc: bool) -> Poll<io::Result<Option<bytes::Bytes>>> {
        loop {
            match self {
                Self::Head(head) => {
                    let response = ready!(Pin::new(head).poll(cx)).map_err(h2_io)?;
                    check_status(response.status())?;
                    if grpc {
                        super::grpc::status(response.headers())?;
                    }
                    *self = Self::Body(response.into_body());
                }
                Self::Body(body) => {
                    if let Some(bytes) = ready!(body.poll_data(cx)) {
                        let bytes = bytes.map_err(h2_io)?;
                        body.flow_control()
                            .release_capacity(bytes.len())
                            .map_err(h2_io)?;
                        if !bytes.is_empty() {
                            return Poll::Ready(Ok(Some(bytes)));
                        }
                        continue;
                    }
                    if let Some(trailers) = ready!(body.poll_trailers(cx)).map_err(h2_io)?
                        && grpc
                    {
                        super::grpc::status(&trailers)?;
                    }
                    *self = Self::Done;
                }
                Self::Done => return Poll::Ready(Ok(None)),
            }
        }
    }
}

pub(super) struct Incoming {
    response: Response,
    // A split streaming upload can be rejected independently.
    upload: Response,
    activity: Arc<Activity>,
    buffers: BufPool,
    hint: AllocHint,
    grpc: bool,
}
impl Incoming {
    pub(super) fn new(
        conn: &Connection,
        head: ResponseFuture,
        grpc: bool,
        upload: Option<ResponseFuture>,
    ) -> Self {
        Self::with_response(
            conn.buffers.clone(),
            conn.activity.clone(),
            Response::Head(head),
            grpc,
            upload,
        )
    }
    pub(super) fn tunnel(buffers: BufPool, activity: Arc<Activity>, body: h2::RecvStream) -> Self {
        Self::with_response(buffers, activity, Response::Body(body), false, None)
    }
    fn with_response(
        buffers: BufPool,
        activity: Arc<Activity>,
        response: Response,
        grpc: bool,
        upload: Option<ResponseFuture>,
    ) -> Self {
        activity.streams.fetch_add(1, Ordering::Relaxed);
        Self {
            response,
            upload: upload.map_or(Response::Done, Response::Head),
            activity,
            buffers,
            grpc,
            hint: AllocHint::default(),
        }
    }
}
impl Drop for Incoming {
    fn drop(&mut self) {
        self.activity.streams.fetch_sub(1, Ordering::Relaxed);
    }
}
impl RecvStream for Incoming {
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = self.get_mut();
        while let Poll::Ready(Some(_)) = this.upload.poll(cx, false)? {}
        let Some(bytes) = ready!(this.response.poll(cx, this.grpc))? else {
            return Poll::Ready(Ok(None));
        };
        this.activity.reads.fetch_add(1, Ordering::Relaxed);
        let mut buf = this
            .buffers
            .allocate(this.hint.headroom, bytes.len(), this.hint.tailroom);
        buf.append(&bytes);
        Poll::Ready(Ok(Some(buf)))
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}
