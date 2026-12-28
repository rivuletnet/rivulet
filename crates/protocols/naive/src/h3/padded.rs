//! The HTTP/3 byte stream carries the same negotiated records as HTTP/2.
use crate::padding::{Decoder, Encoder, MAX_PADDING, RECORD_HEADER};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, RelayGroup, SendStream},
};
use std::{
    collections::VecDeque,
    io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll, ready},
};

pub(super) fn duplex(lower: Duplex, pool: BufPool) -> Duplex {
    Duplex {
        recv: Box::pin(Incoming {
            lower: lower.recv,
            queue: VecDeque::new(),
            decoder: Decoder::default(),
        }),
        send: Box::pin(Outgoing {
            lower: lower.send,
            pool,
            encoder: Encoder::default(),
            tail: None,
        }),
    }
}

struct Incoming {
    lower: Pin<Box<dyn RecvStream>>,
    queue: VecDeque<Buf>,
    decoder: Decoder,
}

impl RecvStream for Incoming {
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.lower.as_mut().set_alloc_hint(hint);
    }

    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = self.get_mut();
        loop {
            if let Some(buf) = this.queue.pop_front() {
                return Poll::Ready(Ok(Some(buf)));
            }
            let Some(buf) = ready!(this.lower.as_mut().poll_recv(cx))? else {
                return if this.decoder.at_boundary() {
                    Poll::Ready(Ok(None))
                } else {
                    Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()))
                };
            };
            this.decoder.decode(buf, &mut this.queue);
        }
    }
}

struct Outgoing {
    lower: Pin<Box<dyn SendStream>>,
    pool: BufPool,
    encoder: Encoder,
    tail: Option<Buf>,
}

impl Outgoing {
    fn encode(&mut self, buf: Buf) -> io::Result<()> {
        if !self.encoder.active() {
            return self.lower.as_mut().start_send(buf);
        }
        let (record, tail) = self.encoder.encode(&self.pool, buf, self.lower.headroom());
        self.tail = tail;
        self.lower.as_mut().start_send(record.buf)
    }

    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.tail.is_some() {
            ready!(self.lower.as_mut().poll_ready(cx))?;
            let buf = self.tail.take().expect("remaining padded write");
            self.encode(buf)?;
        }
        Poll::Ready(Ok(()))
    }
}

impl SendStream for Outgoing {
    fn headroom(&self) -> usize {
        self.lower.headroom() + RECORD_HEADER
    }
    fn tailroom(&self) -> usize {
        self.lower.tailroom() + MAX_PADDING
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
