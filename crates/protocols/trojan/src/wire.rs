//! Client request format from https://trojan-gfw.github.io/trojan/protocol.
use rivulet_core::{
    addr::{Target, wire},
    buf::{Buf, BufPool},
    stream::Duplex,
};
use rivulet_transport::lazy::{self, Handshake};
use std::{io, sync::Arc};
use zeroize::Zeroizing;

const HASH_LEN: usize = 56;
const CONNECT: u8 = 1;
pub(crate) const ASSOCIATE: u8 = 3;

/// The hex digest grants access just like the raw password. Keep only one
/// copy per configured outbound and wipe it after the final request.
#[derive(Clone)]
pub(crate) struct Password(Arc<Zeroizing<[u8; HASH_LEN]>>);

impl Password {
    pub(crate) fn new(password: &[u8]) -> Self {
        let digest = Zeroizing::new(rivulet_tls::crypto::sha224(password));
        let mut encoded = Zeroizing::new([0; HASH_LEN]);
        hex::encode_to_slice(&digest[..], &mut encoded[..]).expect("SHA-224 takes 56 hex digits");
        Self(Arc::new(encoded))
    }

    pub(crate) fn encode(&self, command: u8, target: &Target, output: &mut [u8]) -> usize {
        output[..HASH_LEN].copy_from_slice(&self.0[..]);
        output[HASH_LEN..HEADER].copy_from_slice(&[b'\r', b'\n', command]);
        let pos = HEADER + wire::encode(wire::SOCKS, target, &mut output[HEADER..]);
        output[pos..pos + 2].copy_from_slice(b"\r\n");
        pos + 2
    }
}

const HEADER: usize = HASH_LEN + 3;

pub(crate) fn request_len(target: &Target) -> usize {
    HEADER + wire::encoded_len(target) + 2
}

/// Reserve room for framing without consuming the carrier's own framing
/// space. In the normal relay path the caller has already reserved both.
pub(crate) fn prefix(
    pool: &BufPool,
    headroom: usize,
    tailroom: usize,
    size: usize,
    data: Option<Buf>,
    write: impl FnOnce(&mut [u8]),
) -> Buf {
    let mut data = data;
    if let Some(payload) = data.as_mut()
        && payload.headroom() >= size + headroom
        && payload.tailroom() >= tailroom
        && let Some(out) = payload.prepend_zeroed(size)
    {
        write(out);
        return data.expect("payload is present");
    }
    let mut buf = pool.allocate(
        headroom,
        size + data.as_ref().map_or(0, |b| b.as_slice().len()),
        tailroom,
    );
    write(buf.append_zeroed(size).expect("reserved header"));
    if let Some(payload) = data {
        assert!(buf.append(payload.as_slice()));
    }
    buf
}

struct Request {
    password: Password,
    target: Target,
    pool: BufPool,
    headroom: usize,
    tailroom: usize,
}

impl Handshake for Request {
    fn request(&mut self, early: Option<Buf>) -> io::Result<Vec<Buf>> {
        let frame = prefix(
            &self.pool,
            self.headroom,
            self.tailroom,
            self.headroom(),
            early,
            |out| {
                self.password.encode(CONNECT, &self.target, out);
            },
        );
        Ok(vec![frame])
    }

    fn headroom(&self) -> usize {
        request_len(&self.target)
    }
}

pub(crate) fn connect(stream: Duplex, password: Password, target: Target, pool: BufPool) -> Duplex {
    let request = Request {
        password,
        target,
        pool: pool.clone(),
        headroom: stream.send.headroom(),
        tailroom: stream.send.tailroom(),
    };
    lazy::connect_without_response(stream, request, pool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::compat;
    use std::{future::poll_fn, time::Duration};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn read_first_sends_the_header_and_preserves_clean_eof() {
        let pool = BufPool::new(1 << 16);
        let (client, mut server) = tokio::io::duplex(3);
        let target = Target::Socket("192.0.2.1:443".parse().unwrap());
        let mut stream = connect(
            compat::from_tokio(client, pool.clone()),
            Password::new(b"abc"),
            target,
            pool,
        );
        let expected = b"23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7\r\n\x01\x01\xc0\x00\x02\x01\x01\xbb\r\n";
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                async {
                    let mut header = [0; 68];
                    server.read_exact(&mut header).await.unwrap();
                    assert_eq!(&header, expected);
                    server.shutdown().await.unwrap();
                },
                async {
                    assert!(
                        poll_fn(|cx| stream.recv.as_mut().poll_recv(cx))
                            .await
                            .unwrap()
                            .is_none()
                    );
                }
            );
        })
        .await
        .unwrap();
    }
}
