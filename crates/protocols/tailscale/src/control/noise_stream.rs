//! The ts2021 transport: Noise-encrypted records over the upgraded HTTP
//! connection, carrying HTTP/2 after an optional "early payload".
//!
//! Frames are a type byte, a big-endian length and the body. Records (type
//! 4) hold ChaCha20-Poly1305 ciphertext whose nonce counts big-endian in its
//! last eight bytes, unlike Noise's little-endian transport nonces. A frame is
//! at most 4096 bytes.
use rivulet_tls::crypto::{ChaCha20Poly1305, POLY1305_TAG_LEN};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub(crate) const FRAME_HEADER_LEN: usize = 3;
pub(crate) const MAX_FRAME_LEN: usize = 4096;
const MAX_PLAINTEXT: usize = MAX_FRAME_LEN - FRAME_HEADER_LEN - POLY1305_TAG_LEN;
pub(crate) const TYPE_RESPONSE: u8 = 2;
pub(crate) const TYPE_ERROR: u8 = 3;
const TYPE_RECORD: u8 = 4;
const EARLY_MAGIC: &[u8; 5] = b"\xff\xff\xffTS";
const EARLY_HEADER_LEN: usize = 9;
const MAX_EARLY_PAYLOAD: usize = 10 << 20;

struct Cipher {
    aead: ChaCha20Poly1305,
    counter: u64,
}

impl Cipher {
    fn new(key: &[u8; 32]) -> Self {
        Self {
            aead: ChaCha20Poly1305::new(key),
            counter: 0,
        }
    }
    fn nonce(&mut self) -> io::Result<[u8; 12]> {
        // The last value is reserved, as in Go's implementation.
        if self.counter == u64::MAX {
            return Err(io::Error::other("ts2021 nonce exhausted"));
        }
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter += 1;
        Ok(nonce)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Early {
    Checking,
    Skipping(usize),
    Done,
}

/// An encrypted ts2021 connection over `S`, read and written as plaintext.
pub(crate) struct NoiseStream<S> {
    io: S,
    send: Cipher,
    recv: Cipher,
    /// Ciphertext read but not yet decrypted.
    raw: Vec<u8>,
    /// Plaintext not yet returned; `plain_pos` marks the consumed part.
    plain: Vec<u8>,
    plain_pos: usize,
    /// Encrypted frames waiting to be written; `out_pos` marks the written part.
    out: Vec<u8>,
    out_pos: usize,
    early: Early,
    eof: bool,
}

impl<S> std::fmt::Debug for NoiseStream<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoiseStream").finish_non_exhaustive()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> NoiseStream<S> {
    /// Wraps `io` after the handshake. `leftover` holds bytes already read
    /// past the handshake response.
    pub(crate) fn new(io: S, send: &[u8; 32], recv: &[u8; 32], leftover: Vec<u8>) -> Self {
        Self {
            io,
            send: Cipher::new(send),
            recv: Cipher::new(recv),
            raw: leftover,
            plain: Vec::new(),
            plain_pos: 0,
            out: Vec::new(),
            out_pos: 0,
            early: Early::Checking,
            eof: false,
        }
    }

    /// Decrypts one complete frame from `raw` into `plain`, if there is one.
    fn decrypt_frame(&mut self) -> io::Result<bool> {
        let Some(header) = self.raw.get(..FRAME_HEADER_LEN) else {
            return Ok(false);
        };
        let len = usize::from(u16::from_be_bytes([header[1], header[2]]));
        if FRAME_HEADER_LEN + len > MAX_FRAME_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ts2021 frame too long",
            ));
        }
        if self.raw.len() < FRAME_HEADER_LEN + len {
            return Ok(false);
        }
        let kind = header[0];
        let body = &mut self.raw[FRAME_HEADER_LEN..FRAME_HEADER_LEN + len];
        match kind {
            TYPE_RECORD => {
                let data_len = len.checked_sub(POLY1305_TAG_LEN).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "ts2021 record too short")
                })?;
                let (data, tag) = body.split_at_mut(data_len);
                let nonce = self.recv.nonce()?;
                self.recv
                    .aead
                    .open_in_place(&nonce, data, (&*tag).try_into().expect("tag"), &[])
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidData, "ts2021 record forged")
                    })?;
                if self.plain_pos == self.plain.len() {
                    self.plain.clear();
                    self.plain_pos = 0;
                }
                self.plain.extend_from_slice(data);
            }
            TYPE_ERROR => {
                let message = String::from_utf8_lossy(body).into_owned();
                return Err(io::Error::other(format!("control server error: {message}")));
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected ts2021 frame type {other}"),
                ));
            }
        }
        self.raw.drain(..FRAME_HEADER_LEN + len);
        Ok(true)
    }

    /// Makes plaintext available, reading more frames as needed. Returns
    /// false at end of stream.
    fn poll_fill(&mut self, cx: &mut Context<'_>, want: usize) -> Poll<io::Result<bool>> {
        while self.plain.len() - self.plain_pos < want {
            if self.decrypt_frame()? {
                continue;
            }
            if self.eof {
                return Poll::Ready(Ok(self.plain.len() > self.plain_pos));
            }
            let mut chunk = [0u8; 8192];
            let mut buf = ReadBuf::new(&mut chunk);
            ready!(Pin::new(&mut self.io).poll_read(cx, &mut buf))?;
            if buf.filled().is_empty() {
                if !self.raw.is_empty() {
                    return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                }
                self.eof = true;
            }
            self.raw.extend_from_slice(buf.filled());
        }
        Poll::Ready(Ok(true))
    }

    fn poll_flush_out(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.out_pos < self.out.len() {
            let n = ready!(Pin::new(&mut self.io).poll_write(cx, &self.out[self.out_pos..]))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.out_pos += n;
        }
        self.out.clear();
        self.out_pos = 0;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for NoiseStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        dst: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            match this.early {
                Early::Checking => {
                    ready!(this.poll_fill(cx, EARLY_HEADER_LEN))?;
                    let available = &this.plain[this.plain_pos..];
                    if available.len() >= EARLY_HEADER_LEN && available[..5] == EARLY_MAGIC[..] {
                        let len = u32::from_be_bytes(available[5..9].try_into().expect("4 bytes"));
                        let len = usize::try_from(len).unwrap_or(usize::MAX);
                        if len > MAX_EARLY_PAYLOAD {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "ts2021 early payload too long",
                            )));
                        }
                        this.plain_pos += EARLY_HEADER_LEN;
                        this.early = Early::Skipping(len);
                    } else {
                        this.early = Early::Done;
                    }
                }
                Early::Skipping(0) => this.early = Early::Done,
                Early::Skipping(left) => {
                    if !ready!(this.poll_fill(cx, 1))? {
                        return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                    }
                    let n = left.min(this.plain.len() - this.plain_pos);
                    this.plain_pos += n;
                    this.early = Early::Skipping(left - n);
                }
                Early::Done => {
                    if dst.remaining() == 0 || !ready!(this.poll_fill(cx, 1))? {
                        return Poll::Ready(Ok(()));
                    }
                    let available = &this.plain[this.plain_pos..];
                    let n = available.len().min(dst.remaining());
                    dst.put_slice(&available[..n]);
                    this.plain_pos += n;
                    return Poll::Ready(Ok(()));
                }
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for NoiseStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        // Keep at most one batch of frames queued.
        if this.out.len() >= 4 * MAX_FRAME_LEN {
            ready!(this.poll_flush_out(cx))?;
        }
        let mut taken = 0;
        while taken < data.len() && this.out.len() < 4 * MAX_FRAME_LEN {
            let chunk = &data[taken..data.len().min(taken + MAX_PLAINTEXT)];
            let start = this.out.len();
            let len = u16::try_from(chunk.len() + POLY1305_TAG_LEN).expect("frame fits");
            this.out.push(TYPE_RECORD);
            this.out.extend_from_slice(&len.to_be_bytes());
            this.out.extend_from_slice(chunk);
            let nonce = this.send.nonce()?;
            let body = start + FRAME_HEADER_LEN;
            let tag = this
                .send
                .aead
                .seal_in_place(&nonce, &mut this.out[body..], &[]);
            this.out.extend_from_slice(&tag);
            taken += chunk.len();
        }
        Poll::Ready(Ok(taken))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_flush_out(cx))?;
        Pin::new(&mut this.io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_flush_out(cx))?;
        Pin::new(&mut this.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    async fn feed(data: &[u8]) -> tokio::io::DuplexStream {
        let (mut server, client) = duplex(4096);
        server.write_all(data).await.unwrap();
        client
    }

    fn record(cipher: &mut Cipher, plaintext: &[u8]) -> Vec<u8> {
        let mut frame = vec![TYPE_RECORD];
        frame.extend_from_slice(&((plaintext.len() + 16) as u16).to_be_bytes());
        let mut data = plaintext.to_vec();
        let nonce = cipher.nonce().unwrap();
        let tag = cipher.aead.seal_in_place(&nonce, &mut data, &[]);
        frame.extend_from_slice(&data);
        frame.extend_from_slice(&tag);
        frame
    }

    #[tokio::test]
    async fn round_trip_large_writes() {
        let (a, b) = duplex(1 << 16);
        let (ka, kb) = ([1; 32], [2; 32]);
        let mut left = NoiseStream::new(a, &ka, &kb, Vec::new());
        let mut right = NoiseStream::new(b, &kb, &ka, Vec::new());
        // Starts with neither the early magic nor anything special.
        let payload: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let sent = payload.clone();
        let writer = tokio::spawn(async move {
            left.write_all(&sent).await.unwrap();
            left.flush().await.unwrap();
            left
        });
        let mut got = vec![0; payload.len()];
        right.read_exact(&mut got).await.unwrap();
        assert_eq!(got, payload);
        drop(writer.await.unwrap());
        assert_eq!(right.read(&mut [0; 8]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn skips_early_payload_and_checks_frames() {
        let key = [7; 32];
        let mut cipher = Cipher::new(&key);
        let mut wire = Vec::new();
        let early = br#"{"NodeKeyChallenge":"chalpub:00"}"#;
        let mut first = EARLY_MAGIC.to_vec();
        first.extend_from_slice(&(early.len() as u32).to_be_bytes());
        first.extend_from_slice(&early[..10]);
        wire.extend(record(&mut cipher, &first));
        let mut rest = early[10..].to_vec();
        rest.extend_from_slice(b"h2 bytes");
        wire.extend(record(&mut cipher, &rest));
        // The first frame arrives as leftover from the HTTP response.
        let (leftover, tail) = wire.split_at(20);
        let (mut server, client) = duplex(4096);
        server.write_all(tail).await.unwrap();
        drop(server);
        let mut stream = NoiseStream::new(client, &[0; 32], &key, leftover.to_vec());
        let mut out = Vec::new();
        stream.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"h2 bytes");

        // A forged record and an error frame both fail the read.
        let mut cipher = Cipher::new(&key);
        let mut forged = record(&mut cipher, b"hello world");
        forged[5] ^= 1;
        let mut stream = NoiseStream::new(feed(&forged).await, &[0; 32], &key, Vec::new());
        let error = stream.read(&mut [0; 4]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let error_frame = [TYPE_ERROR, 0, 4, b'n', b'o', b'p', b'e'];
        let mut stream = NoiseStream::new(feed(&error_frame).await, &[0; 32], &key, Vec::new());
        let error = stream.read(&mut [0; 4]).await.unwrap_err();
        assert!(error.to_string().contains("nope"), "{error}");
    }
}
