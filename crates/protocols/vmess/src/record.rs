//! VMess body records over the authenticated header exchange. One record
//! is one native UDP datagram. TCP callers can supply larger chunks.
use crate::settings::{Options, Security};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use rivulet_tls::crypto::{Aes128Gcm, ChaCha20Poly1305, Shake128, md5, random};
use rivulet_transport::framer::{Framer, Measure};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll, ready},
};
use zeroize::Zeroizing;

const PREFIX: usize = 2;
const TAG: usize = 16;
const MAX_LENGTH: usize = 1 << 14;
const MAX_PADDING: usize = 63;
pub(crate) const MAX_PAYLOAD: usize = MAX_LENGTH - PREFIX - TAG - MAX_PADDING;

enum Cipher {
    Aes(Aes128Gcm),
    ChaCha(ChaCha20Poly1305),
    Plain,
}

#[derive(Clone, Copy)]
struct Mask {
    xor: u16,
    padding: usize,
}

pub(crate) struct Codec {
    cipher: Cipher,
    nonce: [u8; 12],
    counter: u16,
    spread: Option<Shake128>,
    padding: bool,
}

impl Codec {
    pub fn new(options: Options, key: &[u8; 16], iv: &[u8; 16]) -> Self {
        let cipher = match options.security {
            Security::Aes => Cipher::Aes(Aes128Gcm::new(key).expect("AES-128 key")),
            Security::ChaCha => {
                let mut expanded = Zeroizing::new([0; 32]);
                expanded[..16].copy_from_slice(&md5(&[key]));
                let second = Zeroizing::new(md5(&[&expanded[..16]]));
                expanded[16..].copy_from_slice(&second[..]);
                Cipher::ChaCha(ChaCha20Poly1305::new(&expanded))
            }
            Security::Plain | Security::Raw => Cipher::Plain,
        };
        Self {
            spread: (!matches!(cipher, Cipher::Plain)).then(|| Shake128::new(iv)),
            cipher,
            nonce: *iv.first_chunk().expect("96-bit nonce"),
            counter: 0,
            padding: options.padding,
        }
    }

    fn tag_len(&self) -> usize {
        if matches!(self.cipher, Cipher::Plain) {
            0
        } else {
            TAG
        }
    }

    fn tailroom(&self) -> usize {
        self.tag_len() + if self.padding { MAX_PADDING } else { 0 }
    }

    // V2Fly peers draw the padding length *before* the length mask.
    // The receiver keeps a mask until the last fragment of a frame.
    fn mask(&mut self) -> Mask {
        let mut padding = [0; 2];
        let mut xor = [0; 2];
        if let Some(spread) = &mut self.spread {
            if self.padding {
                spread.read(&mut padding);
            }
            spread.read(&mut xor);
        }
        Mask {
            xor: u16::from_be_bytes(xor),
            padding: usize::from(u16::from_be_bytes(padding)) & MAX_PADDING,
        }
    }

    // Peers keep the key and start again at 0 after 65,536 records, which
    // weakens the encryption: the protocol has no way to change the key.
    fn advance_nonce(&mut self) {
        self.nonce[..2].copy_from_slice(&self.counter.to_be_bytes());
        self.counter = self.counter.wrapping_add(1);
    }

    /// The caller reserved space for the size, tag and random padding.
    fn seal(&mut self, buf: &mut Buf, start: usize) -> io::Result<()> {
        self.advance_nonce();
        let mask = self.mask();
        let body = &mut buf.as_mut_slice()[start..];
        let size = body.len() - PREFIX + self.tag_len() + mask.padding;
        body[..PREFIX].copy_from_slice(&((size as u16) ^ mask.xor).to_be_bytes());
        let data = &mut body[PREFIX..];
        let tag = match &mut self.cipher {
            Cipher::Aes(cipher) => {
                let mut tag = [0; TAG];
                cipher
                    .seal_in_place(&self.nonce, data, &mut tag, &[])
                    .map_err(io::Error::other)?;
                tag
            }
            Cipher::ChaCha(cipher) => cipher.seal_in_place(&self.nonce, data, &[]),
            Cipher::Plain => return Ok(()),
        };
        buf.append(&tag);
        if mask.padding != 0 {
            random(buf.append_zeroed(mask.padding).expect("reserved padding"));
        }
        Ok(())
    }

    fn encode(
        &mut self,
        pool: &BufPool,
        mut data: Buf,
        head: usize,
        tail: usize,
    ) -> io::Result<Buf> {
        let bytes = data.as_slice().len();
        if bytes <= MAX_PAYLOAD
            && data.headroom() >= head + PREFIX
            && data.tailroom() >= tail + self.tailroom()
        {
            data.prepend_zeroed(PREFIX).expect("prefix space");
            self.seal(&mut data, 0)?;
            return Ok(data);
        }
        let frames = bytes.div_ceil(MAX_PAYLOAD);
        let mut encoded = pool.allocate(head, bytes + frames * (PREFIX + self.tailroom()), tail);
        for part in data.as_slice().chunks(MAX_PAYLOAD) {
            let start = encoded.as_slice().len();
            encoded.append(&[0; PREFIX]);
            encoded.append(part);
            self.seal(&mut encoded, start)?;
        }
        Ok(encoded)
    }

    fn open(&mut self, mut buf: Buf, mask: Mask) -> io::Result<Buf> {
        self.advance_nonce();
        let n = buf
            .as_slice()
            .len()
            .checked_sub(mask.padding + self.tag_len())
            .ok_or_else(|| invalid("short VMess record"))?;
        let (data, trailer) = buf.as_mut_slice().split_at_mut(n);
        match &mut self.cipher {
            Cipher::Aes(cipher) => cipher.open_in_place(&self.nonce, data, &trailer[..TAG], &[]),
            Cipher::ChaCha(cipher) => cipher.open_in_place(
                &self.nonce,
                data,
                trailer.first_chunk().expect("checked tag"),
                &[],
            ),
            Cipher::Plain => Ok(()),
        }
        .map_err(|_| invalid("VMess record authentication failed"))?;
        buf.truncate(n);
        Ok(buf)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn wrap(lower: Duplex, tx: Codec, mut rx: Codec, pool: BufPool) -> Duplex {
    Duplex {
        recv: Box::pin(Reader {
            framer: Framer::new(lower.recv, pool.clone()),
            mask: rx.mask(),
            codec: rx,
            done: false,
            failure: None,
        }),
        send: Box::pin(Writer {
            head: lower.send.headroom(),
            tail: lower.send.tailroom(),
            lower: lower.send,
            pool,
            codec: tx,
            closing: false,
        }),
    }
}

struct Reader {
    framer: Framer,
    mask: Mask,
    codec: Codec,
    done: bool,
    failure: Option<io::ErrorKind>,
}

fn measure(bytes: &[u8], mask: Mask, limit: usize) -> io::Result<Measure<()>> {
    let Some(&length) = bytes.first_chunk() else {
        return Ok(Measure::Need(PREFIX));
    };
    let size = usize::from(u16::from_be_bytes(length) ^ mask.xor);
    if size > limit {
        return Err(invalid("oversized VMess record"));
    }
    Ok(Measure::Frame {
        header: (),
        header_len: PREFIX,
        total: PREFIX + size,
    })
}

impl Reader {
    fn read(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let mask = self.mask;
        // sing-box emits plaintext chunks larger than the AEAD record limit.
        let limit = if self.codec.tag_len() == 0 {
            u16::MAX as usize
        } else {
            MAX_LENGTH
        };
        let frame = ready!(
            self.framer
                .poll_frame(cx, |bytes| measure(bytes, mask, limit))
        )?;
        if let Some((_, record)) = frame {
            let data = self.codec.open(record, mask)?;
            if !data.as_slice().is_empty() {
                self.mask = self.codec.mask();
                return Poll::Ready(Ok(Some(data)));
            }
        }
        self.done = true;
        Poll::Ready(Ok(None))
    }
}

impl RecvStream for Reader {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        if let Some(error) = self.failure {
            return Poll::Ready(Err(error.into()));
        }
        if self.done {
            return Poll::Ready(Ok(None));
        }
        let outcome = self.read(cx);
        if let Poll::Ready(Err(error)) = &outcome {
            self.failure = Some(error.kind());
        }
        outcome
    }

    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.framer.set_alloc_hint(hint);
    }
}

struct Writer {
    lower: Pin<Box<dyn SendStream>>,
    pool: BufPool,
    codec: Codec,
    head: usize,
    tail: usize,
    closing: bool,
}

impl SendStream for Writer {
    fn headroom(&self) -> usize {
        self.head + PREFIX
    }
    fn tailroom(&self) -> usize {
        self.tail + self.codec.tailroom()
    }

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closing {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.lower.as_mut().poll_ready(cx)
    }

    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let this = self.get_mut();
        if this.closing {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if buf.as_slice().is_empty() {
            return Ok(());
        }
        let encoded = this.codec.encode(&this.pool, buf, this.head, this.tail)?;
        this.lower.as_mut().start_send(encoded)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.lower.as_mut().poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.closing {
            ready!(self.lower.as_mut().poll_ready(cx))?;
            let mut end = self.pool.allocate(self.head, PREFIX, self.tailroom());
            end.append(&[0; PREFIX]);
            self.codec.seal(&mut end, 0)?;
            self.lower.as_mut().start_send(end)?;
            self.closing = true;
        }
        self.lower.as_mut().poll_close(cx)
    }

    fn local_addr(&self) -> Option<SocketAddr> {
        self.lower.local_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::compat;
    use std::future::poll_fn;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn codec(security: Security) -> Codec {
        Codec::new(
            Options {
                security,
                padding: true,
            },
            &[0x5a; 16],
            &[0xc3; 16],
        )
    }

    #[tokio::test]
    async fn multiple_records_across_fragmented_reads_and_half_close() {
        for cipher in [Security::Aes, Security::ChaCha] {
            let pool = BufPool::new(1 << 20);
            let (client, server) = tokio::io::duplex(137);
            let tunnel = |stream| {
                wrap(
                    compat::from_tokio(stream, pool.clone()),
                    codec(cipher),
                    codec(cipher),
                    pool.clone(),
                )
            };
            let mut a = tunnel(client);
            let mut b = compat::into_tokio(tunnel(server), pool.clone());
            let bytes: Vec<_> = (0..MAX_PAYLOAD * 2 + 1).map(|n| n as u8).collect();
            let mut payload = pool.allocate(0, bytes.len(), 0);
            payload.append(&bytes);
            tokio::join!(
                async {
                    poll_fn(|cx| a.send.as_mut().poll_ready(cx)).await.unwrap();
                    a.send.as_mut().start_send(payload).unwrap();
                    poll_fn(|cx| a.send.as_mut().poll_close(cx)).await.unwrap();
                    let got = poll_fn(|cx| a.recv.as_mut().poll_recv(cx))
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(got.as_slice(), b"ok");
                },
                async {
                    let mut got = Vec::new();
                    b.read_to_end(&mut got).await.unwrap();
                    assert_eq!(got, bytes);
                    b.write_all(b"ok").await.unwrap();
                    b.flush().await.unwrap();
                }
            );
        }
    }

    #[test]
    fn rejects_corruption() {
        let mut tx = codec(Security::Aes);
        let mut rx = codec(Security::Aes);
        let pool = BufPool::new(1 << 16);
        for corrupt in [false, true] {
            let mut wire = record(&mut tx, &pool);
            if corrupt {
                wire.as_mut_slice()[0] ^= 1;
            }
            let mask = rx.mask();
            let result = rx.open(wire, mask);
            if corrupt {
                assert_eq!(result.err().unwrap().kind(), io::ErrorKind::InvalidData);
            } else {
                assert_eq!(result.unwrap().as_slice(), b"test");
            }
        }
    }

    fn record(tx: &mut Codec, pool: &BufPool) -> Buf {
        let mut packet = pool.allocate(PREFIX, 4, tx.tailroom());
        packet.append(b"test");
        let mut wire = tx.encode(pool, packet, 0, 0).unwrap();
        wire.advance(PREFIX);
        wire
    }

    #[test]
    fn records_go_on_past_the_counter() {
        for security in [Security::Aes, Security::ChaCha] {
            let mut tx = codec(security);
            let mut rx = codec(security);
            let pool = BufPool::new(1 << 16);
            for n in 0..(1 << 16) + 2 {
                let wire = record(&mut tx, &pool);
                assert_eq!(tx.nonce[..2], (n as u16).to_be_bytes());
                let mask = rx.mask();
                assert_eq!(rx.open(wire, mask).unwrap().as_slice(), b"test");
            }
        }
    }
}
