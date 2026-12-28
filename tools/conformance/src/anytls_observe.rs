//! `anytls observe [sing-box|official] [basic|read-first|stall|idle]`: a
//! reference AnyTLS client (sing-box's outbound, or anytls-go's
//! `anytls-client`) against a logging server, to see on the wire what it
//! does where the protocol document leaves the choice to the client. Only
//! the programs' behaviour is observed; their code is not read.
//!
//! - `basic`: the settings, whether the target and data wait for
//!   `cmdSYNACK` (answered 500 ms late), and what a half-close sends.
//! - `read-first`: a program that only reads (a server-speaks-first
//!   protocol): when the stream is opened. The server greets at once.
//! - `stall`: a reused session whose server stops answering anything:
//!   heartbeats and when the client gives up.
//! - `slow`: a reused session whose server answers `cmdSYNACK` 5 s late
//!   but echoes data at once: whether the client gives up anyway.
//! - `idle`: eight sessions left idle at once (minimum idle sessions set
//!   to 3): which are closed, and when; `idle-late` goes idle 15 s after
//!   the client started, to tell the check period from the idle limit.
use crate::{
    Result,
    fetch::{FIXTURES, anytls_client_path},
};
use rivulet_tls::ServerConfig;
use serde_json::json;
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::{Instant, sleep, timeout},
};

const PASSWORD: &str = "placeholder-anytls-password";

/// The client under observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Client {
    SingBox,
    Official,
}

impl Client {
    fn name(self) -> &'static str {
        match self {
            Self::SingBox => "sing-box",
            Self::Official => "official",
        }
    }
}

/// How the logging server answers.
#[derive(Default)]
struct Behaviour {
    synack_delay: Duration,
    /// Send a greeting on each stream right after `cmdSYNACK`.
    greet: bool,
    /// From now on answer nothing at all.
    silent: AtomicBool,
}

struct Log {
    start: Instant,
    lines: Mutex<Vec<String>>,
}

impl Log {
    fn say(&self, line: String) {
        let line = format!(
            "{:>8.1} ms  {line}",
            self.start.elapsed().as_secs_f64() * 1e3
        );
        self.lines.lock().unwrap().push(line);
    }
}

fn frame(cmd: u8, sid: u32, data: &[u8]) -> Vec<u8> {
    let mut out = vec![cmd];
    out.extend_from_slice(&sid.to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// The logging server; returns its address.
async fn server(
    tls: Arc<ServerConfig>,
    behaviour: Arc<Behaviour>,
    log: Arc<Log>,
) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let conns = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let conn = conns.fetch_add(1, Ordering::SeqCst) + 1;
            let (tls, behaviour, log) = (tls.clone(), behaviour.clone(), log.clone());
            tokio::spawn(async move {
                let Ok(s) = tls.accept(tcp).await else {
                    return;
                };
                let (mut r, w) = tokio::io::split(s);
                let w = Arc::new(tokio::sync::Mutex::new(w));
                let mut auth = [0; 34];
                if r.read_exact(&mut auth).await.is_err() {
                    return;
                }
                let pad = usize::from(u16::from_be_bytes([auth[32], auth[33]]));
                let mut skip = vec![0; pad];
                let _ = r.read_exact(&mut skip).await;
                log.say(format!("conn {conn}: auth"));
                let mut opened = std::collections::HashSet::new();
                loop {
                    let mut head = [0u8; 7];
                    if r.read_exact(&mut head).await.is_err() {
                        log.say(format!("conn {conn}: the client closed the connection"));
                        return;
                    }
                    let cmd = head[0];
                    let sid = u32::from_be_bytes(head[1..5].try_into().unwrap());
                    let len = usize::from(u16::from_be_bytes([head[5], head[6]]));
                    let mut data = vec![0; len];
                    if r.read_exact(&mut data).await.is_err() {
                        return;
                    }
                    let silent = behaviour.silent.load(Ordering::SeqCst);
                    let reply = |bytes: Vec<u8>, delay: Duration| {
                        let w = w.clone();
                        async move {
                            if !delay.is_zero() {
                                sleep(delay).await;
                            }
                            let _ = w.lock().await.write_all(&bytes).await;
                        }
                    };
                    match cmd {
                        0 => {}
                        4 => {
                            log.say(format!(
                                "conn {conn}: settings {:?}",
                                String::from_utf8_lossy(&data)
                            ));
                            if !silent {
                                reply(frame(10, 0, b"v=2"), Duration::ZERO).await;
                            }
                        }
                        1 => log.say(format!("conn {conn}: SYN {sid}")),
                        2 if opened.insert(sid) => {
                            log.say(format!("conn {conn}: target of {sid} ({len} bytes)"));
                            if !silent {
                                let mut out = frame(7, sid, &[]);
                                if behaviour.greet {
                                    out.extend(frame(2, sid, b"greeting"));
                                }
                                tokio::spawn(reply(out, behaviour.synack_delay));
                            }
                        }
                        2 => {
                            log.say(format!("conn {conn}: data on {sid} ({len} bytes)"));
                            if !silent {
                                reply(frame(2, sid, &data), Duration::ZERO).await;
                            }
                        }
                        3 => log.say(format!("conn {conn}: FIN {sid}")),
                        8 => {
                            log.say(format!("conn {conn}: heartbeat request"));
                            if !silent {
                                reply(frame(9, 0, &[]), Duration::ZERO).await;
                            }
                        }
                        other => log.say(format!(
                            "conn {conn}: command {other} on {sid}, {len} bytes"
                        )),
                    }
                }
            });
        }
    });
    Ok(addr)
}

/// Starts the client with a SOCKS5 inbound; returns it and the SOCKS address.
async fn start_client(
    client: Client,
    dir: &Path,
    server: SocketAddr,
    ca: &str,
    min_idle: usize,
) -> Result<(Child, SocketAddr)> {
    let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
    let socks = SocketAddr::from(([127, 0, 0, 1], port));
    let mut command = match client {
        Client::SingBox => {
            let config = json!({
                "log": {"level": "warn"},
                "inbounds": [{"type": "socks", "tag": "in", "listen": "127.0.0.1", "listen_port": port}],
                "outbounds": [{
                    "type": "anytls", "tag": "out",
                    "server": "127.0.0.1", "server_port": server.port(), "password": PASSWORD,
                    "min_idle_session": min_idle,
                    "tls": {"enabled": true, "server_name": "naive.test", "certificate": ca},
                }],
            });
            let file = dir.join(format!("observe-{port}.json"));
            fs::write(&file, serde_json::to_vec_pretty(&config)?)?;
            let mut c = Command::new(fs::canonicalize(Path::new(FIXTURES).join("sing-box"))?);
            c.arg("run").arg("-c").arg(file);
            c
        }
        Client::Official => {
            let mut c = Command::new(fs::canonicalize(anytls_client_path())?);
            c.arg("-l")
                .arg(socks.to_string())
                .arg("-s")
                .arg(server.to_string())
                .arg("-p")
                .arg(PASSWORD)
                .arg("-m")
                .arg(min_idle.to_string());
            c
        }
    };
    let log: PathBuf = dir.join(format!("{}-{port}.log", client.name()));
    let child = command
        .env("HOME", dir)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&log)?)
        .stderr(fs::File::options().append(true).open(&log)?)
        .kill_on_drop(true)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(socks).await.is_err() {
        if Instant::now() > deadline {
            return Err(format!("{} did not start", client.name()).into());
        }
        sleep(Duration::from_millis(50)).await;
    }
    Ok((child, socks))
}

/// A SOCKS5 CONNECT to a placeholder destination (the logging server
/// never connects anywhere).
async fn socks_connect(socks: SocketAddr) -> Result<TcpStream> {
    let mut c = TcpStream::connect(socks).await?;
    c.set_nodelay(true)?;
    c.write_all(&[5, 1, 0]).await?;
    let mut reply = [0; 2];
    c.read_exact(&mut reply).await?;
    c.write_all(&[5, 1, 0, 1, 192, 0, 2, 1, 0, 80]).await?;
    let mut reply = [0; 10];
    c.read_exact(&mut reply).await?;
    Ok(c)
}

async fn scenario(
    client: Client,
    name: &str,
    dir: &Path,
    tls: &Arc<ServerConfig>,
    ca: &str,
) -> Result<Vec<String>> {
    let log = Arc::new(Log {
        start: Instant::now(),
        lines: Mutex::default(),
    });
    let behaviour = Arc::new(Behaviour {
        synack_delay: match name {
            "basic" => Duration::from_millis(500),
            "slow" => Duration::from_secs(5),
            _ => Duration::ZERO,
        },
        greet: name == "read-first",
        silent: AtomicBool::new(false),
    });
    let server = server(tls.clone(), behaviour.clone(), log.clone()).await?;
    let (_child, socks) = start_client(client, dir, server, ca, 3).await?;
    let say = |line: &str| log.say(format!("program: {line}"));
    match name {
        "basic" => {
            let mut c = socks_connect(socks).await?;
            say("SOCKS accepted; writing 5 bytes");
            c.write_all(b"hello").await?;
            let mut echo = [0; 5];
            c.read_exact(&mut echo).await?;
            say("echo received; half-closing");
            c.shutdown().await?;
            let mut rest = Vec::new();
            let got = timeout(Duration::from_secs(2), c.read_to_end(&mut rest)).await;
            say(&format!("after the half-close the read gives {got:?}"));
        }
        "read-first" => {
            let mut c = socks_connect(socks).await?;
            say("SOCKS accepted; reading only");
            let mut buf = [0; 8];
            match timeout(Duration::from_secs(5), c.read_exact(&mut buf)).await {
                Ok(Ok(_)) => say("greeting received"),
                other => say(&format!("no greeting: {other:?}")),
            }
        }
        "stall" => {
            let mut c = socks_connect(socks).await?;
            c.write_all(b"one").await?;
            let mut echo = [0; 3];
            c.read_exact(&mut echo).await?;
            drop(c);
            sleep(Duration::from_secs(1)).await;
            behaviour.silent.store(true, Ordering::SeqCst);
            say("the server is silent from now on; opening a stream on the reused session");
            let mut c = socks_connect(socks).await?;
            c.write_all(b"two").await?;
            let mut buf = [0; 3];
            let got = timeout(Duration::from_secs(90), c.read(&mut buf)).await;
            say(&format!("the program's read gives {got:?}"));
        }
        "slow" => {
            let mut c = socks_connect(socks).await?;
            c.write_all(b"one").await?;
            let mut echo = [0; 3];
            c.read_exact(&mut echo).await?;
            drop(c);
            sleep(Duration::from_secs(1)).await;
            say("a second stream on the reused session; cmdSYNACK comes 5 s late, echoes at once");
            let mut c = socks_connect(socks).await?;
            c.write_all(b"two").await?;
            let mut buf = [0; 3];
            let got = timeout(Duration::from_secs(4), c.read_exact(&mut buf)).await;
            say(&format!("echo: {got:?}"));
            let got = timeout(Duration::from_secs(10), c.read(&mut buf)).await;
            say(&format!("then the program's read gives {got:?}"));
        }
        "idle" | "idle-late" => {
            if name == "idle-late" {
                sleep(Duration::from_secs(15)).await;
            }
            let mut all = Vec::new();
            for _ in 0..8 {
                let mut c = socks_connect(socks).await?;
                c.write_all(b"x").await?;
                all.push(c);
            }
            for c in &mut all {
                let mut echo = [0; 1];
                c.read_exact(&mut echo).await?;
            }
            say("8 streams open; closing them all");
            drop(all);
            let watch = if name == "idle-late" { 120 } else { 150 };
            sleep(Duration::from_secs(watch)).await;
            say(&format!("watched for {watch} s"));
        }
        other => return Err(format!("unknown scenario {other}").into()),
    }
    sleep(Duration::from_millis(300)).await;
    Ok(log.lines.lock().unwrap().clone())
}

/// Runs the named scenarios (default: all) against the named clients
/// (default: both).
pub async fn run(args: &[String], dir: &Path, tls: Arc<ServerConfig>, ca: &str) -> Result<()> {
    let mut clients = Vec::new();
    let mut names = Vec::new();
    for a in args {
        match a.as_str() {
            "sing-box" => clients.push(Client::SingBox),
            "official" => clients.push(Client::Official),
            "basic" | "read-first" | "stall" | "slow" | "idle" | "idle-late" => {
                names.push(a.clone())
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    if clients.is_empty() {
        clients = vec![Client::SingBox, Client::Official];
    }
    if names.is_empty() {
        names = ["basic", "read-first", "stall", "idle"]
            .map(String::from)
            .to_vec();
    }
    for client in clients {
        for name in &names {
            println!("== {} {name}", client.name());
            for line in scenario(client, name, dir, &tls, ca).await? {
                println!("{line}");
            }
        }
    }
    Ok(())
}
