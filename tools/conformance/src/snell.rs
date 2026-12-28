//! `snell`: our Snell client against the official `snell-server` v5.0.1 and
//! v6.0.0 (three modes) on loopback: tunnels, bulk transfer, half-close,
//! a target that speaks first, error answers, reuse, UDP and a wrong PSK
//! through the outbound; the answer timing and v5 record sizes as notes;
//! and, for v6 `default`, every downstream record's prefix, padding and size
//! against the PSK's profile (step 4 of the specification's verification).
use crate::{
    Result,
    fetch::{FIXTURES, snell_server},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, OutboundFactory, ResolveStrategy, Resolver,
        SettingsFactory,
    },
    datagram::{Datagram, DatagramSession},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    stream::{Duplex, RecvStream, SendStream},
    tag::Tag,
};
use rivulet_proto_snell::{
    SnellFactory,
    profile::{ChunkState, Profile},
    record::{Decoder, Encoder, Input, RecordInfo, Unit, Wire},
    request,
};
use rivulet_transport::{DialOptions, SystemDialer};
use serde_json::json;
use std::{
    fs,
    future::poll_fn,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::{Instant, sleep, timeout},
};

/// One official server configuration under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    /// v5.0.1 (the v4 wire format).
    V5,
    /// v6.0.0 `default`.
    V6Default,
    /// v6.0.0 `unshaped`.
    V6Unshaped,
    /// v6.0.0 `unsafe-raw`.
    V6Raw,
}

impl Case {
    const ALL: [Self; 4] = [Self::V5, Self::V6Default, Self::V6Unshaped, Self::V6Raw];
    fn name(self) -> &'static str {
        match self {
            Self::V5 => "v5",
            Self::V6Default => "v6-default",
            Self::V6Unshaped => "v6-unshaped",
            Self::V6Raw => "v6-unsafe-raw",
        }
    }
    fn version(self) -> &'static str {
        match self {
            Self::V5 => "v5.0.1",
            _ => "v6.0.0",
        }
    }
    fn mode(self) -> Option<&'static str> {
        match self {
            Self::V5 => None,
            Self::V6Default => Some("default"),
            Self::V6Unshaped => Some("unshaped"),
            Self::V6Raw => Some("unsafe-raw"),
        }
    }
    fn wire(self, psk: &str) -> Wire {
        match self {
            Self::V5 => Wire::Legacy,
            Self::V6Default => Wire::Default(Arc::new(Profile::derive(psk.as_bytes()))),
            Self::V6Unshaped => Wire::Unshaped,
            Self::V6Raw => Wire::UnsafeRaw,
        }
    }
}

/// An official server process on a loopback port.
pub struct Server {
    case: Case,
    psk: String,
    dir: PathBuf,
    /// Listening address.
    pub addr: SocketAddr,
    child: Option<Child>,
}

impl Server {
    /// Writes the configuration and starts the server.
    pub async fn start(case: Case, psk: &str, dir: &Path) -> Result<Self> {
        let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
        let mut server = Self {
            case,
            psk: psk.to_owned(),
            dir: dir.to_owned(),
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            child: None,
        };
        server.spawn().await?;
        Ok(server)
    }

    async fn spawn(&mut self) -> Result<()> {
        let config = self.dir.join(format!("snell-{}.conf", self.addr.port()));
        let mut text = format!(
            "[snell-server]\nlisten = {}\npsk = {}\n",
            self.addr, self.psk
        );
        match self.case.mode() {
            Some(mode) => text.push_str(&format!("mode = {mode}\n")),
            None => text.push_str("ipv6 = false\n"),
        }
        fs::write(&config, text)?;
        let log = self.dir.join(format!("snell-{}.log", self.addr.port()));
        let mut child = Command::new(fs::canonicalize(snell_server(self.case.version()))?)
            .arg("-c")
            .arg(&config)
            .args(["-l", "verbose"])
            .stdin(Stdio::null())
            .stdout(fs::File::options().create(true).append(true).open(&log)?)
            .stderr(fs::File::options().create(true).append(true).open(&log)?)
            .kill_on_drop(true)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(self.addr).await.is_err() {
            if let Some(status) = child.try_wait()? {
                return Err(format!(
                    "snell-server exited: {status}; log: {}",
                    fs::read_to_string(&log).unwrap_or_default()
                )
                .into());
            }
            if Instant::now() > deadline {
                return Err("snell-server did not start listening".into());
            }
            sleep(Duration::from_millis(20)).await;
        }
        self.child = Some(child);
        Ok(())
    }

    /// The server's log so far.
    pub fn log(&self) -> String {
        fs::read_to_string(self.dir.join(format!("snell-{}.log", self.addr.port())))
            .unwrap_or_default()
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A hand-driven Snell connection over a plain TCP socket, for checks the
/// outbound does not expose (record layouts).
pub struct Raw {
    socket: TcpStream,
    encoder: Encoder,
    decoder: Decoder,
    input: Input,
}

impl Raw {
    /// Connects to the server.
    pub async fn connect(server: &Server) -> Result<Self> {
        let psk: Arc<[u8]> = Arc::from(server.psk.as_bytes());
        let wire = server.case.wire(&server.psk);
        let socket = TcpStream::connect(server.addr).await?;
        socket.set_nodelay(true)?;
        Ok(Self {
            socket,
            encoder: Encoder::new(wire.clone(), psk.clone()),
            decoder: Decoder::new(wire, psk),
            input: Input::default(),
        })
    }

    /// Sends `payload` in one write.
    pub async fn send(&mut self, payload: &[u8], unit: Unit) -> Result<()> {
        let bytes = self.encoder.encode(payload, unit, now());
        self.socket.write_all(&bytes).await?;
        Ok(())
    }

    /// Receives the next record, or `None` at TCP EOF.
    pub async fn recv(&mut self) -> Result<Option<(RecordInfo, Vec<u8>)>> {
        loop {
            if let Some(record) = self.decoder.decode(&mut self.input)? {
                return Ok(Some(record));
            }
            let mut buf = vec![0; 65536];
            let n = self.socket.read(&mut buf).await?;
            if n == 0 {
                return Ok(None);
            }
            self.input.push(&buf[..n]);
        }
    }
}

// ---------------------------------------------------------------------------
// Targets on loopback.

/// Echoes every connection; reports each connection's end.
pub(crate) async fn echo() -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = peer.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
            });
        }
    });
    Ok(addr)
}

/// Speaks first: sends `greeting` after `delay`, then echoes until EOF.
pub(crate) async fn greeter(greeting: &'static [u8], delay: Duration) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            tokio::spawn(async move {
                sleep(delay).await;
                let _ = peer.write_all(greeting).await;
                let (mut r, mut w) = peer.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
            });
        }
    });
    Ok(addr)
}

/// Accepts and ends its side at once (FIN) without sending anything; with
/// `reset`, closes with unread data so the kernel resets the connection.
pub(crate) async fn closer(reset: bool) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            tokio::spawn(async move {
                if reset {
                    sleep(Duration::from_millis(50)).await;
                } else {
                    let _ = peer.shutdown().await;
                    let _ = tokio::io::copy(&mut peer, &mut tokio::io::sink()).await;
                }
            });
        }
    });
    Ok(addr)
}

/// Sends `writes` (length, then a pause) and closes; used to drive the
/// server's downstream record sizes.
async fn writer(writes: Vec<usize>) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            let writes = writes.clone();
            tokio::spawn(async move {
                peer.set_nodelay(true).ok();
                let mut first = [0; 1];
                let _ = peer.read(&mut first).await;
                for (i, len) in writes.into_iter().enumerate() {
                    if peer.write_all(&pattern(i, len)).await.is_err() {
                        return;
                    }
                    sleep(Duration::from_millis(40)).await;
                }
                let _ = peer.shutdown().await;
            });
        }
    });
    Ok(addr)
}

/// A port nothing listens on.
pub(crate) async fn refused() -> Result<SocketAddr> {
    Ok(TcpListener::bind("127.0.0.1:0").await?.local_addr()?)
}

pub(crate) async fn udp_echo() -> Result<SocketAddr> {
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    tokio::spawn(async move {
        let mut buf = vec![0; 65536];
        while let Ok((n, peer)) = socket.recv_from(&mut buf).await {
            let _ = socket.send_to(&buf[..n], peer).await;
        }
    });
    Ok(addr)
}

pub(crate) fn pattern(seed: usize, len: usize) -> Vec<u8> {
    let mut x = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Our outbound.

pub(crate) struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, std::result::Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "loopback only")) })
    }
}

/// Counts the TCP connections our outbound opens to the server.
struct Counting {
    inner: SystemDialer,
    dials: AtomicUsize,
}
impl Dialer for Counting {
    fn capabilities(&self) -> &Capabilities {
        self.inner.capabilities()
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, std::result::Result<Duplex, FlowError>> {
        self.dials.fetch_add(1, Ordering::SeqCst);
        self.inner.connect(ctx, target)
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, std::result::Result<DatagramSession, FlowError>> {
        self.inner.open_datagrams(ctx)
    }
}

struct Ours {
    dialer: Arc<dyn Dialer>,
    counting: Arc<Counting>,
    pool: BufPool,
    cancel: CancellationToken,
}

impl Drop for Ours {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn outbound(case: Case, server: SocketAddr, psk: &str) -> Result<Ours> {
    let factory = SnellFactory;
    let mut settings = json!({
        "server": server.ip().to_string(), "server_port": server.port(),
        "psk": psk, "version": if case == Case::V5 { 5 } else { 6 },
    });
    if let Some(mode) = case.mode() {
        settings["mode"] = json!(mode);
    }
    let settings = factory
        .validate(&settings)
        .map_err(|e| format!("invalid settings: {e:?}"))?;
    let pool = BufPool::new(256 << 20);
    let cancel = CancellationToken::new();
    let resolver: Arc<dyn Resolver> = Arc::new(NoResolver);
    let counting = Arc::new(Counting {
        inner: SystemDialer::new(
            resolver.clone(),
            pool.clone(),
            cancel.clone(),
            DialOptions::default(),
        ),
        dials: AtomicUsize::new(0),
    });
    let ctx = BuildContext::new(counting.clone(), resolver, pool.clone(), cancel.clone())
        .with_tag(Tag::new("snell")?);
    let dialer = factory.build(&settings, ctx).map_err(|e| e.to_string())?;
    Ok(Ours {
        dialer,
        counting,
        pool,
        cancel,
    })
}

pub(crate) fn flow(network: Network) -> FlowContext {
    FlowContext::new(
        network,
        Tag::new("conformance").expect("valid tag"),
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Target::Socket(SocketAddr::from(([127, 0, 0, 1], 0))),
        Generation::default(),
    )
}

async fn open(ours: &Ours, target: SocketAddr) -> Result<Duplex> {
    let target = Target::Socket(target);
    Ok(ours.dialer.connect(&flow(Network::Tcp), &target).await?)
}

pub(crate) type SendHalf = Pin<Box<dyn SendStream>>;
pub(crate) type RecvHalf = Pin<Box<dyn RecvStream>>;

pub(crate) async fn send_all(send: &mut SendHalf, pool: &BufPool, data: &[u8]) -> Result<()> {
    for chunk in data.chunks(64 << 10) {
        poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
        let mut buf = pool.allocate(send.headroom(), chunk.len(), send.tailroom());
        buf.append(chunk);
        send.as_mut().start_send(buf)?;
    }
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await?;
    Ok(())
}

pub(crate) async fn recv_exact(recv: &mut RecvHalf, len: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? {
            Some(buf) => out.extend_from_slice(buf.as_slice()),
            None => return Err(format!("EOF after {} of {len} bytes", out.len()).into()),
        }
    }
    Ok(out)
}

pub(crate) async fn expect_eof(recv: &mut RecvHalf) -> Result<()> {
    match timeout(
        Duration::from_secs(5),
        poll_fn(|cx| recv.as_mut().poll_recv(cx)),
    )
    .await
    {
        Ok(Ok(None)) => Ok(()),
        Ok(Ok(Some(_))) => Err("data instead of EOF".into()),
        Ok(Err(e)) => Err(format!("error instead of EOF: {e}").into()),
        Err(_) => Err("no EOF".into()),
    }
}

pub(crate) async fn close(send: &mut SendHalf) -> Result<()> {
    poll_fn(|cx| send.as_mut().poll_close(cx)).await?;
    Ok(())
}

/// Echoes `data` through a new tunnel, closes it cleanly and waits for EOF.
async fn echo_once(ours: &Ours, target: SocketAddr, data: &[u8]) -> Result<()> {
    let Duplex { mut recv, mut send } = open(ours, target).await?;
    let (sent, got) = tokio::join!(
        send_all(&mut send, &ours.pool, data),
        recv_exact(&mut recv, data.len())
    );
    sent?;
    if got? != data {
        return Err("echoed bytes differ".into());
    }
    close(&mut send).await?;
    expect_eof(&mut recv).await
}

// ---------------------------------------------------------------------------
// Checks.

pub(crate) struct Report {
    pub(crate) rows: Vec<(String, String)>,
    pub(crate) failed: bool,
}

impl Report {
    pub(crate) fn check(&mut self, name: &str, outcome: Result<String>) {
        let line = match outcome {
            Ok(detail) => format!("ok — {detail}"),
            Err(e) => {
                self.failed = true;
                format!("FAILED — {e}")
            }
        };
        self.rows.push((name.to_owned(), line));
    }
    pub(crate) fn note(&mut self, name: &str, outcome: Result<String>) {
        let line = match outcome {
            Ok(detail) => format!("note — {detail}"),
            Err(e) => format!("note — {e}"),
        };
        self.rows.push((name.to_owned(), line));
    }
}

pub(crate) async fn limited<T>(f: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    timeout(Duration::from_secs(120), f)
        .await
        .unwrap_or_else(|_| Err("timed out".into()))
}

const PSK: &str = "placeholder-psk-0001";
const BULK: usize = 64 << 20;

async fn exercise(case: Case, report: &mut Report) -> Result<()> {
    let dir = tempfile::Builder::new().prefix("snell-").tempdir()?;
    let server = Server::start(case, PSK, dir.path()).await?;
    let echo = echo().await?;
    let ours = outbound(case, server.addr, PSK)?;

    report.check(
        "tunnel",
        limited(async {
            echo_once(&ours, echo, &pattern(1, 1024)).await?;
            Ok("1 KiB echoed, clean end".into())
        })
        .await,
    );

    report.check(
        "bulk",
        limited(async {
            let start = Instant::now();
            echo_once(&ours, echo, &pattern(2, BULK)).await?;
            Ok(format!(
                "{} MiB each way in {:.2} s",
                BULK >> 20,
                start.elapsed().as_secs_f64()
            ))
        })
        .await,
    );

    report.check(
        "half-close",
        limited(async {
            // Our end first: the echo target still answers everything.
            let Duplex { mut recv, mut send } = open(&ours, echo).await?;
            let data = pattern(3, 300_000);
            send_all(&mut send, &ours.pool, &data).await?;
            close(&mut send).await?;
            if recv_exact(&mut recv, data.len()).await? != data {
                return Err("echo after our end differs".into());
            }
            expect_eof(&mut recv).await?;
            // The target's end first: we can still send afterwards.
            let target = greeter(b"bye", Duration::ZERO).await?;
            let Duplex { mut recv, mut send } = open(&ours, target).await?;
            if recv_exact(&mut recv, 3).await? != b"bye" {
                return Err("wrong greeting".into());
            }
            send_all(&mut send, &ours.pool, b"still open").await?;
            if recv_exact(&mut recv, 10).await? != b"still open" {
                return Err("no echo after the greeting".into());
            }
            close(&mut send).await?;
            expect_eof(&mut recv).await?;
            Ok("both directions end independently".into())
        })
        .await,
    );

    report.check(
        "server speaks first",
        limited(async {
            let target = greeter(b"220 ready", Duration::ZERO).await?;
            let Duplex { mut recv, mut send } = open(&ours, target).await?;
            let start = Instant::now();
            if recv_exact(&mut recv, 9).await? != b"220 ready" {
                return Err("wrong greeting".into());
            }
            let waited = start.elapsed();
            close(&mut send).await?;
            expect_eof(&mut recv).await?;
            Ok(format!(
                "greeting after {} ms without writing",
                waited.as_millis()
            ))
        })
        .await,
    );

    report.check(
        "target refused",
        limited(async {
            let Duplex { mut recv, mut send } = open(&ours, refused().await?).await?;
            send_all(&mut send, &ours.pool, b"x").await?;
            match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => Ok(format!("{e}")),
                other => Err(format!("expected connection refused, got {other:?}").into()),
            }
        })
        .await,
    );

    report.check(
        "target closes at once",
        limited(async {
            // Nothing sent: the request goes alone and the target's FIN is
            // the only answer.
            let Duplex { mut recv, mut send } = open(&ours, closer(false).await?).await?;
            expect_eof(&mut recv).await?;
            close(&mut send).await?;
            // With data the target never reads, its close is a reset.
            let Duplex { mut recv, mut send } = open(&ours, closer(true).await?).await?;
            send_all(&mut send, &ours.pool, b"unread").await?;
            match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                other => return Err(format!("expected a reset, got {other:?}").into()),
            }
            Ok("FIN before data → EOF; reset → connection reset".into())
        })
        .await,
    );

    report.check(
        "reuse",
        limited(async {
            sleep(Duration::from_millis(100)).await;
            let before = ours.counting.dials.load(Ordering::SeqCst);
            for i in 0..10 {
                echo_once(&ours, echo, &pattern(10 + i, 5000)).await?;
                tokio::task::yield_now().await;
            }
            // The application stops reading early; the rest is drained.
            let Duplex { mut recv, mut send } = open(&ours, echo).await?;
            send_all(&mut send, &ours.pool, &pattern(20, 200_000)).await?;
            recv_exact(&mut recv, 10).await?;
            drop(recv);
            close(&mut send).await?;
            drop(send);
            sleep(Duration::from_millis(300)).await;
            echo_once(&ours, echo, b"after the drain").await?;
            let dials = ours.counting.dials.load(Ordering::SeqCst) - before;
            if dials != 1 && before > 0 || dials > 1 {
                return Err(format!("12 tunnels used {dials} new connections").into());
            }
            Ok(format!("12 serial tunnels over {dials} new connection(s)"))
        })
        .await,
    );

    report.check(
        "udp",
        limited(async {
            let target = Target::Socket(udp_echo().await?);
            let mut session = ours.dialer.open_datagrams(&flow(Network::Udp)).await?;
            let mut lines = vec![];
            for len in [1usize, 512, 1200, 1400, 1500, 4000, 8000] {
                let data = pattern(len, len);
                poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
                let mut payload = ours.pool.allocate(0, len, 0);
                payload.append(&data);
                session.send.as_mut().start_send(Datagram {
                    peer: target.clone(),
                    payload,
                })?;
                poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;
                let got = timeout(
                    Duration::from_secs(2),
                    poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
                )
                .await;
                match got {
                    Ok(Ok(Some(d))) if d.payload.as_slice() == data && d.peer == target => {
                        lines.push(format!("{len}"));
                    }
                    Ok(Ok(Some(d))) => {
                        return Err(format!(
                            "{len}-byte datagram came back as {} bytes from {:?} (sent to {target:?}), equal: {}",
                            d.payload.as_slice().len(),
                            d.peer,
                            d.payload.as_slice() == data
                        )
                        .into());
                    }
                    other => return Err(format!("{len}-byte datagram: {other:?}").into()),
                }
            }
            poll_fn(|cx| session.send.as_mut().poll_close(cx)).await?;
            Ok(format!("echoed sizes {}", lines.join(", ")))
        })
        .await,
    );

    report.note("empty datagram", limited(empty_datagram(&ours)).await);

    report.check(
        "wrong psk",
        limited(async {
            if case == Case::V6Raw {
                // Nothing is encrypted, so the PSK plays no part.
                return Ok("not applicable to unsafe-raw".to_owned());
            }
            let wrong = outbound(case, server.addr, "placeholder-wrong-psk")?;
            let Duplex { mut recv, mut send } = open(&wrong, echo).await?;
            let _ = send_all(&mut send, &wrong.pool, b"hello").await;
            match timeout(
                Duration::from_secs(10),
                poll_fn(|cx| recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Err(e)) => Ok(format!("tunnel failed: {e}")),
                Ok(Ok(None)) => Err("clean EOF with a wrong PSK".into()),
                Ok(Ok(Some(_))) => Err("data with a wrong PSK".into()),
                Err(_) => Err("no answer within 10 s".into()),
            }
        })
        .await,
    );

    report.note("answer timing", limited(answer_timing(&server)).await);
    if case == Case::V5 {
        report.note("v5 record sizes", limited(downstream_sizes(&server)).await);
    }
    if server.log().contains("<ERROR>") {
        report.note(
            "server log",
            Ok(format!(
                "errors logged: {}",
                server
                    .log()
                    .lines()
                    .filter(|l| l.contains("<ERROR>"))
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" | ")
            )),
        );
    }
    Ok(())
}

/// Whether an empty datagram makes the round trip.
async fn empty_datagram(ours: &Ours) -> Result<String> {
    let target = Target::Socket(udp_echo().await?);
    let mut session = ours.dialer.open_datagrams(&flow(Network::Udp)).await?;
    for len in [0, 3] {
        poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
        let mut payload = ours.pool.allocate(0, len, 0);
        payload.append(&b"abc"[..len]);
        session.send.as_mut().start_send(Datagram {
            peer: target.clone(),
            payload,
        })?;
        poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;
    }
    let first = timeout(
        Duration::from_secs(2),
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
    )
    .await
    .map_err(|_| "no datagram came back")??
    .ok_or("session ended")?;
    Ok(match first.payload.as_slice().len() {
        0 => "the empty datagram came back".to_owned(),
        _ => "the empty datagram was not forwarded; the next one was".to_owned(),
    })
}

/// When the server's answer arrives relative to the target's first bytes.
async fn answer_timing(server: &Server) -> Result<String> {
    let target = greeter(b"late", Duration::from_millis(300)).await?;
    let mut raw = Raw::connect(server).await?;
    let start = Instant::now();
    raw.send(&request::connect(&Target::Socket(target)), Unit::Stream)
        .await?;
    let (_, first) = raw.recv().await?.ok_or("EOF")?;
    Ok(format!(
        "first downstream record after {} ms (target speaks after 300 ms), starts {:02x?}",
        start.elapsed().as_millis(),
        &first[..first.len().min(5)]
    ))
}

/// The payload sizes of the server's downstream records for one bulk write.
async fn downstream_sizes(server: &Server) -> Result<String> {
    let target = writer(vec![4 << 20]).await?;
    let mut raw = Raw::connect(server).await?;
    let mut first = request::connect(&Target::Socket(target));
    first.push(b'x');
    raw.send(&first, Unit::Stream).await?;
    let mut sizes = vec![];
    while let Some((info, _)) = raw.recv().await? {
        if info.payload == 0 {
            break;
        }
        sizes.push(info.payload);
    }
    // Run-length encode the sizes.
    let mut runs: Vec<(usize, usize)> = vec![];
    for n in sizes {
        match runs.last_mut() {
            Some((size, count)) if *size == n => *count += 1,
            _ => runs.push((n, 1)),
        }
    }
    let shown: Vec<_> = runs
        .iter()
        .take(16)
        .map(|(n, c)| format!("{n}×{c}"))
        .collect();
    Ok(format!("4 MiB downstream: {} …", shown.join(" ")))
}

// ---------------------------------------------------------------------------
// Step 4 of the specification's verification: record layouts of the official
// server's downstream against the profile.

/// Placeholder PSKs whose profiles together cover every generator,
/// interleaving mode, record size policy and write policy.
fn covering_psks(at_least: usize) -> Vec<(String, Profile)> {
    let mut chosen: Vec<(String, Profile)> = vec![];
    let mut seen = [[false; 4]; 4];
    let mark = |p: &Profile, seen: &mut [[bool; 4]; 4]| {
        let mut new = 0;
        for (row, v) in [
            p.generator as usize,
            p.mix_mode as usize,
            p.chunk_policy as usize,
            p.write_policy as usize,
        ]
        .into_iter()
        .enumerate()
        {
            if !seen[row][v] {
                seen[row][v] = true;
                new += 1;
            }
        }
        new
    };
    for i in 0..10_000 {
        let psk = format!("placeholder-psk-{i:04}");
        let profile = Profile::derive(psk.as_bytes());
        let mut trial = seen;
        let gained = mark(&profile, &mut trial);
        if gained > 0 || chosen.len() < at_least && i % 7 == 0 {
            seen = trial;
            chosen.push((psk, profile));
        }
        let covered = seen[0].iter().all(|&b| b)
            && seen[1][..3].iter().all(|&b| b)
            && seen[2][..3].iter().all(|&b| b)
            && seen[3][..3].iter().all(|&b| b);
        if covered && chosen.len() >= at_least {
            break;
        }
    }
    chosen
}

struct Layouts {
    records: usize,
    full: usize,
    short: usize,
    mismatches: Vec<String>,
}

/// Compares every downstream record of one tunnel with the profile.
async fn layouts(server: &Server, profile: &Profile, writes: Vec<usize>) -> Result<Layouts> {
    let target = writer(writes).await?;
    let mut raw = Raw::connect(server).await?;
    let mut first = request::connect(&Target::Socket(target));
    first.push(b'x');
    raw.send(&first, Unit::Stream).await?;
    let mut chunk = ChunkState::default();
    let mut in_write = 0;
    let mut out = Layouts {
        records: 0,
        full: 0,
        short: 0,
        mismatches: vec![],
    };
    loop {
        let Some((info, _)) = raw.recv().await? else {
            return Err("EOF before the end record".into());
        };
        let k = info.index;
        let prefix = profile.prefix_len(k);
        let padding = profile.padding_len(k, info.payload, prefix);
        let cap = chunk.next(profile, k, now());
        out.records += 1;
        // A record shorter than its limit ends one of the server's writes.
        // After a write it cut into two or more records, the official
        // server advances the size state once more without sending a record
        // (observed; not in the specification).
        in_write += 1;
        let short = info.payload > 0 && info.payload < cap;
        if short {
            out.short += 1;
            if in_write > 1 {
                chunk.next(profile, k + 1, now());
            }
            in_write = 0;
        } else if info.payload == cap {
            out.full += 1;
        }
        let size_ok = info.payload == 0 || info.payload <= cap;
        if info.prefix != prefix || info.padding != padding || !size_ok {
            out.mismatches.push(format!(
                "record {k}: (prefix {}, padding {}, payload {}) predicted (prefix {prefix}, padding {padding}, payload ≤ {cap})",
                info.prefix, info.padding, info.payload
            ));
        }
        if info.payload == 0 {
            return Ok(out);
        }
    }
}

async fn compare_layouts(report: &mut Report, count: usize) -> Result<()> {
    let psks = covering_psks(count);
    let writes = vec![
        1,
        20,
        90,
        200,
        700,
        1300,
        1600,
        3000,
        9000,
        30_000,
        60_000,
        65_535,
        65_536,
        120_000,
        1 << 20,
    ];
    for (psk, profile) in psks {
        let dir = tempfile::Builder::new().prefix("snell-").tempdir()?;
        let server = Server::start(Case::V6Default, &psk, dir.path()).await?;
        let branches = format!(
            "gen {} mix {:?} chunk {} write {}",
            profile.generator, profile.mix_mode, profile.chunk_policy, profile.write_policy
        );
        let outcome = limited(async {
            let mut total = Layouts {
                records: 0,
                full: 0,
                short: 0,
                mismatches: vec![],
            };
            for round in 0..2 {
                let mut writes = writes.clone();
                if round == 1 {
                    writes.reverse();
                }
                let l = layouts(&server, &profile, writes).await?;
                total.records += l.records;
                total.full += l.full;
                total.short += l.short;
                total.mismatches.extend(l.mismatches);
            }
            if !total.mismatches.is_empty() {
                let shown = total.mismatches.len().min(4);
                return Err(format!(
                    "{} of {} records differ: {}",
                    total.mismatches.len(),
                    total.records,
                    total.mismatches[..shown].join("; ")
                )
                .into());
            }
            Ok(format!(
                "{branches}: {} records: prefix and padding exact; size {} at the limit, {} ending a write, end record",
                total.records, total.full, total.short
            ))
        })
        .await;
        report.check(&format!("layout {psk}"), outcome);
    }
    Ok(())
}

/// How long the server keeps a connection open after a logical connection
/// ended, waiting for the next request.
async fn idle_close(case: Case) -> Result<String> {
    let dir = tempfile::Builder::new().prefix("snell-").tempdir()?;
    let server = Server::start(case, PSK, dir.path()).await?;
    let target = echo().await?;
    let mut raw = Raw::connect(&server).await?;
    let mut first = request::connect(&Target::Socket(target));
    first.push(b'x');
    raw.send(&first, Unit::Stream).await?;
    raw.recv().await?.ok_or("EOF")?;
    raw.send(&[], Unit::End).await?;
    raw.recv().await?.ok_or("EOF")?;
    let start = Instant::now();
    match timeout(Duration::from_secs(900), raw.recv()).await {
        Ok(Ok(None)) => Ok(format!("closed after {} s idle", start.elapsed().as_secs())),
        Ok(Err(e)) => Ok(format!(
            "failed after {} s idle: {e}",
            start.elapsed().as_secs()
        )),
        Ok(Ok(Some(r))) => Err(format!("unexpected record {r:?}").into()),
        Err(_) => Ok("still open after 900 s idle".into()),
    }
}

/// Configuration and compatibility questions of the specification.
async fn probes(report: &mut Report) -> Result<()> {
    let dir = tempfile::Builder::new().prefix("snell-").tempdir()?;
    let long = |n: usize| "p".repeat(n);
    // The v6 server refuses PSKs under 12 bytes; both servers only work
    // with PSKs of at most 193 bytes when configured from a file.
    let lengths = [
        (Case::V5, 4),
        (Case::V5, 193),
        (Case::V5, 194),
        (Case::V6Default, 11),
        (Case::V6Default, 12),
        (Case::V6Default, 193),
        (Case::V6Default, 194),
    ];
    for (case, len) in lengths {
        let psk = long(len);
        let psk = psk.as_str();
        let outcome = match Server::start(case, psk, dir.path()).await {
            Err(e) => Ok(format!(
                "server refused to start: {}",
                e.to_string().lines().last().unwrap_or("")
            )),
            Ok(server) => {
                let echo = echo().await?;
                let ours = outbound(case, server.addr, psk)?;
                limited(async {
                    echo_once(&ours, echo, b"hello").await?;
                    Ok("server starts and the tunnel works".to_owned())
                })
                .await
            }
        };
        report.note(
            &format!("{} psk of {} bytes", case.name(), psk.len()),
            outcome,
        );
    }
    let server = Server::start(Case::V6Default, PSK, dir.path()).await?;
    let echo = echo().await?;
    for (name, case) in [
        ("v5 client, v6 server", Case::V5),
        ("unshaped client, default server", Case::V6Unshaped),
    ] {
        let ours = outbound(case, server.addr, PSK)?;
        let outcome = limited(async {
            match echo_once(&ours, echo, b"hello").await {
                Ok(()) => Ok("works".to_owned()),
                Err(e) => Ok(format!("fails: {e}")),
            }
        })
        .await;
        report.note(name, outcome);
    }
    Ok(())
}

/// `snell [CASE ...] [layouts] [probes] [idle]`: interop per case, the
/// record layout comparison for v6 `default`, the configuration probes, and
/// how long the servers keep an idle connection (up to 15 minutes).
pub async fn run(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "idle") {
        let (v5, v6) = tokio::join!(idle_close(Case::V5), idle_close(Case::V6Default));
        println!("idle reused connection: v5.0.1 {}; v6.0.0 {}", v5?, v6?);
        return Ok(());
    }
    if args.iter().any(|a| a == "probes") {
        let mut report = Report {
            rows: vec![],
            failed: false,
        };
        probes(&mut report).await?;
        for (name, line) in &report.rows {
            println!("  {name:<32} {line}");
        }
        return Ok(());
    }
    let all = args.is_empty();
    let mut cases = vec![];
    let mut want_layouts = all;
    for a in args {
        if a == "layouts" {
            want_layouts = true;
            continue;
        }
        cases.push(
            Case::ALL
                .into_iter()
                .find(|c| c.name() == a)
                .ok_or_else(|| format!("unknown case {a}; choose v5, v6-default, v6-unshaped, v6-unsafe-raw or layouts"))?,
        );
    }
    if all {
        cases = Case::ALL.to_vec();
    }
    for version in ["v5.0.1", "v6.0.0"] {
        if !snell_server(version).is_file() {
            return Err(
                format!("missing {FIXTURES}/snell-server-{version}; run fetch first").into(),
            );
        }
    }
    let mut failed = false;
    for case in cases {
        let mut report = Report {
            rows: vec![],
            failed: false,
        };
        exercise(case, &mut report).await?;
        println!("{} (snell-server {}):", case.name(), case.version());
        for (name, line) in &report.rows {
            println!("  {name:<22} {line}");
        }
        failed |= report.failed;
    }
    if want_layouts {
        let mut report = Report {
            rows: vec![],
            failed: false,
        };
        compare_layouts(&mut report, 10).await?;
        println!("v6-default downstream record layouts:");
        for (name, line) in &report.rows {
            println!("  {name:<26} {line}");
        }
        failed |= report.failed;
    }
    if failed {
        return Err("snell checks failed".into());
    }
    Ok(())
}
