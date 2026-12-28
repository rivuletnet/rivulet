//! Loopback Vision interoperability against release binaries.
mod wire;
use crate::{
    Result,
    fetch::xray_binary,
    h2::trust,
    interop,
    reality::fixture,
    transport::client_tls,
    vless::{self, Peer, Profile},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    compat,
    component::Dialer,
    error::FlowErrorKind,
    flow::Network,
};
use rivulet_tls::{ChromeProfile, ClientConfig, RootStore, ServerName};
use serde_json::{Value, json};
use std::{
    fs,
    net::SocketAddr,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UdpSocket},
    process::Command,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

const FLOW: &str = "xtls-rprx-vision";
const LOOPBACK: &str = "127.0.0.1:0";
const SOURCE: &str = "127.0.0.1:0";
const RAW_DOWN: &[u8] = b"vision test target raw suffix";
const HANDOFF_KIND: u8 = 23;

type Tape = Arc<Mutex<Vec<u8>>>;

struct Relay {
    addr: SocketAddr,
    upload: Tape,
    download: Tape,
    task: JoinHandle<()>,
}

impl Relay {
    async fn start(port: u16, split: bool) -> Result<Self> {
        let listener = TcpListener::bind(LOOPBACK).await?;
        let addr = listener.local_addr()?;
        let upload = Tape::default();
        let download = Tape::default();
        let (up, down) = (upload.clone(), download.clone());
        let task = tokio::spawn(async move {
            let (client, _) = listener.accept().await.unwrap();
            let peer = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            client.set_nodelay(true).unwrap();
            peer.set_nodelay(true).unwrap();
            let (client_in, client_out) = client.into_split();
            let (peer_in, peer_out) = peer.into_split();
            let (up, down) = tokio::join!(
                relay(client_in, peer_out, up, false),
                relay(peer_in, client_out, down, split),
            );
            if let Err(error) = up.and(down) {
                eprintln!("Vision capture relay ended: {error}");
            }
        });
        Ok(Self {
            addr,
            upload,
            download,
            task,
        })
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn relay(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
    capture: Tape,
    split: bool,
) -> std::io::Result<()> {
    let marker = record(HANDOFF_KIND, RAW_DOWN);
    let mut bytes = vec![0; 64 << 10];
    loop {
        let n = read.read(&mut bytes).await?;
        if n == 0 {
            return write.shutdown().await;
        }
        let data = &bytes[..n];
        capture.lock().unwrap().extend_from_slice(data);
        if split && let Some(offset) = data.windows(marker.len()).position(|w| w == marker) {
            write.write_all(&data[..offset + 3]).await?;
            sleep(Duration::from_millis(15)).await;
            write.write_all(&data[offset + 3..]).await?;
        } else {
            write.write_all(data).await?;
        }
    }
}

fn record(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind, 3, 3];
    bytes.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn server_hello(cipher: u16, version: &[u8]) -> Vec<u8> {
    let mut hello = vec![3, 3];
    hello.extend([0xab; 32]);
    hello.push(32);
    hello.extend([0x25; 32]);
    hello.extend(cipher.to_be_bytes());
    hello.push(0);
    hello.extend((version.len() as u16).to_be_bytes());
    hello.extend_from_slice(version);
    let mut handshake = vec![2, 0, 0, hello.len() as u8];
    handshake.extend(hello);
    record(22, &handshake)
}

const TLS13: &[u8] = &[0, 43, 0, 2, 3, 4];

#[derive(Clone, Copy)]
enum Inner {
    Tls13(u16),
    Tls12,
    MisplacedVersion,
    EarlyAndResumed,
}

impl Inner {
    fn server_hello(self) -> Vec<u8> {
        match self {
            Self::Tls13(cipher) => server_hello(cipher, TLS13),
            Self::Tls12 => server_hello(0xc030, &[]),
            Self::MisplacedVersion => server_hello(0x1301, &[0xff, 0xfe, 0, 6, 0, 43, 0, 2, 3, 4]),
            Self::EarlyAndResumed => server_hello(0x1301, &[0, 43, 0, 2, 3, 4, 0, 41, 0, 2, 0, 0]),
        }
    }

    fn should_handoff(self) -> (bool, bool) {
        match self {
            Self::Tls13(0x1305) | Self::Tls12 => (false, false),
            Self::Tls13(_) | Self::EarlyAndResumed => (true, true),
            Self::MisplacedVersion => (false, true),
        }
    }
}

async fn copy_exact(
    send: &mut (impl AsyncWrite + Unpin),
    recv: &mut (impl AsyncRead + Unpin),
    data: &[u8],
) -> Result<()> {
    send.write_all(data).await?;
    send.flush().await?;
    read_exact(recv, data).await
}

async fn read_exact(recv: &mut (impl AsyncRead + Unpin), data: &[u8]) -> Result<()> {
    let mut received = vec![0; data.len()];
    recv.read_exact(&mut received).await?;
    if received != data {
        return Err(format!(
            "inner stream changed {} bytes: received {received:?}",
            data.len()
        )
        .into());
    }
    Ok(())
}

async fn copy_tls_direction(
    send: &mut (impl AsyncWrite + Unpin),
    recv: &mut (impl AsyncRead + Unpin),
    suffix: &[u8],
) -> Result<()> {
    copy_exact(
        send,
        recv,
        &record(HANDOFF_KIND, b"outer protected trigger"),
    )
    .await?;
    copy_exact(send, recv, suffix).await
}

fn expected_suffix(tape: &Tape, suffix: &[u8], switched: bool, direction: &str) -> Result<()> {
    let bytes = tape.lock().unwrap();
    let observed = bytes
        .windows(suffix.len())
        .position(|window| window == suffix);
    if switched != observed.is_some() || (switched && !bytes.ends_with(suffix)) {
        return Err(format!(
            "{direction}: expected direct={switched}; raw suffix at {observed:?}, wire size {}",
            bytes.len()
        )
        .into());
    }
    let trigger = record(HANDOFF_KIND, b"outer protected trigger");
    if bytes.windows(trigger.len()).any(|window| window == trigger) {
        return Err(format!("{direction}: the final Vision frame was not encrypted").into());
    }
    Ok(())
}

async fn transcript(
    dir: &Path,
    port: u16,
    options: Value,
    inner: Inner,
    down_first: bool,
) -> Result<()> {
    let relay = Relay::start(port, true).await?;
    let target = TcpListener::bind(LOOPBACK).await?;
    let address = Target::Socket(target.local_addr()?);
    let pool = BufPool::new(2 << 20);
    let dialer = vless::build(relay.addr.port(), options, &pool)?;
    let flow = vless::flow(Network::Tcp, SOURCE.parse()?, address.clone());
    let mut client = compat::into_tokio(dialer.connect(&flow, &address).await?, pool);

    let hello = record(22, b"\x01\x00\x00\x04test");
    let fragmented = matches!(inner, Inner::EarlyAndResumed);
    let (accepted, sent) = tokio::join!(target.accept(), async {
        if fragmented {
            client.write_all(&hello[..3]).await?;
            client.flush().await?;
            sleep(Duration::from_millis(10)).await;
            client.write_all(&hello[3..]).await?;
        } else {
            client.write_all(&hello).await?;
        }
        client.flush().await
    });
    sent?;
    let mut target = accepted?.0;
    target.set_nodelay(true)?;
    read_exact(&mut target, &hello).await?;
    if fragmented {
        let early = record(HANDOFF_KIND, b"resumed early traffic");
        copy_exact(&mut client, &mut target, &early).await?;
        if relay
            .upload
            .lock()
            .unwrap()
            .windows(early.len())
            .any(|part| part == early)
        {
            return Err("early data switched before the server hello".into());
        }
    }
    copy_exact(&mut target, &mut client, &inner.server_hello()).await?;

    let up = record(HANDOFF_KIND, b"vision test client raw suffix");
    let down = record(HANDOFF_KIND, RAW_DOWN);
    if down_first {
        copy_tls_direction(&mut target, &mut client, &down).await?;
        copy_tls_direction(&mut client, &mut target, &up).await?;
    } else {
        copy_tls_direction(&mut client, &mut target, &up).await?;
        copy_tls_direction(&mut target, &mut client, &down).await?;
    }

    client.shutdown().await?;
    let mut tail = Vec::new();
    target.read_to_end(&mut tail).await?;
    if !tail.is_empty() {
        return Err("target received data after the final uplink record".into());
    }
    target.shutdown().await?;
    client.read_to_end(&mut tail).await?;
    if !tail.is_empty() {
        return Err("client received data after the final downlink record".into());
    }
    expected_suffix(&relay.download, &down, inner.should_handoff().1, "download")?;
    expected_suffix(&relay.upload, &up, inner.should_handoff().0, "upload")?;
    fs::write(dir.join("upload.bin"), &*relay.upload.lock().unwrap())?;
    fs::write(dir.join("download.bin"), &*relay.download.lock().unwrap())?;
    Ok(())
}

async fn native_inner_tls(dir: &Path, port: u16, options: Value) -> Result<()> {
    let inner_dir = dir.join("inner");
    fs::create_dir_all(&inner_dir)?;
    let server = trust::server(&inner_dir)?;
    let client = ClientConfig::builder(ChromeProfile::v154())
        .root_store(RootStore::from_pem(&fs::read(inner_dir.join("ca.pem"))?)?)
        .build()?;
    let listener = TcpListener::bind(LOOPBACK).await?;
    let address = Target::Socket(listener.local_addr()?);
    let pool = BufPool::new(2 << 20);
    let dialer = vless::build(port, options, &pool)?;
    let flow = vless::flow(Network::Tcp, SOURCE.parse()?, address.clone());
    let tunnel = compat::into_tokio(dialer.connect(&flow, &address).await?, pool);
    let name = ServerName::Dns(fixture::SERVER_NAME.into());
    let (client, server) = tokio::join!(client.connect(&name, tunnel), async {
        server.accept(listener.accept().await.unwrap().0).await
    });
    let mut client = client?;
    let mut server = server?;
    if client.protocol_version() != "TLSv1.3" {
        return Err("inner TLS 1.3 was not negotiated".into());
    }
    let mut bytes = [0; 4096];
    for seed in 0..4 {
        let data = interop::pattern(seed, bytes.len());
        client.write_all(&data).await?;
        client.flush().await?;
        server.read_exact(&mut bytes).await?;
        if data != bytes {
            return Err("inner TLS upload changed".into());
        }
        server.write_all(&bytes).await?;
        server.flush().await?;
        read_exact(&mut client, &data).await?;
    }
    Ok(())
}

async fn openssl_inner(dir: &Path, port: u16, options: Value, case: &str) -> Result<()> {
    let retry = case == "openssl-retry";
    let tls12 = case == "openssl-tls12";
    let cipher = match case {
        "openssl-ccm" => "TLS_AES_128_CCM_SHA256",
        "openssl-ccm8" => "TLS_AES_128_CCM_8_SHA256",
        _ => "TLS_AES_128_GCM_SHA256",
    };
    let version = if tls12 { "-tls1_2" } else { "-tls1_3" };
    let groups = if retry { "P-384" } else { "X25519" };
    let target = TcpListener::bind(LOOPBACK).await?.local_addr()?;
    let log = fs::File::create(dir.join("openssl-server.log"))?;
    let mut server = Command::new("openssl");
    server.current_dir(dir).args([
        "s_server",
        "-accept",
        &target.to_string(),
        version,
        "-groups",
        groups,
        "-cert",
        "leaf.pem",
        "-key",
        "leaf.key",
        "-rev",
        "-quiet",
    ]);
    if !tls12 {
        server.args(["-ciphersuites", cipher]);
    }
    if case == "openssl-ccm8" {
        server.args(["-cipher", "DEFAULT:@SECLEVEL=0"]);
    }
    let mut server = server
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?;
    for i in 0..100 {
        if TcpStream::connect(target).await.is_ok() {
            break;
        }
        if let Some(exit) = server.try_wait()? {
            return Err(format!("OpenSSL target exited: {exit}").into());
        }
        if i == 99 {
            return Err("OpenSSL target did not start".into());
        }
        sleep(Duration::from_millis(10)).await;
    }
    let proxy = Relay::start(port, false).await?;
    let inner = Relay::start(target.port(), false).await?;
    let target = Target::Socket(inner.addr);
    let pool = BufPool::new(2 << 20);
    let dialer = vless::build(proxy.addr.port(), options, &pool)?;
    let flow = vless::flow(Network::Tcp, SOURCE.parse()?, target.clone());
    let listener = TcpListener::bind(LOOPBACK).await?;
    let address = listener.local_addr()?;
    let bridge = async {
        let (mut socket, _) = listener.accept().await?;
        let mut vless = compat::into_tokio(dialer.connect(&flow, &target).await?, pool);
        tokio::io::copy_bidirectional(&mut socket, &mut vless).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let test = async {
        let log = fs::File::create(dir.join("openssl-client.log"))?;
        let mut client = Command::new("openssl");
        client.current_dir(dir).args([
            "s_client",
            "-connect",
            &address.to_string(),
            version,
            "-groups",
            "X25519:P-384",
            "-verify_return_error",
            "-servername",
            "naive.test",
            "-CAfile",
            "ca.pem",
            "-quiet",
        ]);
        if !tls12 {
            client.args(["-ciphersuites", cipher]);
        }
        if case == "openssl-ccm8" {
            client.args(["-cipher", "DEFAULT:@SECLEVEL=0"]);
        }
        let mut client = client
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = client.stdin.take().ok_or("missing OpenSSL client stdin")?;
        let mut stdout = BufReader::new(
            client
                .stdout
                .take()
                .ok_or("missing OpenSSL client stdout")?,
        );
        for n in 0..5 {
            let line = format!("OpenSSL Vision interop {n}");
            stdin.write_all(line.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await?;
            let mut received = String::new();
            stdout.read_line(&mut received).await?;
            let expected: String = line.chars().rev().chain(['\n']).collect();
            if received != expected {
                return Err(format!("OpenSSL inner TLS echo differed: {received:?}").into());
            }
        }
        let direct = !tls12 && case != "openssl-ccm8";
        let up = inner.upload.lock().unwrap();
        let down = inner.download.lock().unwrap();
        fs::write(dir.join("target-upload.bin"), &*up)?;
        fs::write(dir.join("target-download.bin"), &*down)?;
        if retry
            && !down
                .windows(8)
                .any(|part| part == [0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11])
        {
            return Err("OpenSSL did not send HelloRetryRequest".into());
        }
        for (tape, target, direction) in [
            (&proxy.upload, up.as_slice(), "upload"),
            (&proxy.download, down.as_slice(), "download"),
        ] {
            let suffix = last_tls_record(target).ok_or("missing inner TLS records")?;
            let wire = tape.lock().unwrap();
            if wire.ends_with(suffix) != direct {
                return Err(
                    format!("{direction}: unexpected direct-copy result for {case}").into(),
                );
            }
        }
        Ok(())
    };
    tokio::select! {
        biased;
        result = test => result,
        result = bridge => Err(format!("OpenSSL relay ended during the exchange: {result:?}").into()),
    }
}

fn last_tls_record(mut bytes: &[u8]) -> Option<&[u8]> {
    let mut last = None;
    while let Some(header) = bytes.first_chunk::<5>() {
        let len = 5 + usize::from(u16::from_be_bytes([header[3], header[4]]));
        let Some((record, tail)) = bytes.split_at_checked(len) else {
            break;
        };
        last = Some(record);
        bytes = tail;
    }
    last
}

async fn conventional(dialer: &dyn Dialer, pool: &BufPool, vision: bool) -> Result<()> {
    let greet = interop::greeter().await?;
    let address = Target::Socket(greet);
    let flow = vless::flow(Network::Tcp, SOURCE.parse()?, address.clone());
    let started = Instant::now();
    let mut tunnel = compat::into_tokio(dialer.connect(&flow, &address).await?, pool.clone());
    read_exact(&mut tunnel, b"bye").await?;
    if vision && started.elapsed() < Duration::from_millis(450) {
        return Err("server-first path did not wait for the empty first frame".into());
    }

    let (echo, _) = interop::echo().await?;
    let address = Target::Socket(echo);
    let flow = vless::flow(Network::Tcp, SOURCE.parse()?, address.clone());
    let tunnel = dialer.connect(&flow, &address).await?;
    interop::round_trip(tunnel, pool, &interop::pattern(7, 256 << 10)).await?;
    Ok(())
}

async fn udp(dialer: &dyn Dialer, pool: &BufPool, check_reuse: bool) -> Result<()> {
    let echo = UdpSocket::bind(LOOPBACK).await?;
    let source = UdpSocket::bind(LOOPBACK).await?;
    let flow = vless::flow(
        Network::Udp,
        source.local_addr()?,
        Target::Socket(echo.local_addr()?),
    );
    let mut session = dialer.open_datagrams(&flow).await?;
    let first = vless::udp_exchange(&mut session, &echo, pool, 10).await?;
    for size in [1, 100, 4095, 50, 71, 1200, 7526, 5, 1234, 23, 300, 1] {
        vless::udp_exchange(&mut session, &echo, pool, size).await?;
    }
    if check_reuse {
        drop(session);
        // Give Xray's closed substream time to return the socket to its
        // global-ID table before starting the replacement substream.
        sleep(Duration::from_millis(100)).await;
        let mut reopened = dialer.open_datagrams(&flow).await?;
        let next = vless::udp_exchange(&mut reopened, &echo, pool, 15).await?;
        if next != first {
            return Err(format!("XUDP socket changed on reconnect: {first} -> {next}").into());
        }
    }
    Ok(())
}

async fn udp443(dir: &Path) -> Result<()> {
    let echo = UdpSocket::bind(LOOPBACK).await?;
    let (_xray, port) = vless::start(
        dir,
        Peer::Xray,
        "raw",
        false,
        Profile::VisionRedirect(echo.local_addr()?),
    )
    .await?;
    let pool = BufPool::new(2 << 20);
    let target = Target::Domain(DomainName::new("localhost")?, 443);
    let flow = vless::flow(Network::Udp, SOURCE.parse()?, target.clone());
    let mut options = json!({"tls": client_tls(dir), "flow": FLOW});
    let dialer = vless::build(port, options.clone(), &pool)?;
    let Err(error) = dialer.open_datagrams(&flow).await else {
        return Err("Vision accepted UDP port 443 without the opt-in".into());
    };
    if error.kind != FlowErrorKind::Rejected {
        return Err(error.into());
    }
    options["flow"] = json!("xtls-rprx-vision-udp443");
    let dialer = vless::build(port, options, &pool)?;
    let mut session = dialer.open_datagrams(&flow).await?;
    vless::udp_exchange_target(&mut session, &echo, target, &pool, 1200).await?;
    Ok(())
}

async fn exercise(case: &str, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let dir = fs::canonicalize(dir)?;
    if case == "scripted-fragments" {
        return wire::fragmented_reply(&dir).await;
    }
    if case == "udp443" {
        return udp443(&dir).await;
    }
    let mode = match case {
        "xray-control" | "refused-flow" => Profile::Ordinary,
        "tls12-rejected" => Profile::VisionTls12,
        _ => Profile::Vision,
    };
    let (_target, _peer, port, tls) = if case == "reality" {
        fixture::certificate(&dir).await?;
        let (target, target_addr) = fixture::openssl_target(&dir, "X25519MLKEM768:X25519").await?;
        let (peer, addr) =
            fixture::start_xray(&xray_binary(), &dir, target_addr, &json!({}), Some(FLOW)).await?;
        (Some(target), peer, addr.port(), fixture::client_tls(&dir))
    } else {
        let peer = if case == "sing-box" {
            Peer::SingBox
        } else {
            Peer::Xray
        };
        let (process, port) = vless::start(&dir, peer, "raw", false, mode).await?;
        (None, process, port, client_tls(&dir).expect("TLS fixture"))
    };
    let mut options = json!({"tls": tls, "flow": FLOW});
    if case == "xray-control" || case == "empty-flow" {
        options["flow"] = Value::Null;
    }

    match case {
        "wire-rejections" => wire::rejections(&dir, port).await,
        "uplink-first" => transcript(&dir, port, options, Inner::Tls13(0x1302), false).await,
        "downlink-first" => transcript(&dir, port, options, Inner::Tls13(0x1304), true).await,
        "mixed-directions" => transcript(&dir, port, options, Inner::MisplacedVersion, false).await,
        "ccm8" => transcript(&dir, port, options, Inner::Tls13(0x1305), false).await,
        "inner-tls12" => transcript(&dir, port, options, Inner::Tls12, false).await,
        "early-resume" => transcript(&dir, port, options, Inner::EarlyAndResumed, false).await,
        "openssl-ccm" | "openssl-ccm8" | "openssl-tls12" | "openssl-retry" => {
            openssl_inner(&dir, port, options, case).await
        }
        "reality" | "ordinary-tls" | "sing-box" => {
            if case == "reality" {
                transcript(&dir, port, options.clone(), Inner::Tls13(0x1301), true).await?;
            }

            native_inner_tls(&dir, port, options.clone()).await?;
            let pool = BufPool::new(2 << 20);
            let dialer = vless::build(port, options, &pool)?;
            udp(dialer.as_ref(), &pool, case == "ordinary-tls").await?;
            if case == "ordinary-tls" {
                let echo = UdpSocket::bind("[::1]:0").await?;
                let flow = vless::flow(
                    Network::Udp,
                    SOURCE.parse()?,
                    Target::Socket(echo.local_addr()?),
                );
                let mut session = dialer.open_datagrams(&flow).await?;
                vless::udp_exchange(&mut session, &echo, &pool, 1200).await?;
            }
            Ok(())
        }
        "plain" | "xray-control" => {
            let pool = BufPool::new(2 << 20);
            let dialer = vless::build(port, options, &pool)?;
            conventional(dialer.as_ref(), &pool, case == "plain").await
        }
        "tls12-rejected" | "refused-flow" | "empty-flow" => {
            let pool = BufPool::new(2 << 20);
            let (echo, _) = interop::echo().await?;
            let address = Target::Socket(echo);
            let flow = vless::flow(Network::Tcp, SOURCE.parse()?, address.clone());
            let dialer = vless::build(port, options, &pool)?;
            match dialer.connect(&flow, &address).await {
                Err(error)
                    if case == "tls12-rejected"
                        && error.to_string().contains("requires TLS 1.3") =>
                {
                    Ok(())
                }
                Ok(tunnel) if case != "tls12-rejected" => {
                    let mut tunnel = compat::into_tokio(tunnel, pool);
                    tunnel.write_all(b"must not reach target").await?;
                    tunnel.flush().await?;
                    match tunnel.read_u8().await {
                        Ok(_) => Err("Xray accepted a mismatched flow".into()),
                        Err(_) => Ok(()),
                    }
                }
                result => Err(format!("unexpected Vision failure result {result:?}").into()),
            }
        }
        _ => unreachable!("validated case"),
    }
}

const CASES: &[&str] = &[
    "uplink-first",
    "downlink-first",
    "mixed-directions",
    "ccm8",
    "inner-tls12",
    "early-resume",
    "ordinary-tls",
    "openssl-ccm",
    "openssl-ccm8",
    "openssl-tls12",
    "openssl-retry",
    "reality",
    "sing-box",
    "plain",
    "xray-control",
    "udp443",
    "tls12-rejected",
    "refused-flow",
    "empty-flow",
    "scripted-fragments",
    "wire-rejections",
];

pub(crate) async fn run(requested: &[String]) -> Result<()> {
    let cases = if requested.is_empty() {
        CASES.to_vec()
    } else {
        requested.iter().map(String::as_str).collect()
    };
    let mut failed = false;
    for case in cases {
        if !CASES.contains(&case) {
            return Err(format!("unknown Vision scenario {case:?}").into());
        }
        let dir = Path::new("target/agent/conformance/vision").join(case);
        match timeout(Duration::from_secs(35), exercise(case, &dir)).await {
            Ok(Ok(())) => println!("Vision {case}: passed"),
            result => {
                failed = true;
                eprintln!("Vision {case}: {result:?}; logs in {}", dir.display());
            }
        }
    }
    if failed {
        Err("Vision interoperability checks failed".into())
    } else {
        Ok(())
    }
}
