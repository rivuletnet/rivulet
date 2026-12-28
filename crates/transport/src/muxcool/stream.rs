//! One TCP stream as the only session of a Mux.Cool connection, as V2Ray's
//! client sends it when multiplexing is on: what v2ray-plugin's server
//! expects by default (its `mux` option defaults to 1, and its server then
//! only accepts Mux.Cool).
//!
//! The first data goes in a [`Status::New`] frame for session 1 naming a
//! TCP destination, later data in [`Status::Keep`] frames of at most
//! [`MAX_DATA`] bytes, and the end of the sending direction is an
//! [`Status::End`] frame. Connections are not shared between streams:
//! every stream has its own connection, with one session on it.
use super::{
    MAX_HEADER, Metadata, Network, OPTION_DATA, OPTION_ERROR, Status, encode_header, measure,
};
use crate::{
    carrier::{Carrier, CarrierInfo, StreamLayer},
    framer::Framer,
    uot::prepend,
};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, Buf, BufPool},
    component::BoxFuture,
    error::FlowError,
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

/// The session ID of the only session.
pub const SESSION: u16 = 1;
/// Largest data in one frame (V2Ray's buffer size).
pub const MAX_DATA: usize = 8192;

/// Wraps `lower`, a fresh connection, as one TCP stream to `target` in
/// Mux.Cool frames.
pub fn stream(lower: Duplex, target: Target, pool: BufPool) -> Duplex {
    Duplex {
        recv: Box::pin(Recv {
            framer: Framer::new(lower.recv, pool.clone()),
            ended: false,
        }),
        send: Box::pin(Send {
            send: lower.send,
            pool,
            target,
            started: false,
            queue: VecDeque::new(),
            lower_ready: false,
            closing: false,
        }),
    }
}

/// A [`StreamLayer`] putting each carrier's stream in Mux.Cool frames.
#[derive(Debug)]
pub struct MuxCoolLayer {
    target: Target,
    pool: BufPool,
}

impl MuxCoolLayer {
    /// Streams to `target` (V2Ray's server may override it).
    pub fn new(target: Target, pool: BufPool) -> Self {
        Self { target, pool }
    }
}

impl StreamLayer for MuxCoolLayer {
    fn info(&self, below: CarrierInfo) -> CarrierInfo {
        below
    }
    fn wrap<'a>(&'a self, below: Carrier) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            let stream = stream(below.stream, self.target.clone(), self.pool.clone());
            Ok(Carrier {
                headroom: below.headroom + MAX_HEADER,
                stream,
                ..below
            })
        })
    }
}

struct Send {
    send: Pin<Box<dyn SendStream>>,
    pool: BufPool,
    target: Target,
    started: bool,
    /// Frames waiting for the lower stream.
    queue: VecDeque<Buf>,
    // `send.poll_ready` returned ready and nothing was sent since.
    lower_ready: bool,
    closing: bool,
}

impl Send {
    fn metadata(&mut self, data: bool) -> Metadata {
        let new = !self.started;
        self.started = true;
        Metadata {
            session: SESSION,
            status: if new { Status::New } else { Status::Keep },
            option: if data { OPTION_DATA } else { 0 },
            target: new.then(|| (Network::Tcp, self.target.clone())),
            global_id: None,
        }
    }

    fn frame(&mut self, payload: Buf) -> Buf {
        let metadata = self.metadata(true);
        let mut header = [0; MAX_HEADER];
        let n = encode_header(&metadata, payload.as_slice().len() as u16, &mut header);
        prepend(&self.pool, &*self.send, &header[..n], payload)
    }

    /// Sends `frame` now when the lower stream is ready and nothing waits before it.
    fn send_or_queue(&mut self, frame: Buf) -> io::Result<()> {
        if self.queue.is_empty() && self.lower_ready {
            self.lower_ready = false;
            self.send.as_mut().start_send(frame)
        } else {
            self.queue.push_back(frame);
            Ok(())
        }
    }

    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(buf) = self.queue.pop_front() {
            if !self.lower_ready {
                match self.send.as_mut().poll_ready(cx) {
                    Poll::Ready(result) => result?,
                    Poll::Pending => {
                        self.queue.push_front(buf);
                        return Poll::Pending;
                    }
                }
            }
            self.lower_ready = false;
            self.send.as_mut().start_send(buf)?;
        }
        Poll::Ready(Ok(()))
    }
}

impl SendStream for Send {
    fn headroom(&self) -> usize {
        self.send.headroom() + MAX_HEADER
    }
    fn tailroom(&self) -> usize {
        self.send.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        ready!(this.poll_drain(cx))?;
        if !this.lower_ready {
            ready!(this.send.as_mut().poll_ready(cx))?;
            this.lower_ready = true;
        }
        Poll::Ready(Ok(()))
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let this = &mut *self;
        if this.closing {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if buf.as_slice().is_empty() {
            return Ok(());
        }
        if buf.as_slice().len() <= MAX_DATA {
            let frame = this.frame(buf);
            return this.send_or_queue(frame);
        }
        for piece in buf.as_slice().chunks(MAX_DATA) {
            let mut part = this.pool.allocate(
                this.send.headroom() + MAX_HEADER,
                piece.len(),
                this.send.tailroom(),
            );
            part.append(piece);
            let frame = this.frame(part);
            this.send_or_queue(frame)?;
        }
        Ok(())
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        ready!(this.poll_drain(cx))?;
        this.send.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if !this.closing {
            this.closing = true;
            // A session never opened needs no End frame.
            if this.started {
                let metadata = Metadata {
                    session: SESSION,
                    status: Status::End,
                    option: 0,
                    target: None,
                    global_id: None,
                };
                let mut header = [0; MAX_HEADER];
                let n = encode_header(&metadata, 0, &mut header);
                let mut end = this
                    .pool
                    .allocate(this.send.headroom(), n, this.send.tailroom());
                end.append(&header[..n]);
                this.queue.push_back(end);
            }
        }
        ready!(this.poll_drain(cx))?;
        this.send.as_mut().poll_close(cx)
    }
    fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.send.local_addr()
    }
}

struct Recv {
    framer: Framer,
    ended: bool,
}

impl RecvStream for Recv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        loop {
            if this.ended {
                return Poll::Ready(Ok(None));
            }
            let Some((metadata, payload)) = ready!(this.framer.poll_frame(cx, measure))? else {
                // The connection ended without an End frame.
                this.ended = true;
                continue;
            };
            if metadata.session != SESSION {
                continue;
            }
            match metadata.status {
                Status::End => {
                    this.ended = true;
                    if metadata.option & OPTION_ERROR != 0 {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::ConnectionReset,
                            "the server ended the Mux.Cool session with an error",
                        )));
                    }
                }
                Status::KeepAlive => {}
                Status::New | Status::Keep => {
                    if metadata.option & OPTION_DATA != 0 && !payload.as_slice().is_empty() {
                        return Poll::Ready(Ok(Some(payload)));
                    }
                }
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.framer.set_alloc_hint(hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::muxcool::decode_header;
    use rivulet_core::compat::{from_tokio, into_tokio};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    #[tokio::test]
    async fn one_session_in_frames() {
        let pool = BufPool::new(1 << 22);
        let (client, mut server) = duplex(1 << 20);
        let target = Target::Socket("127.0.0.1:8388".parse().unwrap());
        let mut io = into_tokio(
            stream(
                from_tokio(client, pool.clone()),
                target.clone(),
                pool.clone(),
            ),
            pool,
        );
        let data: Vec<u8> = (0..20_000u32).map(|i| i as u8).collect();
        io.write_all(&data).await.unwrap();
        io.shutdown().await.unwrap();
        // The server answers in two Keep frames, a keep-alive, a frame of
        // another session, then ends the session.
        let mut answer = Vec::new();
        for (session, status, option, body) in [
            (1u16, Status::Keep, OPTION_DATA, &b"hello "[..]),
            (1, Status::KeepAlive, 0, b""),
            (7, Status::Keep, OPTION_DATA, b"other"),
            (1, Status::Keep, OPTION_DATA, b"world"),
            (1, Status::End, 0, b""),
        ] {
            let mut header = [0; MAX_HEADER];
            let metadata = Metadata {
                session,
                status,
                option,
                target: None,
                global_id: None,
            };
            let n = encode_header(&metadata, body.len() as u16, &mut header);
            answer.extend(&header[..n]);
            answer.extend(body);
        }
        server.write_all(&answer).await.unwrap();
        let mut back = Vec::new();
        io.read_to_end(&mut back).await.unwrap();
        assert_eq!(back, b"hello world");
        let mut sent = Vec::new();
        server.read_to_end(&mut sent).await.unwrap();
        let mut at = 0;
        let mut got: Vec<u8> = Vec::new();
        let mut statuses = Vec::new();
        while at < sent.len() {
            let header = decode_header(&sent[at..]).unwrap().unwrap();
            assert_eq!(header.metadata.session, SESSION);
            if header.metadata.status == Status::New {
                assert_eq!(header.metadata.target, Some((Network::Tcp, target.clone())));
            }
            assert!(header.data_len <= MAX_DATA);
            statuses.push(header.metadata.status);
            got.extend(&sent[at + header.len..at + header.len + header.data_len]);
            at += header.len + header.data_len;
        }
        assert_eq!(got, data);
        assert_eq!(statuses.first(), Some(&Status::New));
        assert_eq!(statuses.last(), Some(&Status::End));
    }
}
