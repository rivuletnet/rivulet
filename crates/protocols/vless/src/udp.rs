//! Command 2 carries a single peer and a big-endian length before each packet.
use crate::wire::{self, Command, MAX_REQUEST};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, BufPool},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    stream::{Duplex, SendStream},
};
use rivulet_transport::framer::{Framer, Measure};
use std::{
    io,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll, ready},
};

pub(crate) fn session(stream: Duplex, uuid: [u8; 16], pool: BufPool) -> DatagramSession {
    let peer = Arc::new(OnceLock::new());
    DatagramSession {
        send: Box::pin(Send {
            lower: stream.send,
            peer: peer.clone(),
            uuid,
            pool: pool.clone(),
        }),
        recv: Box::pin(Recv {
            framer: Framer::new(stream.recv, pool),
            peer,
            received_response: false,
        }),
    }
}

struct Send {
    lower: Pin<Box<dyn SendStream>>,
    peer: Arc<OnceLock<Target>>,
    uuid: [u8; 16],
    pool: BufPool,
}

impl SendDatagrams for Send {
    fn headroom(&self) -> usize {
        self.lower.headroom() + 2
    }

    fn tailroom(&self) -> usize {
        self.lower.tailroom()
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let Datagram { peer, payload } = packet;
        let Ok(len) = u16::try_from(payload.as_slice().len()) else {
            return Ok(());
        };
        let mut header = [0; MAX_REQUEST + 2];
        let n = match self.peer.get() {
            None => wire::request(&self.uuid, Command::Udp(&peer), &mut header),
            Some(target) if *target == peer => 0,
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "VLESS length-prefixed UDP uses one destination per stream",
                ));
            }
        };
        header[n..n + 2].copy_from_slice(&len.to_be_bytes());
        let buf = wire::prepend(
            &self.pool,
            &header[..n + 2],
            Some(payload),
            self.lower.headroom(),
            self.lower.tailroom(),
        );
        if n != 0 {
            // Publish the destination before the lower layer can deliver any bytes.
            let _ = self.peer.set(peer);
        }
        self.lower.as_mut().start_send(buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_close(cx)
    }
}

struct Recv {
    framer: Framer,
    peer: Arc<OnceLock<Target>>,
    received_response: bool,
}

impl RecvDatagrams for Recv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        if !self.received_response {
            let response = ready!(self.framer.poll_frame(cx, measure_response))?;
            if response.is_none() {
                return Poll::Ready(Ok(None));
            }
            self.received_response = true;
        }
        let Some(((), payload)) = ready!(self.framer.poll_frame(cx, measure_packet))? else {
            return Poll::Ready(Ok(None));
        };
        let peer = self.peer.get().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "VLESS UDP response before request",
            )
        })?;
        Poll::Ready(Ok(Some(Datagram {
            peer: peer.clone(),
            payload,
        })))
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.framer.set_alloc_hint(hint);
    }
}

fn measure_response(input: &[u8]) -> io::Result<Measure<()>> {
    Ok(match wire::response_len(input)? {
        Some(len) => Measure::Frame {
            header: (),
            header_len: len,
            total: len,
        },
        None => Measure::Need(input.get(1).map_or(2, |len| 2 + usize::from(*len))),
    })
}

fn measure_packet(input: &[u8]) -> io::Result<Measure<()>> {
    let Some((&len, _)) = input.split_first_chunk::<2>() else {
        return Ok(Measure::Need(2));
    };
    Ok(Measure::Frame {
        header: (),
        header_len: 2,
        total: 2 + usize::from(u16::from_be_bytes(len)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::compat;
    use std::future::poll_fn;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn length_prefixed_udp_uses_the_first_peer_and_strips_the_response() {
        let pool = BufPool::new(1 << 16);
        let peer = Target::Socket("192.0.2.1:53".parse().unwrap());
        let (client, mut server) = tokio::io::duplex(3);
        let mut session = session(
            compat::from_tokio(client, pool.clone()),
            [1; 16],
            pool.clone(),
        );

        tokio::join!(
            async {
                let mut out = [0; 32];
                server.read_exact(&mut out).await.unwrap();
                assert_eq!(
                    &out[17..],
                    b"\x00\x02\x00\x35\x01\xc0\x00\x02\x01\x00\x01a\x00\x01b"
                );
                server
                    .write_all(b"\x00\x01x\x00\x01A\x00\x01B")
                    .await
                    .unwrap();
            },
            async {
                for bytes in [b"a", b"b"] {
                    let mut payload = pool.allocate(session.send.headroom(), 1, 0);
                    payload.append(bytes);
                    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
                        .await
                        .unwrap();
                    session
                        .send
                        .as_mut()
                        .start_send(Datagram {
                            peer: peer.clone(),
                            payload,
                        })
                        .unwrap();
                    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
                        .await
                        .unwrap();
                }
                for bytes in [b"A", b"B"] {
                    let p = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(p.peer, peer);
                    assert_eq!(p.payload.as_slice(), bytes);
                }
            }
        );
    }
}
