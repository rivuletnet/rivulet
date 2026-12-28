//! simple-obfs (`obfs-local`), the obfuscation plugin of Shadowsocks and
//! Snell, as a [`StreamLayer`] on the carrier (Shadowsocks).
//!
//! - **HTTP**: the first data goes out as the body of a fake WebSocket
//!   upgrade request (`GET` with `Upgrade: websocket` and a
//!   `Content-Length`); the server answers with an HTTP response head, and
//!   after that both directions are the raw stream.
//! - **TLS**: the first data goes out inside the session ticket extension
//!   of a fake TLS 1.2 ClientHello (with the host as SNI); later data in
//!   application data records of at most 16 KiB. The server answers with a
//!   ServerHello and a ChangeCipherSpec record, and then sends its data in
//!   records (the first one has the handshake type, as an encrypted
//!   Finished would); every record after the ChangeCipherSpec is data.
//!
//! Both use the lazy handshake ([`crate::lazy`]): the request waits for the
//! first data, at most [`crate::lazy::DELAY`]. Nothing is encrypted: the
//! layer only changes how the stream looks.
use crate::{
    carrier::{Carrier, CarrierInfo, StreamLayer},
    lazy::{self, Handshake, Response},
};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    component::BoxFuture,
    error::FlowError,
    stream::{Duplex, RecvStream},
};
use rivulet_tls::crypto::random;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
    time::{SystemTime, UNIX_EPOCH},
};

/// The obfuscation mode (`obfs=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A fake HTTP request and response in front of the stream.
    Http,
    /// A fake TLS 1.2 handshake, then TLS records.
    Tls,
}

/// simple-obfs's default `obfs-host`.
pub const DEFAULT_HOST: &str = "cloudfront.net";
/// Largest data in one TLS record.
pub const MAX_RECORD: usize = 16 * 1024;
/// Largest ClientHello, ticket included, that obfs-server accepts
/// (observed: a hello of 16 KiB plus its headers is reset).
pub const MAX_HELLO: usize = 16 * 1024;
/// A TLS record header: type, version and length.
pub const RECORD_HEADER: usize = 5;

/// simple-obfs settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Obfs {
    /// The mode.
    pub mode: Mode,
    /// `obfs-host`: the HTTP `Host` or the TLS server name.
    pub host: String,
    /// `obfs-uri`: the HTTP request path (HTTP mode only).
    pub uri: String,
}

impl Obfs {
    /// The layer for carriers to a server on `port` (HTTP mode names it in
    /// `Host` unless it is 80).
    pub fn layer(&self, port: u16, pool: BufPool) -> ObfsLayer {
        let host = match (self.mode, port) {
            (Mode::Http, 80) | (Mode::Tls, _) => self.host.clone(),
            (Mode::Http, port) => format!("{}:{port}", self.host),
        };
        ObfsLayer {
            mode: self.mode,
            host,
            uri: self.uri.clone(),
            pool,
        }
    }
}

/// The simple-obfs layer.
#[derive(Debug)]
pub struct ObfsLayer {
    mode: Mode,
    host: String,
    uri: String,
    pool: BufPool,
}

impl StreamLayer for ObfsLayer {
    fn info(&self, below: CarrierInfo) -> CarrierInfo {
        // obfs-server ends the whole connection when the client ends its
        // sending direction.
        CarrierInfo {
            half_close: false,
            ..below
        }
    }
    fn wrap<'a>(&'a self, below: Carrier) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            let Carrier {
                stream,
                alpn,
                local_addr,
                headroom,
                info,
            } = below;
            let info = self.info(info);
            let pool = self.pool.clone();
            let stream = match self.mode {
                Mode::Http => {
                    let request = HttpRequest {
                        head: http_head(&self.uri, &self.host),
                        pool: pool.clone(),
                    };
                    lazy::connect(stream, request, HttpResponse, pool)
                }
                Mode::Tls => {
                    let hello = TlsHello {
                        host: self.host.clone(),
                        pool: pool.clone(),
                    };
                    let Duplex { recv, send } =
                        lazy::connect(stream, hello, TlsServerHello, pool.clone());
                    Duplex {
                        recv: Box::pin(Records::new(recv)),
                        send,
                    }
                }
            };
            let headroom = headroom + stream.send.headroom();
            Ok(Carrier {
                stream,
                alpn,
                local_addr,
                headroom,
                info,
            })
        })
    }
}

/// Standard base64 of a 16-byte WebSocket key.
fn base64(bytes: &[u8; 16]) -> String {
    use base64ct::{Base64, Encoding};
    let mut out = [0u8; 24];
    Base64::encode(bytes, &mut out)
        .expect("24 bytes hold 16 in base64")
        .to_owned()
}

/// The request head up to the WebSocket key, which is new per request.
fn http_head(uri: &str, host: &str) -> String {
    let mut minor = [0u8; 2];
    random(&mut minor);
    format!(
        "GET {uri} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: curl/7.{}.{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n",
        minor[0] % 51,
        minor[1] % 2
    )
}

struct HttpRequest {
    head: String,
    pool: BufPool,
}

impl Handshake for HttpRequest {
    fn request(&mut self, early: Option<Buf>) -> io::Result<Vec<Buf>> {
        let mut key = [0u8; 16];
        random(&mut key);
        let body = early.as_ref().map_or(&[][..], |b| b.as_slice());
        let head = format!(
            "{}Sec-WebSocket-Key: {}\r\nContent-Length: {}\r\n\r\n",
            self.head,
            base64(&key),
            body.len()
        );
        let mut buf = self.pool.allocate(0, head.len(), 0);
        buf.append(head.as_bytes());
        let mut out = vec![buf];
        out.extend(early.filter(|b| !b.as_slice().is_empty()));
        Ok(out)
    }
}

/// The server's response head: everything up to the blank line.
struct HttpResponse;

impl Response for HttpResponse {
    fn parse(&mut self, received: &[u8]) -> io::Result<Option<usize>> {
        if received.len() >= 5 && !received.starts_with(b"HTTP/") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "simple-obfs: the server's answer is not an HTTP response",
            ));
        }
        Ok(received
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|at| at + 4))
    }
    fn limit(&self) -> usize {
        4096
    }
}

/// The cipher suites of simple-obfs's ClientHello.
const CIPHER_SUITES: [u8; 56] = [
    0xc0, 0x2c, 0xc0, 0x30, 0x00, 0x9f, 0xcc, 0xa9, 0xcc, 0xa8, 0xcc, 0xaa, 0xc0, 0x2b, 0xc0, 0x2f,
    0x00, 0x9e, 0xc0, 0x24, 0xc0, 0x28, 0x00, 0x6b, 0xc0, 0x23, 0xc0, 0x27, 0x00, 0x67, 0xc0, 0x0a,
    0xc0, 0x14, 0x00, 0x39, 0xc0, 0x09, 0xc0, 0x13, 0x00, 0x33, 0x00, 0x9d, 0x00, 0x9c, 0x00, 0x3d,
    0x00, 0x3c, 0x00, 0x35, 0x00, 0x2f, 0x00, 0xff,
];
/// The extensions after the server name in simple-obfs's ClientHello.
const OTHER_EXTENSIONS: [u8; 66] = [
    // ec_point_formats: uncompressed, ansiX962 prime and char2.
    0x00, 0x0b, 0x00, 0x04, 0x03, 0x01, 0x00, 0x02,
    // supported_groups: x25519, secp256r1, secp521r1, secp384r1.
    0x00, 0x0a, 0x00, 0x0a, 0x00, 0x08, 0x00, 0x1d, 0x00, 0x17, 0x00, 0x19, 0x00, 0x18,
    // signature_algorithms: 15 SHA-x with RSA, DSA and ECDSA pairs.
    0x00, 0x0d, 0x00, 0x20, 0x00, 0x1e, 0x06, 0x01, 0x06, 0x02, 0x06, 0x03, 0x05, 0x01, 0x05, 0x02,
    0x05, 0x03, 0x04, 0x01, 0x04, 0x02, 0x04, 0x03, 0x03, 0x01, 0x03, 0x02, 0x03, 0x03, 0x02, 0x01,
    0x02, 0x02, 0x02, 0x03, // encrypt_then_mac, extended_master_secret: empty.
    0x00, 0x16, 0x00, 0x00, 0x00, 0x17, 0x00, 0x00,
];

/// The fake ClientHello carrying `ticket` (the first data) for `host`.
pub fn client_hello(host: &str, ticket: &[u8], unix_time: u32) -> Vec<u8> {
    let host = host.as_bytes();
    let extensions = 4 + ticket.len() + 9 + host.len() + OTHER_EXTENSIONS.len();
    let body = 2 + 32 + 1 + 32 + 2 + CIPHER_SUITES.len() + 2 + 2 + extensions;
    let mut out = Vec::with_capacity(RECORD_HEADER + 4 + body);
    out.extend([0x16, 0x03, 0x01]);
    out.extend(((4 + body) as u16).to_be_bytes());
    out.extend([0x01, 0x00]);
    out.extend((body as u16).to_be_bytes());
    out.extend([0x03, 0x03]);
    out.extend(unix_time.to_be_bytes());
    let mut random_bytes = [0u8; 28 + 32];
    random(&mut random_bytes);
    out.extend(&random_bytes[..28]);
    out.push(32);
    out.extend(&random_bytes[28..]);
    out.extend((CIPHER_SUITES.len() as u16).to_be_bytes());
    out.extend(CIPHER_SUITES);
    out.extend([0x01, 0x00]);
    out.extend((extensions as u16).to_be_bytes());
    out.extend([0x00, 0x23]);
    out.extend((ticket.len() as u16).to_be_bytes());
    out.extend(ticket);
    out.extend([0x00, 0x00]);
    out.extend(((host.len() + 5) as u16).to_be_bytes());
    out.extend(((host.len() + 3) as u16).to_be_bytes());
    out.push(0);
    out.extend((host.len() as u16).to_be_bytes());
    out.extend(host);
    out.extend(OTHER_EXTENSIONS);
    out
}

struct TlsHello {
    host: String,
    pool: BufPool,
}

impl TlsHello {
    /// `data` in application data records, in one new buffer.
    fn records(&self, data: &[u8]) -> Buf {
        let count = data.len().div_ceil(MAX_RECORD).max(1);
        let mut buf = self.pool.allocate(0, data.len() + count * RECORD_HEADER, 0);
        for piece in data.chunks(MAX_RECORD) {
            buf.append(&record_header(piece.len()));
            buf.append(piece);
        }
        buf
    }
}

fn record_header(len: usize) -> [u8; RECORD_HEADER] {
    let len = (len as u16).to_be_bytes();
    [0x17, 0x03, 0x03, len[0], len[1]]
}

impl Handshake for TlsHello {
    fn request(&mut self, early: Option<Buf>) -> io::Result<Vec<Buf>> {
        let data = early.as_ref().map_or(&[][..], |b| b.as_slice());
        // obfs-server reads the whole ClientHello into one 16 KiB buffer
        // and resets the connection when it does not fit.
        let overhead = client_hello(&self.host, &[], 0).len();
        let max = MAX_HELLO.saturating_sub(overhead);
        let (ticket, rest) = data.split_at(data.len().min(max));
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as u32);
        let hello = client_hello(&self.host, ticket, now);
        let mut buf = self.pool.allocate(0, hello.len(), 0);
        buf.append(&hello);
        let mut out = vec![buf];
        if !rest.is_empty() {
            out.push(self.records(rest));
        }
        Ok(out)
    }
    fn encode(&mut self, mut data: Buf) -> io::Result<Buf> {
        let len = data.as_slice().len();
        if len <= MAX_RECORD && data.prepend(&record_header(len)) {
            return Ok(data);
        }
        Ok(self.records(data.as_slice()))
    }
    fn headroom(&self) -> usize {
        RECORD_HEADER
    }
}

/// The server's ServerHello and ChangeCipherSpec records.
struct TlsServerHello;

impl Response for TlsServerHello {
    fn parse(&mut self, received: &[u8]) -> io::Result<Option<usize>> {
        let mut at = 0;
        for want in [0x16, 0x14] {
            let Some(header) = received.get(at..at + RECORD_HEADER) else {
                return Ok(None);
            };
            if header[0] != want || header[1] != 0x03 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "simple-obfs: the server's answer is not a TLS handshake",
                ));
            }
            at += RECORD_HEADER + usize::from(u16::from_be_bytes([header[3], header[4]]));
        }
        Ok((received.len() >= at).then_some(at))
    }
}

/// The receiving direction of TLS mode: the payloads of the server's
/// records, as views of the received buffers (a record split across
/// buffers comes out in pieces, which a byte stream allows).
struct Records {
    lower: Pin<Box<dyn RecvStream>>,
    chunk: Option<Buf>,
    /// Bytes of the current record still to come.
    remaining: usize,
    /// A record header collected across buffers.
    header: Vec<u8>,
}

impl Records {
    fn new(lower: Pin<Box<dyn RecvStream>>) -> Self {
        Self {
            lower,
            chunk: None,
            remaining: 0,
            header: Vec::with_capacity(RECORD_HEADER),
        }
    }
}

impl RecvStream for Records {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        loop {
            if let Some(chunk) = this.chunk.as_mut().filter(|c| !c.as_slice().is_empty()) {
                if this.remaining > 0 {
                    let n = this.remaining.min(chunk.as_slice().len());
                    this.remaining -= n;
                    return Poll::Ready(Ok(Some(chunk.split_to(n))));
                }
                let take = (RECORD_HEADER - this.header.len()).min(chunk.as_slice().len());
                this.header.extend_from_slice(&chunk.as_slice()[..take]);
                chunk.advance(take);
                if this.header.len() == RECORD_HEADER {
                    if this.header[1] != 0x03 {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "simple-obfs: not a TLS record",
                        )));
                    }
                    this.remaining =
                        usize::from(u16::from_be_bytes([this.header[3], this.header[4]]));
                    this.header.clear();
                }
                continue;
            }
            match ready!(this.lower.as_mut().poll_recv(cx))? {
                Some(chunk) => this.chunk = Some(chunk),
                None if this.remaining == 0 && this.header.is_empty() => {
                    return Poll::Ready(Ok(None));
                }
                None => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "simple-obfs: the connection ended inside a TLS record",
                    )));
                }
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.lower.as_mut().set_alloc_hint(hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::compat::{from_tokio, into_tokio};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    #[test]
    fn client_hello_lengths_are_consistent() {
        let hello = client_hello("www.example.com", b"ticket data", 7);
        let record = usize::from(u16::from_be_bytes([hello[3], hello[4]]));
        assert_eq!(record + RECORD_HEADER, hello.len());
        let body = usize::from(u16::from_be_bytes([hello[7], hello[8]]));
        assert_eq!(body + 4, record);
        assert_eq!(&hello[11..15], &7u32.to_be_bytes());
        let ext_at = RECORD_HEADER + 4 + 2 + 32 + 1 + 32 + 2 + 56 + 2;
        let ext_len = usize::from(u16::from_be_bytes([hello[ext_at], hello[ext_at + 1]]));
        assert_eq!(ext_at + 2 + ext_len, hello.len());
        assert_eq!(&hello[ext_at + 2..ext_at + 6], &[0x00, 0x23, 0x00, 11]);
        assert_eq!(&hello[ext_at + 6..ext_at + 17], b"ticket data");
    }

    /// A server playing simple-obfs's part: answers after the request and
    /// echoes in the mode's framing.
    async fn serve(mode: Mode, mut io: tokio::io::DuplexStream) -> Vec<u8> {
        let mut got = Vec::new();
        let mut buf = vec![0; 1 << 17];
        match mode {
            Mode::Http => {
                let mut head = Vec::new();
                let at = loop {
                    let n = io.read(&mut buf).await.unwrap();
                    head.extend_from_slice(&buf[..n]);
                    if let Some(at) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let text = String::from_utf8_lossy(&head[..at]).to_string();
                assert!(
                    text.starts_with("GET /path HTTP/1.1\r\nHost: obfs.example.com:8388\r\n"),
                    "{text}"
                );
                let len: usize = text
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                while head.len() < at + len {
                    let n = io.read(&mut buf).await.unwrap();
                    head.extend_from_slice(&buf[..n]);
                }
                got.extend_from_slice(&head[at..]);
                io.write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\nfirst",
                )
                .await
                .unwrap();
                loop {
                    let n = io.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    got.extend_from_slice(&buf[..n]);
                    io.write_all(&buf[..n]).await.unwrap();
                }
            }
            Mode::Tls => {
                let mut stream = Vec::new();
                loop {
                    let n = io.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    stream.extend_from_slice(&buf[..n]);
                    if stream.len() > 9 {
                        let hello =
                            RECORD_HEADER + usize::from(u16::from_be_bytes([stream[3], stream[4]]));
                        if stream.len() >= hello {
                            break;
                        }
                    }
                }
                let ext_at = RECORD_HEADER + 4 + 2 + 32 + 1 + 32 + 2 + 56 + 2 + 2;
                let len = usize::from(u16::from_be_bytes([stream[ext_at + 2], stream[ext_at + 3]]));
                got.extend_from_slice(&stream[ext_at + 4..ext_at + 4 + len]);
                let hello = RECORD_HEADER + usize::from(u16::from_be_bytes([stream[3], stream[4]]));
                let mut rest = stream[hello..].to_vec();
                // ServerHello, ChangeCipherSpec, then data in a handshake
                // record and an application data record.
                let mut answer = vec![0x16, 0x03, 0x03, 0x00, 0x03, 1, 2, 3];
                answer.extend([0x14, 0x03, 0x03, 0x00, 0x01, 0x01]);
                answer.extend([0x16, 0x03, 0x03, 0x00, 0x02]);
                answer.extend(b"fi");
                answer.extend(record_header(3));
                answer.extend(b"rst");
                io.write_all(&answer).await.unwrap();
                loop {
                    while rest.len() >= RECORD_HEADER {
                        let n = usize::from(u16::from_be_bytes([rest[3], rest[4]]));
                        if rest.len() < RECORD_HEADER + n {
                            break;
                        }
                        assert_eq!(rest[0], 0x17);
                        let data = rest[RECORD_HEADER..RECORD_HEADER + n].to_vec();
                        rest.drain(..RECORD_HEADER + n);
                        got.extend_from_slice(&data);
                        let mut out = record_header(data.len()).to_vec();
                        out.extend(&data);
                        io.write_all(&out).await.unwrap();
                    }
                    let n = io.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    rest.extend_from_slice(&buf[..n]);
                }
            }
        }
        got
    }

    #[tokio::test]
    async fn both_modes_carry_a_stream() {
        let pool = BufPool::new(16 << 20);
        for mode in [Mode::Http, Mode::Tls] {
            let (client, server) = duplex(1 << 16);
            let server = tokio::spawn(serve(mode, server));
            let obfs = Obfs {
                mode,
                host: "obfs.example.com".into(),
                uri: "/path".into(),
            };
            let layer = obfs.layer(8388, pool.clone());
            let carrier = Carrier {
                stream: from_tokio(client, pool.clone()),
                alpn: None,
                local_addr: None,
                headroom: 0,
                info: CarrierInfo {
                    multiplexed: false,
                    half_close: true,
                },
            };
            let carrier = layer.wrap(carrier).await.unwrap();
            assert_eq!(carrier.headroom, if mode == Mode::Tls { 5 } else { 0 });
            let mut io = into_tokio(carrier.stream, pool.clone());
            let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
            io.write_all(&data[..40_000]).await.unwrap();
            io.write_all(&data[40_000..]).await.unwrap();
            io.flush().await.unwrap();
            let mut back = vec![0; 5];
            io.read_exact(&mut back).await.unwrap();
            assert_eq!(&back, b"first", "{mode:?}");
            // The server echoes everything after its own first bytes,
            // except what the request itself carried.
            io.shutdown().await.unwrap();
            let mut echoed = Vec::new();
            io.read_to_end(&mut echoed).await.unwrap();
            let got = server.await.unwrap();
            assert!(got == data, "{mode:?}: the server got {} bytes", got.len());
            let first = data.len() - echoed.len();
            assert!(echoed == data[first..], "{mode:?}");
        }
    }
}
