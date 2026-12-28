//! Each record authenticates its *clear* TLS-style header. The optional
//! mask advances only on complete headers, independently per direction.
use super::{
    Ticket, Tickets,
    cipher::{Cipher, Mask, TAG, invalid},
};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, RelayGroup, SendStream},
};
use rivulet_transport::framer::{Framer, Measure};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};
use zeroize::Zeroizing;

const HEADER: usize = 5;
const MAX_PLAIN: usize = 1 << 14;
const MAX_SEALED: usize = MAX_PLAIN + 256;
const TYPE: [u8; 3] = [23, 3, 3];

pub(super) fn duplex(lower: Duplex, pool: BufPool, write: Writing, read: Reading) -> Duplex {
    Duplex {
        recv: Box::pin(Receiver {
            lower: Framer::new(lower.recv, pool.clone()),
            read,
            failed: false,
        }),
        send: Box::pin(Sender {
            lower: lower.send,
            pool,
            write,
            pending: None,
        }),
    }
}

pub(super) struct Writing {
    cipher: Cipher,
    mask: Option<Box<Mask>>,
    prefix: Vec<u8>,
}

impl Writing {
    pub(super) fn new(
        cipher: Cipher,
        masked: bool,
        key: &[u8],
        iv: &[u8; 16],
        prefix: Vec<u8>,
    ) -> io::Result<Self> {
        Ok(Self {
            cipher,
            mask: masked.then(|| Mask::new(key, iv)).transpose()?,
            prefix,
        })
    }
}

struct Sender {
    lower: Pin<Box<dyn SendStream>>,
    pool: BufPool,
    write: Writing,
    pending: Option<Buf>,
}

impl Sender {
    fn encode(&mut self, mut buf: Buf) -> io::Result<()> {
        if buf.as_slice().is_empty() {
            return Ok(());
        }
        if buf.as_slice().len() > MAX_PLAIN {
            let first = buf.split_to(MAX_PLAIN);
            self.pending = Some(buf);
            buf = first;
        }
        let len = buf.as_slice().len();
        if buf.headroom() < self.headroom() || buf.tailroom() < self.tailroom() {
            let mut out = self.pool.allocate(self.headroom(), len, self.tailroom());
            out.append(buf.as_slice());
            buf = out;
        }
        let mut header = [0; HEADER];
        header[..3].copy_from_slice(&TYPE);
        header[3..].copy_from_slice(&((len + TAG) as u16).to_be_bytes());
        let tag = self.write.cipher.seal(buf.as_mut_slice(), &header)?;
        if let Some(mask) = &mut self.write.mask {
            mask.apply(&mut header);
        }
        assert!(buf.append(&tag) && buf.prepend(&header));
        if !self.write.prefix.is_empty() {
            assert!(buf.prepend(&self.write.prefix));
            self.write.prefix = Vec::new();
        }
        self.lower.as_mut().start_send(buf)
    }

    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.pending.is_some() {
            ready!(self.lower.as_mut().poll_ready(cx))?;
            let part = self.pending.take().expect("pending record");
            self.encode(part)?;
        }
        Poll::Ready(Ok(()))
    }
}

impl SendStream for Sender {
    fn headroom(&self) -> usize {
        self.write.prefix.len() + HEADER + self.lower.headroom()
    }

    fn tailroom(&self) -> usize {
        TAG + self.lower.tailroom()
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        self.lower.local_addr()
    }

    fn relay_group(&self) -> Option<RelayGroup> {
        self.lower.relay_group()
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(cx))?;
        self.lower.as_mut().poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        self.encode(buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(cx))?;
        self.lower.as_mut().poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(cx))?;
        self.lower.as_mut().poll_close(cx)
    }
}

struct Records {
    cipher: Cipher,
    mask: Option<Box<Mask>>,
    header_mask: [u8; HEADER],
}

impl Records {
    fn new(cipher: Cipher, masked: bool, key: &[u8], iv: &[u8; 16]) -> io::Result<Self> {
        let mut state = Self {
            cipher,
            mask: masked.then(|| Mask::new(key, iv)).transpose()?,
            header_mask: [0; HEADER],
        };
        state.advance();
        Ok(state)
    }

    fn advance(&mut self) {
        if let Some(mask) = &mut self.mask {
            self.header_mask.fill(0);
            mask.apply(&mut self.header_mask);
        }
    }

    fn measure(&self, bytes: &[u8]) -> io::Result<Measure<[u8; HEADER]>> {
        let Some(wire) = bytes.first_chunk::<HEADER>() else {
            return Ok(Measure::Need(HEADER));
        };
        let mut header = self.header_mask;
        for (dst, byte) in header.iter_mut().zip(wire) {
            *dst ^= byte;
        }
        let len = usize::from(u16::from_be_bytes([header[3], header[4]]));
        if header[..3] != TYPE || !(TAG + 1..=MAX_SEALED).contains(&len) {
            return Err(invalid("invalid VLESS encrypted record header"));
        }
        Ok(Measure::Frame {
            header,
            header_len: HEADER,
            total: HEADER + len,
        })
    }
}

enum Phase {
    Random {
        key: Zeroizing<[u8; 96]>,
        masked: bool,
    },
    Data(Records, usize),
}

pub(super) struct Reading {
    phase: Phase,
    // Keep the identity of the ticket until the first authenticated record.
    // An old connection failing must never remove a newer ticket.
    resumed: Option<(Tickets, Arc<Ticket>)>,
}

impl Reading {
    pub(super) fn resuming(
        key: Zeroizing<[u8; 96]>,
        masked: bool,
        cache: Tickets,
        ticket: Arc<Ticket>,
    ) -> Self {
        Self {
            phase: Phase::Random { key, masked },
            resumed: Some((cache, ticket)),
        }
    }

    pub(super) fn padded(
        cipher: Cipher,
        masked: bool,
        key: &[u8],
        iv: &[u8; 16],
        padding: usize,
    ) -> io::Result<Self> {
        Ok(Self {
            phase: Phase::Data(Records::new(cipher, masked, key, iv)?, padding),
            resumed: None,
        })
    }

    fn reject_ticket(&mut self) {
        if let Some((cache, ticket)) = self.resumed.take() {
            let mut slot = cache.lock().expect("VLESS ticket cache");
            if slot
                .current
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s, &ticket))
            {
                slot.current = None;
            }
        }
    }
}

struct Receiver {
    lower: Framer,
    read: Reading,
    failed: bool,
}

impl Receiver {
    fn prefix(&mut self, cx: &mut Context<'_>, total: usize) -> Poll<io::Result<Buf>> {
        let Some(((), frame)) = ready!(self.lower.poll_frame(cx, |_| Ok(Measure::Frame {
            header: (),
            header_len: 0,
            total
        })))?
        else {
            return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
        };
        Poll::Ready(Ok(frame))
    }

    fn receive(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let prefix = match &self.read.phase {
            Phase::Random { .. } => Some(16),
            Phase::Data(_, length) => (*length != 0).then_some(*length),
        };
        if let Some(length) = prefix {
            let mut buf = ready!(self.prefix(cx, length))?;
            match &mut self.read.phase {
                Phase::Random { key, masked } => {
                    let iv: &[u8; 16] = buf.as_slice().try_into().expect("server random");
                    let cipher = Cipher::new(&iv[..], &key[..])?;
                    self.read.phase = Phase::Data(Records::new(cipher, *masked, &key[..], iv)?, 0);
                }
                Phase::Data(records, n) => {
                    records.cipher.decrypt(buf.as_mut_slice(), &[])?;
                    *n = 0;
                }
            }
        }
        let records = match &mut self.read.phase {
            Phase::Data(records, _) => records,
            Phase::Random { .. } => unreachable!(),
        };
        let Some((header, mut data)) = ready!(self.lower.poll_frame(cx, |b| records.measure(b)))?
        else {
            return Poll::Ready(Ok(None));
        };
        records.cipher.decrypt(data.as_mut_slice(), &header)?;
        data.truncate(data.as_slice().len() - TAG);
        records.advance();
        self.read.resumed = None;
        Poll::Ready(Ok(Some(data)))
    }
}

impl RecvStream for Receiver {
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.lower.set_alloc_hint(hint);
    }

    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        if self.failed {
            return Poll::Ready(Err(invalid("VLESS authentication failed")));
        }
        let result = ready!(self.receive(cx));
        if !matches!(result, Ok(Some(_))) {
            self.read.reject_ticket();
        }
        self.failed = result.is_err();
        Poll::Ready(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::VecDeque, future::poll_fn, time::Instant};

    struct Fragments(VecDeque<Buf>);

    impl RecvStream for Fragments {
        fn poll_recv(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<io::Result<Option<Buf>>> {
            Poll::Ready(Ok(self.0.pop_front()))
        }
    }

    fn ticket() -> Arc<Ticket> {
        Arc::new(Ticket {
            id: Zeroizing::new([0; 16]),
            secret: Zeroizing::new([0; 64]),
            expires: Instant::now(),
        })
    }

    fn resumed(data: &[u8], cache: &Tickets, ticket: &Arc<Ticket>) -> Pin<Box<Receiver>> {
        let pool = BufPool::new(1 << 20);
        let parts = data
            .chunks(2)
            .map(|part| {
                let mut buf = pool.allocate(0, part.len(), 0);
                buf.append(part);
                buf
            })
            .collect();
        Box::pin(Receiver {
            failed: false,
            lower: Framer::new(Box::pin(Fragments(parts)), pool),
            read: Reading::resuming(Zeroizing::new([9; 96]), true, cache.clone(), ticket.clone()),
        })
    }

    #[tokio::test]
    async fn fragmented_ticket_response_authenticates_before_delivery_and_purges_only_stale_ticket()
    {
        let cache = Tickets::default();
        let active = ticket();
        {
            let mut slot = cache.lock().unwrap();
            let old_generation = slot.generation;
            slot.invalidate();
            slot.install(old_generation, ticket());
            assert!(slot.current.is_none());
            let generation = slot.generation;
            slot.install(generation, active.clone());
        }
        let iv = [0xff; 16];
        let mut cipher = Cipher::new(&iv, &[9; 96]).unwrap();
        let mut mask = Mask::new(&[9; 96], &iv).unwrap();
        let mut flight = iv.to_vec();
        for _ in 0..5 {
            let mut body = *b"abc";
            let mut header = [23, 3, 3, 0, 19];
            let tag = cipher.seal(&mut body, &header).unwrap();
            mask.apply(&mut header);
            flight.extend_from_slice(&header);
            flight.extend_from_slice(&body);
            flight.extend_from_slice(&tag);
        }
        let mut reader = resumed(&flight, &cache, &active);
        for _ in 0..5 {
            let packet = poll_fn(|cx| reader.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(packet.as_slice(), b"abc");
        }
        assert!(
            poll_fn(|cx| reader.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .is_none()
        );

        // Alter the first tag. A delayed failure on an older connection
        // must leave a newer ticket alone.
        flight[16 + HEADER + 3] ^= 1;
        for (identity, keep) in [(ticket(), true), (active, false)] {
            let mut reader = resumed(&flight, &cache, &identity);
            let err = poll_fn(|cx| reader.as_mut().poll_recv(cx))
                .await
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert_eq!(cache.lock().unwrap().current.is_some(), keep);
        }
    }
}
