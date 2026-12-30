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
    /// Unconsumed input, possibly including following frames.
    chunk: Option<Buf>,
    /// Frame prefix and the next length at which to run the parser.
    partial: Option<(Buf, usize)>,
    #[cfg(test)]
    copied: usize,
    failure: Option<io::ErrorKind>,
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
            partial: None,
            #[cfg(test)]
            copied: 0,
            failure: None,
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
        if let Some(kind) = self.failure {
            return Poll::Ready(Err(kind.into()));
        }
        let result = self.poll_next(cx, measure);
        if let Poll::Ready(Err(error)) = &result {
            self.failure = Some(error.kind());
            self.chunk = None;
            self.partial = None;
        }
        result
    }

    fn poll_next<H>(
        &mut self,
        cx: &mut Context<'_>,
        measure: impl Fn(&[u8]) -> io::Result<Measure<H>>,
    ) -> Poll<io::Result<Option<(H, Buf)>>> {
        loop {
            let Some(chunk) = &mut self.chunk else {
                match ready!(self.recv.as_mut().poll_recv(cx))? {
                    Some(buf) if !buf.as_slice().is_empty() => self.chunk = Some(buf),
                    Some(_) => {}
                    None if self.partial.is_none() => return Poll::Ready(Ok(None)),
                    None => {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "the stream ended inside a frame",
                        )));
                    }
                }
                continue;
            };

            let mut frame = if let Some((mut prefix, need)) = self.partial.take() {
                // Assemble ordinary frames in one buffer. A large declared
                // length alone must not reserve megabytes on a slow stream.
                const DIRECT: usize = 64 * 1024;
                let remaining = need - prefix.as_slice().len();
                let take = remaining.min(chunk.as_slice().len());
                let required = if need <= DIRECT { remaining } else { take };
                if prefix.headroom() < self.hint.headroom
                    || prefix.tailroom().saturating_sub(self.hint.tailroom) < required
                {
                    let received = prefix.as_slice().len() + take;
                    let capacity = need.min(received.saturating_mul(4).max(DIRECT));
                    let mut buf =
                        self.pool
                            .allocate(self.hint.headroom, capacity, self.hint.tailroom);
                    buf.append(prefix.as_slice());
                    #[cfg(test)]
                    {
                        self.copied += prefix.as_slice().len();
                    }
                    prefix = buf;
                }
                prefix.append(&chunk.as_slice()[..take]);
                #[cfg(test)]
                {
                    self.copied += take;
                }
                chunk.advance(take);
                if chunk.as_slice().is_empty() {
                    self.chunk = None;
                }
                if take < remaining {
                    self.partial = Some((prefix, need));
                    continue;
                }
                prefix
            } else {
                self.chunk.take().expect("present")
            };

            let len = frame.as_slice().len();
            let need = match measure(frame.as_slice())? {
                Measure::Frame {
                    header,
                    header_len,
                    total,
                } if total <= len => {
                    if total < len {
                        let first = frame.split_to(total);
                        self.chunk = Some(frame);
                        frame = first;
                    }
                    frame.advance(header_len);
                    return Poll::Ready(Ok(Some((header, frame))));
                }
                Measure::Frame { total, .. } => total,
                Measure::Need(n) => n,
            };
            if need <= len {
                return Poll::Ready(Err(io::Error::other(
                    "frame parser asked for bytes it already had",
                )));
            }
            self.partial = Some((frame, need));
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
    fn split_frame_copies_only_the_header_twice_and_releases_storage() {
        let pool = BufPool::new(0);
        let wire = vec![42; 32 * 1024 + 5];
        for size in [1, 4, 5, 64, 4096, wire.len()] {
            let chunks = wire
                .chunks(size)
                .map(|bytes| {
                    let mut buf = pool.allocate(0, bytes.len(), 0);
                    buf.append(bytes);
                    buf
                })
                .collect();
            let mut framer = Framer::new(Box::pin(Chunks(chunks)), pool.clone());
            framer.set_alloc_hint(AllocHint::new(13, 17));
            let mut cx = Context::from_waker(std::task::Waker::noop());
            let Poll::Ready(Ok(Some(((), frame)))) = framer.poll_frame(&mut cx, |b| {
                Ok(if b.len() < 5 {
                    Measure::Need(5)
                } else {
                    Measure::Frame {
                        header: (),
                        header_len: 5,
                        total: wire.len(),
                    }
                })
            }) else {
                panic!("missing frame")
            };
            assert_eq!(frame.as_slice(), &wire[5..]);
            if size == wire.len() {
                assert_eq!(framer.copied, 0);
            } else {
                assert_eq!(framer.copied, wire.len() + if size < 5 { 5 } else { 0 });
                assert!(frame.headroom() >= 13 + 5 && frame.tailroom() >= 17);
            }
            drop(frame);
            assert_eq!(pool.heap_bytes(), 0);
        }
    }

    #[test]
    fn end_inside_a_frame() {
        let pool = BufPool::new(1 << 20);
        let error = frames(&pool, &[2, b'a', b'b', 3, b'c'], &[2]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
