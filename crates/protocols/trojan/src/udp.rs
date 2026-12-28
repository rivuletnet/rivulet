//! Trojan UDP on a single reliable carrier. Every datagram includes its own
//! SOCKS address. The first also supplies the association request's target.
use crate::wire::{self, Password};
use rivulet_core::{
    addr::{
        Target,
        wire::{self as address, DecodeError, SOCKS},
    },
    buf::{AllocHint, BufPool},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    stream::{Duplex, SendStream},
};
use rivulet_transport::framer::{Framer, Measure};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

pub(crate) fn session(stream: Duplex, password: Password, pool: BufPool) -> DatagramSession {
    DatagramSession {
        recv: Box::pin(Receive(Framer::new(stream.recv, pool.clone()))),
        send: Box::pin(Transmit {
            send: stream.send,
            pool,
            password: Some(password),
        }),
    }
}

struct Transmit {
    send: Pin<Box<dyn SendStream>>,
    pool: BufPool,
    password: Option<Password>,
}

impl SendDatagrams for Transmit {
    fn headroom(&self) -> usize {
        self.send.headroom() + address::MAX_LEN + 4
    }
    fn tailroom(&self) -> usize {
        self.send.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let Datagram { peer, payload } = packet;
        let length = u16::try_from(payload.as_slice().len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "Trojan UDP packet too large")
        })?;
        let request_len = self
            .password
            .as_ref()
            .map_or(0, |_| wire::request_len(&peer));
        let size = request_len + address::encoded_len(&peer) + 4;
        let frame = wire::prefix(
            &self.pool,
            self.send.headroom(),
            self.send.tailroom(),
            size,
            Some(payload),
            |out| {
                if let Some(password) = &self.password {
                    password.encode(wire::ASSOCIATE, &peer, out);
                }
                let pos = request_len + address::encode(SOCKS, &peer, &mut out[request_len..]);
                out[pos..pos + 2].copy_from_slice(&length.to_be_bytes());
                out[pos + 2..].copy_from_slice(b"\r\n");
            },
        );
        self.send.as_mut().start_send(frame)?;
        self.password = None;
        Ok(())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_close(cx)
    }
}

fn measure(input: &[u8]) -> io::Result<Measure<Target>> {
    let (peer, n) = match address::decode(SOCKS, input) {
        Ok(v) => v,
        Err(DecodeError::Incomplete(n)) => return Ok(Measure::Need(n)),
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bad Trojan UDP address",
            ));
        }
    };
    let Some((&len, rest)) = input[n..].split_first_chunk::<2>() else {
        return Ok(Measure::Need(n + 4));
    };
    let Some(crlf) = rest.first_chunk::<2>() else {
        return Ok(Measure::Need(n + 4));
    };
    if crlf != b"\r\n" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad Trojan UDP delimiter",
        ));
    }
    Ok(Measure::Frame {
        header: peer,
        header_len: n + 4,
        total: n + 4 + usize::from(u16::from_be_bytes(len)),
    })
}

struct Receive(Framer);

impl RecvDatagrams for Receive {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let frame = ready!(self.0.poll_frame(cx, measure))?;
        Poll::Ready(Ok(frame.map(|(peer, payload)| Datagram { peer, payload })))
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.0.set_alloc_hint(hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_and_invalid_headers() {
        let frame = b"\x03\x01x\x01\xbb\x00\x00\r\n";
        for end in 0..frame.len() {
            assert!(matches!(measure(&frame[..end]), Ok(Measure::Need(n)) if n > end));
        }
        assert!(matches!(
            measure(frame),
            Ok(Measure::Frame {
                header_len: 9,
                total: 9,
                ..
            })
        ));
        assert!(measure(b"\x03\x01x\x01\xbb\x00\x01\rX!").is_err());
        assert!(measure(b"\xff").is_err());
    }
}
