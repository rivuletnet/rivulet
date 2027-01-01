//! One queued write per flow. Reads return credit only as the caller consumes them.
use rivulet_core::{
    buf::{Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};
use tokio::sync::Notify;

const READ_CHUNK: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct State {
    pub write: Option<Buf>,
    pub closing: bool,
    pub closed: bool,
    pub input: std::collections::VecDeque<u8>,
    idle_input: bool,
    pub consumed: u64,
    pub eof: bool,
    pub aborted: bool,
    pub discard: bool,
    pub reader: Option<Waker>,
    pub writer: Option<Waker>,
}

pub(super) type Shared = Arc<Mutex<State>>;
struct Rx(Shared, Arc<Notify>, BufPool);
struct Tx(Shared, Arc<Notify>);

pub(super) fn pair(wake: Arc<Notify>, pool: BufPool) -> (Shared, Duplex) {
    let pipe = Shared::default();
    (
        pipe.clone(),
        Duplex {
            recv: Box::pin(Rx(pipe.clone(), wake.clone(), pool)),
            send: Box::pin(Tx(pipe, wake)),
        },
    )
}
impl State {
    pub fn fail(&mut self) {
        self.aborted = true;
        self.write = None;
        if let Some(w) = self.reader.take() {
            w.wake()
        }
        if let Some(w) = self.writer.take() {
            w.wake()
        }
    }
}
impl super::Streams {
    pub(crate) fn has_open_streams(&self) -> bool {
        !self.ended
            && !self.open.is_closed()
            && self.flows.values().any(|flow| {
                let p = flow.pipe.lock().unwrap();
                !p.aborted && !(p.closed && (p.discard || p.eof))
            })
    }

    // Sample on the tunnel's existing keepalive. Retain burst capacity
    // while reads continue, even if the reader repeatedly catches up.
    pub(crate) fn trim_idle_inputs(&self) {
        for flow in self.flows.values() {
            let mut p = flow.pipe.lock().unwrap();
            if p.input.is_empty() && p.input.capacity() > READ_CHUNK {
                if p.idle_input {
                    p.input = Default::default();
                }
                p.idle_input = true;
            }
        }
    }
}

impl RecvStream for Rx {
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let mut p = self.0.lock().unwrap();
        if !p.input.is_empty() {
            let len = p.input.len().min(READ_CHUNK);
            let mut chunk = self.2.allocate(0, len, 0);
            let (a, b) = p.input.as_slices();
            let first = a.len().min(len);
            chunk.append(&a[..first]);
            chunk.append(&b[..len - first]);
            p.input.drain(..len);
            p.idle_input = false;
            if p.input.is_empty() && (p.eof || p.aborted) {
                p.input = Default::default();
            }
            let notify = p.consumed == 0;
            p.consumed += len as u64;
            drop(p);
            if notify {
                self.1.notify_one();
            }
            return Poll::Ready(Ok(Some(chunk)));
        }
        if p.eof {
            return Poll::Ready(Ok(None));
        }
        if p.aborted {
            return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
        }
        p.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}
impl Drop for Rx {
    fn drop(&mut self) {
        let mut p = self.0.lock().unwrap();
        p.discard = true;
        p.consumed += p.input.len() as u64;
        p.input = Default::default();
        self.1.notify_one();
    }
}
impl Drop for Tx {
    fn drop(&mut self) {
        let mut p = self.0.lock().unwrap();
        if !p.closed {
            p.fail();
            self.1.notify_one()
        }
    }
}
impl SendStream for Tx {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut p = self.0.lock().unwrap();
        if p.aborted || p.closing {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if p.write.is_none() {
            return Poll::Ready(Ok(()));
        }
        p.writer = Some(cx.waker().clone());
        Poll::Pending
    }
    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let mut p = self.0.lock().unwrap();
        if p.aborted || p.closing || p.write.is_some() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if !buf.as_slice().is_empty() {
            p.write = Some(buf);
            self.1.notify_one()
        }
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(cx)
    }
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut p = self.0.lock().unwrap();
        if p.closed {
            return Poll::Ready(Ok(()));
        }
        if p.aborted {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if !p.closing {
            p.closing = true;
            self.1.notify_one()
        }
        p.writer = Some(cx.waker().clone());
        Poll::Pending
    }
}
