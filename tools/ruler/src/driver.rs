//! The load driver: workloads sent through the client's SOCKS5 inbound, or
//! straight to the target through the client's TUN inbound.
//!
//! Every workload verifies all payload bytes; any mismatch, truncation or
//! protocol error fails the sample, which the caller then voids.

use crate::{
    pattern::{PERIOD, Pattern},
    socks,
    target::Target,
    wire::{Header, Op, READY, SMALL, START, STATUS_OK, UPLOAD_REPLY_LEN},
};
use rivulet_tls::{ClientConfig, ServerName, TlsStream};
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    sync::{Barrier, Semaphore},
    task::JoinSet,
};

/// Read buffer of the driver.
const BUFFER: usize = 64 * 1024;
/// Connections opened at the same time when holding many, to stay within
/// accept backlogs.
const OPEN_PARALLELISM: usize = 32;

/// A failed sample; the message says what went wrong.
#[derive(Debug)]
pub struct Failure {
    message: String,
    pub integrity: bool,
}

impl Failure {
    pub(crate) fn integrity(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            integrity: true,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            integrity: false,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<Failure> for String {
    fn from(error: Failure) -> Self {
        error.message
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Makes the sockets of direct connections: in the TUN suite, in the
/// client's network namespace, so its TUN interface takes them.
pub type SocketFactory = Arc<dyn Fn() -> std::io::Result<tokio::net::TcpSocket> + Send + Sync>;

/// How the driver reaches the target through a client.
#[derive(Clone)]
pub enum Via {
    /// Through the client's SOCKS5 inbound at this address.
    Socks(SocketAddr, Option<Arc<ClientConfig>>),
    /// Straight to the target, with sockets from the factory; to this
    /// address instead of the target's (on the target's port) when set.
    Direct(SocketFactory, Option<std::net::IpAddr>),
    /// Through the client's SOCKS5 inbound at this address, with sockets
    /// from the factory (in the client's network namespace).
    SocksIn(SocketFactory, SocketAddr, Option<Arc<ClientConfig>>),
}

impl std::fmt::Debug for Via {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Socks(addr, _) => write!(f, "Socks({addr})"),
            Self::Direct(..) => f.write_str("Direct"),
            Self::SocksIn(_, addr, _) => write!(f, "SocksIn({addr})"),
        }
    }
}

pub(crate) fn fail(context: &str, error: impl std::fmt::Display) -> Failure {
    format!("{context}: {error}").into()
}

/// The TCP connection to the client, optionally with TLS through the tunnel.
pub enum Stream {
    Tcp(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            Self::Tcp(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tcp(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            Self::Tcp(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// Connects through the client, sends `header` and waits for the target's
/// ready byte, so the whole path is established when this returns.
pub async fn open(via: &Via, target: SocketAddr, header: Header) -> Result<Stream, Failure> {
    let (connection, tls) = match via {
        Via::Socks(proxy, tls) => (TcpStream::connect(proxy).await, tls.as_deref()),
        Via::SocksIn(socket, proxy, tls) => (
            socket()
                .map_err(|e| fail("socket", e))?
                .connect(*proxy)
                .await,
            tls.as_deref(),
        ),
        Via::Direct(socket, to) => {
            let target = SocketAddr::new(to.unwrap_or(target.ip()), target.port());
            (
                socket()
                    .map_err(|e| fail("socket", e))?
                    .connect(target)
                    .await,
                None,
            )
        }
    };
    let mut connection = connection.map_err(|e| fail("connect", e))?;
    connection
        .set_nodelay(true)
        .map_err(|e| fail("TCP_NODELAY", e))?;
    if !matches!(via, Via::Direct(..)) {
        socks::connect(&mut connection, target)
            .await
            .map_err(|e| fail("SOCKS5", e))?;
    }
    let mut stream = if let Some(config) = tls {
        let name = ServerName::Dns(crate::server::ANYTLS_NAME.into());
        let stream = config
            .connect(&name, connection)
            .await
            .map_err(|e| fail("payload TLS", e))?;
        if stream.protocol_version() != "TLSv1.3" {
            return Err("payload TLS did not negotiate TLS 1.3".into());
        }
        Stream::Tls(Box::new(stream))
    } else {
        Stream::Tcp(connection)
    };
    stream
        .write_all(&header.encode())
        .await
        .map_err(|e| fail("send header", e))?;
    expect_ready(&mut stream).await?;
    Ok(stream)
}

async fn expect_ready(stream: &mut Stream) -> Result<(), Failure> {
    match stream.read_u8().await {
        Ok(READY) => Ok(()),
        Ok(other) => Err(Failure::integrity(format!(
            "expected ready byte, got {other:#04x}"
        ))),
        Err(e) => Err(fail("wait for target", e)),
    }
}

/// Half-closes and requires a clean end of stream with no further bytes.
async fn finish(mut stream: Stream) -> Result<(), Failure> {
    let _ = stream.shutdown().await;
    expect_eof(&mut stream).await
}

async fn expect_eof(stream: &mut Stream) -> Result<(), Failure> {
    let mut extra = [0; 1];
    match stream.read(&mut extra).await {
        Ok(0) => Ok(()),
        Ok(_) => Err(Failure::integrity("unexpected bytes after the payload")),
        Err(e) => Err(fail("wait for end of stream", e)),
    }
}

/// One small echo exchange, verified.
async fn exchange(stream: &mut Stream, pattern: &Pattern, offset: u64) -> Result<(), Failure> {
    let request = pattern.chunk(offset, SMALL);
    stream
        .write_all(request)
        .await
        .map_err(|e| fail("send request", e))?;
    let mut response = [0; SMALL];
    stream
        .read_exact(&mut response)
        .await
        .map_err(|e| fail("read echo", e))?;
    if response != request {
        return Err(Failure::integrity("echoed bytes differ from the request"));
    }
    Ok(())
}

/// Seed of connection `index` within a sample.
fn seed(base: u64, index: usize) -> u64 {
    base.wrapping_mul(1_000_003).wrapping_add(index as u64)
}

/// Result of a bulk transfer.
#[derive(Debug)]
pub struct Transfer<T> {
    /// Verified payload bytes, summed over connections.
    pub bytes: u64,
    /// Time from the start signal until the last byte was verified.
    pub elapsed: Duration,
    /// Probe value taken just before the start signal.
    pub before: T,
    /// Probe value taken right after the last byte was verified.
    pub after: T,
}

/// Bulk transfer of `bytes` per connection over `connections` established
/// connections, upload (`Op::Upload`) or download (`Op::Download`).
///
/// Connection setup happens before the measured window; `probe` is called at
/// both ends of the window, typically to sample the client's CPU time.
pub async fn transfer<T>(
    via: &Via,
    target: &Target,
    op: Op,
    connections: usize,
    bytes: u64,
    seed_base: u64,
    probe: impl Fn() -> Result<T, Failure>,
) -> Result<Transfer<T>, Failure> {
    let streams = open_batch(via, target, op, connections, bytes, seed_base).await?;
    transfer_batch(streams, op, bytes, seed_base, probe).await
}

/// Establishes both directions before moving payload. A download's ready
/// byte cannot be starved by other downloads filling a shared tunnel.
pub async fn burst_transfer(
    via: &Via,
    target: &Target,
    up: usize,
    down: usize,
    bytes: u64,
    seed: u64,
) -> Result<u64, Failure> {
    let (up, down) = tokio::try_join!(
        open_batch(via, target, Op::Upload, up, bytes, seed),
        open_batch(via, target, Op::BurstDownload, down, bytes, seed ^ 1),
    )?;
    let none = || Ok(());
    let (up, down) = tokio::try_join!(
        transfer_batch(up, Op::Upload, bytes, seed, none),
        transfer_batch(down, Op::BurstDownload, bytes, seed ^ 1, none),
    )?;
    Ok(up.bytes + down.bytes)
}

async fn open_batch(
    via: &Via,
    target: &Target,
    op: Op,
    connections: usize,
    bytes: u64,
    seed_base: u64,
) -> Result<Vec<(usize, Stream)>, Failure> {
    let mut opening = JoinSet::new();
    for index in 0..connections {
        let header = Header {
            op,
            seed: seed(seed_base, index),
            length: bytes,
        };
        let addr = target.addr(index);
        let via = via.clone();
        opening.spawn(async move { open(&via, addr, header).await.map(|s| (index, s)) });
    }
    let mut streams = Vec::with_capacity(connections);
    while let Some(joined) = opening.join_next().await {
        streams.push(joined.map_err(|e| fail("task", e))??);
    }
    Ok(streams)
}

async fn transfer_batch<T>(
    streams: Vec<(usize, Stream)>,
    op: Op,
    bytes: u64,
    seed_base: u64,
    probe: impl Fn() -> Result<T, Failure>,
) -> Result<Transfer<T>, Failure> {
    let connections = streams.len();
    let start = Arc::new(Barrier::new(connections + 1));
    let mut running = JoinSet::new();
    for (index, stream) in streams {
        let start = start.clone();
        let pattern = Pattern::new(seed(seed_base, index));
        running.spawn(async move {
            start.wait().await;
            match op {
                Op::Upload => upload(stream, &pattern, bytes).await,
                Op::Download => download(stream, &pattern, bytes).await,
                Op::BurstDownload => {
                    let mut stream = stream;
                    stream
                        .write_u8(START)
                        .await
                        .map_err(|e| fail("start burst download", e))?;
                    download(stream, &pattern, bytes).await
                }
                Op::Echo | Op::EchoOnce => Err("echo is not a bulk transfer".into()),
            }
        });
    }
    let before = probe()?;
    let began = Instant::now();
    start.wait().await;
    let mut done = Vec::with_capacity(connections);
    let mut first_error = None;
    while let Some(joined) = running.join_next().await {
        match joined.map_err(|e| fail("task", e)).and_then(|r| r) {
            Ok(stream) => done.push(stream),
            Err(error) => {
                first_error.get_or_insert(error);
                running.abort_all();
            }
        }
    }
    let elapsed = began.elapsed();
    let after = probe()?;
    if let Some(error) = first_error {
        return Err(error);
    }
    let mut closing = JoinSet::new();
    for stream in done {
        closing.spawn(finish(stream));
    }
    while let Some(joined) = closing.join_next().await {
        joined.map_err(|e| fail("task", e))??;
    }
    Ok(Transfer {
        bytes: bytes * connections as u64,
        elapsed,
        before,
        after,
    })
}

async fn upload(mut stream: Stream, pattern: &Pattern, bytes: u64) -> Result<Stream, Failure> {
    let mut sent = 0u64;
    while sent < bytes {
        let chunk = pattern.chunk(sent, (bytes - sent).min(PERIOD as u64) as usize);
        stream
            .write_all(chunk)
            .await
            .map_err(|e| fail("upload", e))?;
        sent += chunk.len() as u64;
    }
    let mut reply = [0; UPLOAD_REPLY_LEN];
    stream
        .read_exact(&mut reply)
        .await
        .map_err(|e| fail("read upload result", e))?;
    let received = u64::from_le_bytes(reply[1..].try_into().expect("eight bytes"));
    if reply[0] != STATUS_OK {
        return Err(Failure::integrity(format!(
            "target found corrupted upload bytes after {received} correct bytes"
        )));
    }
    if received != bytes {
        return Err(Failure::integrity(format!(
            "target received {received} of {bytes} bytes"
        )));
    }
    Ok(stream)
}

async fn download(mut stream: Stream, pattern: &Pattern, bytes: u64) -> Result<Stream, Failure> {
    let mut buffer = vec![0; BUFFER];
    let mut received = 0u64;
    while received < bytes {
        let limit = (bytes - received).min(BUFFER as u64) as usize;
        let count = stream
            .read(&mut buffer[..limit])
            .await
            .map_err(|e| fail("download", e))?;
        if count == 0 {
            return Err(Failure::integrity(format!(
                "download truncated at {received} of {bytes} bytes"
            )));
        }
        if !pattern.matches(received, &buffer[..count]) {
            return Err(Failure::integrity(format!(
                "corrupted download bytes after {received} correct bytes"
            )));
        }
        received += count as u64;
    }
    Ok(stream)
}

/// Round-trip times in microseconds of `requests` small echo exchanges on one
/// established connection, after `warmup` unrecorded ones.
pub async fn round_trips(
    via: &Via,
    target: SocketAddr,
    warmup: u32,
    requests: u32,
    seed_base: u64,
) -> Result<Vec<f64>, Failure> {
    let mut echo = Echo::open(via, target, seed_base, warmup).await?;
    let times = echo.measure(requests).await?;
    finish(echo.stream).await?;
    Ok(times)
}

struct Echo {
    stream: Stream,
    pattern: Pattern,
    offset: u64,
}

impl Echo {
    async fn open(via: &Via, addr: SocketAddr, seed: u64, warmup: u32) -> Result<Self, Failure> {
        let header = Header {
            op: Op::Echo,
            seed,
            length: 0,
        };
        let mut echo = Self {
            stream: open(via, addr, header).await?,
            pattern: Pattern::new(seed),
            offset: 0,
        };
        for _ in 0..warmup {
            echo.exchange().await?;
        }
        Ok(echo)
    }

    async fn exchange(&mut self) -> Result<(), Failure> {
        exchange(&mut self.stream, &self.pattern, self.offset).await?;
        self.offset += SMALL as u64;
        Ok(())
    }

    async fn measure(&mut self, requests: u32) -> Result<Vec<f64>, Failure> {
        let mut times = Vec::with_capacity(requests as usize);
        for _ in 0..requests {
            let began = Instant::now();
            self.exchange().await?;
            times.push(began.elapsed().as_secs_f64() * 1e6);
        }
        Ok(times)
    }
}

pub async fn small_messages<T>(
    via: &Via,
    target: &Target,
    connections: u32,
    requests: u32,
    seed_base: u64,
    probe: impl Fn() -> Result<T, Failure>,
) -> Result<(Vec<f64>, Duration, T, T), Failure> {
    let mut opening = JoinSet::new();
    for index in 0..connections as usize {
        let (via, addr) = (via.clone(), target.addr(index));
        opening.spawn(async move { Echo::open(&via, addr, seed(seed_base, index), 1).await });
    }
    let start = Arc::new(Barrier::new(connections as usize + 1));
    let mut running = JoinSet::new();
    while let Some(joined) = opening.join_next().await {
        let mut echo = joined.map_err(|e| fail("prepare TCP echo", e))??;
        let start = start.clone();
        running.spawn(async move {
            start.wait().await;
            let times = echo.measure(requests).await?;
            Ok::<_, Failure>((echo.stream, times))
        });
    }
    let before = probe()?;
    let began = Instant::now();
    start.wait().await;
    let mut streams = Vec::with_capacity(connections as usize);
    let mut times = Vec::with_capacity(connections as usize * requests as usize);
    while let Some(joined) = running.join_next().await {
        let (stream, mut latencies) = joined.map_err(|e| fail("TCP echo", e))??;
        streams.push(stream);
        times.append(&mut latencies);
    }
    let elapsed = began.elapsed();
    let after = probe()?;
    let mut closing = JoinSet::new();
    for stream in streams {
        closing.spawn(finish(stream));
    }
    while let Some(joined) = closing.join_next().await {
        joined.map_err(|e| fail("close TCP echo", e))??;
    }
    Ok((times, elapsed, before, after))
}

/// Setup times in microseconds of `connections` fresh connections, one after
/// another: TCP connect, SOCKS5 handshake and the target's ready byte, which
/// arrives once the client's upstream connection carries data. Each connection
/// then does one verified echo and waits for the target to close first,
/// so client-specific half-close behavior does not pace the next sample.
pub async fn setups(
    via: &Via,
    target: &Target,
    connections: u32,
    seed_base: u64,
) -> Result<Vec<f64>, Failure> {
    let mut times = Vec::with_capacity(connections as usize);
    for index in 0..connections as usize {
        let header = Header {
            op: Op::EchoOnce,
            seed: seed(seed_base, index),
            length: 0,
        };
        let pattern = Pattern::new(header.seed);
        let began = Instant::now();
        let mut stream = open(via, target.addr(index), header).await?;
        times.push(began.elapsed().as_secs_f64() * 1e6);
        exchange(&mut stream, &pattern, 0).await?;
        expect_eof(&mut stream).await?;
        let _ = stream.shutdown().await;
    }
    Ok(times)
}

/// Opens `connections` echo connections, each verified with one exchange, and
/// returns them still open.
pub async fn hold(
    via: &Via,
    target: &Target,
    connections: u32,
    seed_base: u64,
) -> Result<Vec<Stream>, Failure> {
    let permits = Arc::new(Semaphore::new(OPEN_PARALLELISM));
    let mut opening = JoinSet::new();
    for index in 0..connections as usize {
        let header = Header {
            op: Op::Echo,
            seed: seed(seed_base, index),
            length: 0,
        };
        let addr = target.addr(index);
        let permits = permits.clone();
        let via = via.clone();
        opening.spawn(async move {
            let _permit = permits
                .acquire_owned()
                .await
                .map_err(|e| fail("semaphore", e))?;
            let pattern = Pattern::new(header.seed);
            let mut stream = open(&via, addr, header).await?;
            exchange(&mut stream, &pattern, 0).await?;
            Ok::<_, Failure>(stream)
        });
    }
    let mut streams = Vec::with_capacity(connections as usize);
    while let Some(joined) = opening.join_next().await {
        streams.push(joined.map_err(|e| fail("task", e))??);
    }
    Ok(streams)
}

/// Closes connections from [`hold`], requiring a clean end of stream on each.
pub async fn release(streams: Vec<Stream>) -> Result<(), Failure> {
    let mut closing = JoinSet::new();
    for stream in streams {
        closing.spawn(finish(stream));
    }
    while let Some(joined) = closing.join_next().await {
        joined.map_err(|e| fail("task", e))??;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn setup_echo_ends_before_the_driver_half_closes() {
        let target = Target::start(1, false).unwrap();
        let via = Via::Direct(Arc::new(tokio::net::TcpSocket::new_v4), None);
        let header = Header {
            op: Op::EchoOnce,
            seed: 42,
            length: 0,
        };
        let mut stream = open(&via, target.addr(0), header).await.unwrap();
        exchange(&mut stream, &Pattern::new(header.seed), 0)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), expect_eof(&mut stream))
            .await
            .expect("the target must close without waiting for the driver")
            .unwrap();
        stream.shutdown().await.unwrap();
    }
}
