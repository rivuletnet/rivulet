//! Client handshakes over an established stream: an outbound writes its
//! request, reads the server's answer in place and then hands the stream on
//! as the tunnel. Bytes the server sent past the answer stay buffered and
//! become the tunnel's first received chunk.
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream},
};
use std::{
    future::poll_fn,
    io,
    pin::Pin,
    task::{Context, Poll},
};

/// A handshake in progress on the client side of a stream.
#[derive(Debug)]
pub struct Exchange {
    stream: Duplex,
    pool: BufPool,
    buf: Vec<u8>,
    pos: usize,
}

impl Exchange {
    /// Starts a handshake with nothing buffered.
    pub fn new(stream: Duplex, pool: BufPool) -> Self {
        Self {
            stream,
            pool,
            buf: Vec::new(),
            pos: 0,
        }
    }

    /// Writes `bytes` as one chunk and waits until it is handed to the layer
    /// below.
    pub async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        let send = &mut self.stream.send;
        let mut buf = self
            .pool
            .allocate(send.headroom(), bytes.len(), send.tailroom());
        buf.append(bytes);
        poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
        send.as_mut().start_send(buf)?;
        poll_fn(|cx| send.as_mut().poll_flush(cx)).await
    }

    /// Waits until at least `n` unconsumed bytes are buffered and returns
    /// them all. Fails with `UnexpectedEof` if the server ends its direction
    /// first.
    pub async fn need(&mut self, n: usize) -> io::Result<&[u8]> {
        while self.buf.len() - self.pos < n {
            self.receive().await?;
        }
        Ok(&self.buf[self.pos..])
    }

    /// Waits for more bytes than are buffered now and returns every
    /// unconsumed byte, for answers whose length is found by scanning.
    pub async fn more(&mut self) -> io::Result<&[u8]> {
        self.receive().await?;
        Ok(&self.buf[self.pos..])
    }

    /// Unconsumed bytes buffered so far.
    pub fn buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Marks `n` buffered bytes as parsed.
    pub fn consume(&mut self, n: usize) {
        assert!(n <= self.buf.len() - self.pos);
        self.pos += n;
    }

    async fn receive(&mut self) -> io::Result<()> {
        let recv = &mut self.stream.recv;
        match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? {
            Some(chunk) => {
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                self.buf.extend_from_slice(chunk.as_slice());
                Ok(())
            }
            None => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    /// Returns the stream, with any bytes buffered past the parsed messages
    /// as its first received chunk. Without such bytes the stream comes back
    /// unchanged, so it keeps its [`RawSocket`](rivulet_core::stream::RawSocket).
    pub fn into_duplex(self) -> Duplex {
        let rest = &self.buf[self.pos..];
        if rest.is_empty() {
            return self.stream;
        }
        let mut first = self.pool.allocate(0, rest.len(), 0);
        first.append(rest);
        Duplex {
            recv: Box::pin(Prefixed {
                first: Some(first),
                inner: self.stream.recv,
            }),
            send: self.stream.send,
        }
    }
}

/// A receive half that returns one buffered chunk before the stream's own.
struct Prefixed {
    first: Option<Buf>,
    inner: Pin<Box<dyn RecvStream>>,
}

impl RecvStream for Prefixed {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        if let Some(first) = self.first.take() {
            return Poll::Ready(Ok(Some(first)));
        }
        self.inner.as_mut().poll_recv(cx)
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.inner.as_mut().set_alloc_hint(hint);
    }

    fn raw_socket(&self) -> Option<&dyn rivulet_core::stream::RawSocket> {
        if self.first.is_some() {
            return None;
        }
        self.inner.raw_socket()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::compat;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn keeps_bytes_past_the_answer() {
        let pool = BufPool::new(1 << 20);
        let (client, mut server) = tokio::io::duplex(64);
        let mut exchange = Exchange::new(compat::from_tokio(client, pool.clone()), pool.clone());
        exchange.send(b"hello").await.unwrap();
        let mut got = [0; 5];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"hello");
        server.write_all(b"ab").await.unwrap();
        assert_eq!(exchange.need(2).await.unwrap(), b"ab");
        exchange.consume(1);
        server.write_all(b"cd").await.unwrap();
        assert_eq!(exchange.need(3).await.unwrap(), b"bcd");
        exchange.consume(2);
        let mut duplex = exchange.into_duplex();
        let first = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.as_slice(), b"d");
        drop(server);
        assert!(
            poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn eof_during_the_answer() {
        let pool = BufPool::new(1 << 20);
        let (client, mut server) = tokio::io::duplex(64);
        let mut exchange = Exchange::new(compat::from_tokio(client, pool.clone()), pool);
        server.write_all(b"a").await.unwrap();
        server.shutdown().await.unwrap();
        let error = exchange.need(2).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
