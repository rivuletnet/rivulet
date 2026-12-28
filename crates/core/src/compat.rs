//! Copying adapters between Tokio byte I/O and owned chunks. No executor is required.
use crate::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    fmt, io,
    mem::MaybeUninit,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Largest chunk a [`TokioStream`] write hands down without coalescing.
const CHUNK: usize = 8192;
/// Largest chunk a reader returns: several TLS records' plaintext.
const READ_CHUNK: usize = 64 << 10;
/// Bytes a coalescing [`TokioStream`] gathers before handing them down.
const COALESCE: usize = 64 << 10;
struct Reader<R> {
    io: R,
    pool: BufPool,
    hint: AllocHint,
    /// An end (`Ok`) or error met after data in the same poll, returned by
    /// the next poll.
    deferred: Option<io::Result<()>>,
}
impl<R: AsyncRead + Unpin + Send + 'static> RecvStream for Reader<R> {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        // Uninitialized: a poll that finds nothing costs no memset, and the
        // chunk is allocated at its exact size, so idle readers hold nothing.
        match self.deferred.take() {
            Some(Ok(())) => return Poll::Ready(Ok(None)),
            Some(Err(e)) => return Poll::Ready(Err(e)),
            None => {}
        }
        let mut bytes = [MaybeUninit::<u8>::uninit(); READ_CHUNK];
        let mut read = ReadBuf::uninit(&mut bytes);
        ready!(Pin::new(&mut self.io).poll_read(cx, &mut read))?;
        if read.filled().is_empty() {
            return Poll::Ready(Ok(None));
        }
        // A TLS stream returns one record per read: take what else is
        // already there, so the chunk carries several records. An end or an
        // error is kept for the next poll.
        while read.remaining() > 0 {
            let before = read.filled().len();
            match Pin::new(&mut self.io).poll_read(cx, &mut read) {
                Poll::Ready(Ok(())) if read.filled().len() > before => {}
                Poll::Ready(Ok(())) => {
                    self.deferred = Some(Ok(()));
                    break;
                }
                Poll::Ready(Err(e)) => {
                    self.deferred = Some(Err(e));
                    break;
                }
                Poll::Pending => break,
            }
        }
        let mut buf =
            self.pool
                .allocate(self.hint.headroom, read.filled().len(), self.hint.tailroom);
        buf.append(read.filled());
        Poll::Ready(Ok(Some(buf)))
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}
struct Writer<W> {
    group: Option<crate::stream::RelayGroup>,
    io: W,
    pending: Option<Buf>,
    local: Option<SocketAddr>,
}
impl<W: AsyncWrite + Unpin + Send + 'static> SendStream for Writer<W> {
    fn relay_group(&self) -> Option<crate::stream::RelayGroup> {
        self.group.clone()
    }
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Some(buf) = &mut this.pending {
            while !buf.as_slice().is_empty() {
                let n = ready!(Pin::new(&mut this.io).poll_write(cx, buf.as_slice()))?;
                if n == 0 {
                    return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                }
                buf.advance(n);
            }
            this.pending = None;
        }
        Poll::Ready(Ok(()))
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.pending = Some(buf);
        Ok(())
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_ready(cx))?;
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(cx))?;
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
}
/// Splits a Tokio connection and copies reads into owned chunks.
pub fn from_tokio<T: AsyncRead + AsyncWrite + Send + 'static>(io: T, pool: BufPool) -> Duplex {
    from_tokio_with_local_addr(io, pool, None)
}
/// Like [`from_tokio`], with the send half reporting `local` from
/// [`SendStream::local_addr`]; layers such as TLS pass the address of the
/// stream they wrap.
pub fn from_tokio_with_local_addr<T: AsyncRead + AsyncWrite + Send + 'static>(
    io: T,
    pool: BufPool,
    local: Option<SocketAddr>,
) -> Duplex {
    from_tokio_grouped(io, pool, local, None)
}

/// Like [`from_tokio_with_local_addr`], with optional connection-local relay scheduling.
pub fn from_tokio_grouped<T: AsyncRead + AsyncWrite + Send + 'static>(
    io: T,
    pool: BufPool,
    local: Option<SocketAddr>,
    group: Option<crate::stream::RelayGroup>,
) -> Duplex {
    let (read, write) = tokio::io::split(io);
    Duplex {
        recv: Box::pin(Reader {
            io: read,
            pool,
            hint: AllocHint::default(),
            deferred: None,
        }),
        send: Box::pin(Writer {
            group,
            io: write,
            pending: None,
            local,
        }),
    }
}
/// Tokio compatibility view. Reads and writes copy between caller and chunk storage.
pub struct TokioStream {
    recv: Option<Pin<Box<dyn RecvStream>>>,
    send: Option<Pin<Box<dyn SendStream>>>,
    pool: BufPool,
    pending: Option<Buf>,
    /// Gathers writes into chunks of [`COALESCE`] bytes when set.
    coalesce: bool,
    gathered: Option<Buf>,
}
impl fmt::Debug for TokioStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokioStream").finish_non_exhaustive()
    }
}
/// Wraps a duplex connection without coupling its half-close state.
pub fn into_tokio(stream: Duplex, pool: BufPool) -> TokioStream {
    TokioStream {
        recv: Some(stream.recv),
        send: Some(stream.send),
        pool,
        pending: None,
        coalesce: false,
        gathered: None,
    }
}
/// Like [`into_tokio`], but writes are gathered into chunks of up to
/// 64 KiB, handed down when a chunk is full and on `poll_flush` or
/// `poll_shutdown`: fewer, larger writes to the stream below, for writers
/// that issue many small writes and flush when they wait, such as a TLS
/// library writing one record at a time.
pub fn into_tokio_coalescing(stream: Duplex, pool: BufPool) -> TokioStream {
    TokioStream {
        coalesce: true,
        ..into_tokio(stream, pool)
    }
}
impl TokioStream {
    /// Detaches the receive half after every buffered byte was read, if the
    /// half reads directly from a TCP socket. Drive subsequent reads on the
    /// returned half, and continue to use this adapter for writes.
    #[cfg(target_os = "linux")]
    pub fn take_recv_socket(&mut self) -> Option<Pin<Box<dyn RecvStream>>> {
        if self.pending.is_none() && self.recv.as_ref()?.raw_socket().is_some() {
            return self.recv.take();
        }
        None
    }

    /// Detaches a direct TCP send half after the caller has flushed writes.
    /// Drive subsequent writes and shutdown on the returned half.
    #[cfg(target_os = "linux")]
    pub fn take_send_socket(&mut self) -> Option<Pin<Box<dyn SendStream>>> {
        if self.gathered.is_none() && self.send.as_ref()?.raw_socket().is_some() {
            return self.send.take();
        }
        None
    }

    fn sender(&mut self) -> &mut Pin<Box<dyn SendStream>> {
        self.send.as_mut().expect("send half still attached")
    }

    /// Hands the gathered chunk to the stream below.
    fn poll_hand_down(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.gathered.is_some() {
            ready!(self.sender().as_mut().poll_ready(cx))?;
            let buf = self.gathered.take().expect("checked above");
            self.sender().as_mut().start_send(buf)?;
        }
        Poll::Ready(Ok(()))
    }
}
impl AsyncRead for TokioStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        dst: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if dst.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if self.pending.is_none() {
            self.pending = ready!(
                self.recv
                    .as_mut()
                    .expect("receive half still attached")
                    .as_mut()
                    .poll_recv(cx)
            )?;
        }
        if let Some(buf) = &mut self.pending {
            let n = buf.as_slice().len().min(dst.remaining());
            dst.put_slice(&buf.as_slice()[..n]);
            buf.advance(n);
            if buf.as_slice().is_empty() {
                self.pending = None;
            }
        }
        Poll::Ready(Ok(()))
    }
}
impl AsyncWrite for TokioStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if self.coalesce {
            let this = &mut *self;
            if this.gathered.as_ref().is_some_and(|b| {
                b.tailroom()
                    <= this
                        .send
                        .as_ref()
                        .expect("send half still attached")
                        .tailroom()
            }) {
                ready!(this.poll_hand_down(cx))?;
            }
            let sender = this.sender();
            let (headroom, tailroom) = (sender.headroom(), sender.tailroom());
            let pool = &this.pool;
            let buf = this
                .gathered
                .get_or_insert_with(|| pool.allocate(headroom, COALESCE, tailroom));
            let n = data.len().min(buf.tailroom() - tailroom);
            buf.append(&data[..n]);
            return Poll::Ready(Ok(n));
        }
        ready!(self.sender().as_mut().poll_ready(cx))?;
        let n = data.len().min(CHUNK);
        let sender = self.sender();
        let (headroom, tailroom) = (sender.headroom(), sender.tailroom());
        let mut buf = self.pool.allocate(headroom, n, tailroom);
        buf.append(&data[..n]);
        self.sender().as_mut().start_send(buf)?;
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_hand_down(cx))?;
        self.sender().as_mut().poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_hand_down(cx))?;
        self.sender().as_mut().poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Waker;

    /// Hands out scripted reads at once: data, then an error or an end.
    struct Script(std::collections::VecDeque<io::Result<&'static [u8]>>);
    impl AsyncRead for Script {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            dst: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.0.pop_front() {
                Some(Ok(bytes)) => {
                    dst.put_slice(bytes);
                    Poll::Ready(Ok(()))
                }
                Some(Err(e)) => Poll::Ready(Err(e)),
                None => Poll::Ready(Ok(())),
            }
        }
    }

    fn recv(r: &mut Reader<Script>) -> io::Result<Option<Buf>> {
        let mut cx = Context::from_waker(Waker::noop());
        match Pin::new(r).poll_recv(&mut cx) {
            Poll::Ready(result) => result,
            Poll::Pending => panic!("scripted reads never wait"),
        }
    }

    fn reader(script: Vec<io::Result<&'static [u8]>>) -> Reader<Script> {
        Reader {
            io: Script(script.into()),
            pool: BufPool::new(1 << 20),
            hint: AllocHint::default(),
            deferred: None,
        }
    }

    #[test]
    fn reads_gather_what_is_there_and_keep_the_end() {
        let mut r = reader(vec![
            Ok(b"ab"),
            Ok(b"cd"),
            Err(io::ErrorKind::ConnectionReset.into()),
        ]);
        assert_eq!(recv(&mut r).unwrap().unwrap().as_slice(), b"abcd");
        // The error after the data is not lost (a socket reports a reset once).
        assert_eq!(
            recv(&mut r).unwrap_err().kind(),
            io::ErrorKind::ConnectionReset
        );
        let mut r = reader(vec![Ok(b"ab")]);
        assert_eq!(recv(&mut r).unwrap().unwrap().as_slice(), b"ab");
        assert!(recv(&mut r).unwrap().is_none());
    }
}
