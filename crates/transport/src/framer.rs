//! Cuts a received byte stream into self-delimiting frames (UDP over TCP
//! datagrams, Mux.Cool frames).
//!
//! A frame that lies inside one received chunk is split off that chunk
//! without copying. Only a frame that crosses a chunk boundary is copied,
//! into a buffer allocated with the receiver's [`AllocHint`].
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::RecvStream,
};
use std::{
    fmt, io,
    pin::Pin,
    task::{Context, Poll, ready},
};

/// What a frame parser learned from the bytes at the start of a frame.
#[derive(Debug)]
pub enum Measure<H> {
    /// A complete frame header: the frame is `total` bytes, of which the
    /// first `header_len` are the header (the rest is its payload).
    Frame {
        /// The decoded header.
        header: H,
        /// Length of the encoded header.
        header_len: usize,
        /// Length of the frame including its header.
        total: usize,
    },
    /// The header is incomplete; the frame is at least this many bytes,
    /// more than were given.
    Need(usize),
}

/// Incrementally receives frames from a byte stream.
pub struct Framer {
    recv: Pin<Box<dyn RecvStream>>,
    pool: BufPool,
    hint: AllocHint,
    /// Received bytes not yet framed, when no frame is being assembled.
    chunk: Option<Buf>,
    /// The start of a frame that crossed a chunk boundary.
    partial: Vec<u8>,
    ended: bool,
}

impl fmt::Debug for Framer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Framer").finish_non_exhaustive()
    }
}

impl Framer {
    /// Uses `pool` for frames that span more than one received chunk.
    pub fn new(recv: Pin<Box<dyn RecvStream>>, pool: BufPool) -> Self {
        Self {
            recv,
            pool,
            hint: AllocHint::default(),
            chunk: None,
            partial: Vec::new(),
            ended: false,
        }
    }

    /// Sets the space to reserve around received payloads.
    pub fn set_alloc_hint(&mut self, hint: AllocHint) {
        self.hint = hint;
        self.recv.as_mut().set_alloc_hint(hint);
    }

    /// The next frame's header and payload, or `None` once the stream
    /// ended between frames. `measure` is given the frame's bytes so far
    /// (never empty) and fails on malformed input. A stream that ends
    /// inside a frame fails with `UnexpectedEof`.
    pub fn poll_frame<H>(
        &mut self,
        cx: &mut Context<'_>,
        measure: impl Fn(&[u8]) -> io::Result<Measure<H>>,
    ) -> Poll<io::Result<Option<(H, Buf)>>> {
        loop {
            if self.partial.is_empty() {
                if let Some(chunk) = &mut self.chunk {
                    match measure(chunk.as_slice())? {
                        Measure::Frame {
                            header,
                            header_len,
                            total,
                        } if total <= chunk.as_slice().len() => {
                            let mut frame = if total == chunk.as_slice().len() {
                                self.chunk.take().expect("present")
                            } else {
                                chunk.split_to(total)
                            };
                            frame.advance(header_len);
                            return Poll::Ready(Ok(Some((header, frame))));
                        }
                        // The chunk is shorter than the frame: all of it
                        // belongs to the frame.
                        _ => {
                            self.partial.extend_from_slice(chunk.as_slice());
                            self.chunk = None;
                        }
                    }
                }
            } else {
                let need = match measure(&self.partial)? {
                    Measure::Frame {
                        header,
                        header_len,
                        total,
                    } if total <= self.partial.len() => {
                        let mut frame =
                            self.pool
                                .allocate(self.hint.headroom, total, self.hint.tailroom);
                        frame.append(&self.partial[..total]);
                        frame.advance(header_len);
                        self.partial.clear();
                        return Poll::Ready(Ok(Some((header, frame))));
                    }
                    Measure::Frame { total, .. } => total,
                    Measure::Need(n) => n,
                };
                // A parser that asks for no more bytes than it was given
                // would never make progress.
                if need <= self.partial.len() {
                    return Poll::Ready(Err(io::Error::other(
                        "frame parser asked for bytes it already had",
                    )));
                }
                if let Some(chunk) = &mut self.chunk {
                    let take = (need - self.partial.len()).min(chunk.as_slice().len());
                    self.partial.extend_from_slice(&chunk.as_slice()[..take]);
                    chunk.advance(take);
                    if chunk.as_slice().is_empty() {
                        self.chunk = None;
                    }
                    continue;
                }
            }
            if self.ended {
                if self.partial.is_empty() {
                    return Poll::Ready(Ok(None));
                }
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the stream ended inside a frame",
                )));
            }
            match ready!(self.recv.as_mut().poll_recv(cx))? {
                Some(buf) if !buf.as_slice().is_empty() => self.chunk = Some(buf),
                Some(_) => {}
                None => self.ended = true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::stream::RecvStream;
    use std::{collections::VecDeque, future::poll_fn};

    /// Returns the given chunks, then the end.
    struct Chunks(VecDeque<Buf>);
    impl RecvStream for Chunks {
        fn poll_recv(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<io::Result<Option<Buf>>> {
            Poll::Ready(Ok(self.0.pop_front()))
        }
    }

    /// One length byte, then that many bytes.
    fn measure(bytes: &[u8]) -> io::Result<Measure<u8>> {
        Ok(Measure::Frame {
            header: bytes[0],
            header_len: 1,
            total: 1 + usize::from(bytes[0]),
        })
    }

    fn frames(pool: &BufPool, wire: &[u8], cuts: &[usize]) -> io::Result<Vec<Vec<u8>>> {
        let mut chunks = VecDeque::new();
        let mut at = 0;
        for &cut in cuts.iter().chain([&wire.len()]) {
            let mut buf = pool.allocate(0, cut - at, 0);
            buf.append(&wire[at..cut]);
            chunks.push_back(buf);
            at = cut;
        }
        let mut framer = Framer::new(Box::pin(Chunks(chunks)), pool.clone());
        framer.set_alloc_hint(AllocHint::new(8, 0));
        let mut out = Vec::new();
        futures_util::FutureExt::now_or_never(async {
            while let Some((len, frame)) = poll_fn(|cx| framer.poll_frame(cx, measure)).await? {
                assert_eq!(usize::from(len), frame.as_slice().len());
                assert!(frame.headroom() >= 1);
                out.push(frame.as_slice().to_vec());
            }
            Ok::<_, io::Error>(())
        })
        .expect("never pending")?;
        Ok(out)
    }

    #[test]
    fn every_split_yields_the_same_frames() {
        let pool = BufPool::new(1 << 20);
        let wire = [2, b'a', b'b', 0, 3, b'c', b'd', b'e', 1, b'f'];
        let want: Vec<Vec<u8>> = vec![b"ab".to_vec(), vec![], b"cde".to_vec(), b"f".to_vec()];
        assert_eq!(frames(&pool, &wire, &[]).unwrap(), want);
        for a in 1..wire.len() {
            assert_eq!(frames(&pool, &wire, &[a]).unwrap(), want, "{a}");
            for b in a + 1..wire.len() {
                assert_eq!(frames(&pool, &wire, &[a, b]).unwrap(), want, "{a} {b}");
            }
        }
    }

    #[test]
    fn end_inside_a_frame() {
        let pool = BufPool::new(1 << 20);
        let error = frames(&pool, &[2, b'a', b'b', 3, b'c'], &[2]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
