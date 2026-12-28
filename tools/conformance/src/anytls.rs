//! `anytls`: our AnyTLS outbound against sing-box's anytls inbound and the
//! official `anytls-server` (anytls-go) on loopback: tunnels, bulk
//! transfer, half-close, a target that speaks first, refused and closing
//! targets, serial session reuse, concurrent sessions, UDP over TCP, a
//! wrong password and a padding scheme handed out by the server.
//!
//! The official server only offers a fresh self-signed certificate without
//! a name, which our client (certificate checks cannot be turned off)
//! rejects. It is reached through a local relay: the relay terminates our
//! TLS with the test CA's certificate and opens its own TLS connection to
//! the server without checking the certificate. The session layer is
//! end to end; only TLS record boundaries are the relay's on that hop.
use crate::{
    Result,
    fetch::{FIXTURES, anytls_server_path},
    h2::trust,
    snell::{
        NoResolver, Report, close, closer, echo, expect_eof, flow, greeter, limited, pattern,
        recv_exact, refused, send_all, udp_echo,
    },
};
use rivulet_core::{
    addr::Target,
    buf::{Buf, BufPool},
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, OutboundFactory, Resolver, SettingsFactory,
    },
    datagram::{Datagram, DatagramSession},
    error::FlowError,
    flow::{FlowContext, Network},
    stream::{Duplex, SendStream},
    tag::Tag,
};
use rivulet_proto_anytls::AnyTlsFactory;
use rivulet_tls::ServerConfig;
use rivulet_transport::{DialOptions, SystemDialer};
use serde_json::json;
use std::{
    fs, io,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::{Instant, sleep, timeout},
};

const PASSWORD: &str = "placeholder-anytls-password";
const BULK: usize = 64 << 20;
const CONCURRENT: usize = 16;
/// A scheme with fixed sizes, so the records show which scheme was used.
const SCHEME: [&str; 5] = ["stop=4", "0=20-20", "1=150-150", "2=300-300", "3=50-50"];

/// A server implementation under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Implementation {
    /// sing-box's anytls inbound.
    SingBox,
    /// anytls-go's `anytls-server`, through the relay.
    Official,
}

impl Implementation {
    const ALL: [Self; 2] = [Self::SingBox, Self::Official];
    fn name(self) -> &'static str {
        match self {
            Self::SingBox => "sing-box",
            Self::Official => "official",
        }
    }
    fn executable(self) -> PathBuf {
        match self {
            Self::SingBox => Path::new(FIXTURES).join("sing-box"),
            Self::Official => anytls_server_path(),
        }
    }
}

/// A server process on loopback, and the address our client dials.
struct Server {
    addr: SocketAddr,
    log: PathBuf,
    _child: Child,
    _relay: Option<CancellationToken>,
}

impl Server {
    async fn start(
        which: Implementation,
        dir: &Path,
        tls: &Arc<ServerConfig>,
        scheme: Option<&[&str]>,
    ) -> Result<Self> {
        let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let log = dir.join(format!("{}-{port}.log", which.name()));
        let mut command = Command::new(fs::canonicalize(which.executable())?);
        match which {
            Implementation::SingBox => {
                let mut inbound = json!({
                    "type": "anytls", "tag": "anytls-in",
                    "listen": "127.0.0.1", "listen_port": port,
                    "users": [{"name": "user", "password": PASSWORD}],
                    "tls": {
                        "enabled": true, "server_name": "naive.test",
                        "certificate_path": dir.join("leaf.pem"),
                        "key_path": dir.join("leaf.key"),
                    }
                });
                if let Some(scheme) = scheme {
                    inbound["padding_scheme"] = json!(scheme);
                }
                let config = json!({
                    "log": {"level": "warn"},
                    "inbounds": [inbound],
                    "outbounds": [{"type": "direct", "tag": "direct"}],
                });
                let file = dir.join(format!("sing-box-{port}.json"));
                fs::write(&file, serde_json::to_vec_pretty(&config)?)?;
                command.arg("run").arg("-c").arg(file);
            }
            Implementation::Official => {
                command
                    .arg("-l")
                    .arg(addr.to_string())
                    .arg("-p")
                    .arg(PASSWORD);
                if let Some(scheme) = scheme {
                    // The option names a file.
                    let file = dir.join(format!("scheme-{port}.txt"));
                    fs::write(&file, scheme.join("\n"))?;
                    command.arg("-padding-scheme").arg(file);
                }
            }
        }
        let mut child = command
            .env("HOME", dir)
            .stdin(Stdio::null())
            .stdout(fs::File::create(&log)?)
            .stderr(fs::File::options().append(true).open(&log)?)
            .kill_on_drop(true)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(addr).await.is_err() {
            if let Some(status) = child.try_wait()? {
                return Err(format!(
                    "{} exited: {status}; log: {}",
                    which.name(),
                    fs::read_to_string(&log).unwrap_or_default()
                )
                .into());
            }
            if Instant::now() > deadline {
                return Err(format!("{} did not start listening", which.name()).into());
            }
            sleep(Duration::from_millis(50)).await;
        }
        let (addr, relay) = match which {
            Implementation::SingBox => (addr, None),
            Implementation::Official => {
                let cancel = CancellationToken::new();
                (
                    relay(tls.clone(), addr, cancel.clone()).await?,
                    Some(cancel),
                )
            }
        };
        Ok(Self {
            addr,
            log,
            _child: child,
            _relay: relay,
        })
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

/// Terminates our TLS with the test certificate and forwards the plaintext
/// over a TLS connection to `server` that does not check its certificate.
async fn relay(
    tls: Arc<ServerConfig>,
    server: SocketAddr,
    cancel: CancellationToken,
) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut connector = boring::ssl::SslConnector::builder(boring::ssl::SslMethod::tls())?;
    connector.set_verify(boring::ssl::SslVerifyMode::NONE);
    let connector = connector.build();
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = cancel.cancelled() => return,
                accepted = listener.accept() => accepted,
            };
            let Ok((client, _)) = accepted else { return };
            let (tls, connector, cancel) = (tls.clone(), connector.clone(), cancel.clone());
            tokio::spawn(async move {
                let _ = client.set_nodelay(true);
                let Ok(mut outer) = tls.accept(client).await else {
                    return;
                };
                let Ok(upstream) = TcpStream::connect(server).await else {
                    return;
                };
                let _ = upstream.set_nodelay(true);
                let Ok(config) = connector.configure() else {
                    return;
                };
                let config = config
                    .verify_hostname(false)
                    .use_server_name_indication(false);
                let Ok(mut inner) = tokio_boring::connect(config, "anytls", upstream).await else {
                    return;
                };
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = tokio::io::copy_bidirectional(&mut outer, &mut inner) => {}
                }
            });
        }
    });
    Ok(addr)
}

/// Counts our connections to the server and records what we send on each.
struct Tapping {
    inner: SystemDialer,
    dials: AtomicUsize,
    taps: Mutex<Vec<Arc<Mutex<Vec<u8>>>>>,
}

impl Dialer for Tapping {
    fn capabilities(&self) -> &Capabilities {
        self.inner.capabilities()
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, std::result::Result<Duplex, FlowError>> {
        Box::pin(async move {
            self.dials.fetch_add(1, Ordering::SeqCst);
            let stream = self.inner.connect(ctx, target).await?;
            let tap = Arc::new(Mutex::new(Vec::new()));
            self.taps.lock().unwrap().push(tap.clone());
            Ok(Duplex {
                recv: stream.recv,
                send: Box::pin(TapSend {
                    inner: stream.send,
                    tap,
                }),
            })
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, std::result::Result<DatagramSession, FlowError>> {
        self.inner.open_datagrams(ctx)
    }
}

struct TapSend {
    inner: Pin<Box<dyn SendStream>>,
    tap: Arc<Mutex<Vec<u8>>>,
}

impl SendStream for TapSend {
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        // Only the first few kilobytes matter (the padded writes).
        let mut tap = self.tap.lock().unwrap();
        if tap.len() < 64 << 10 {
            tap.extend_from_slice(buf.as_slice());
        }
        drop(tap);
        self.inner.as_mut().start_send(buf)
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

struct Ours {
    dialer: Arc<dyn Dialer>,
    tapping: Arc<Tapping>,
    pool: BufPool,
    cancel: CancellationToken,
}

impl Drop for Ours {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn outbound(factory: &AnyTlsFactory, server: SocketAddr, password: &str, ca: &str) -> Result<Ours> {
    let settings = json!({
        "server": server.ip().to_string(), "server_port": server.port(),
        "password": password,
        "tls": {"enabled": true, "server_name": "naive.test", "certificate": ca},
    });
    let settings = factory
        .validate(&settings)
        .map_err(|e| format!("invalid settings: {e:?}"))?;
    let pool = BufPool::new(256 << 20);
    let cancel = CancellationToken::new();
    let resolver: Arc<dyn Resolver> = Arc::new(NoResolver);
    let tapping = Arc::new(Tapping {
        inner: SystemDialer::new(
            resolver.clone(),
            pool.clone(),
            cancel.clone(),
            DialOptions::default(),
        ),
        dials: AtomicUsize::new(0),
        taps: Mutex::default(),
    });
    let ctx = BuildContext::new(tapping.clone(), resolver, pool.clone(), cancel.clone())
        .with_tag(Tag::new("anytls")?);
    let dialer = factory.build(&settings, ctx).map_err(|e| e.to_string())?;
    Ok(Ours {
        dialer,
        tapping,
        pool,
        cancel,
    })
}

async fn open(ours: &Ours, target: SocketAddr) -> Result<Duplex> {
    Ok(ours
        .dialer
        .connect(&flow(Network::Tcp), &Target::Socket(target))
        .await?)
}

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
    // Servers take cmdFIN as the end of both directions and never answer
    // it, so the stream ends here, as a whole.
    close(&mut send).await?;
    drop((recv, send));
    tokio::task::yield_now().await;
    Ok(())
}

/// A target that answers `R` once it read a 16-byte header, then echoes.
async fn replier() -> Result<SocketAddr> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = peer.set_nodelay(true);
                let mut header = [0; 16];
                if peer.read_exact(&mut header).await.is_err()
                    || peer.write_all(b"R").await.is_err()
                {
                    return;
                }
                let (mut r, mut w) = peer.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
            });
        }
    });
    Ok(addr)
}

/// A target that reads until EOF and reports how many bytes it got.
async fn counter() -> Result<(SocketAddr, tokio::sync::mpsc::UnboundedReceiver<usize>)> {
    use tokio::io::AsyncReadExt;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut sink = Vec::new();
                if peer.read_to_end(&mut sink).await.is_ok() {
                    let _ = tx.send(sink.len());
                }
            });
        }
    });
    Ok((addr, rx))
}

/// Plaintext sizes of our TLS 1.3 application records on one connection,
/// after the client's Finished (1 byte of content type and a 16-byte tag
/// per record).
fn plaintext_records(bytes: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 5 <= bytes.len() {
        let len = usize::from(u16::from_be_bytes([bytes[at + 3], bytes[at + 4]]));
        if at + 5 + len > bytes.len() {
            break;
        }
        if bytes[at] == 0x17 {
            out.push(len.saturating_sub(17));
        }
        at += 5 + len;
    }
    out.into_iter().skip(1).collect()
}

async fn exercise(
    which: Implementation,
    dir: &Path,
    tls: &Arc<ServerConfig>,
    ca: &str,
    report: &mut Report,
) -> Result<()> {
    let server = Server::start(which, dir, tls, None).await?;
    let echo = echo().await?;
    let factory = AnyTlsFactory::new();
    let ours = outbound(&factory, server.addr, PASSWORD, ca)?;

    report.check(
        "tunnel",
        limited(async {
            echo_once(&ours, echo, &pattern(1, 1024)).await?;
            Ok("1 KiB echoed, clean end".into())
        })
        .await,
    );

    report.check(
        "default scheme",
        limited(async {
            let tap = ours.tapping.taps.lock().unwrap()[0].lock().unwrap().clone();
            let plain = plaintext_records(&tap);
            match plain.as_slice() {
                [64, p1, p2, ..] if (100..=400).contains(p1) && (400..=500).contains(p2) => {
                    Ok(format!("first records {:?}", &plain[..3]))
                }
                _ => Err(format!("unexpected first records {plain:?}").into()),
            }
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
            // An upload that ends with our EOF: the target must see it (the
            // server closes the target when it gets cmdFIN), and our side
            // must end too although the server answers nothing.
            let (target, mut counts) = counter().await?;
            let Duplex { mut recv, mut send } = open(&ours, target).await?;
            let data = pattern(3, 300_000);
            send_all(&mut send, &ours.pool, &data).await?;
            close(&mut send).await?;
            let seen = timeout(Duration::from_secs(5), counts.recv())
                .await
                .map_err(|_| "the target saw no EOF")?
                .ok_or("target gone")?;
            if seen != data.len() {
                return Err(format!("the target got {seen} of {} bytes", data.len()).into());
            }
            let start = Instant::now();
            expect_eof(&mut recv).await?;
            Ok(format!(
                "the target got all {seen} bytes and our EOF; our side ended {} ms later",
                start.elapsed().as_millis()
            ))
        })
        .await,
    );

    report.note(
        "answer after our end",
        limited(async {
            let Duplex { mut recv, mut send } = open(&ours, echo).await?;
            let data = pattern(4, 300_000);
            send_all(&mut send, &ours.pool, &data).await?;
            close(&mut send).await?;
            let mut got = 0;
            while let Some(buf) = std::future::poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? {
                got += buf.as_slice().len();
            }
            Ok(format!(
                "{got} of {} echoed bytes arrived before the end (the server drops the rest)",
                data.len()
            ))
        })
        .await,
    );

    report.note(
        "target ends first",
        limited(async {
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
            Ok("we can still send after the target's greeting".into())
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
            match timeout(
                Duration::from_secs(10),
                std::future::poll_fn(|cx| recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => Ok(format!("{e}")),
                other => Err(format!("expected connection refused, got {other:?}").into()),
            }
        })
        .await,
    );

    report.check(
        "target closes",
        limited(async {
            let Duplex { mut recv, mut send } = open(&ours, closer(false).await?).await?;
            expect_eof(&mut recv).await?;
            close(&mut send).await?;
            Ok("the target's FIN arrives as EOF".into())
        })
        .await,
    );

    report.note(
        "target resets",
        limited(async {
            let Duplex { mut recv, mut send } = open(&ours, closer(true).await?).await?;
            send_all(&mut send, &ours.pool, b"unread").await?;
            let reset = timeout(
                Duration::from_secs(5),
                std::future::poll_fn(|cx| recv.as_mut().poll_recv(cx)),
            )
            .await;
            Ok(format!("no reset in the protocol; we see {reset:?}"))
        })
        .await,
    );

    report.check(
        "reuse",
        limited(async {
            sleep(Duration::from_millis(200)).await;
            let before = ours.tapping.dials.load(Ordering::SeqCst);
            for i in 0..10 {
                echo_once(&ours, echo, &pattern(10 + i, 5000)).await?;
                tokio::task::yield_now().await;
            }
            let dials = ours.tapping.dials.load(Ordering::SeqCst) - before;
            if dials > 1 {
                return Err(format!("10 serial tunnels used {dials} new connections").into());
            }
            Ok(format!("10 serial tunnels over {dials} new connection(s)"))
        })
        .await,
    );

    report.note(
        "serial setup",
        limited(async {
            // Like the ruler's setup: open, a 16-byte header, the target's
            // answer once it read it, one echo, then our end.
            let target = replier().await?;
            let mut times = Vec::new();
            for _ in 0..200 {
                let start = Instant::now();
                let Duplex { mut recv, mut send } = open(&ours, target).await?;
                send_all(&mut send, &ours.pool, &[1; 16]).await?;
                recv_exact(&mut recv, 1).await?;
                times.push(start.elapsed().as_micros());
                send_all(&mut send, &ours.pool, &[7; 64]).await?;
                recv_exact(&mut recv, 64).await?;
                close(&mut send).await?;
                expect_eof(&mut recv).await?;
            }
            times.sort_unstable();
            Ok(format!(
                "open to first byte p50 {} us, p90 {} us",
                times[times.len() / 2],
                times[times.len() * 9 / 10]
            ))
        })
        .await,
    );

    report.check(
        "concurrent",
        limited(async {
            let before = ours.tapping.dials.load(Ordering::SeqCst);
            let ours = &ours;
            let mut all = Vec::new();
            for i in 0..CONCURRENT {
                all.push(async move { echo_once(ours, echo, &pattern(100 + i, 256 << 10)).await });
            }
            for result in futures_join(all).await {
                result?;
            }
            let dials = ours.tapping.dials.load(Ordering::SeqCst) - before;
            sleep(Duration::from_millis(200)).await;
            let again = ours.tapping.dials.load(Ordering::SeqCst);
            echo_once(ours, echo, b"after").await?;
            if ours.tapping.dials.load(Ordering::SeqCst) != again {
                return Err("an idle session was not reused".into());
            }
            Ok(format!(
                "{CONCURRENT} parallel tunnels over {dials} new connections, then reused"
            ))
        })
        .await,
    );

    report.check(
        "udp",
        limited(async {
            let target = Target::Socket(udp_echo().await?);
            let mut session = ours.dialer.open_datagrams(&flow(Network::Udp)).await?;
            let mut lines = vec![];
            for len in [0usize, 1, 512, 1200, 1400, 1500, 4000, 8000] {
                let data = pattern(len, len);
                std::future::poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
                let mut payload = ours.pool.allocate(session.send.headroom(), len, 0);
                payload.append(&data);
                session.send.as_mut().start_send(Datagram {
                    peer: target.clone(),
                    payload,
                })?;
                std::future::poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;
                let got = timeout(
                    Duration::from_secs(3),
                    std::future::poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
                )
                .await;
                match got {
                    Ok(Ok(Some(d))) if d.payload.as_slice() == data && d.peer == target => {
                        lines.push(format!("{len}"));
                    }
                    other => return Err(format!("{len}-byte datagram: {other:?}").into()),
                }
            }
            std::future::poll_fn(|cx| session.send.as_mut().poll_close(cx)).await?;
            Ok(format!("echoed sizes {}", lines.join(", ")))
        })
        .await,
    );

    report.check(
        "wrong password",
        limited(async {
            let wrong = outbound(&factory, server.addr, "placeholder-wrong", ca)?;
            let Duplex { mut recv, mut send } = open(&wrong, echo).await?;
            let _ = send_all(&mut send, &wrong.pool, b"hello").await;
            match timeout(
                Duration::from_secs(10),
                std::future::poll_fn(|cx| recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Err(e)) if e.kind() == io::ErrorKind::PermissionDenied => {
                    Ok(format!("tunnel failed as an auth error: {e}"))
                }
                Ok(Err(e)) => Err(format!("not reported as an auth error: {e}").into()),
                Ok(Ok(None)) => Err("clean EOF with a wrong password".into()),
                Ok(Ok(Some(_))) => Err("data with a wrong password".into()),
                Err(_) => Err("no answer within 10 s".into()),
            }
        })
        .await,
    );

    report.check(
        "server's scheme",
        limited(async {
            let custom = Server::start(which, dir, tls, Some(&SCHEME)).await?;
            let factory = AnyTlsFactory::new();
            let ours = outbound(&factory, custom.addr, PASSWORD, ca)?;
            echo_once(&ours, echo, b"first").await?;
            // The second session, from a fresh outbound of the same factory.
            let again = outbound(&factory, custom.addr, PASSWORD, ca)?;
            echo_once(&again, echo, b"second").await?;
            let first = plaintext_records(&ours.tapping.taps.lock().unwrap()[0].lock().unwrap());
            let second = plaintext_records(&again.tapping.taps.lock().unwrap()[0].lock().unwrap());
            if second.get(..3) != Some(&[54, 150, 300][..]) {
                return Err(
                    format!("second session's records {second:?} (first {first:?})").into(),
                );
            }
            Ok(format!(
                "first session {:?} (default), second {:?}",
                &first[..first.len().min(3)],
                &second[..3]
            ))
        })
        .await,
    );

    let log = server.log();
    let errors: Vec<_> = log
        .lines()
        .filter(|l| l.contains("ERROR") || l.contains("level=error"))
        .take(3)
        .collect();
    if !errors.is_empty() {
        report.note("server log", Ok(format!("errors: {}", errors.join(" | "))));
    }
    Ok(())
}

/// Runs the futures concurrently and returns their outputs in order.
async fn futures_join<T, F: std::future::Future<Output = T>>(all: Vec<F>) -> Vec<T> {
    let mut pinned: Vec<Pin<Box<F>>> = all.into_iter().map(Box::pin).collect();
    let mut done: Vec<Option<T>> = (0..pinned.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (i, f) in pinned.iter_mut().enumerate() {
            if done[i].is_some() {
                continue;
            }
            match f.as_mut().poll(cx) {
                Poll::Ready(v) => done[i] = Some(v),
                Poll::Pending => pending = true,
            }
        }
        if pending {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    done.into_iter().map(|d| d.expect("finished")).collect()
}

/// Runs the checks against the named servers (default: both).
pub async fn run(args: &[String]) -> Result<()> {
    if args.first().is_some_and(|a| a == "observe") {
        let dir = tempfile::Builder::new().prefix("anytls-").tempdir()?;
        let tls = Arc::new(trust::server(dir.path())?);
        let ca = fs::read_to_string(dir.path().join("ca.pem"))?;
        return crate::anytls_observe::run(&args[1..], dir.path(), tls, &ca).await;
    }
    let mut servers = Vec::new();
    for a in args {
        servers.push(
            Implementation::ALL
                .into_iter()
                .find(|s| s.name() == a)
                .ok_or_else(|| format!("unknown server {a}; choose sing-box or official"))?,
        );
    }
    if servers.is_empty() {
        servers = Implementation::ALL.to_vec();
    }
    for which in &servers {
        if !which.executable().is_file() {
            return Err(
                format!("missing {}; run fetch first", which.executable().display()).into(),
            );
        }
    }
    let dir = tempfile::Builder::new().prefix("anytls-").tempdir()?;
    let tls = Arc::new(trust::server(dir.path())?);
    let ca = fs::read_to_string(dir.path().join("ca.pem"))?;
    let mut failed = false;
    for which in servers {
        let mut report = Report {
            rows: vec![],
            failed: false,
        };
        exercise(which, dir.path(), &tls, &ca, &mut report).await?;
        println!("{}:", which.name());
        for (name, line) in &report.rows {
            println!("  {name:<22} {line}");
        }
        failed |= report.failed;
    }
    if failed {
        return Err("anytls checks failed".into());
    }
    Ok(())
}
