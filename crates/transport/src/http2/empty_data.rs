//! TrustTunnel Endpoint 1.3.1 periodically writes *two* consecutive empty
//! DATA frames when a stream exhausts its window. h2 0.4.21 charges the
//! second against a lifetime limit, disconnecting healthy bulk transfers.
//! Keep the first for h2's stream validation, and pass any further repeats
//! to its normal flood protection. Do not alter flow control or END_STREAM.
use crate::framer::{Framer, Measure};
use rivulet_core::{
    buf::{Buf, BufPool},
    stream::RecvStream,
};
use std::{
    collections::HashMap,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

pub(super) struct Coalesce {
    frames: Framer,
    empty: HashMap<u32, bool>,
    continuation: bool,
}

impl Coalesce {
    pub(super) fn new(stream: Pin<Box<dyn RecvStream>>, pool: BufPool) -> Self {
        Self {
            frames: Framer::new(stream, pool),
            empty: HashMap::new(),
            continuation: false,
        }
    }

    fn duplicate(&mut self, frame: &[u8]) -> bool {
        let kind = frame[3];
        let flags = frame[4];
        let id = u32::from_be_bytes(frame[5..9].try_into().expect("frame header"));
        // Never mask an interruption of a HEADERS/CONTINUATION sequence.
        if matches!(kind, 1 | 5 | 9) {
            self.continuation = flags & 4 == 0;
        }
        if self.continuation || id & 0x8000_0001 != 1 {
            return false;
        }
        if kind == 0 && frame.len() == 9 && flags == 0 {
            if let Some(suppressed) = self.empty.get_mut(&id) {
                return !std::mem::replace(suppressed, true);
            }
            // More simultaneous streams than the client can admit are
            // left entirely to h2. Never retain arbitrary peer identifiers.
            if self.empty.len() < 256 {
                self.empty.insert(id, false);
            }
        } else if matches!(kind, 0 | 1 | 3) && !self.empty.is_empty() {
            self.empty.remove(&id);
        }
        false
    }
}

fn measure(bytes: &[u8]) -> io::Result<Measure<()>> {
    let Some(header) = bytes.get(..9) else {
        return Ok(Measure::Need(9));
    };
    let len = u32::from_be_bytes([0, header[0], header[1], header[2]]) as usize;
    // The CONNECT client advertises the default MAX_FRAME_SIZE. Do not
    // buffer more than that even if the peer declares a larger length.
    if len > 16 << 10 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized HTTP/2 frame",
        ));
    }
    Ok(Measure::Frame {
        header: (),
        header_len: 0,
        total: 9 + len,
    })
}

impl RecvStream for Coalesce {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        loop {
            let Some(((), frame)) = ready!(self.frames.poll_frame(cx, measure))? else {
                return Poll::Ready(Ok(None));
            };
            if !self.duplicate(frame.as_slice()) {
                return Poll::Ready(Ok(Some(frame)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn only_one_empty_duplicate_is_removed_per_stream_and_run() {
        let pool = BufPool::new(65536);
        let (mut source, stream) = tokio::io::duplex(256);
        let mut recv = Box::pin(Coalesce::new(
            rivulet_core::compat::from_tokio(stream, pool.clone()).recv,
            pool,
        ));
        let empty = [0, 0, 0, 0, 0, 0, 0, 0, 1];
        let other = [0, 0, 0, 0, 0, 0, 0, 0, 3];
        let end = [0, 0, 0, 0, 1, 0, 0, 0, 3];
        let payload = [0, 0, 1, 0, 0, 0, 0, 0, 1, 42];
        for bytes in [
            &empty[..],
            &other,
            &empty,
            &empty,
            &payload,
            &empty,
            &other,
            &end,
        ] {
            source.write_all(bytes).await.unwrap();
        }
        source.shutdown().await.unwrap();
        let mut received = Vec::new();
        while let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap() {
            received.extend_from_slice(buf.as_slice());
        }
        assert_eq!(
            received,
            [&empty[..], &other, &empty, &payload, &empty, &end].concat()
        );
    }
}
