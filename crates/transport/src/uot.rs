//! sing-box's UDP over TCP: UDP datagrams carried on one stream that an
//! outbound opens to a special destination, so any protocol that reaches TCP
//! destinations can carry UDP to a sing-box server.
//!
//! - **Version 2** (the default): the stream goes to [`MAGIC`]. A request
//!   comes first, one byte "connect mode" and a destination in the SOCKS
//!   layout; the server routes the session by that destination.
//! - **Version 1**: the stream goes to [`LEGACY_MAGIC`], with no request.
//!
//! In both versions every datagram carries its own address, in the
//! [`wire::UOT`] layout (type codes 0 IPv4, 1 IPv6, 2 domain), then a
//! big-endian 16-bit length and the payload, so one session reaches any
//! number of peers (full cone). The connect mode of version 2, where
//! datagrams carry only the length, is decoded by [`decode_request`] but
//! not used by the client.
//!
//! A protocol crate offers it with three steps: parse the `udp_over_tcp`
//! field with [`UdpOverTcp::parse`], declare
//! [`UdpSupport::OverStream`](rivulet_core::component::UdpSupport) when it
//! is on, and in `open_datagrams` connect to [`UdpOverTcp::target`] through
//! the protocol itself and wrap the stream with [`UdpOverTcp::session`].
use crate::framer::{Framer, Measure};
pub use crate::settings::UdpOverTcp;
use rivulet_core::{
    addr::{
        DomainName, Target,
        wire::{self, DecodeError},
    },
    buf::{AllocHint, Buf, BufPool},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    stream::{Duplex, SendStream},
};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

/// The destination that starts a version 2 session.
pub const MAGIC: &str = "sp.v2.udp-over-tcp.arpa";
/// The destination that starts a version 1 session.
pub const LEGACY_MAGIC: &str = "sp.udp-over-tcp.arpa";

/// Longest datagram header: address and length.
pub const MAX_HEADER: usize = wire::MAX_LEN + 2;
/// Longest version 2 request.
pub const MAX_REQUEST: usize = 1 + wire::MAX_LEN;
/// Largest payload the 16-bit length can carry. Larger datagrams are
/// dropped.
pub const MAX_PAYLOAD: usize = u16::MAX as usize;

impl UdpOverTcp {
    /// The stream destination that starts a session of this version (port
    /// 0, as sing-box's client sends).
    pub fn target(&self) -> Target {
        target(self.version)
    }

    /// Wraps `stream`, already connected to [`UdpOverTcp::target`], as a
    /// datagram session. See [`session`].
    pub fn session(&self, stream: Duplex, pool: BufPool) -> DatagramSession {
        session(stream, self.version, pool)
    }
}

/// The stream destination that starts a session of `version` (1 or 2).
pub fn target(version: u8) -> Target {
    let magic = if version == 1 { LEGACY_MAGIC } else { MAGIC };
    Target::Domain(DomainName::new(magic).expect("valid name"), 0)
}

/// A version 2 request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    /// Connect mode: datagrams carry no address and all go to
    /// `destination`.
    pub connect: bool,
    /// Where the session goes; the server routes the session by it.
    pub destination: Target,
}

/// Appends the encoding of `request` to `out`.
pub fn encode_request(request: &Request, out: &mut Vec<u8>) {
    out.push(u8::from(request.connect));
    wire::encode_to_vec(wire::SOCKS, &request.destination, out);
}

/// Decodes a version 2 request at the start of `input`, returning it and
/// its length.
pub fn decode_request(input: &[u8]) -> Result<(Request, usize), DecodeError> {
    let Some(&connect) = input.first() else {
        return Err(DecodeError::Incomplete(2));
    };
    let (destination, n) = match wire::decode(wire::SOCKS, &input[1..]) {
        Ok(v) => v,
        Err(DecodeError::Incomplete(n)) => return Err(DecodeError::Incomplete(1 + n)),
        Err(e) => return Err(e),
    };
    Ok((
        Request {
            connect: connect != 0,
            destination,
        },
        1 + n,
    ))
}

/// Encodes the header of a datagram of `len` bytes for `peer` at the start
/// of `out` (at least [`MAX_HEADER`] bytes), returning its length.
pub fn encode_header(peer: &Target, len: u16, out: &mut [u8]) -> usize {
    let n = wire::encode(wire::UOT, peer, out);
    out[n..n + 2].copy_from_slice(&len.to_be_bytes());
    n + 2
}

/// The datagram at the start of `input`: its peer, header length and total
/// length once the header is complete.
fn measure(input: &[u8]) -> io::Result<Measure<Target>> {
    let (peer, n) = match wire::decode(wire::UOT, input) {
        Ok(v) => v,
        Err(DecodeError::Incomplete(n)) => return Ok(Measure::Need(n)),
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed UDP over TCP address",
            ));
        }
    };
    let Some(len) = input.get(n..n + 2) else {
        return Ok(Measure::Need(n + 2));
    };
    let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
    Ok(Measure::Frame {
        header: peer,
        header_len: n + 2,
        total: n + 2 + len,
    })
}

/// Wraps `stream`, already connected to [`target`] of `version`, as a
/// client datagram session.
///
/// For version 2 the request (not connect mode) names the first datagram's
/// destination and goes out in the same write as that datagram. Datagrams
/// larger than [`MAX_PAYLOAD`] are dropped. The session ends when the
/// server ends the stream; closing the send half ends the stream's sending
/// direction.
pub fn session(stream: Duplex, version: u8, pool: BufPool) -> DatagramSession {
    DatagramSession {
        recv: Box::pin(Recv {
            framer: Framer::new(stream.recv, pool.clone()),
        }),
        send: Box::pin(Send {
            send: stream.send,
            pool,
            request_pending: version != 1,
        }),
    }
}

struct Send {
    send: Pin<Box<dyn SendStream>>,
    pool: BufPool,
    request_pending: bool,
}

/// Puts `header` in front of `payload`, in place when its headroom also
/// leaves the layer below its own, by copying otherwise.
pub(crate) fn prepend(
    pool: &BufPool,
    send: &dyn SendStream,
    header: &[u8],
    mut payload: Buf,
) -> Buf {
    if payload.headroom() >= header.len() + send.headroom() && payload.prepend(header) {
        return payload;
    }
    let len = header.len() + payload.as_slice().len();
    let mut copy = pool.allocate(send.headroom(), len, send.tailroom());
    copy.append(header);
    copy.append(payload.as_slice());
    copy
}

impl SendDatagrams for Send {
    fn headroom(&self) -> usize {
        self.send.headroom() + MAX_HEADER
    }
    fn tailroom(&self) -> usize {
        self.send.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let Datagram { peer, payload } = packet;
        let Ok(len) = u16::try_from(payload.as_slice().len()) else {
            return Ok(());
        };
        let mut header = [0; MAX_REQUEST + MAX_HEADER];
        let mut n = 0;
        if self.request_pending {
            header[0] = 0;
            n = 1 + wire::encode(wire::SOCKS, &peer, &mut header[1..]);
        }
        n += encode_header(&peer, len, &mut header[n..]);
        let buf = prepend(&self.pool, &*self.send, &header[..n], payload);
        self.send.as_mut().start_send(buf)?;
        self.request_pending = false;
        Ok(())
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_close(cx)
    }
}

struct Recv {
    framer: Framer,
}

impl RecvDatagrams for Recv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        self.framer
            .poll_frame(cx, measure)
            .map_ok(|frame| frame.map(|(peer, payload)| Datagram { peer, payload }))
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.framer.set_alloc_hint(hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::compat;
    use std::future::poll_fn;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    fn domain(name: &str, port: u16) -> Target {
        Target::Domain(DomainName::new(name).unwrap(), port)
    }

    fn datagram(pool: &BufPool, peer: &Target, payload: &[u8], headroom: usize) -> Datagram {
        let mut buf = pool.allocate(headroom, payload.len(), 0);
        buf.append(payload);
        Datagram {
            peer: peer.clone(),
            payload: buf,
        }
    }

    async fn send(session: &mut DatagramSession, packet: Datagram) {
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        session.send.as_mut().start_send(packet).unwrap();
        poll_fn(|cx| session.send.as_mut().poll_flush(cx))
            .await
            .unwrap();
    }

    async fn recv(session: &mut DatagramSession) -> io::Result<Option<Datagram>> {
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx)).await
    }

    fn pair(version: u8) -> (BufPool, DatagramSession, DuplexStream) {
        let pool = BufPool::new(1 << 22);
        let (client, server) = tokio::io::duplex(1 << 20);
        let stream = compat::from_tokio(client, pool.clone());
        let session = UdpOverTcp { version }.session(stream, pool.clone());
        (pool, session, server)
    }

    #[test]
    fn targets() {
        assert_eq!(
            UdpOverTcp { version: 2 }.target(),
            domain("sp.v2.udp-over-tcp.arpa", 0)
        );
        assert_eq!(target(1), domain("sp.udp-over-tcp.arpa", 0));
    }

    #[test]
    fn requests_roundtrip() {
        for request in [
            Request {
                connect: false,
                destination: Target::Socket("1.2.3.4:53".parse().unwrap()),
            },
            Request {
                connect: true,
                destination: domain("example.org", 443),
            },
        ] {
            let mut out = Vec::new();
            encode_request(&request, &mut out);
            assert_eq!(decode_request(&out), Ok((request.clone(), out.len())));
            for end in 0..out.len() {
                assert!(matches!(
                    decode_request(&out[..end]),
                    Err(DecodeError::Incomplete(n)) if n > end && n <= out.len()
                ));
            }
        }
        let mut out = Vec::new();
        encode_request(
            &Request {
                connect: false,
                destination: Target::Socket("1.2.3.4:53".parse().unwrap()),
            },
            &mut out,
        );
        assert_eq!(out, [0, 1, 1, 2, 3, 4, 0, 53]);
    }

    #[tokio::test]
    async fn version_2_wire_format() {
        let (pool, mut session, mut server) = pair(2);
        let first = Target::Socket("1.2.3.4:53".parse().unwrap());
        let second = domain("example.org", 443);
        send(&mut session, datagram(&pool, &first, b"hi", 64)).await;
        // No headroom: the header is copied in front.
        send(&mut session, datagram(&pool, &second, b"", 0)).await;
        let mut want = vec![0, 1, 1, 2, 3, 4, 0, 53];
        want.extend_from_slice(&[0, 1, 2, 3, 4, 0, 53, 0, 2, b'h', b'i']);
        want.extend_from_slice(&[2, 11]);
        want.extend_from_slice(b"example.org");
        want.extend_from_slice(&[1, 187, 0, 0]);
        let mut got = vec![0; want.len()];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(got, want);

        // Two datagrams back, cut at every byte.
        let mut back = vec![0, 1, 2, 3, 4, 0, 53, 0, 3, b'a', b'b', b'c'];
        back.extend_from_slice(&[1]);
        back.extend_from_slice(
            &"2001:db8::1"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
                .octets(),
        );
        back.extend_from_slice(&[0, 80, 0, 1, b'z']);
        for &b in &back {
            server.write_all(&[b]).await.unwrap();
            server.flush().await.unwrap();
            tokio::task::yield_now().await;
        }
        let d = recv(&mut session).await.unwrap().unwrap();
        assert_eq!((d.peer, d.payload.as_slice()), (first, &b"abc"[..]));
        let d = recv(&mut session).await.unwrap().unwrap();
        assert_eq!(
            (d.peer, d.payload.as_slice()),
            (
                Target::Socket("[2001:db8::1]:80".parse().unwrap()),
                &b"z"[..]
            )
        );
        drop(server);
        assert!(recv(&mut session).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn version_1_has_no_request() {
        let (pool, mut session, mut server) = pair(1);
        let peer = Target::Socket("[::1]:7".parse().unwrap());
        send(&mut session, datagram(&pool, &peer, b"x", 64)).await;
        let mut got = [0; 1 + 16 + 2 + 2 + 1];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(got[0], 1);
        assert_eq!(&got[17..], &[0, 7, 0, 1, b'x']);
        // Large datagrams in both directions, sent in one write.
        let big = vec![7; MAX_PAYLOAD];
        send(&mut session, datagram(&pool, &peer, &big, 64)).await;
        let mut got = vec![0; 1 + 16 + 2 + 2 + big.len()];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(&got[19..21], &[0xff, 0xff]);
        server.write_all(&got).await.unwrap();
        let d = recv(&mut session).await.unwrap().unwrap();
        assert_eq!(d.payload.as_slice(), &big[..]);
        // Too large for the length field: dropped.
        let huge = vec![7; MAX_PAYLOAD + 1];
        send(&mut session, datagram(&pool, &peer, &huge, 64)).await;
        poll_fn(|cx| session.send.as_mut().poll_close(cx))
            .await
            .unwrap();
        let mut rest = Vec::new();
        server.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
    }

    #[tokio::test]
    async fn malformed_and_truncated() {
        let (_, mut session, mut server) = pair(2);
        server.write_all(&[9, 0, 0]).await.unwrap();
        let error = recv(&mut session).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let (_, mut session, mut server) = pair(2);
        server
            .write_all(&[0, 1, 2, 3, 4, 0, 53, 0, 9, 1])
            .await
            .unwrap();
        drop(server);
        let error = recv(&mut session).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
