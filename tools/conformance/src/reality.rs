//! REALITY interoperability with Xray and loopback TLS target sites.
pub(crate) mod fixture;

use crate::{Result, fetch::xray_binary, interop, vless};
use fixture::LOOPBACK;
use rivulet_core::{addr::Target, buf::BufPool, error::FlowErrorKind, flow::Network};
use serde_json::json;
use std::{
    fs,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    task::JoinHandle,
    time::{sleep, timeout},
};

pub(crate) async fn client_hello() -> Result<Vec<u8>> {
    let mut tls = fixture::client_tls(Path::new(""));
    tls.as_object_mut()
        .expect("fixture TLS settings")
        .remove("certificate_path");
    vless::client_hello(json!({"tls": tls})).await
}

async fn mldsa_key() -> Result<(String, String)> {
    let output = Command::new(xray_binary()).arg("mldsa65").output().await?;
    if !output.status.success() {
        return Err("xray mldsa65 failed".into());
    }
    let output = String::from_utf8(output.stdout)?;
    let field = |name: &str| {
        output
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(|s| s.trim().to_owned())
            .ok_or_else(|| format!("missing {name} in xray mldsa65 output"))
    };
    Ok((field("Seed:")?, field("Verify:")?))
}

async fn combined_target(dir: &Path) -> Result<(JoinHandle<()>, SocketAddr)> {
    let server = rivulet_tls::ServerConfig::builder(
        &fs::read(dir.join("certificate.pem"))?,
        &fs::read(dir.join("private.pem"))?,
    )
    .alpn(&[b"h2"])
    .build()?;
    let listener = TcpListener::bind(LOOPBACK).await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let server = server.clone();
            tokio::spawn(async move {
                let _ = timeout(Duration::from_secs(3), server.accept(stream)).await;
            });
        }
    });
    Ok((task, addr))
}

// Observe the encrypted records Xray sends before the VLESS request. The
// OpenSSL target sends the handshake in four encrypted records. Once those
// arrive, subsequent records before the request are empty cover traffic.
async fn record_tap(
    upstream: SocketAddr,
) -> Result<(JoinHandle<()>, SocketAddr, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind(LOOPBACK).await?;
    let addr = listener.local_addr()?;
    let records = Arc::new(AtomicUsize::new(0));
    let count = records.clone();
    let task = tokio::spawn(async move {
        let Ok((client, _)) = listener.accept().await else {
            return;
        };
        let Ok(peer) = TcpStream::connect(upstream).await else {
            return;
        };
        let (mut client_recv, mut client_send) = client.into_split();
        let (mut peer_recv, mut peer_send) = peer.into_split();
        let upload = async {
            tokio::io::copy(&mut client_recv, &mut peer_send).await?;
            peer_send.shutdown().await
        };
        let download = async {
            let mut header = [0; 5];
            let mut payload = Vec::new();
            while peer_recv.read_exact(&mut header).await.is_ok() {
                payload.resize(usize::from(u16::from_be_bytes([header[3], header[4]])), 0);
                peer_recv.read_exact(&mut payload).await?;
                if header[0] == 23 {
                    count.fetch_add(1, Ordering::Relaxed);
                }
                client_send.write_all(&header).await?;
                client_send.write_all(&payload).await?;
            }
            client_send.shutdown().await
        };
        let _ = tokio::try_join!(upload, download);
    });
    Ok((task, addr, records))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Basic,
    Mldsa,
    WrongMldsa,
    ShortId,
    PublicKey,
    EmptyShortId,
    Clock,
    Version,
    X25519,
    Combined,
    EmptyRecords,
    Untrusted,
    RetryRequest,
}

impl Case {
    fn name(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            Self::Mldsa => "mldsa",
            Self::WrongMldsa => "wrong-mldsa",
            Self::ShortId => "short-id",
            Self::PublicKey => "public-key",
            Self::EmptyShortId => "empty-short-id",
            Self::Clock => "clock",
            Self::Version => "version",
            Self::X25519 => "x25519",
            Self::Combined => "combined",
            Self::EmptyRecords => "empty-records",
            Self::Untrusted => "untrusted",
            Self::RetryRequest => "retry-request",
        }
    }

    fn failure(self) -> Option<(FlowErrorKind, &'static str)> {
        match self {
            Self::Basic | Self::Mldsa | Self::X25519 | Self::Combined | Self::EmptyRecords => None,
            Self::WrongMldsa => Some((FlowErrorKind::Certificate, "ML-DSA-65")),
            Self::Untrusted => Some((FlowErrorKind::Certificate, "failed validation")),
            Self::RetryRequest => Some((FlowErrorKind::Protocol, "HelloRetryRequest")),
            _ => Some((FlowErrorKind::Auth, "genuine target-site certificate")),
        }
    }
}

async fn exercise(dir: &Path, case: Case) -> Result<()> {
    fs::create_dir_all(dir)?;
    let dir = fs::canonicalize(dir)?;
    fixture::certificate(&dir).await?;
    let mut tls = fixture::client_tls(&dir);
    let mut config = json!({});
    match case {
        Case::Basic => {
            config["minClientVer"] = json!("26.11.9");
            config["maxClientVer"] = json!("26.11.9");
        }
        Case::Mldsa | Case::WrongMldsa => {
            let (seed, public) = mldsa_key().await?;
            config["mldsa65Seed"] = json!(seed);
            tls["reality"]["mldsa65_verify"] = json!(if case == Case::Mldsa {
                public
            } else {
                mldsa_key().await?.1
            });
        }
        Case::ShortId | Case::Untrusted => {
            tls["reality"]["short_id"] = json!("1123456789abcdef");
            if case == Case::Untrusted {
                tls.as_object_mut()
                    .expect("fixture TLS settings")
                    .remove("certificate_path");
            }
        }
        Case::PublicKey => {
            // The other public key from RFC 7748 section 6.1.
            tls["reality"]["public_key"] = json!("3p7bfXt9wbTTW2HC7OQ1Nz-DQ8hbeGdNr8fhRviCt08");
        }
        Case::EmptyShortId => tls["reality"]["short_id"] = json!(""),
        Case::Version => config["minClientVer"] = json!("26.11.10"),
        Case::Clock => config["maxTimeDiff"] = json!(1),
        _ => {}
    }

    let (_openssl, combined, target) = if case == Case::Combined {
        let (task, addr) = combined_target(&dir).await?;
        (None, Some(task), addr)
    } else {
        let groups = match case {
            Case::X25519 => "X25519",
            Case::RetryRequest => "P-256",
            _ => "X25519MLKEM768:X25519",
        };
        let (target, addr) = fixture::openssl_target(&dir, groups).await?;
        (Some(target), None, addr)
    };
    let outcome = async {
        let (_xray, addr) = if case == Case::RetryRequest {
            // Connect directly to force an actual HelloRetryRequest; Xray
            // may instead close the connection when its target wants one.
            (None, target)
        } else {
            let (xray, addr) =
                fixture::start_xray(&xray_binary(), &dir, target, &config, None).await?;
            (Some(xray), addr)
        };
        if case == Case::Clock {
            // A 1 ms window around a whole-second timestamp. Start far
            // from the second boundary so truncation produces real skew.
            loop {
                let millis = SystemTime::now()
                    .duration_since(UNIX_EPOCH)?
                    .subsec_millis();
                if (200..800).contains(&millis) {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        }
        let pool = BufPool::new(8 << 20);
        let options = json!({"tls": tls});
        let mut tap = None;
        let tcp_port = if case == Case::EmptyRecords {
            let (task, observed, count) = record_tap(addr).await?;
            tap = Some((task, count));
            observed.port()
        } else {
            addr.port()
        };
        let dialer = vless::build(tcp_port, options.clone(), &pool)?;
        let (echo, _ended) = interop::echo().await?;
        let echo = Target::Socket(echo);
        let flow = vless::flow(Network::Tcp, LOOPBACK.parse()?, echo.clone());
        let connection = dialer.connect(&flow, &echo).await;
        if let Some((kind, message)) = case.failure() {
            return match connection {
                Err(error) if error.kind == kind && error.to_string().contains(message) => Ok(()),
                result => {
                    Err(format!("expected {kind:?} containing {message:?}, got {result:?}").into())
                }
            };
        }
        let connection = connection?;
        if let Some((_, count)) = &tap {
            timeout(Duration::from_secs(2), async {
                while count.load(Ordering::Relaxed) < 5 {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .map_err(|_| "Xray sent no post-handshake cover record before the VLESS request")?;
            println!(
                "  observed {} encrypted records before any VLESS request",
                count.load(Ordering::Relaxed)
            );
        }
        interop::round_trip(connection, &pool, &interop::pattern(1, 256 << 10)).await?;
        if let Some((task, _)) = tap {
            task.abort();
        }
        let udp_dialer = vless::build(addr.port(), options, &pool)?;
        vless::udp_round_trip(udp_dialer.as_ref(), &pool, 4095).await?;
        verify_target_flight(&dir, case)
    }
    .await;
    if let Some(task) = combined {
        task.abort();
    }
    outcome
}

fn verify_target_flight(dir: &Path, case: Case) -> Result<()> {
    if !matches!(
        case,
        Case::Basic | Case::X25519 | Case::Combined | Case::EmptyRecords
    ) {
        return Ok(());
    }
    if case == Case::EmptyRecords
        && !fs::read_to_string(dir.join("target.log"))?.contains("write session ticket")
    {
        return Err("OpenSSL did not send any session tickets to the Xray startup probes".into());
    }
    let log = fs::read_to_string(dir.join("xray.log"))?;
    let encrypted = log
        .lines()
        .find_map(|line| {
            line.split_once("Encrypted Extensions: ")?
                .1
                .parse::<usize>()
                .ok()
        })
        .ok_or("Xray did not report the target's EncryptedExtensions record")?;
    if (encrypted > 512) != (case == Case::Combined) {
        return Err(format!("unexpected encrypted handshake record length {encrypted}").into());
    }
    let hybrid = if case == Case::X25519 {
        "false"
    } else {
        "true"
    };
    if !log.contains(&format!(
        "is using X25519MLKEM768 for TLS' communication: {hybrid}"
    )) {
        return Err("Xray negotiated the wrong key exchange group".into());
    }
    Ok(())
}

pub(crate) async fn run(names: &[String]) -> Result<()> {
    let cases = [
        Case::Basic,
        Case::Mldsa,
        Case::WrongMldsa,
        Case::ShortId,
        Case::PublicKey,
        Case::EmptyShortId,
        Case::Clock,
        Case::Version,
        Case::X25519,
        Case::Combined,
        Case::EmptyRecords,
        Case::Untrusted,
        Case::RetryRequest,
    ];
    if !xray_binary().is_file() {
        return Err("missing Xray fixture; run fetch first".into());
    }
    let cases = if names.is_empty() {
        cases
            .into_iter()
            .filter(|case| *case != Case::EmptyRecords || cfg!(target_os = "linux"))
            .collect()
    } else {
        names
            .iter()
            .map(|name| {
                cases
                    .iter()
                    .copied()
                    .find(|case| case.name() == name)
                    .ok_or_else(|| format!("unknown REALITY scenario {name}"))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    let mut failed = false;
    for case in cases {
        let dir = Path::new("target/agent/conformance/reality").join(case.name());
        match timeout(Duration::from_secs(15), exercise(&dir, case)).await {
            Ok(Ok(())) => println!("REALITY {}: passed", case.name()),
            result => {
                eprintln!(
                    "REALITY {}: {result:?}; logs in {}",
                    case.name(),
                    dir.display()
                );
                failed = true;
            }
        }
    }
    if failed {
        return Err("REALITY interop checks failed".into());
    }
    Ok(())
}
