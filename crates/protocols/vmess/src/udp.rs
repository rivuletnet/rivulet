//! Command 2 binds its single peer to the first outbound datagram. Its
//! destination may differ from the ingress flow (SOCKS, fake IP, routing).
use crate::{
    handshake::{self, Command, Key},
    record::MAX_PAYLOAD,
    settings::Options,
};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, Buf, BufPool},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::sync::oneshot;

type ReadHalf = (Target, Pin<Box<dyn RecvStream>>);

pub(crate) fn session(lower: Duplex, key: Key, options: Options, pool: BufPool) -> DatagramSession {
    let (publish, wait) = oneshot::channel();
    DatagramSession {
        send: Box::pin(Writer {
            state: State::Waiting {
                lower,
                key,
                options,
                pool,
                publish,
            },
            pending: None,
        }),
        recv: Box::pin(Reader {
            wait: Some(wait),
            stream: None,
            hint: AllocHint::default(),
        }),
    }
}

enum State {
    Waiting {
        lower: Duplex,
        key: Key,
        options: Options,
        pool: BufPool,
        publish: oneshot::Sender<ReadHalf>,
    },
    Open {
        peer: Target,
        send: Pin<Box<dyn SendStream>>,
    },
    Closed,
}

struct Writer {
    state: State,
    pending: Option<Buf>,
}

impl Writer {
    // Start with exactly one slot, so we can defer constructing and
    // polling the lazy VMess stream until we know the real destination.
    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let State::Open { send, .. } = &mut self.state
            && self.pending.is_some()
        {
            ready!(send.as_mut().poll_ready(cx))?;
            send.as_mut()
                .start_send(self.pending.take().expect("pending datagram"))?;
        }
        Poll::Ready(Ok(()))
    }
}

impl SendDatagrams for Writer {
    fn headroom(&self) -> usize {
        match &self.state {
            State::Open { send, .. } => send.headroom(),
            _ => 0,
        }
    }

    fn tailroom(&self) -> usize {
        match &self.state {
            State::Open { send, .. } => send.tailroom(),
            _ => 0,
        }
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if matches!(self.state, State::Closed) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.drain(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let Datagram { peer, payload } = packet;
        if payload.as_slice().is_empty() || payload.as_slice().len() > MAX_PAYLOAD {
            // Empty denotes EOF. Splitting would deliver multiple datagrams.
            return Ok(());
        }
        match &self.state {
            State::Closed => return Err(io::ErrorKind::BrokenPipe.into()),
            State::Waiting { .. } => {
                let State::Waiting {
                    lower,
                    key,
                    options,
                    pool,
                    publish,
                } = std::mem::replace(&mut self.state, State::Closed)
                else {
                    unreachable!()
                };
                let stream = handshake::connect(lower, &key, options, Command::Udp(&peer), pool);
                let _ = publish.send((peer.clone(), stream.recv));
                self.state = State::Open {
                    peer,
                    send: stream.send,
                };
            }
            State::Open { peer: bound, .. } if *bound != peer => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "VMess UDP binds one peer per stream",
                ));
            }
            State::Open { .. } => {}
        }
        self.pending = Some(payload);
        Ok(())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(cx))?;
        match &mut self.state {
            State::Open { send, .. } => send.as_mut().poll_flush(cx),
            _ => Poll::Ready(Ok(())),
        }
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.drain(cx))?;
        if let State::Open { send, .. } = &mut self.state {
            ready!(send.as_mut().poll_close(cx))?;
        }
        self.state = State::Closed;
        Poll::Ready(Ok(()))
    }
}

struct Reader {
    wait: Option<oneshot::Receiver<ReadHalf>>,
    stream: Option<ReadHalf>,
    hint: AllocHint,
}

impl RecvDatagrams for Reader {
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Datagram>>> {
        let this = self.get_mut();
        if this.stream.is_none() {
            let Some(wait) = &mut this.wait else {
                return Poll::Ready(Ok(None));
            };
            let result = ready!(Pin::new(wait).poll(cx));
            this.wait = None;
            let Ok((peer, mut stream)) = result else {
                return Poll::Ready(Ok(None));
            };
            stream.as_mut().set_alloc_hint(this.hint);
            this.stream = Some((peer, stream));
        }
        let (peer, recv) = this.stream.as_mut().expect("stream established");
        recv.as_mut().poll_recv(cx).map_ok(|packet| {
            packet.map(|payload| Datagram {
                peer: peer.clone(),
                payload,
            })
        })
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
        if let Some((_, recv)) = &mut self.stream {
            recv.as_mut().set_alloc_hint(hint);
        }
    }
}
