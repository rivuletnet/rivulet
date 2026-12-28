//! Stream halves over a kernel TCP socket, shared by dialed connections and
//! the established streams of TCP inbounds.
use crate::tcp_info::TcpPath;
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    fd::{AsFd, BorrowedFd},
    stream::{Duplex, RawSocket, RecvStream, SendStream},
};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, Interest, ReadBuf},
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
};

/// A dialed connection: the send half reports the bound local address.
/// `compact` reads through [`SCRATCH`] (see [`crate::DialOptions::compact`]).
/// Also returns the connection's path, which its halves keep informed.
pub(crate) fn duplex(stream: TcpStream, pool: BufPool, compact: bool) -> (Duplex, Arc<TcpPath>) {
    let local = stream.local_addr().ok();
    let path = Arc::new(TcpPath::new(stream.as_fd(), stream.peer_addr().ok()));
    let duplex = split(
        stream,
        Vec::new(),
        pool,
        AllocHint::default(),
        local,
        compact,
        Some(path.clone()),
    );
    (duplex, path)
}

/// Splits `stream` into halves; the receive half returns `early` (if
/// nonempty) as its first chunk.
pub(crate) fn halves(
    stream: TcpStream,
    early: Vec<u8>,
    pool: BufPool,
    hint: AllocHint,
    local: Option<SocketAddr>,
) -> Duplex {
    split(stream, early, pool, hint, local, false, None)
}

fn split(
    stream: TcpStream,
    early: Vec<u8>,
    pool: BufPool,
    hint: AllocHint,
    local: Option<SocketAddr>,
    compact: bool,
    path: Option<Arc<TcpPath>>,
) -> Duplex {
    let (read, write) = stream.into_split();
    Duplex {
        recv: Box::pin(Reader {
            read: Held::new(read, path.clone()),
            early,
            pool,
            hint,
            compact,
            #[cfg(target_os = "macos")]
            full_reads: 0,
        }),
        send: Box::pin(Writer {
            write: Some(write),
            pending: None,
            closed: false,
            local,
            path,
        }),
    }
}

/// A half's part of the socket, dropped under the lock of the
/// connection's path, if it has one (see [`TcpPath`]).
struct Held<T> {
    /// `None` only while being dropped.
    part: Option<T>,
    path: Option<Arc<TcpPath>>,
}

impl<T> Held<T> {
    fn new(part: T, path: Option<Arc<TcpPath>>) -> Self {
        Held {
            part: Some(part),
            path,
        }
    }
}

impl<T> std::ops::Deref for Held<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.part.as_ref().expect("part held until drop")
    }
}

impl<T> std::ops::DerefMut for Held<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.part.as_mut().expect("part held until drop")
    }
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let part = self.part.take();
            path.release(move || drop(part));
        }
    }
}

/// Storage per read, including any hinted framing space.
pub(crate) const READ_SIZE: usize = 64 * 1024;
/// Larger reads amortize the Darwin socket calls on sustained TCP transfers.
#[cfg(target_os = "macos")]
const BULK_READ_SIZE: usize = 256 * 1024;
#[cfg(target_os = "macos")]
const BULK_AFTER_READS: u8 = 4;
/// The most a compact [`Reader`] reads at once.
const COMPACT_READ: usize = 16 * 1024;

std::thread_local! {
    /// Where a compact [`Reader`] reads before copying out.
    static SCRATCH: std::cell::RefCell<Box<[u8]>> =
        std::cell::RefCell::new(vec![0; COMPACT_READ].into_boxed_slice());
}

struct Reader {
    read: Held<OwnedReadHalf>,
    /// Bytes read past a handshake, returned before anything else.
    early: Vec<u8>,
    pool: BufPool,
    hint: AllocHint,
    /// Reads at most [`COMPACT_READ`] bytes into [`SCRATCH`] and returns
    /// them in a buffer of their size (see [`crate::DialOptions::compact`]):
    /// a connection waiting for its peer to take a chunk holds what was read,
    /// not a whole 64 KiB block.
    compact: bool,
    #[cfg(target_os = "macos")]
    full_reads: u8,
}
impl Reader {
    /// What there is while nothing arrives: an error once the connection is
    /// given up.
    fn poll_silence<T>(&self, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        match &self.read.path {
            Some(path) => path.poll_given_up(cx).map(Err),
            None => Poll::Pending,
        }
    }
    fn poll_arrived(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let AllocHint {
            headroom, tailroom, ..
        } = self.hint;
        if !self.early.is_empty() {
            let early = std::mem::take(&mut self.early);
            let mut buf = self.pool.allocate(headroom, early.len(), tailroom);
            buf.append(&early);
            return Poll::Ready(Ok(Some(buf)));
        }
        ready!(self.read.as_ref().poll_read_ready(cx))?;
        if self.compact {
            let this = self;
            return SCRATCH.with_borrow_mut(|scratch| {
                let mut dst = ReadBuf::new(scratch);
                ready!(Pin::new(&mut *this.read).poll_read(cx, &mut dst))?;
                let n = dst.filled().len();
                if n == 0 {
                    return Poll::Ready(Ok(None));
                }
                let mut buf = this.pool.allocate(headroom, n, tailroom);
                buf.append(&scratch[..n]);
                Poll::Ready(Ok(Some(buf)))
            });
        }
        // Framing comes out of the read budget so the allocation keeps its size
        // class; an oversized hint still leaves at least half a read of payload.
        let framing = headroom.saturating_add(tailroom);
        let payload = READ_SIZE.saturating_sub(framing).max(READ_SIZE / 2);
        #[cfg(target_os = "macos")]
        let bulk = (self.full_reads == BULK_AFTER_READS && framing <= READ_SIZE / 2)
            .then(|| {
                self.pool
                    .try_allocate(headroom, BULK_READ_SIZE - framing, tailroom)
            })
            .flatten();
        #[cfg(target_os = "macos")]
        let mut buf = bulk.unwrap_or_else(|| self.pool.allocate(headroom, payload, tailroom));
        #[cfg(not(target_os = "macos"))]
        let mut buf = self.pool.allocate(headroom, payload, tailroom);
        // Read only into the payload region; the hinted tailroom stays free.
        let room = buf.tailroom() - tailroom;
        let mut dst = ReadBuf::new(&mut buf.spare_mut()[..room]);
        ready!(Pin::new(&mut *self.read).poll_read(cx, &mut dst))?;
        let n = dst.filled().len();
        #[cfg(target_os = "macos")]
        {
            self.full_reads = if n >= payload {
                (self.full_reads + 1).min(BULK_AFTER_READS)
            } else {
                0
            };
        }
        buf.commit(n);
        Poll::Ready(Ok((n > 0).then_some(buf)))
    }
}
impl RecvStream for Reader {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        match self.poll_arrived(cx) {
            Poll::Pending => self.poll_silence(cx),
            arrived => arrived,
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
    fn raw_socket(&self) -> Option<&dyn RawSocket> {
        self.early.is_empty().then_some(self as &dyn RawSocket)
    }
}
impl RawSocket for Reader {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.read.as_ref().as_fd()
    }
    fn poll_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.read.as_ref().poll_read_ready(cx) {
            Poll::Pending => self.poll_silence(cx),
            ready => ready,
        }
    }
    fn try_io(&self, op: &mut dyn FnMut() -> io::Result<usize>) -> io::Result<usize> {
        self.read.as_ref().try_io(Interest::READABLE, op)
    }
}

struct Writer {
    /// `None` only while being dropped.
    write: Option<OwnedWriteHalf>,
    pending: Option<Buf>,
    closed: bool,
    local: Option<SocketAddr>,
    /// The connection's path, told when the write half goes.
    path: Option<Arc<TcpPath>>,
}
impl Writer {
    fn half(&mut self) -> Pin<&mut OwnedWriteHalf> {
        Pin::new(self.write.as_mut().expect("write half present until drop"))
    }
}
impl SendStream for Writer {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if self.pending.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.pending = Some(buf);
        Ok(())
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        while let Some(buf) = &mut this.pending {
            if buf.as_slice().is_empty() {
                this.pending = None;
                break;
            }
            let write = Pin::new(this.write.as_mut().expect("write half present until drop"));
            let n = ready!(write.poll_write(cx, buf.as_slice()))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            if let Some(path) = &this.path {
                path.wrote(n);
            }
            buf.advance(n);
        }
        Poll::Ready(Ok(()))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.closed {
            ready!(self.as_mut().poll_flush(cx))?;
            ready!(self.half().poll_shutdown(cx))?;
            self.closed = true;
        }
        Poll::Ready(Ok(()))
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }
    fn raw_socket(&self) -> Option<&dyn RawSocket> {
        (!self.closed).then_some(self as &dyn RawSocket)
    }
}
impl RawSocket for Writer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stream().as_fd()
    }
    fn poll_ready(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.stream().poll_write_ready(cx)
    }
    fn try_io(&self, op: &mut dyn FnMut() -> io::Result<usize>) -> io::Result<usize> {
        let n = self.stream().try_io(Interest::WRITABLE, op)?;
        if let Some(path) = &self.path {
            path.wrote(n);
        }
        Ok(n)
    }
}
impl Writer {
    fn stream(&self) -> &TcpStream {
        self.write
            .as_ref()
            .expect("write half present until drop")
            .as_ref()
    }
}
impl Drop for Writer {
    /// Without a completed `poll_close` the connection is aborted: tokio's
    /// write half would send a FIN when dropped, which could pass a stream
    /// cut short for a complete one. With `SO_LINGER` zero, closing the
    /// socket (when the receive half is gone too) sends a reset instead.
    fn drop(&mut self) {
        let Some(write) = self.write.take() else {
            return;
        };
        let closed = self.closed;
        let release = move || {
            if closed {
                return;
            }
            let _ = socket2::SockRef::from(write.as_ref()).set_linger(Some(Duration::ZERO));
            write.forget();
        };
        match self.path.take() {
            Some(path) => path.release(release),
            None => release(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::path::PathSource;
    use std::future::poll_fn;
    use tokio::io::AsyncWriteExt;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn sustained_tcp_reads_batch_within_the_pool_budget() {
        async fn receive(reader: &mut Reader, peer: &mut TcpStream, bytes: &[u8]) -> Buf {
            peer.write_all(bytes).await.unwrap();
            let mut peek = vec![0; bytes.len()];
            tokio::time::timeout(Duration::from_secs(5), async {
                while reader.read.peek(&mut peek).await.unwrap() < bytes.len() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("all test data became readable");
            poll_fn(|cx| Pin::new(&mut *reader).poll_recv(cx))
                .await
                .unwrap()
                .unwrap()
        }

        for limit in [READ_SIZE, READ_SIZE + BULK_READ_SIZE] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket.set_recv_buffer_size(BULK_READ_SIZE as u32).unwrap();
            let (client, peer) = tokio::join!(
                socket.connect(listener.local_addr().unwrap()),
                listener.accept()
            );
            let (mut peer, _) = peer.unwrap();
            let (read, _write) = client.unwrap().into_split();
            let pool = BufPool::new(limit);
            let mut reader = Reader {
                read: Held::new(read, None),
                early: Vec::new(),
                pool: pool.clone(),
                hint: AllocHint::default(),
                compact: false,
                full_reads: 0,
            };
            let data = vec![7; 2 * READ_SIZE];
            for _ in 0..BULK_AFTER_READS {
                let buf = receive(&mut reader, &mut peer, &data[..READ_SIZE]).await;
                assert_eq!(buf.as_slice(), &data[..READ_SIZE]);
                assert_eq!(pool.stats().used, READ_SIZE);
            }
            let buf = receive(&mut reader, &mut peer, &data).await;
            let (length, class) = if limit == READ_SIZE {
                (READ_SIZE, READ_SIZE)
            } else {
                (data.len(), BULK_READ_SIZE)
            };
            assert_eq!(buf.as_slice(), &data[..length]);
            assert_eq!(pool.stats().used, class);
            assert_eq!(pool.heap_bytes(), 0);
            drop(buf);
            if limit != READ_SIZE {
                let short = receive(&mut reader, &mut peer, &[1]).await;
                assert_eq!(short.as_slice(), &[1]);
                drop(short);
                let next = receive(&mut reader, &mut peer, &data).await;
                assert_eq!(next.as_slice(), &data[..READ_SIZE]);
                assert_eq!(pool.stats().used, READ_SIZE);
            }
        }
    }

    /// A compact reader returns what one read got, in a buffer of that size,
    /// at most 16 KiB at a time.
    #[tokio::test]
    async fn compact_reads_are_small_and_exact() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, server) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let (mut server, _) = server.unwrap();
        let pool = BufPool::new(1 << 20);
        let (mut duplex, path) = duplex(client.unwrap(), pool.clone(), true);
        server.write_all(&[1; 100]).await.unwrap();
        let first = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.as_slice(), &[1; 100][..]);
        assert_eq!(pool.stats().used, 128);
        drop(first);
        server.write_all(&[2; 40 << 10]).await.unwrap();
        drop(server);
        let mut total = 0;
        while let Some(buf) = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
        {
            assert!(buf.as_slice().len() <= COMPACT_READ);
            total += buf.as_slice().len();
        }
        assert_eq!(total, 40 << 10);
        assert!(path.read().is_some());
        drop(duplex);
        assert!(path.read().is_some(), "read as the connection closed");
        assert!(path.read().is_none(), "a closed connection is not read");
    }

    /// Whoever waits for a connection the network forgot learns of it, on
    /// either way to receive; what arrived before is read first.
    #[tokio::test]
    async fn giving_a_connection_up_ends_the_wait() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, server) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let (mut server, _) = server.unwrap();
        let (mut duplex, path) = duplex(client.unwrap(), BufPool::new(1 << 20), true);
        let recv = &mut duplex.recv;
        let (late, waited) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                path.give_up();
            },
            tokio::time::timeout(
                Duration::from_secs(5),
                poll_fn(|cx| recv.as_mut().poll_recv(cx))
            )
        );
        let () = late;
        let error = waited.expect("woken").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let raw = duplex.recv.raw_socket().unwrap();
        let error = poll_fn(|cx| raw.poll_ready(cx)).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        server.write_all(&[1]).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !matches!(
                poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx)).await,
                Ok(Some(_))
            ) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("what arrived is still read");
    }
}
