//! One TCP connection to the server: the record layer over the lower stream,
//! split into an independently driven writer and reader.
use crate::record::{Decoder, Encoder, Need, RecordError, Unit, Wire};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    path::PathSource,
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::{SystemTime, UNIX_EPOCH},
};

/// The current Unix second, which the record size rules count in.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn record_error(e: RecordError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

/// The sending direction: encodes records into buffers and hands them to
/// the lower stream, queueing them while it is busy.
pub(crate) struct Writer {
    /// The connection, for flows that reuse it.
    pub(crate) origin: Origin,
    lower: Pin<Box<dyn SendStream>>,
    encoder: Encoder,
    pool: BufPool,
    queue: VecDeque<Buf>,
    // `lower.poll_ready` returned ready and nothing was sent since.
    lower_ready: bool,
}

impl Writer {
    /// Encodes `payload` as `unit` and queues the records.
    pub(crate) fn push(&mut self, payload: &[u8], unit: Unit) -> io::Result<()> {
        let plan = self.encoder.plan(payload.len(), unit, unix_now());
        let mut buf = self.pool.allocate(
            self.lower.headroom(),
            plan.wire_len(),
            self.lower.tailroom(),
        );
        let out = buf
            .append_zeroed(plan.wire_len())
            .expect("allocated for the plan");
        self.encoder.fill(&plan, payload, out);
        if self.queue.is_empty() && self.lower_ready {
            self.lower_ready = false;
            self.lower.as_mut().start_send(buf)
        } else {
            self.queue.push_back(buf);
            Ok(())
        }
    }

    /// Hands every queued buffer to the lower stream.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(buf) = self.queue.pop_front() {
            if !self.lower_ready {
                if let Poll::Ready(result) = self.lower.as_mut().poll_ready(cx) {
                    result?;
                } else {
                    self.queue.push_front(buf);
                    return Poll::Pending;
                }
            }
            self.lower_ready = false;
            self.lower.as_mut().start_send(buf)?;
        }
        Poll::Ready(Ok(()))
    }

    /// Ready to accept one more [`Writer::push`] without growing the queue.
    pub(crate) fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        if !self.lower_ready {
            ready!(self.lower.as_mut().poll_ready(cx))?;
            self.lower_ready = true;
        }
        Poll::Ready(Ok(()))
    }

    /// Hands everything queued to the layer below.
    pub(crate) fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        self.lower.as_mut().poll_flush(cx)
    }

    pub(crate) fn wire(&self) -> &Wire {
        self.encoder.wire()
    }

    pub(crate) fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.lower.local_addr()
    }
}

/// A received unit of the record layer.
pub(crate) enum Frame {
    /// A record's payload.
    Data(Buf),
    /// A zero-length record: the server ended this direction.
    End,
}

/// The receiving direction. A record body that lies entirely in a chunk
/// from the lower stream is decrypted in place in that chunk and handed out
/// as a view of it, without copying. A body spanning chunks is copied once
/// into a buffer of exactly its size and decrypted there. Salts, prefixes
/// and headers that span chunks go through a small staging buffer.
pub(crate) struct Reader {
    pub(crate) lower: Pin<Box<dyn RecvStream>>,
    decoder: Decoder,
    /// The rest of the last chunk from the lower stream.
    chunk: Option<Buf>,
    /// A salt or header being collected across chunks.
    head: Vec<u8>,
    /// A record body being collected across chunks.
    body: Option<Buf>,
    pool: BufPool,
    hint: AllocHint,
}

impl Reader {
    /// Reserves `hint` in the payload buffers handed out, as far as the
    /// lower stream's buffers allow.
    pub(crate) fn set_hint(&mut self, hint: AllocHint) {
        self.hint = hint;
        self.lower.as_mut().set_alloc_hint(hint);
    }

    /// The next record. The lower stream ending without a zero-length record
    /// is an abnormal end (`ConnectionReset`).
    pub(crate) fn poll_frame(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Frame>> {
        loop {
            if let Some(frame) = self.step()? {
                return Poll::Ready(Ok(frame));
            }
            match ready!(self.lower.as_mut().poll_recv(cx))? {
                Some(chunk) => self.chunk = Some(chunk),
                None => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "the server closed the connection",
                    )));
                }
            }
        }
    }

    // Advances with the bytes at hand; `None` once they are used up.
    fn step(&mut self) -> io::Result<Option<Frame>> {
        loop {
            let available = self.chunk.as_ref().map_or(0, |c| c.as_slice().len());
            match self.decoder.need() {
                Need::Head(n) => {
                    let staged = self.head.len();
                    if staged == 0 && available >= n {
                        let chunk = self.chunk.as_mut().expect("available");
                        let parsed = self.decoder.head(&chunk.as_slice()[..n]);
                        chunk.advance(n);
                        parsed.map_err(record_error)?;
                        continue;
                    }
                    let take = (n - staged).min(available);
                    if take > 0 {
                        let chunk = self.chunk.as_mut().expect("available");
                        self.head.extend_from_slice(&chunk.as_slice()[..take]);
                        chunk.advance(take);
                    }
                    if self.head.len() < n {
                        self.chunk = None;
                        return Ok(None);
                    }
                    let parsed = self.decoder.head(&self.head);
                    self.head.clear();
                    parsed.map_err(record_error)?;
                }
                Need::Body(info, 0) => {
                    // An end record without padding has no body at all.
                    self.decoder.open_in_place(&mut []).map_err(record_error)?;
                    debug_assert_eq!(info.payload, 0);
                    return Ok(Some(Frame::End));
                }
                Need::Body(info, len) => {
                    let mut record = if self.body.is_none() && available >= len {
                        // The whole body is in this chunk: no copy.
                        self.chunk.as_mut().expect("available").split_to(len)
                    } else {
                        let body = self.body.get_or_insert_with(|| {
                            self.pool
                                .allocate(self.hint.headroom, len, self.hint.tailroom)
                        });
                        let take = (len - body.as_slice().len()).min(available);
                        if take > 0 {
                            let chunk = self.chunk.as_mut().expect("available");
                            body.append(&chunk.as_slice()[..take]);
                            chunk.advance(take);
                        }
                        if body.as_slice().len() < len {
                            self.chunk = None;
                            return Ok(None);
                        }
                        self.body.take().expect("collected")
                    };
                    let payload = self
                        .decoder
                        .open_in_place(record.as_mut_slice())
                        .map_err(record_error)?;
                    if info.payload == 0 {
                        return Ok(Some(Frame::End));
                    }
                    record.advance(payload.start);
                    record.truncate(payload.len());
                    return Ok(Some(Frame::Data(record)));
                }
            }
        }
    }

    /// Whether bytes of a record are buffered.
    pub(crate) fn has_input(&self) -> bool {
        self.chunk
            .as_ref()
            .is_some_and(|c| !c.as_slice().is_empty())
            || !self.head.is_empty()
            || self.body.is_some()
    }
}

/// A TCP connection with its record layer state in both directions.
pub(crate) struct Conn {
    pub(crate) writer: Writer,
    pub(crate) reader: Reader,
}

/// Which connection a [`Conn`] is, for the flows that reuse it.
#[derive(Clone, Debug)]
pub(crate) struct Origin {
    id: u64,
    established_ms: u64,
    /// The path the connection runs over, if the dial handed one over.
    path: Option<Arc<dyn PathSource>>,
}

impl Origin {
    /// A connection established now over `path`.
    pub(crate) fn new(path: Option<Arc<dyn PathSource>>) -> Self {
        Self {
            id: rivulet_core::flow::next_session_id(),
            established_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            path,
        }
    }
    /// What a flow on this connection is told: it carries one flow at
    /// a time.
    pub(crate) fn facts(&self) -> rivulet_core::flow::SessionFacts {
        rivulet_core::flow::SessionFacts {
            id: self.id,
            established_ms: self.established_ms,
            flows: 1,
            remote: self.path.as_ref().and_then(|path| path.remote()),
        }
    }
    /// The path the connection runs over.
    pub(crate) fn path(&self) -> Option<&Arc<dyn PathSource>> {
        self.path.as_ref()
    }
}

impl Conn {
    /// Starts the record layer over a freshly dialed stream that runs over
    /// `path`.
    pub(crate) fn new(
        stream: Duplex,
        wire: Wire,
        psk: Arc<[u8]>,
        pool: BufPool,
        path: Option<Arc<dyn PathSource>>,
    ) -> Self {
        Self {
            writer: Writer {
                origin: Origin::new(path),
                lower: stream.send,
                encoder: Encoder::new(wire.clone(), psk.clone()),
                pool: pool.clone(),
                queue: VecDeque::new(),
                lower_ready: false,
            },
            reader: Reader {
                lower: stream.recv,
                decoder: Decoder::new(wire, psk),
                chunk: None,
                head: Vec::new(),
                body: None,
                pool,
                hint: AllocHint::default(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Profile;
    use std::{collections::VecDeque, future::poll_fn};

    /// Hands out prepared chunks, then EOF.
    struct Chunks(VecDeque<Buf>);
    impl RecvStream for Chunks {
        fn poll_recv(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<io::Result<Option<Buf>>> {
            Poll::Ready(Ok(self.0.pop_front()))
        }
    }

    fn reader(wire: Wire, psk: &Arc<[u8]>, chunks: Vec<Buf>) -> Reader {
        let pool = BufPool::new(16 << 20);
        Reader {
            lower: Box::pin(Chunks(chunks.into())),
            decoder: Decoder::new(wire, psk.clone()),
            chunk: None,
            head: Vec::new(),
            body: None,
            pool,
            hint: AllocHint::default(),
        }
    }

    #[tokio::test]
    async fn records_decrypt_in_place_across_any_chunking() {
        let psk: Arc<[u8]> = Arc::from(&b"placeholder-psk"[..]);
        let pool = BufPool::new(16 << 20);
        let wires = [
            Wire::Legacy,
            Wire::Unshaped,
            Wire::UnsafeRaw,
            Wire::Default(Arc::new(Profile::derive(&psk))),
        ];
        for wire in wires {
            let mut enc = Encoder::new(wire.clone(), psk.clone());
            let mut bytes = vec![];
            let mut sent = vec![];
            for (i, len) in [3usize, 1500, 40_000, 9].into_iter().enumerate() {
                let data: Vec<u8> = (0..len).map(|x| (x + i) as u8).collect();
                bytes.extend(enc.encode(&data, Unit::Stream, 7));
                sent.extend(data);
            }
            bytes.extend(enc.encode(&[], Unit::End, 7));
            for step in [1, 7, 23, 500, 4096, bytes.len()] {
                let chunks = bytes
                    .chunks(step)
                    .map(|c| {
                        let mut b = pool.allocate(0, c.len(), 0);
                        b.append(c);
                        b
                    })
                    .collect();
                let mut r = reader(wire.clone(), &psk, chunks);
                let mut got = vec![];
                while let Frame::Data(b) = poll_fn(|cx| r.poll_frame(cx)).await.unwrap() {
                    got.extend_from_slice(b.as_slice());
                }
                assert_eq!(got, sent, "{wire:?} in {step}-byte chunks");
                assert!(!r.has_input());
            }
        }
    }

    #[tokio::test]
    async fn a_record_inside_one_chunk_is_not_copied() {
        let psk: Arc<[u8]> = Arc::from(&b"placeholder-psk"[..]);
        let pool = BufPool::new(1 << 20);
        let mut enc = Encoder::new(Wire::Unshaped, psk.clone());
        let mut bytes = enc.encode(b"first", Unit::Stream, 0);
        bytes.extend(enc.encode(b"second record", Unit::Stream, 0));
        let mut chunk = pool.allocate(0, bytes.len(), 0);
        chunk.append(&bytes);
        let range = chunk.as_slice().as_ptr_range();
        let mut r = reader(Wire::Unshaped, &psk, vec![chunk]);
        for want in [&b"first"[..], b"second record"] {
            let Frame::Data(b) = poll_fn(|cx| r.poll_frame(cx)).await.unwrap() else {
                panic!("data expected");
            };
            assert_eq!(b.as_slice(), want);
            assert!(range.contains(&b.as_slice().as_ptr()), "payload was copied");
        }
    }

    #[tokio::test]
    async fn corruption_and_early_eof_are_errors() {
        let psk: Arc<[u8]> = Arc::from(&b"placeholder-psk"[..]);
        let pool = BufPool::new(1 << 20);
        // Unshaped: every byte after the salt is authenticated.
        let mut enc = Encoder::new(Wire::Unshaped, psk.clone());
        let mut bytes = enc.encode(b"payload", Unit::Stream, 0);
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let mut chunk = pool.allocate(0, bytes.len(), 0);
        chunk.append(&bytes);
        let mut r = reader(Wire::Unshaped, &psk, vec![chunk]);
        let e = poll_fn(|cx| r.poll_frame(cx)).await.err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        let mut r = reader(Wire::Legacy, &psk, vec![]);
        let e = poll_fn(|cx| r.poll_frame(cx)).await.err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
    }
}
