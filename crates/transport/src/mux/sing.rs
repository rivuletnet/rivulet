//! sing-box's layer around the multiplexing protocols: the session preface,
//! the padding of the first writes, each stream's request and status, and UDP
//! packets inside streams.
//!
//! - **Preface** (client, once): version, protocol; version 1 adds a
//!   padding flag, and with padding a 2-byte big-endian length and that
//!   many filler bytes. Version 1 is used only with padding.
//! - **Padding**: after the preface, the first 16 writes in each direction
//!   are records of data length (2 bytes), padding length (2 bytes,
//!   256–767), data and padding. Later writes are bare.
//! - **Stream request** (client, before its first data): 2-byte big-endian
//!   flags (bit 0 UDP, bit 1 an address on every packet) and the target as
//!   a SOCKS address. **Status** (server, before its first data): `0`, or
//!   `1` with a uvarint-length error message.
//! - **UDP**: packets are a 2-byte length and the data, with the peer's
//!   SOCKS address in front when every packet carries one.
use crate::{
    framer::{Framer, Measure},
    lazy,
    pool::UdpAddressing,
};
use rivulet_core::{
    addr::{
        Target,
        wire::{self, DecodeError, SOCKS},
    },
    buf::{AllocHint, Buf, BufPool},
    datagram::{Datagram, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    future::poll_fn,
    io,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll, ready},
};

/// The protocol numbers of the preface.
pub(crate) const SMUX: u8 = 0;
pub(crate) const YAMUX: u8 = 1;
pub(crate) const H2MUX: u8 = 2;

/// Writes (and records read) wrapped in padding in each direction.
const PADDED: u8 = 16;
const RECORD_HEADER: usize = 4;
/// The longest record payload: its length has 16 bits.
const MAX_RECORD: usize = 65535;

const FLAG_UDP: u16 = 1;
const FLAG_ADDR: u16 = 2;
const STATUS_OK: u8 = 0;
const STATUS_ERROR: u8 = 1;
/// The longest error message read from a status.
const MAX_MESSAGE: usize = 4096;
/// The longest UDP packet: its length has 16 bits.
pub(crate) const MAX_PACKET: usize = 65535;
/// Header space a UDP packet needs: the peer's address and the length.
pub(crate) const PACKET_HEADER: usize = wire::MAX_LEN + 2;

/// A random padding length, 256–767 bytes, as sing-box picks.
fn padding_len() -> usize {
    256 + (rivulet_tls::crypto::random_u64() % 512) as usize
}

/// The client's session preface.
pub(crate) fn preface(protocol: u8, padding: bool) -> Vec<u8> {
    if !padding {
        return vec![0, protocol];
    }
    let n = padding_len();
    let mut out = vec![1, protocol, 1];
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.resize(5 + n, 0);
    out
}

/// A preface the server read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Preface {
    pub(crate) protocol: u8,
    pub(crate) padding: bool,
}

/// Reads the client's preface, returning it and the bytes read past it.
pub(crate) async fn read_preface(
    recv: &mut Pin<Box<dyn RecvStream>>,
) -> io::Result<(Preface, Option<Buf>)> {
    let mut seen = Vec::new();
    let mut chunk: Option<Buf> = None;
    loop {
        // Parse from the bytes seen so far.
        let parsed = match seen.as_slice() {
            [version, ..] if *version > 1 => {
                return Err(invalid(format!("unsupported multiplex version {version}")));
            }
            [0, protocol, ..] => Some((
                Preface {
                    protocol: *protocol,
                    padding: false,
                },
                2,
            )),
            [1, _, flag, ..] if *flag > 1 => return Err(invalid("invalid padding flag")),
            [1, protocol, 0, ..] => Some((
                Preface {
                    protocol: *protocol,
                    padding: false,
                },
                3,
            )),
            [1, protocol, 1, hi, lo, ..] => {
                let n = 5 + usize::from(u16::from_be_bytes([*hi, *lo]));
                (seen.len() >= n).then_some((
                    Preface {
                        protocol: *protocol,
                        padding: true,
                    },
                    n,
                ))
            }
            _ => None,
        };
        if let Some((preface, n)) = parsed {
            // `seen` holds whole chunks; give back what follows the preface.
            let mut rest = chunk.take();
            let extra = seen.len() - n;
            let leftover = match &mut rest {
                Some(last) if extra > 0 => {
                    let len = last.as_slice().len();
                    last.advance(len - extra);
                    rest
                }
                _ => None,
            };
            return Ok((preface, leftover));
        }
        let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        seen.extend_from_slice(buf.as_slice());
        chunk = Some(buf);
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// `buf` with `bytes` in front: in its headroom, or copied.
fn prepend(pool: &BufPool, mut buf: Buf, bytes: &[u8], headroom: usize, tailroom: usize) -> Buf {
    if bytes.is_empty() || buf.prepend(bytes) {
        return buf;
    }
    let mut copy = pool.allocate(headroom, bytes.len() + buf.as_slice().len(), tailroom);
    copy.append(bytes);
    copy.append(buf.as_slice());
    copy
}

/// Wraps the session's stream in the preface (`preface`, sent with the
/// first write) and, with `padding`, the padded records. `leftover` holds
/// bytes already read past the preface.
pub(crate) fn framing(
    lower: Duplex,
    preface: Option<Vec<u8>>,
    padding: bool,
    leftover: Option<Buf>,
    pool: BufPool,
) -> Duplex {
    let recv: Pin<Box<dyn RecvStream>> = if padding {
        Box::pin(PaddedRecv {
            inner: lower.recv,
            leftover,
            records: PADDED,
            header: [0; RECORD_HEADER],
            have: 0,
            data: 0,
            padding: 0,
        })
    } else if leftover.is_some() {
        Box::pin(Prepended {
            first: leftover,
            inner: lower.recv,
        })
    } else {
        lower.recv
    };
    let send: Pin<Box<dyn SendStream>> = if padding || preface.is_some() {
        Box::pin(FramedSend {
            inner: lower.send,
            preface,
            padded: if padding { PADDED } else { 0 },
            pool,
        })
    } else {
        lower.send
    };
    Duplex { recv, send }
}

struct FramedSend {
    inner: Pin<Box<dyn SendStream>>,
    preface: Option<Vec<u8>>,
    /// Writes still to pad.
    padded: u8,
    pool: BufPool,
}

impl FramedSend {
    /// The chunk as padded records; the padding stops after 16 records.
    fn records(&mut self, buf: Buf) -> Buf {
        let data = buf.as_slice();
        let mut pieces = data.chunks(MAX_RECORD).map(|p| {
            let pad = if self.padded > 0 {
                self.padded -= 1;
                Some(padding_len())
            } else {
                None
            };
            (p, pad)
        });
        let first = pieces.next();
        let rest: Vec<_> = pieces.collect();
        let total: usize = first
            .iter()
            .chain(rest.iter())
            .map(|(p, pad)| p.len() + pad.map_or(0, |n| RECORD_HEADER + n))
            .sum();
        let mut out = self.pool.allocate(
            self.inner.headroom() + self.preface.as_ref().map_or(0, Vec::len),
            total,
            self.inner.tailroom(),
        );
        for (piece, pad) in first.into_iter().chain(rest) {
            match pad {
                Some(n) => {
                    out.append(&(piece.len() as u16).to_be_bytes());
                    out.append(&(n as u16).to_be_bytes());
                    out.append(piece);
                    out.append_zeroed(n);
                }
                None => {
                    out.append(piece);
                }
            }
        }
        out
    }
}

impl SendStream for FramedSend {
    fn headroom(&self) -> usize {
        self.inner.headroom() + RECORD_HEADER
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let this = &mut *self;
        let mut out = if this.padded > 0 {
            this.records(buf)
        } else {
            buf
        };
        if let Some(preface) = this.preface.take() {
            out = prepend(
                &this.pool,
                out,
                &preface,
                this.inner.headroom(),
                this.inner.tailroom(),
            );
        }
        this.inner.as_mut().start_send(out)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_close(cx)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.local_addr()
    }
}

/// The first 16 records of the peer, unwrapped.
struct PaddedRecv {
    inner: Pin<Box<dyn RecvStream>>,
    leftover: Option<Buf>,
    /// Records still to read.
    records: u8,
    header: [u8; RECORD_HEADER],
    have: usize,
    /// Data and padding left in the current record.
    data: usize,
    padding: usize,
}

impl RecvStream for PaddedRecv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        loop {
            let mut buf = match this.leftover.take() {
                Some(buf) => buf,
                None => match ready!(this.inner.as_mut().poll_recv(cx))? {
                    Some(buf) => buf,
                    None if this.data == 0 && this.padding == 0 && this.have == 0 => {
                        return Poll::Ready(Ok(None));
                    }
                    None => return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into())),
                },
            };
            loop {
                let len = buf.as_slice().len();
                if len == 0 {
                    break;
                }
                if this.data > 0 {
                    if this.data >= len {
                        this.data -= len;
                        return Poll::Ready(Ok(Some(buf)));
                    }
                    let piece = buf.split_to(this.data);
                    this.data = 0;
                    this.leftover = Some(buf);
                    return Poll::Ready(Ok(Some(piece)));
                }
                if this.padding > 0 {
                    let n = this.padding.min(len);
                    buf.advance(n);
                    this.padding -= n;
                    continue;
                }
                if this.records == 0 {
                    return Poll::Ready(Ok(Some(buf)));
                }
                let n = (RECORD_HEADER - this.have).min(len);
                this.header[this.have..this.have + n].copy_from_slice(&buf.as_slice()[..n]);
                this.have += n;
                buf.advance(n);
                if this.have == RECORD_HEADER {
                    this.have = 0;
                    this.records -= 1;
                    let h = this.header;
                    this.data = usize::from(u16::from_be_bytes([h[0], h[1]]));
                    this.padding = usize::from(u16::from_be_bytes([h[2], h[3]]));
                }
            }
        }
    }
}

/// A receive half with bytes already read in front.
struct Prepended {
    first: Option<Buf>,
    inner: Pin<Box<dyn RecvStream>>,
}

impl RecvStream for Prepended {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        if let Some(buf) = self.first.take() {
            return Poll::Ready(Ok(Some(buf)));
        }
        self.inner.as_mut().poll_recv(cx)
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.inner.as_mut().set_alloc_hint(hint);
    }
}

pub(crate) fn prepended(
    first: Option<Buf>,
    inner: Pin<Box<dyn RecvStream>>,
) -> Pin<Box<dyn RecvStream>> {
    match first {
        Some(first) => Box::pin(Prepended {
            first: Some(first),
            inner,
        }),
        None => inner,
    }
}

/// What a stream carries, from its request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamRequest {
    /// The destination.
    pub target: Target,
    /// `None` for TCP; for UDP, how packets are addressed.
    pub udp: Option<UdpAddressing>,
}

/// The stream request in front of a client stream's first data.
pub(crate) fn stream_request(target: &Target, udp: Option<UdpAddressing>) -> Vec<u8> {
    let flags = match udp {
        None => 0,
        Some(UdpAddressing::Connected) => FLAG_UDP,
        Some(UdpAddressing::PerPacket) => FLAG_UDP | FLAG_ADDR,
    };
    let mut out = flags.to_be_bytes().to_vec();
    wire::encode_to_vec(SOCKS, target, &mut out);
    out
}

/// Reads a stream request, returning it and the bytes read past it.
pub(crate) async fn read_request(
    recv: &mut Pin<Box<dyn RecvStream>>,
) -> io::Result<(StreamRequest, Option<Buf>)> {
    let mut seen = Vec::new();
    let mut last: Option<Buf> = None;
    loop {
        if seen.len() >= 2 {
            match wire::decode(SOCKS, &seen[2..]) {
                Ok((target, n)) => {
                    let flags = u16::from_be_bytes([seen[0], seen[1]]);
                    let udp = (flags & FLAG_UDP != 0).then_some(if flags & FLAG_ADDR != 0 {
                        UdpAddressing::PerPacket
                    } else {
                        UdpAddressing::Connected
                    });
                    // The request was incomplete before the last chunk,
                    // so what follows it is all in that chunk.
                    let extra = seen.len() - (2 + n);
                    let leftover = last.filter(|_| extra > 0).map(|mut buf| {
                        let len = buf.as_slice().len();
                        buf.advance(len - extra);
                        buf
                    });
                    return Ok((StreamRequest { target, udp }, leftover));
                }
                Err(DecodeError::Incomplete(_)) => {}
                Err(_) => return Err(invalid("invalid stream request address")),
            }
        }
        let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        seen.extend_from_slice(buf.as_slice());
        last = Some(buf);
    }
}

/// The client's receive half: reads the server's status before the data.
pub(crate) struct StatusRecv {
    inner: Pin<Box<dyn RecvStream>>,
    state: Status,
}

enum Status {
    Waiting,
    /// Reading the error message; the bytes after the status byte.
    Error(Vec<u8>),
    Failed(io::ErrorKind, String),
    Done,
}

impl StatusRecv {
    pub(crate) fn new(inner: Pin<Box<dyn RecvStream>>) -> Self {
        Self {
            inner,
            state: Status::Waiting,
        }
    }

    /// The server's reply that it could not open the stream to the target.
    fn refused(message: &[u8]) -> io::Error {
        let message = String::from_utf8_lossy(message);
        lazy::rejection(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            FlowError::new(
                FlowErrorKind::Refused,
                format!("the multiplex server refused the stream: {message}"),
            )
            .with_destination_reply(),
        ))
    }
}

/// Decodes a uvarint from the start of `input`: the value and its length.
fn uvarint(input: &[u8]) -> Option<io::Result<(u64, usize)>> {
    let mut value = 0u64;
    for (i, &b) in input.iter().enumerate().take(10) {
        value |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Some(Ok((value, i + 1)));
        }
    }
    if input.len() >= 10 {
        return Some(Err(invalid("invalid uvarint")));
    }
    None
}

impl RecvStream for StatusRecv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        loop {
            match &mut this.state {
                Status::Done => return this.inner.as_mut().poll_recv(cx),
                Status::Failed(kind, message) => {
                    return Poll::Ready(Err(lazy::rejection(io::Error::new(
                        *kind,
                        message.clone(),
                    ))));
                }
                _ => {}
            }
            let Some(mut buf) = ready!(this.inner.as_mut().poll_recv(cx))? else {
                if matches!(this.state, Status::Waiting) {
                    // sing-box reads the end before a status as the end.
                    this.state = Status::Done;
                    return Poll::Ready(Ok(None));
                }
                return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
            };
            if let Status::Waiting = this.state {
                match buf.as_slice()[0] {
                    STATUS_OK => {
                        buf.advance(1);
                        this.state = Status::Done;
                        if buf.as_slice().is_empty() {
                            continue;
                        }
                        return Poll::Ready(Ok(Some(buf)));
                    }
                    STATUS_ERROR => {
                        buf.advance(1);
                        this.state = Status::Error(Vec::new());
                    }
                    status => {
                        let error = invalid(format!("unknown multiplex stream status {status}"));
                        this.state = Status::Failed(error.kind(), error.to_string());
                        return Poll::Ready(Err(error));
                    }
                }
            }
            let Status::Error(message) = &mut this.state else {
                unreachable!("waiting or reading the error");
            };
            message.extend_from_slice(buf.as_slice());
            match uvarint(message) {
                None => {}
                Some(Err(e)) => {
                    this.state = Status::Failed(e.kind(), e.to_string());
                    return Poll::Ready(Err(e));
                }
                Some(Ok((len, n))) => {
                    let len = (len as usize).min(MAX_MESSAGE);
                    if message.len() >= n + len || message.len() >= n + MAX_MESSAGE {
                        let error = Self::refused(&message[n..(n + len).min(message.len())]);
                        this.state = Status::Failed(error.kind(), error.to_string());
                        return Poll::Ready(Err(error));
                    }
                }
            }
        }
    }
}

/// The server's sending half: its status goes in front of the first data,
/// or alone when the stream closes first.
pub(crate) struct StatusSend {
    inner: Pin<Box<dyn SendStream>>,
    status: Option<Vec<u8>>,
    pool: BufPool,
}

impl StatusSend {
    pub(crate) fn ok(inner: Pin<Box<dyn SendStream>>, pool: BufPool) -> Self {
        Self {
            inner,
            status: Some(vec![STATUS_OK]),
            pool,
        }
    }

    pub(crate) fn error(inner: Pin<Box<dyn SendStream>>, message: &str, pool: BufPool) -> Self {
        let mut status = vec![STATUS_ERROR];
        let mut n = message.len() as u64;
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                status.push(b);
                break;
            }
            status.push(b | 0x80);
        }
        status.extend_from_slice(message.as_bytes());
        Self {
            inner,
            status: Some(status),
            pool,
        }
    }
}

impl SendStream for StatusSend {
    fn headroom(&self) -> usize {
        self.inner.headroom() + 1
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let this = &mut *self;
        let buf = match this.status.take() {
            Some(status) => prepend(
                &this.pool,
                buf,
                &status,
                this.inner.headroom(),
                this.inner.tailroom(),
            ),
            None => buf,
        };
        this.inner.as_mut().start_send(buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.status.is_some() {
            ready!(this.inner.as_mut().poll_ready(cx))?;
            let status = this.status.take().expect("checked");
            let mut buf =
                this.pool
                    .allocate(this.inner.headroom(), status.len(), this.inner.tailroom());
            buf.append(&status);
            this.inner.as_mut().start_send(buf)?;
        }
        this.inner.as_mut().poll_close(cx)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.local_addr()
    }
}

/// Sends UDP packets in a stream.
pub(crate) struct PacketSend {
    inner: Pin<Box<dyn SendStream>>,
    addressing: UdpAddressing,
    pool: BufPool,
}

impl PacketSend {
    pub(crate) fn new(
        inner: Pin<Box<dyn SendStream>>,
        addressing: UdpAddressing,
        pool: BufPool,
    ) -> Self {
        Self {
            inner,
            addressing,
            pool,
        }
    }
}

impl SendDatagrams for PacketSend {
    fn headroom(&self) -> usize {
        self.inner.headroom() + PACKET_HEADER
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let len = packet.payload.as_slice().len();
        if len > MAX_PACKET {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "UDP packet too long for a multiplexed stream",
            ));
        }
        let mut header = [0; PACKET_HEADER];
        let mut n = 0;
        if self.addressing == UdpAddressing::PerPacket {
            n = wire::encode(SOCKS, &packet.peer, &mut header);
        }
        header[n..n + 2].copy_from_slice(&(len as u16).to_be_bytes());
        let this = &mut *self;
        let buf = prepend(
            &this.pool,
            packet.payload,
            &header[..n + 2],
            this.inner.headroom(),
            this.inner.tailroom(),
        );
        this.inner.as_mut().start_send(buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_close(cx)
    }
}

/// Receives UDP packets from a stream.
pub(crate) struct PacketRecv {
    framer: Framer,
    addressing: UdpAddressing,
    /// The peer of every packet when packets carry no address.
    peer: Target,
}

impl PacketRecv {
    pub(crate) fn new(
        inner: Pin<Box<dyn RecvStream>>,
        addressing: UdpAddressing,
        peer: Target,
        pool: BufPool,
    ) -> Self {
        Self {
            framer: Framer::new(inner, pool),
            addressing,
            peer,
        }
    }
}

/// Measures a packet: its address (when packets carry one), then the
/// length.
fn measure(addressing: UdpAddressing, input: &[u8]) -> io::Result<Measure<Option<Target>>> {
    let (peer, n) = match addressing {
        UdpAddressing::Connected => (None, 0),
        UdpAddressing::PerPacket => match wire::decode(SOCKS, input) {
            Ok((peer, n)) => (Some(peer), n),
            Err(DecodeError::Incomplete(need)) => return Ok(Measure::Need(need + 2)),
            Err(_) => return Err(invalid("invalid UDP packet address")),
        },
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

impl RecvDatagrams for PacketRecv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let addressing = self.addressing;
        let Some((peer, payload)) = ready!(
            self.framer
                .poll_frame(cx, |input| measure(addressing, input))
        )?
        else {
            return Poll::Ready(Ok(None));
        };
        let peer = peer.unwrap_or_else(|| self.peer.clone());
        Poll::Ready(Ok(Some(Datagram { peer, payload })))
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.framer.set_alloc_hint(hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::DomainName;

    #[test]
    fn prefaces() {
        assert_eq!(preface(H2MUX, false), [0, 2]);
        let padded = preface(SMUX, true);
        assert_eq!(padded[..3], [1, 0, 1]);
        let n = usize::from(u16::from_be_bytes([padded[3], padded[4]]));
        assert!((256..768).contains(&n));
        assert_eq!(padded.len(), 5 + n);
    }

    #[test]
    fn requests() {
        let target = Target::Domain(DomainName::new("example.com").unwrap(), 443);
        let tcp = stream_request(&target, None);
        assert_eq!(tcp[..4], [0, 0, 0x03, 11]);
        assert_eq!(
            stream_request(&target, Some(UdpAddressing::Connected))[..2],
            [0, 1]
        );
        assert_eq!(
            stream_request(&target, Some(UdpAddressing::PerPacket))[..2],
            [0, 3]
        );
    }

    #[test]
    fn uvarints() {
        assert_eq!(uvarint(&[5]).unwrap().unwrap(), (5, 1));
        assert_eq!(uvarint(&[0x80, 0x01]).unwrap().unwrap(), (128, 2));
        assert!(uvarint(&[0x80]).is_none());
        assert!(uvarint(&[0xff; 10]).unwrap().is_err());
    }
}
