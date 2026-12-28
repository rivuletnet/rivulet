//! Streaming HTTP/3 DATA framing for CONNECT. A peer can advertise a frame
//! of up to 2^62 - 1 bytes. Keep only a partial header and the current chunk.
use h3::proto::varint::VarInt;
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, RelayGroup, SendStream},
};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll, ready},
};

const DATA: u64 = 0;

pub(super) fn duplex(lower: Duplex, pool: BufPool, final_data: bool) -> Duplex {
    Duplex {
        recv: Box::pin(Incoming {
            lower: lower.recv,
            chunk: None,
            frame: Frame::default(),
            invalid: false,
        }),
        send: Box::pin(Outgoing {
            lower: lower.send,
            final_data,
            pool,
        }),
    }
}

/// Unknown extensions can be skipped. Known non-DATA frames, including
/// HTTP/2-only reserved types, are invalid on an established tunnel.
pub(super) fn extension(kind: u64) -> bool {
    !matches!(kind, 0..=9 | 0xd)
}

struct Outgoing {
    final_data: bool,
    lower: Pin<Box<dyn SendStream>>,
    pool: BufPool,
}

impl SendStream for Outgoing {
    fn headroom(&self) -> usize {
        self.lower.headroom() + 9
    }
    fn tailroom(&self) -> usize {
        self.lower.tailroom()
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.lower.local_addr()
    }
    fn relay_group(&self) -> Option<RelayGroup> {
        self.lower.relay_group()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, mut buf: Buf) -> io::Result<()> {
        let length = VarInt::from_u64(buf.as_slice().len() as u64)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let n = length.size() + 1;
        if buf.headroom() < n + self.lower.headroom() {
            let mut replacement =
                self.pool
                    .allocate(self.headroom(), buf.as_slice().len(), self.tailroom());
            replacement.append(buf.as_slice());
            buf = replacement;
        }
        let header = buf.prepend_zeroed(n).expect("reserved HTTP/3 header");
        length.encode(&mut &mut header[1..]);
        self.lower.as_mut().start_send(buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Some CONNECT peers only propagate the end of an HTTP body
        // after seeing a DATA frame. An empty one adds no tunnel bytes.
        if self.final_data {
            ready!(self.lower.as_mut().poll_ready(cx))?;
            let chunk = self.pool.allocate(self.headroom(), 0, self.tailroom());
            self.as_mut().start_send(chunk)?;
            self.final_data = false;
        }
        self.lower.as_mut().poll_close(cx)
    }
}

#[derive(Default)]
struct Frame {
    // A type and a length, each at most eight bytes.
    header: [u8; 16],
    used: usize,
    remaining: u64,
    skip: bool,
}

impl Frame {
    fn start(&mut self, buf: &mut Buf) -> io::Result<()> {
        let mut bytes = buf.as_slice();
        let available = bytes.len();
        if self.used != 0 {
            let take = (16 - self.used).min(available);
            self.header[self.used..self.used + take].copy_from_slice(&bytes[..take]);
            bytes = &self.header[..self.used + take];
        }
        let before = bytes.len();
        if let Ok(kind) = VarInt::decode(&mut bytes)
            && let Ok(length) = VarInt::decode(&mut bytes)
        {
            self.skip = kind.into_inner() != DATA;
            if self.skip && !extension(kind.into_inner()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected HTTP/3 tunnel frame",
                ));
            }
            buf.advance(before - bytes.len() - self.used);
            self.remaining = length.into_inner();
            self.used = 0;
        } else {
            if self.used == 0 {
                self.header[..available].copy_from_slice(buf.as_slice());
            }
            self.used += available;
            buf.advance(available);
        }
        Ok(())
    }
}

struct Incoming {
    lower: Pin<Box<dyn RecvStream>>,
    frame: Frame,
    chunk: Option<Buf>,
    invalid: bool,
}

impl RecvStream for Incoming {
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.lower.as_mut().set_alloc_hint(hint);
    }
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        if self.invalid {
            return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
        }
        // Bound work even if the peer sends a long run of empty frames.
        for _ in 0..128 {
            let mut chunk = if let Some(chunk) = self.chunk.take() {
                chunk
            } else if let Some(chunk) = ready!(self.lower.as_mut().poll_recv(cx))? {
                chunk
            } else if self.frame.used != 0 || self.frame.remaining != 0 {
                return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
            } else {
                return Poll::Ready(Ok(None));
            };
            if chunk.as_slice().is_empty() {
                continue;
            }
            if self.frame.remaining == 0 {
                if let Err(error) = self.frame.start(&mut chunk) {
                    self.invalid = true;
                    return Poll::Ready(Err(error));
                }
                if !chunk.as_slice().is_empty() {
                    self.chunk = Some(chunk);
                }
                continue;
            }
            let count = self.frame.remaining.min(chunk.as_slice().len() as u64);
            self.frame.remaining -= count;
            let mut payload = chunk;
            if count < payload.as_slice().len() as u64 {
                let head = payload.split_to(count as usize);
                self.chunk = Some(payload);
                payload = head;
            }
            if !self.frame.skip {
                return Poll::Ready(Ok(Some(payload)));
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;

    struct Chunks(std::vec::IntoIter<Buf>);

    impl RecvStream for Chunks {
        fn poll_recv(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<io::Result<Option<Buf>>> {
            Poll::Ready(Ok(self.0.next()))
        }
    }

    async fn collect(wire: &[u8], size: usize) -> io::Result<Vec<u8>> {
        let pool = BufPool::new(1 << 16);
        let chunks = wire
            .chunks(size)
            .map(|bytes| {
                let mut buf = pool.allocate(0, bytes.len(), 0);
                buf.append(bytes);
                buf
            })
            .collect::<Vec<_>>();
        let mut recv = Box::pin(Incoming {
            lower: Box::pin(Chunks(chunks.into_iter())),
            frame: Frame::default(),
            chunk: None,
            invalid: false,
        });
        let mut output = Vec::new();
        while let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? {
            output.extend_from_slice(buf.as_slice());
        }
        Ok(output)
    }

    #[tokio::test]
    async fn data_and_extensions_survive_fragmented_varints_and_coalesced_frames() {
        let mut wire = vec![0, 0, 0, 1, b'A'];
        VarInt::from_u64(1 << 34).unwrap().encode(&mut wire);
        VarInt::from_u64(257).unwrap().encode(&mut wire);
        wire.extend_from_slice(&[b'!'; 257]);
        wire.extend_from_slice(&[0, 0x40, 65]);
        wire.extend_from_slice(&[b'B'; 65]);
        let mut expected = vec![b'A'];
        expected.extend_from_slice(&[b'B'; 65]);
        for size in [1, 2, 3, 7, 19, 1024] {
            assert_eq!(collect(&wire, size).await.unwrap(), expected);
        }
        assert_eq!(
            collect(&[0, 0xff, 0xff], 1).await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            collect(&[0, 4, 1], 1).await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            collect(&[4, 0, 0, 1, 1], 2).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
