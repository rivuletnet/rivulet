//! The gRPC envelope is independent of HTTP/2 DATA boundaries. Both Tun and
//! TunMulti use bytes field 1. TunMulti may repeat it in the same message.
use super::{Endpoint, Grpc};
use crate::framer::{Framer, Measure};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream},
};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

const MAX_MESSAGE: usize = 4 << 20;

pub(super) fn request(ep: &Endpoint, g: &Grpc) -> http::request::Builder {
    let path = if g.service_name.starts_with('/') {
        g.service_name.clone()
    } else {
        format!(
            "/{}/{}",
            g.service_name,
            if g.multi_mode { "TunMulti" } else { "Tun" }
        )
    };
    ep.request("POST", "", &path)
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .header(
            "user-agent",
            g.user_agent
                .as_deref()
                .unwrap_or_else(|| rivulet_tls::ChromeProfile::v154().user_agent()),
        )
}

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

pub(super) fn status(headers: &http::HeaderMap) -> io::Result<()> {
    if headers.get("grpc-status").is_some_and(|v| v != "0") {
        return Err(invalid("nonzero gRPC status"));
    }
    if let Some(value) = headers.get(http::header::CONTENT_TYPE)
        && !matches!(
            value.as_bytes().strip_prefix(b"application/grpc"),
            Some([] | [b'+' | b';', ..])
        )
    {
        return Err(invalid("expected a gRPC response"));
    }
    Ok(())
}

pub(super) fn encode(mut buf: Buf, pool: &BufPool) -> io::Result<Buf> {
    let mut length = buf.as_slice().len();
    if length > MAX_MESSAGE - 6 {
        return Err(invalid("gRPC message exceeds limit"));
    }
    let mut header = [0u8; 11];
    header[5] = 0x0a;
    let mut end = 6;
    while length > 127 {
        header[end] = length as u8 | 0x80;
        length >>= 7;
        end += 1;
    }
    header[end] = length as u8;
    end += 1;
    let size = buf.as_slice().len() + end - 5;
    header[1..5].copy_from_slice(&(size as u32).to_be_bytes());
    if !buf.prepend(&header[..end]) {
        let mut joined = pool.allocate(0, size + 5, 0);
        joined.append(&header[..end]);
        joined.append(buf.as_slice());
        return Ok(joined);
    }
    Ok(buf)
}

fn measure(bytes: &[u8]) -> io::Result<Measure<()>> {
    if bytes.len() < 5 {
        return Ok(Measure::Need(5));
    }
    let len = u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
    if bytes[0] != 0 || len > MAX_MESSAGE {
        return Err(invalid("compressed or oversized gRPC message"));
    }
    Ok(Measure::Frame {
        header: (),
        header_len: 5,
        total: 5 + len,
    })
}

fn field(pending: &mut Option<Buf>) -> io::Result<Buf> {
    let message = pending.as_mut().expect("message present");
    if message.as_slice().first() != Some(&0x0a) {
        return Err(invalid("unexpected gRPC protobuf field"));
    }
    let mut len = 0usize;
    for (i, &byte) in message.as_slice()[1..].iter().take(4).enumerate() {
        len |= usize::from(byte & 127) << (7 * i);
        if byte & 128 == 0 {
            if len > message.as_slice().len() - (i + 2) {
                return Err(invalid("truncated gRPC bytes field"));
            }
            message.advance(i + 2);
            // An empty split suffix would keep the whole message alive.
            return Ok(if len == message.as_slice().len() {
                pending.take().expect("message present")
            } else {
                message.split_to(len)
            });
        }
    }
    Err(invalid("invalid gRPC field length"))
}

struct Messages {
    frames: Framer,
    message: Option<Buf>,
}

impl RecvStream for Messages {
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = self.get_mut();
        loop {
            if this.message.is_some() {
                let payload = field(&mut this.message)?;
                if !payload.as_slice().is_empty() {
                    return Poll::Ready(Ok(Some(payload)));
                }
                continue;
            }
            let Some((_, message)) = ready!(this.frames.poll_frame(cx, measure))? else {
                return Poll::Ready(Ok(None));
            };
            if !message.as_slice().is_empty() {
                this.message = Some(message);
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.frames.set_alloc_hint(hint);
    }
}

pub(super) fn decode(stream: Duplex, pool: &BufPool) -> Duplex {
    Duplex {
        send: stream.send,
        recv: Box::pin(Messages {
            frames: Framer::new(stream.recv, pool.clone()),
            message: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_fields_are_bounded_by_their_envelope() {
        let pool = BufPool::new(1024);
        let mut message = pool.allocate(0, 16, 0);
        message.append(&[10, 2, 1, 2, 10, 1, 3, 10, 3, 4]);
        let mut message = Some(message);
        assert_eq!(field(&mut message).unwrap().as_slice(), [1, 2]);
        assert_eq!(field(&mut message).unwrap().as_slice(), [3]);
        assert!(field(&mut message).is_err());
        assert!(matches!(measure(&[0, 0]).unwrap(), Measure::Need(5)));
        assert!(measure(&[0, 0, 64, 0, 1]).is_err());
        assert!(measure(&[1, 0, 0, 0, 1]).is_err());
    }

    #[tokio::test]
    async fn split_envelopes_release_the_last_field_and_reject_bad_lengths() {
        use futures_util::FutureExt;
        use rivulet_core::compat::from_tokio;
        use std::future::poll_fn;
        use tokio::io::AsyncWriteExt;

        let pool = BufPool::new(0);
        for (header, error) in [
            ([0, 0, 64, 0, 0], None),
            ([0, 0, 64, 0, 1], Some(io::ErrorKind::InvalidData)),
            ([0, 0, 64, 0, 0], Some(io::ErrorKind::UnexpectedEof)),
        ] {
            let (mut peer, io) = tokio::io::duplex(MAX_MESSAGE + 32);
            let mut recv = decode(from_tokio(io, pool.clone()), &pool).recv;
            for byte in &header[..4] {
                peer.write_u8(*byte).await.unwrap();
                assert!(
                    poll_fn(|cx| recv.as_mut().poll_recv(cx))
                        .now_or_never()
                        .is_none()
                );
            }
            peer.write_u8(header[4]).await.unwrap();
            if error.is_none() {
                // One 4 MiB message followed by an empty envelope and another message.
                peer.write_all(&[10, 0xfb, 0xff, 0xff, 1]).await.unwrap();
                peer.write_all(&vec![42; MAX_MESSAGE - 5]).await.unwrap();
                peer.write_all(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 10, 1, 7])
                    .await
                    .unwrap();
                let payload = poll_fn(|cx| recv.as_mut().poll_recv(cx))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(payload.as_slice().len(), MAX_MESSAGE - 5);
                assert!(payload.as_slice().iter().all(|&b| b == 42));
                drop(payload);
                assert!(pool.heap_bytes() < 65536);
                let tail = poll_fn(|cx| recv.as_mut().poll_recv(cx))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(tail.as_slice(), [7]);
                drop(tail);
            } else {
                peer.write_all(&[10, 1, 42]).await.unwrap();
                if error == Some(io::ErrorKind::UnexpectedEof) {
                    assert!(
                        poll_fn(|cx| recv.as_mut().poll_recv(cx))
                            .now_or_never()
                            .is_none()
                    );
                    let waiting = pool.heap_bytes();
                    assert!(
                        waiting <= 64 * 1024,
                        "stalled gRPC frame held {waiting} bytes"
                    );
                }
                peer.shutdown().await.unwrap();
                for _ in 0..2 {
                    let err = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap_err();
                    assert_eq!(Some(err.kind()), error);
                }
            }
            assert_eq!(pool.heap_bytes(), 0);
        }
    }

    #[test]
    fn grpc_rejects_web_responses_and_error_trailers() {
        let mut headers = http::HeaderMap::new();
        headers.insert("content-type", "application/grpc-web".parse().unwrap());
        assert!(status(&headers).is_err());
        headers.insert("content-type", "application/grpc+proto".parse().unwrap());
        status(&headers).unwrap();
        headers.clear();
        headers.insert("grpc-status", "7".parse().unwrap());
        assert!(status(&headers).is_err());
    }
}
