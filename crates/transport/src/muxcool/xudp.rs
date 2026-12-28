//! XUDP: one UDP session on its own Mux.Cool connection, session ID 0.
//!
//! The first datagram goes in a [`Status::New`] frame naming its
//! destination and carrying the session's global ID; every later one in a
//! [`Status::Keep`] frame naming its own destination, so the session
//! reaches any number of peers (full cone). The server answers with Keep
//! frames naming each datagram's source.
//!
//! The global ID lets the server recognize the same UDP source after the client
//! reconnects and keep its outgoing port. Servers treat it as opaque, so it is
//! an HMAC-SHA256 of the session endpoints under a key drawn at process start,
//! truncated to 8 bytes, instead of Xray's keyed BLAKE3.
use super::{
    MAX_HEADER, Metadata, Network, OPTION_DATA, OPTION_ERROR, Status, encode_header, measure,
};
use crate::{framer::Framer, uot::prepend};
use rivulet_core::{
    addr::{Target, wire},
    buf::{AllocHint, BufPool},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    stream::{Duplex, SendStream},
};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
};

/// Largest payload sent. Xray's server refuses a larger UDP frame (its
/// buffer size) and drops the whole connection, so larger datagrams are
/// dropped instead.
pub const MAX_PAYLOAD: usize = 8192;

/// The global ID of UDP from `source`: the same for the same source for
/// the life of the process, unrelated across processes.
pub fn global_id(source: SocketAddr) -> [u8; 8] {
    keyed_id(source.to_string().as_bytes())
}

fn keyed_id(input: &[u8]) -> [u8; 8] {
    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        let mut key = [0; 32];
        rivulet_tls::crypto::random(&mut key);
        key
    });
    let tag = rivulet_tls::crypto::hmac_sha256(key, input);
    tag[..8].try_into().expect("8 bytes")
}

/// Wraps `stream`, a Mux.Cool connection the outer protocol has opened
/// (for VLESS, a request with the Mux command), as a client XUDP session
/// with `global_id` (all zeros for none).
///
/// Empty datagrams and those over [`MAX_PAYLOAD`] are dropped, as Xray's
/// client drops them. Frames of other sessions and keep-alives are
/// skipped. An End frame ends the session, with an error if it carries
/// [`OPTION_ERROR`].
pub fn session(stream: Duplex, global_id: [u8; 8], pool: BufPool) -> DatagramSession {
    open(stream, GlobalId::Fixed(global_id), pool)
}

/// Like [`session`], deriving the ID from the source and the first peer.
/// The engine opens one XUDP stream per destination for a source. Scope
/// the ID to each stream's first peer so Xray does not move one active
/// stream's UDP socket to another. A synthetic source (port 0) has no ID.
pub fn session_for_source(stream: Duplex, source: SocketAddr, pool: BufPool) -> DatagramSession {
    open(stream, GlobalId::Source(source), pool)
}

enum GlobalId {
    Fixed([u8; 8]),
    Source(SocketAddr),
}

impl GlobalId {
    fn for_peer(&self, peer: &Target) -> [u8; 8] {
        match *self {
            Self::Fixed(id) => id,
            Self::Source(source) if source.port() == 0 => [0; 8],
            Self::Source(source) => {
                let mut input = source.to_string().into_bytes();
                input.push(0);
                wire::encode_to_vec(wire::MUX_COOL, peer, &mut input);
                keyed_id(&input)
            }
        }
    }
}

fn open(stream: Duplex, global_id: GlobalId, pool: BufPool) -> DatagramSession {
    let request_peer = Arc::new(OnceLock::new());
    DatagramSession {
        recv: Box::pin(Recv {
            framer: Framer::new(stream.recv, pool.clone()),
            first_peer: None,
            request_peer: request_peer.clone(),
            ended: false,
        }),
        send: Box::pin(Send {
            send: stream.send,
            pool,
            global_id,
            started: false,
            request_peer,
        }),
    }
}

struct Send {
    send: Pin<Box<dyn SendStream>>,
    pool: BufPool,
    global_id: GlobalId,
    started: bool,
    request_peer: Arc<OnceLock<Target>>,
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
        let len = payload.as_slice().len();
        if len == 0 || len > MAX_PAYLOAD {
            return Ok(());
        }
        let global_id = (!self.started).then(|| self.global_id.for_peer(&peer));
        let metadata = Metadata {
            session: 0,
            status: if self.started {
                Status::Keep
            } else {
                Status::New
            },
            option: OPTION_DATA,
            target: Some((Network::Udp, peer)),
            global_id,
        };
        let mut header = [0; MAX_HEADER];
        let n = encode_header(&metadata, len as u16, &mut header);
        let buf = prepend(&self.pool, &*self.send, &header[..n], payload);
        self.send.as_mut().start_send(buf)?;
        if !self.started
            && let Some((_, peer)) = metadata.target
        {
            let _ = self.request_peer.set(peer);
        }
        self.started = true;
        Ok(())
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.send.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Like Xray's client, end the stream without an End frame.
        self.send.as_mut().poll_close(cx)
    }
}

struct Recv {
    framer: Framer,
    /// Source of datagrams whose frame names none: the first source a
    /// frame named.
    first_peer: Option<Target>,
    /// Fall back to the request destination before any response names a source.
    request_peer: Arc<OnceLock<Target>>,
    ended: bool,
}

impl RecvDatagrams for Recv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let this = &mut *self;
        loop {
            if this.ended {
                return Poll::Ready(Ok(None));
            }
            let Some((metadata, payload)) = std::task::ready!(this.framer.poll_frame(cx, measure))?
            else {
                this.ended = true;
                continue;
            };
            if metadata.session != 0 {
                continue;
            }
            match metadata.status {
                Status::End => {
                    this.ended = true;
                    if metadata.option & OPTION_ERROR != 0 {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::ConnectionReset,
                            "the server ended the XUDP session with an error",
                        )));
                    }
                }
                Status::KeepAlive => {}
                Status::New | Status::Keep => {
                    if let Some((Network::Udp, peer)) = metadata.target {
                        this.first_peer.get_or_insert_with(|| peer.clone());
                        if metadata.option & OPTION_DATA != 0 {
                            return Poll::Ready(Ok(Some(Datagram { peer, payload })));
                        }
                    } else if metadata.option & OPTION_DATA != 0
                        && let Some(peer) =
                            this.first_peer.as_ref().or_else(|| this.request_peer.get())
                    {
                        return Poll::Ready(Ok(Some(Datagram {
                            peer: peer.clone(),
                            payload,
                        })));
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
    use rivulet_core::{addr::DomainName, compat};
    use std::future::poll_fn;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    fn pair() -> (BufPool, DatagramSession, DuplexStream) {
        let pool = BufPool::new(1 << 22);
        let (client, server) = tokio::io::duplex(1 << 20);
        let stream = compat::from_tokio(client, pool.clone());
        (pool.clone(), session(stream, [5; 8], pool), server)
    }

    async fn send(pool: &BufPool, session: &mut DatagramSession, peer: &Target, payload: &[u8]) {
        let mut buf = pool.allocate(session.send.headroom(), payload.len(), 0);
        buf.append(payload);
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: peer.clone(),
                payload: buf,
            })
            .unwrap();
        poll_fn(|cx| session.send.as_mut().poll_flush(cx))
            .await
            .unwrap();
    }

    async fn recv(session: &mut DatagramSession) -> io::Result<Option<Datagram>> {
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx)).await
    }

    #[test]
    fn global_ids_are_stable_per_source() {
        let a: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let b: SocketAddr = "127.0.0.1:5001".parse().unwrap();
        assert_eq!(global_id(a), global_id(a));
        assert_ne!(global_id(a), global_id(b));
    }

    #[tokio::test]
    async fn wire_format_both_ways() {
        let (pool, mut session, mut server) = pair();
        let first = Target::Socket("1.2.3.4:53".parse().unwrap());
        let second = Target::Domain(DomainName::new("a.b").unwrap(), 443);
        send(&pool, &mut session, &first, b"hi").await;
        // Dropped: empty and too large.
        send(&pool, &mut session, &first, b"").await;
        send(&pool, &mut session, &first, &[0; MAX_PAYLOAD + 1]).await;
        send(&pool, &mut session, &second, &[1; MAX_PAYLOAD]).await;
        let mut want = vec![0, 20, 0, 0, 1, 1, 2, 0, 53, 1, 1, 2, 3, 4];
        want.extend_from_slice(&[5; 8]);
        want.extend_from_slice(&[0, 2, b'h', b'i']);
        want.extend_from_slice(&[0, 12, 0, 0, 2, 1, 2, 1, 187, 2, 3, b'a', b'.', b'b']);
        want.extend_from_slice(&[0x20, 0x00]);
        want.extend_from_slice(&[1; MAX_PAYLOAD]);
        let mut got = vec![0; want.len()];
        server.read_exact(&mut got).await.unwrap();
        assert_eq!(got, want);

        // Back: a keep-alive, a frame of another session, a reply omitting
        // the source before the peer has provided one, a named source,
        // another omitted source, then End.
        let mut back = vec![0, 4, 0, 0, 4, 1, 0, 1, b'k'];
        back.extend_from_slice(&[0, 4, 0, 9, 2, 1, 0, 1, b'o']);
        back.extend_from_slice(&[0, 4, 0, 0, 2, 1, 0, 1, b's']);
        back.extend_from_slice(&[
            0, 12, 0, 0, 2, 1, 2, 0, 53, 1, 1, 2, 3, 4, 0, 3, b'a', b'b', b'c',
        ]);
        back.extend_from_slice(&[0, 4, 0, 0, 2, 1, 0, 1, b'z']);
        back.extend_from_slice(&[0, 4, 0, 0, 3, 0]);
        for &b in &back {
            server.write_all(&[b]).await.unwrap();
            tokio::task::yield_now().await;
        }
        let d = recv(&mut session).await.unwrap().unwrap();
        assert_eq!((&d.peer, d.payload.as_slice()), (&first, &b"s"[..]));
        let d = recv(&mut session).await.unwrap().unwrap();
        assert_eq!((&d.peer, d.payload.as_slice()), (&first, &b"abc"[..]));
        let d = recv(&mut session).await.unwrap().unwrap();
        assert_eq!((&d.peer, d.payload.as_slice()), (&first, &b"z"[..]));
        assert!(recv(&mut session).await.unwrap().is_none());
        assert!(recv(&mut session).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn end_with_error() {
        let (_, mut session, mut server) = pair();
        server.write_all(&[0, 4, 0, 0, 3, 2]).await.unwrap();
        let error = recv(&mut session).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        assert!(recv(&mut session).await.unwrap().is_none());
    }
}
