//! Adapts Vision to the relay, detaching each TCP half when its handoff completes.
use super::{Command, Stream};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    compat::TokioStream,
    stream::{Duplex, RawSocket, Receive, RecvStream, SendStream},
};
use std::{
    io,
    mem::MaybeUninit,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncWrite, ReadBuf};

type Shared = Arc<Mutex<Stream<TokioStream>>>;

pub(crate) fn duplex(io: Stream<TokioStream>, pool: BufPool, local: Option<SocketAddr>) -> Duplex {
    if io.udp_observations.is_some() {
        return rivulet_core::compat::from_tokio_with_local_addr(io, pool, local);
    }
    let stream = Arc::new(Mutex::new(io));
    Duplex {
        recv: Box::pin(Reader {
            stream: stream.clone(),
            raw: None,
            pool,
            hint: AllocHint::default(),
            deferred: None,
        }),
        send: Box::pin(Writer {
            stream,
            raw: None,
            pending: None,
            local,
        }),
    }
}

struct Reader {
    stream: Shared,
    raw: Option<Pin<Box<dyn RecvStream>>>,
    pool: BufPool,
    hint: AllocHint,
    deferred: Option<io::Result<()>>,
}

impl Reader {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Receive>> {
        if let Some(result) = self.deferred.take() {
            return Poll::Ready(result.map(|()| Receive::End));
        }
        if self.raw.is_some() {
            return Poll::Ready(Ok(Receive::Raw));
        }
        let mut bytes = [MaybeUninit::<u8>::uninit(); 64 << 10];
        let mut read = ReadBuf::uninit(&mut bytes);
        let mut stream = self.stream.lock().unwrap();
        while read.remaining() > 0 {
            let before = read.filled().len();
            let result = stream.poll_input(cx, &mut read, |tls| {
                self.raw = tls.read_handoff().and_then(TokioStream::take_recv_socket);
                self.raw.is_some()
            });
            stream.observe_download(&read.filled()[before..]);
            if let Some(raw) = &mut self.raw {
                raw.as_mut().set_alloc_hint(self.hint);
                if before == 0 {
                    return Poll::Ready(Ok(Receive::Raw));
                }
                break;
            }
            match result {
                Poll::Ready(Ok(())) if read.filled().len() > before => {}
                Poll::Ready(result) if before == 0 => {
                    return Poll::Ready(result.map(|()| Receive::End));
                }
                Poll::Ready(result) => {
                    self.deferred = Some(result);
                    break;
                }
                Poll::Pending if before == 0 => return Poll::Pending,
                Poll::Pending => break,
            }
        }
        let data = read.filled();
        let mut buf = self
            .pool
            .allocate(self.hint.headroom, data.len(), self.hint.tailroom);
        buf.append(data);
        Poll::Ready(Ok(Receive::Chunk(buf)))
    }
}

impl RecvStream for Reader {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        match ready!(self.poll_chunk(cx))? {
            Receive::Chunk(buf) => Poll::Ready(Ok(Some(buf))),
            Receive::End => Poll::Ready(Ok(None)),
            Receive::Raw => self
                .raw
                .as_mut()
                .expect("handed off")
                .as_mut()
                .poll_recv(cx),
        }
    }

    fn poll_recv_or_raw(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Receive>> {
        self.poll_chunk(cx)
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
        if let Some(raw) = &mut self.raw {
            raw.as_mut().set_alloc_hint(hint);
        }
    }

    fn raw_socket(&self) -> Option<&dyn RawSocket> {
        self.raw.as_ref()?.raw_socket()
    }
}

struct Writer {
    stream: Shared,
    raw: Option<Pin<Box<dyn SendStream>>>,
    pending: Option<Buf>,
    local: Option<SocketAddr>,
}

impl SendStream for Writer {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.raw.is_none() {
            let mut stream = this.stream.lock().unwrap();
            loop {
                if stream.end_upload == Some(Command::Direct) {
                    ready!(stream.drain_output(cx))?;
                    this.raw = stream
                        .tls
                        .write_handoff()
                        .and_then(TokioStream::take_send_socket);
                    if this.raw.is_some() {
                        break;
                    }
                }
                let Some(buf) = &mut this.pending else { break };
                if buf.as_slice().is_empty() {
                    this.pending = None;
                    break;
                }
                let n = ready!(Pin::new(&mut *stream).poll_write(cx, buf.as_slice()))?;
                if n == 0 {
                    return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                }
                buf.advance(n);
            }
        }
        if let Some(raw) = &mut this.raw {
            ready!(raw.as_mut().poll_ready(cx))?;
            if let Some(buf) = this.pending.take().filter(|buf| !buf.as_slice().is_empty()) {
                raw.as_mut().start_send(buf)?;
                return raw.as_mut().poll_ready(cx);
            }
        }
        Poll::Ready(Ok(()))
    }

    fn poll_prepare_raw(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        if let Some(raw) = &mut self.raw {
            return raw.as_mut().start_send(buf);
        }
        if self.pending.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.pending = Some(buf);
        Ok(())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_ready(cx))?;
        if let Some(raw) = &mut self.raw {
            return raw.as_mut().poll_flush(cx);
        }
        Pin::new(&mut *self.stream.lock().unwrap()).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(raw) = &mut self.raw {
            return raw.as_mut().poll_close(cx);
        }
        ready!(self.as_mut().poll_flush(cx))?;
        if let Some(raw) = &mut self.raw {
            return raw.as_mut().poll_close(cx);
        }
        Pin::new(&mut *self.stream.lock().unwrap()).poll_shutdown(cx)
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }

    fn raw_socket(&self) -> Option<&dyn RawSocket> {
        self.raw.as_ref()?.raw_socket()
    }
}
