//! `interop`: our Naive outbound against real servers on loopback — Caddy
//! with the naive forwardproxy (the official server) and sing-box's naive
//! inbound. Each server is checked for successful and failed
//! authentication, concurrent tunnels, bulk integrity, closing in both
//! directions, and recovery after the server restarts; sing-box also for
//! UDP over TCP in both versions (DNS, several sizes, several targets on one
//! session, concurrent sessions), and Caddy for failing cleanly with it.
pub(crate) mod fixture;
mod server;
use crate::{
    Result,
    fetch::FIXTURES,
    h2::{rivulet, trust},
};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    component::Dialer,
    datagram::{Datagram, DatagramSession},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    stream::{Duplex, RecvStream, SendStream},
    tag::Tag,
};
use std::{
    fs,
    future::poll_fn,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream, UdpSocket},
    process::{Child, Command},
    sync::mpsc,
    task::{JoinSet, LocalSet},
    time::{Instant, sleep, timeout},
};

const USER: &str = "user";
const PASSWORD: &str = "test";
const CONCURRENT: usize = 32;
const CONCURRENT_BYTES: usize = 256 << 10;
const BULK_BYTES: usize = 64 << 20;
pub(crate) const CHUNK: usize = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Server {
    Caddy,
    SingBox,
    SingBoxH3,
}

impl Server {
    const ALL: [Self; 3] = [Self::Caddy, Self::SingBox, Self::SingBoxH3];
    fn name(self) -> &'static str {
        match self {
            Self::Caddy => "caddy",
            Self::SingBox => "sing-box",
            Self::SingBoxH3 => "sing-box-h3",
        }
    }
    fn binary(self) -> PathBuf {
        Path::new(FIXTURES).join(if self == Self::Caddy {
            "caddy"
        } else {
            "sing-box"
        })
    }
    async fn start_sing_box(self, dir: &Path, port: u16) -> Result<Child> {
        let config = serde_json::json!({
            "inbounds": [{
                "type": "naive", "tag": "naive-in",
                "listen": "127.0.0.1", "listen_port": port,
                "network": if self == Self::SingBoxH3 { "udp" } else { "tcp" },
                "users": [{"username": USER, "password": PASSWORD}],
                "tls": {
                    "enabled": true, "server_name": "naive.test",
                    "certificate_path": dir.join("leaf.pem"), "key_path": dir.join("leaf.key")
                }
            }],
            "outbounds": [{"type": "direct", "tag": "direct"}]
        });
        fixture::spawn(&self.binary(), dir, "run", "sing-box started", config).await
    }

    fn caddy(self, dir: &Path, port: u16) -> Result<Command> {
        let (leaf, key) = (dir.join("leaf.pem"), dir.join("leaf.key"));
        let mut command = Command::new(fs::canonicalize(self.binary())?);
        let config = dir.join("Caddyfile");
        fs::write(
            &config,
            format!(
                r#"{{
	admin off
	auto_https off
	order forward_proxy first
	storage file_system {storage}
}}
:{port}, naive.test:{port} {{
	bind 127.0.0.1
	tls {leaf} {key}
	forward_proxy {{
		basic_auth {USER} {PASSWORD}
		hide_ip
		hide_via
		acl {{
			allow 127.0.0.1/32
			deny all
		}}
	}}
	respond "rivulet interop" 200
}}
"#,
                storage = dir.join("storage").display(),
                leaf = leaf.display(),
                key = key.display(),
            ),
        )?;
        command.args(["run", "--adapter", "caddyfile", "--config"]);
        command.arg(config);
        command
            .env("HOME", dir)
            .env("XDG_CONFIG_HOME", dir)
            .env("XDG_DATA_HOME", dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(
                fs::File::options()
                    .create(true)
                    .append(true)
                    .open(dir.join(format!("{}.log", self.name())))?,
            )
            .kill_on_drop(true);
        Ok(command)
    }
}

/// A server process on a fixed loopback port.
struct Running {
    server: Server,
    dir: PathBuf,
    addr: SocketAddr,
    child: Option<Child>,
}

impl Running {
    async fn start(server: Server, dir: &Path) -> Result<Self> {
        let port = if server == Server::SingBoxH3 {
            fixture::free_udp_address().await?.port()
        } else {
            TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port()
        };
        let mut running = Self {
            server,
            dir: dir.to_owned(),
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            child: None,
        };
        running.spawn().await?;
        Ok(running)
    }

    async fn spawn(&mut self) -> Result<()> {
        if self.server != Server::Caddy {
            self.child = Some(
                self.server
                    .start_sing_box(&self.dir, self.addr.port())
                    .await?,
            );
            return Ok(());
        }
        let mut child = self.server.caddy(&self.dir, self.addr.port())?.spawn()?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(self.addr).await.is_err() {
            if let Some(status) = child.try_wait()? {
                return Err(format!(
                    "{} exited: {status}; see {}",
                    self.server.name(),
                    self.dir.display()
                )
                .into());
            }
            if Instant::now() > deadline {
                return Err(format!("{} did not start listening", self.server.name()).into());
            }
            sleep(Duration::from_millis(50)).await;
        }
        self.child = Some(child);
        Ok(())
    }

    async fn stop(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            child.kill().await?;
        }
        Ok(())
    }
}

/// Echoes every connection and reports when a client ended its side.
pub(crate) async fn echo() -> Result<(SocketAddr, mpsc::UnboundedReceiver<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let (mut r, mut w) = peer.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
                let _ = tx.send(());
            });
        }
    });
    Ok((addr, rx))
}

/// Sends a greeting on every connection, then closes it.
pub(crate) async fn greeter() -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut peer, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = peer.write_all(b"bye").await;
                let _ = peer.shutdown().await;
            });
        }
    });
    Ok(addr)
}

async fn open(
    dialer: &Arc<dyn Dialer>,
    target: SocketAddr,
) -> std::result::Result<Duplex, FlowError> {
    let target = Target::Socket(target);
    let ctx = FlowContext::new(
        Network::Tcp,
        Tag::new("interop").expect("valid tag"),
        SocketAddr::from(([127, 0, 0, 1], 0)),
        target.clone(),
        Generation::default(),
    );
    dialer.connect(&ctx, &target).await
}

pub(crate) fn pattern(seed: usize, len: usize) -> Vec<u8> {
    // A cheap stream that differs per tunnel and per offset.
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

pub(crate) type SendHalf = std::pin::Pin<Box<dyn SendStream>>;
pub(crate) type RecvHalf = std::pin::Pin<Box<dyn RecvStream>>;

pub(crate) async fn send_all(send: &mut SendHalf, pool: &BufPool, data: &[u8]) -> Result<()> {
    for chunk in data.chunks(CHUNK) {
        let mut buf = pool.allocate(send.headroom(), chunk.len(), send.tailroom());
        buf.append(chunk);
        poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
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

pub(crate) async fn close(t: &mut Duplex) -> Result<()> {
    poll_fn(|cx| t.send.as_mut().poll_close(cx)).await?;
    Ok(())
}

/// Sends `data` and checks the echo, reading while writing.
pub(crate) async fn round_trip(mut t: Duplex, pool: &BufPool, data: &[u8]) -> Result<Duplex> {
    let Duplex { recv, send } = &mut t;
    let (sent, got) = tokio::join!(send_all(send, pool, data), recv_exact(recv, data.len()));
    sent?;
    if got? != data {
        return Err("echoed bytes differ".into());
    }
    Ok(t)
}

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
}

async fn exercise(server: Server, report: &mut Report) -> Result<()> {
    let dir = tempfile::Builder::new().prefix("interop-").tempdir()?;
    trust::server(dir.path())?;
    let ca = dir.path().join("ca.pem");
    let mut running = Running::start(server, dir.path()).await?;
    let (echo, mut ended) = echo().await?;
    let greeter = greeter().await?;
    let quic = server == Server::SingBoxH3;
    let options = serde_json::json!({"quic": quic});
    let ours = rivulet::outbound_with(&ca, running.addr, USER, PASSWORD, options.clone())?;
    let pool = ours.pool.clone();
    let limit = Duration::from_secs(60);

    report.check(
        "authentication accepted",
        timeout(limit, async {
            let t = open(&ours.dialer, echo).await?;
            let mut t = round_trip(t, &pool, &pattern(0, 1024)).await?;
            close(&mut t).await?;
            Ok("1 KiB echoed".to_owned())
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "authentication rejected",
        timeout(limit, async {
            let wrong = rivulet::outbound_with(&ca, running.addr, USER, "wrong", options)?;
            let result = match open(&wrong.dialer, echo).await {
                Err(e) if e.kind == FlowErrorKind::Auth => Ok(format!("connect failed: {e}")),
                Err(e) => Err(format!("unexpected error: {e}").into()),
                Ok(_) => Err("tunnel opened with a wrong password".into()),
            };
            wrong.cancel.cancel();
            result
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "concurrent tunnels",
        timeout(limit, async {
            let mut tasks = JoinSet::new();
            for i in 0..CONCURRENT {
                let (dialer, pool) = (ours.dialer.clone(), pool.clone());
                tasks.spawn_local(async move {
                    let t = open(&dialer, echo).await?;
                    let mut t = round_trip(t, &pool, &pattern(i + 1, CONCURRENT_BYTES)).await?;
                    close(&mut t).await
                });
            }
            while let Some(r) = tasks.join_next().await {
                r??;
            }
            Ok(format!(
                "{CONCURRENT} × {} KiB echoed",
                CONCURRENT_BYTES >> 10
            ))
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "bulk integrity",
        timeout(limit, async {
            let start = Instant::now();
            let t = open(&ours.dialer, echo).await?;
            let mut t = round_trip(t, &pool, &pattern(99, BULK_BYTES)).await?;
            close(&mut t).await?;
            let secs = start.elapsed().as_secs_f64();
            Ok(format!("{} MiB each way in {secs:.2} s", BULK_BYTES >> 20))
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "close",
        timeout(limit, async {
            while ended.try_recv().is_ok() {}
            let t = open(&ours.dialer, echo).await?;
            let mut t = round_trip(t, &pool, b"close me").await?;
            close(&mut t).await?;
            timeout(Duration::from_secs(5), ended.recv())
                .await
                .map_err(|_| "the target did not see the tunnel close")?;
            let mut t = open(&ours.dialer, greeter).await?;
            let got = recv_exact(&mut t.recv, 3).await?;
            if got != b"bye" {
                return Err("wrong greeting".into());
            }
            match timeout(
                Duration::from_secs(5),
                poll_fn(|cx| t.recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Ok(None)) => {}
                Ok(Ok(Some(_))) => return Err("data after the target closed".into()),
                Ok(Err(e)) => return Err(format!("read failed instead of EOF: {e}").into()),
                Err(_) => return Err("no EOF after the target closed".into()),
            }
            Ok("client close reaches the target; target close ends the tunnel".to_owned())
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "server restart",
        timeout(limit, async {
            let t = open(&ours.dialer, echo).await?;
            let mut old = round_trip(t, &pool, b"before").await?;
            running.stop().await?;
            // Killing the UDP peer sends no FIN. Allow the QUIC idle
            // timeout to expire before demanding a fresh session.
            let broken = match timeout(
                Duration::from_secs(if quic { 40 } else { 5 }),
                poll_fn(|cx| old.recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Ok(None)) => "EOF".to_owned(),
                Ok(Err(e)) => format!("error ({e})"),
                Ok(Ok(Some(_))) => return Err("data from a stopped server".into()),
                Err(_) => return Err("the old tunnel did not notice the restart".into()),
            };
            running.spawn().await?;
            let mut attempts = 0;
            let t = loop {
                attempts += 1;
                match open(&ours.dialer, echo).await {
                    Ok(t) => break t,
                    Err(e) if attempts >= 3 => return Err(format!("reconnect failed: {e}").into()),
                    Err(_) => sleep(Duration::from_millis(200)).await,
                }
            };
            let mut t = round_trip(t, &pool, b"after").await?;
            close(&mut t).await?;
            Ok(format!(
                "old tunnel ended with {broken}; new tunnel worked after {attempts} attempt(s)"
            ))
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    udp_over_tcp(server, report, &ca, running.addr).await?;

    ours.cancel.cancel();
    running.stop().await?;
    Ok(())
}

/// Echoes every datagram to its sender.
async fn udp_echo() -> Result<SocketAddr> {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    tokio::spawn(async move {
        let mut buf = vec![0; 65536];
        while let Ok((n, peer)) = socket.recv_from(&mut buf).await {
            let _ = socket.send_to(&buf[..n], peer).await;
        }
    });
    Ok(addr)
}

const DNS_NAME: &str = "uot.example";
const DNS_ANSWER: [u8; 4] = [192, 0, 2, 7];

/// Answers every A query with [`DNS_ANSWER`].
async fn dns_server() -> Result<SocketAddr> {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    tokio::spawn(async move {
        let mut buf = vec![0; 1500];
        while let Ok((n, peer)) = socket.recv_from(&mut buf).await {
            if n < 12 {
                continue;
            }
            // Header: same ID, response, recursion available, one answer.
            let mut reply = buf[..n].to_vec();
            reply[2] |= 0x80;
            reply[3] = 0x80;
            reply[6..8].copy_from_slice(&1u16.to_be_bytes());
            // The answer points at the question's name.
            reply.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            reply.extend(DNS_ANSWER);
            let _ = socket.send_to(&reply, peer).await;
        }
    });
    Ok(addr)
}

/// A recursive A query for [`DNS_NAME`] with `id`.
fn dns_query(id: u16) -> Vec<u8> {
    let mut q = id.to_be_bytes().to_vec();
    q.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in DNS_NAME.split('.') {
        q.push(label.len() as u8);
        q.extend(label.as_bytes());
    }
    q.extend([0, 0, 1, 0, 1]);
    q
}

fn udp_flow(target: &Target) -> FlowContext {
    FlowContext::new(
        Network::Udp,
        Tag::new("interop").expect("valid tag"),
        SocketAddr::from(([127, 0, 0, 1], 0)),
        target.clone(),
        Generation::default(),
    )
}

async fn send_datagram(
    session: &mut DatagramSession,
    pool: &BufPool,
    peer: &Target,
    data: &[u8],
) -> Result<()> {
    poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
    let mut payload = pool.allocate(session.send.headroom(), data.len(), session.send.tailroom());
    payload.append(data);
    session.send.as_mut().start_send(Datagram {
        peer: peer.clone(),
        payload,
    })?;
    poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;
    Ok(())
}

async fn recv_datagram(session: &mut DatagramSession) -> Result<(Target, Vec<u8>)> {
    let d = timeout(
        Duration::from_secs(5),
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
    )
    .await
    .map_err(|_| "no datagram within 5 s")??
    .ok_or("the session ended")?;
    Ok((d.peer, d.payload.as_slice().to_vec()))
}

/// Sends `data` to `peer` and expects it back from `peer`.
async fn echo_datagram(
    session: &mut DatagramSession,
    pool: &BufPool,
    peer: &Target,
    data: &[u8],
) -> Result<()> {
    send_datagram(session, pool, peer, data).await?;
    let (from, got) = recv_datagram(session).await?;
    if from != *peer || got != data {
        return Err(format!(
            "{}-byte datagram came back as {} bytes from {from:?}",
            data.len(),
            got.len()
        )
        .into());
    }
    Ok(())
}

/// UDP over TCP: against sing-box, both versions carry DNS, datagrams of
/// several sizes, several targets on one session and concurrent
/// sessions. Caddy does not know the special destination: the session
/// must fail, not hang.
async fn udp_over_tcp(
    server: Server,
    report: &mut Report,
    ca: &Path,
    addr: SocketAddr,
) -> Result<()> {
    let limit = Duration::from_secs(60);
    let echo = Target::Socket(udp_echo().await?);
    let dns = Target::Socket(dns_server().await?);
    if server == Server::Caddy {
        let ours = rivulet::outbound_with(
            ca,
            addr,
            USER,
            PASSWORD,
            serde_json::json!({"quic": false, "udp_over_tcp": true}),
        )?;
        report.check(
            "udp over tcp refused",
            timeout(limit, async {
                let outcome = match ours.dialer.open_datagrams(&udp_flow(&echo)).await {
                    Err(e) => format!("open failed: {e}"),
                    Ok(mut session) => {
                        send_datagram(&mut session, &ours.pool, &echo, b"x").await?;
                        match recv_datagram(&mut session).await {
                            Ok(_) => return Err("a datagram came back".into()),
                            Err(e) => format!("session failed: {e}"),
                        }
                    }
                };
                if outcome.contains("within 5 s") {
                    return Err(outcome.into());
                }
                Ok(outcome)
            })
            .await
            .unwrap_or_else(|_| Err("timed out".into())),
        );
        ours.cancel.cancel();
        return Ok(());
    }
    for version in [2, 1] {
        let ours = rivulet::outbound_with(
            ca,
            addr,
            USER,
            PASSWORD,
            serde_json::json!({"quic": server == Server::SingBoxH3, "udp_over_tcp": {"enabled": true, "version": version}}),
        )?;
        let pool = ours.pool.clone();
        report.check(
            &format!("uot v{version} dns"),
            timeout(limit, async {
                let mut session = ours.dialer.open_datagrams(&udp_flow(&dns)).await?;
                let mut answers = 0;
                for id in [0x5a5a, 0x1234, 0xbeef] {
                    send_datagram(&mut session, &pool, &dns, &dns_query(id)).await?;
                    let (from, reply) = recv_datagram(&mut session).await?;
                    if from != dns
                        || reply[..2] != id.to_be_bytes()
                        || reply[reply.len() - 4..] != DNS_ANSWER
                    {
                        return Err(format!("query {id:#x}: wrong answer").into());
                    }
                    answers += 1;
                }
                poll_fn(|cx| session.send.as_mut().poll_close(cx)).await?;
                Ok(format!("{answers} A queries answered"))
            })
            .await
            .unwrap_or_else(|_| Err("timed out".into())),
        );
        report.check(
            &format!("uot v{version} sizes"),
            timeout(limit, async {
                let mut session = ours.dialer.open_datagrams(&udp_flow(&echo)).await?;
                // macOS refuses UDP datagrams above 9216 bytes by default.
                let sizes = [0usize, 1, 64, 512, 1200, 1472, 4000, 8000, 9000];
                for len in sizes {
                    echo_datagram(&mut session, &pool, &echo, &pattern(len, len)).await?;
                }
                // A burst: many datagrams written before reading any.
                for i in 0..64 {
                    send_datagram(&mut session, &pool, &echo, &pattern(i, 1200)).await?;
                }
                let mut back = 0;
                while back < 64 {
                    let (_, got) = recv_datagram(&mut session).await?;
                    if got.len() != 1200 {
                        return Err("burst: wrong size".into());
                    }
                    back += 1;
                }
                poll_fn(|cx| session.send.as_mut().poll_close(cx)).await?;
                Ok(format!(
                    "echoed sizes {}; a burst of 64 × 1200 B",
                    sizes.map(|s| s.to_string()).join(", ")
                ))
            })
            .await
            .unwrap_or_else(|_| Err("timed out".into())),
        );
        report.check(
            &format!("uot v{version} targets"),
            timeout(limit, async {
                // One session, five peers interleaved: each reply carries
                // its own source.
                let mut peers = vec![dns.clone()];
                for _ in 0..4 {
                    peers.push(Target::Socket(udp_echo().await?));
                }
                let mut session = ours.dialer.open_datagrams(&udp_flow(&peers[1])).await?;
                for round in 0..10usize {
                    for (i, peer) in peers.iter().enumerate().skip(1) {
                        send_datagram(&mut session, &pool, peer, &pattern(round * 8 + i, 100 + i))
                            .await?;
                    }
                    send_datagram(&mut session, &pool, &dns, &dns_query(round as u16)).await?;
                    let mut seen = vec![false; peers.len()];
                    for _ in 0..peers.len() {
                        let (from, got) = recv_datagram(&mut session).await?;
                        let i = peers
                            .iter()
                            .position(|p| *p == from)
                            .ok_or_else(|| format!("reply from unknown {from:?}"))?;
                        let ok = if i == 0 {
                            got[..2] == (round as u16).to_be_bytes()
                        } else {
                            got == pattern(round * 8 + i, 100 + i)
                        };
                        if !ok || seen[i] {
                            return Err(format!("round {round}: wrong reply from peer {i}").into());
                        }
                        seen[i] = true;
                    }
                }
                poll_fn(|cx| session.send.as_mut().poll_close(cx)).await?;
                Ok("5 peers on one session × 10 rounds".to_owned())
            })
            .await
            .unwrap_or_else(|_| Err("timed out".into())),
        );
        report.check(
            &format!("uot v{version} sessions"),
            timeout(limit, async {
                let mut tasks = JoinSet::new();
                for s in 0..8usize {
                    let (dialer, pool, echo) = (ours.dialer.clone(), pool.clone(), echo.clone());
                    tasks.spawn_local(async move {
                        let mut session = dialer.open_datagrams(&udp_flow(&echo)).await?;
                        for round in 0..20 {
                            echo_datagram(
                                &mut session,
                                &pool,
                                &echo,
                                &pattern(s * 100 + round, 700),
                            )
                            .await?;
                        }
                        poll_fn(|cx| session.send.as_mut().poll_close(cx)).await?;
                        Result::Ok(())
                    });
                }
                while let Some(r) = tasks.join_next().await {
                    r??;
                }
                Ok("8 concurrent sessions × 20 round trips".to_owned())
            })
            .await
            .unwrap_or_else(|_| Err("timed out".into())),
        );
        ours.cancel.cancel();
    }
    Ok(())
}

/// `interop [caddy|sing-box|sing-box-h3 ...]`: runs the checks against each server.
pub async fn run(names: &[String]) -> Result<()> {
    let servers: Vec<Server> = if names.is_empty() {
        Server::ALL.to_vec()
    } else {
        names
            .iter()
            .map(|n| {
                Server::ALL
                    .into_iter()
                    .find(|s| s.name() == n)
                    .ok_or_else(|| {
                        format!("unknown server {n}; choose caddy, sing-box or sing-box-h3")
                    })
            })
            .collect::<std::result::Result<_, _>>()?
    };
    let mut failed = false;
    for server in servers {
        if !server.binary().is_file() {
            return Err(format!("missing {}; run fetch first", server.binary().display()).into());
        }
        let mut report = Report {
            rows: vec![],
            failed: false,
        };
        LocalSet::new()
            .run_until(exercise(server, &mut report))
            .await?;
        println!("{}:", server.name());
        for (name, line) in &report.rows {
            println!("  {name:<24} {line}");
        }
        failed |= report.failed;
    }
    if failed {
        return Err("interoperability checks failed".into());
    }
    Ok(())
}
