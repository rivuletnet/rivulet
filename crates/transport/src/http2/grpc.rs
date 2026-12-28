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

fn field(message: &mut Buf) -> io::Result<Buf> {
    if message.as_slice().first() != Some(&0x0a) {
        return Err(invalid("unexpected gRPC protobuf field"));
    }
    let mut len = 0usize;
    for (i, &byte) in message.as_slice()[1..].iter().take(4).enumerate() {
        len |= usize::from(byte & 127) << (7 * i);
        if byte & 128 == 0 {
            message.advance(i + 2);
            if len > message.as_slice().len() {
                return Err(invalid("truncated gRPC bytes field"));
            }
            return Ok(message.split_to(len));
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
            if let Some(msg) = this.message.as_mut()
                && !msg.as_slice().is_empty()
            {
                let payload = field(msg)?;
                if !payload.as_slice().is_empty() {
                    return Poll::Ready(Ok(Some(payload)));
                }
                continue;
            }
            let Some((_, message)) = ready!(this.frames.poll_frame(cx, measure))? else {
                return Poll::Ready(Ok(None));
            };
            this.message = Some(message);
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
        assert_eq!(field(&mut message).unwrap().as_slice(), [1, 2]);
        assert_eq!(field(&mut message).unwrap().as_slice(), [3]);
        assert!(field(&mut message).is_err());
        assert!(matches!(measure(&[0, 0]).unwrap(), Measure::Need(5)));
        assert!(measure(&[0, 0, 64, 0, 1]).is_err());
        assert!(measure(&[1, 0, 0, 0, 1]).is_err());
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
