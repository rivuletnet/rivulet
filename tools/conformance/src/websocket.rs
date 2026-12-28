//! `websocket`: Rivulet's WebSocket handshake against Chrome's.
//!
//! The standard answer is `websocket-handshake.json`: Chrome's request
//! headers and their order as Chromium builds them at naiveproxy's pinned
//! commit (the files it lists; `upstream compare` reports their changes
//! under "websocket"). The command captures Rivulet's request on loopback
//! three ways (plain to a remote-looking host, plain to localhost, over
//! TLS) and compares header names, order and values. `--chrome PATH` also
//! captures that Chrome (headless, with a throwaway profile) the same
//! ways and compares it to the answer, to see the answer still matches a
//! real browser.
use crate::{Result, h2::trust, interop::Report, upstream};
use rivulet_core::{
    buf::BufPool,
    cancel::CancellationToken,
    component::{BoxFuture, BuildContext, ResolveStrategy, Resolver},
    error::FlowError,
    flow::FlowContext,
};
use rivulet_tls::{ChromeProfile, ServerConfig};
use rivulet_transport::{
    DialOptions, SystemDialer,
    carrier::{self, Assembly, Server},
    settings::{Tls, Transport, tls::Requirement},
};
use serde::Deserialize;
use serde_json::json;
use std::{fs, net::IpAddr, path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    sync::mpsc,
    time::timeout,
};

#[derive(Deserialize)]
struct Answer {
    tag: String,
    commit: String,
    headers: Vec<(String, String)>,
    accept_encoding: Encodings,
    verified_with: String,
}

#[derive(Deserialize)]
struct Encodings {
    secure_or_localhost: String,
    plain: String,
}

fn answer() -> Result<Answer> {
    Ok(serde_json::from_str(include_str!(
        "../websocket-handshake.json"
    ))?)
}

/// One way of connecting.
#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    /// The host the request names.
    host: &'static str,
    secure: bool,
}

const CASES: [Case; 3] = [
    Case {
        name: "ws://ws.test",
        host: "ws.test",
        secure: false,
    },
    Case {
        name: "ws://localhost",
        host: "localhost",
        secure: false,
    },
    Case {
        name: "wss://naive.test",
        host: "naive.test",
        secure: true,
    },
];

/// How strictly values are compared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Strictness {
    /// Rivulet: every value as the answer says.
    Exact,
    /// A real browser: the user agent's shape, any language.
    Browser,
}

fn compare(
    answer: &Answer,
    case: Case,
    port: u16,
    head: &str,
    strictness: Strictness,
) -> std::result::Result<String, String> {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    if !request_line.starts_with("GET /ray ") {
        return Err(format!("request line {request_line:?}"));
    }
    let got: Vec<(String, String)> = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(": "))
        .map(|(n, v)| (n.to_owned(), v.to_owned()))
        .collect();
    let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
    let want: Vec<&str> = answer.headers.iter().map(|(n, _)| n.as_str()).collect();
    if names != want {
        return Err(format!("headers {names:?}, expected {want:?}"));
    }
    let host = format!("{}:{port}", case.host);
    let scheme = if case.secure { "https" } else { "http" };
    let encoding = if case.secure || case.host == "localhost" {
        &answer.accept_encoding.secure_or_localhost
    } else {
        &answer.accept_encoding.plain
    };
    for ((name, value), (_, template)) in got.iter().zip(&answer.headers) {
        let ok = match template.as_str() {
            "{host}" => *value == host,
            "{origin}" => *value == format!("{scheme}://{host}"),
            "{accept_encoding}" => value == encoding,
            "{user_agent}" => match strictness {
                Strictness::Exact => value == ChromeProfile::v154().user_agent(),
                Strictness::Browser => {
                    value.starts_with("Mozilla/5.0 (")
                        && value.contains(") AppleWebKit/537.36 (KHTML, like Gecko) ")
                        && value.contains("Chrome/")
                        && value.contains(".0.0.0 ")
                }
            },
            "{accept_language}" => match strictness {
                Strictness::Exact => value == "en-US,en;q=0.9",
                Strictness::Browser => !value.is_empty(),
            },
            "{key}" => value.len() == 24 && value.ends_with("=="),
            fixed => value == fixed,
        };
        if !ok {
            return Err(format!("{name}: {value:?} does not match {template:?}"));
        }
    }
    Ok(format!("{} headers in Chrome's order", got.len()))
}

/// Reads one request head from `io` and answers `404`.
async fn capture<S: AsyncRead + AsyncWrite + Unpin>(mut io: S) -> std::io::Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if io.read(&mut byte).await? == 0 {
            break;
        }
        head.push(byte[0]);
    }
    io.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await?;
    let _ = io.shutdown().await;
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// The TLS server config for the test certificate with `http/1.1`.
fn tls_server(dir: &Path) -> Result<ServerConfig> {
    trust::server(dir)?;
    Ok(ServerConfig::builder(
        &fs::read(dir.join("leaf.pem"))?,
        &fs::read(dir.join("leaf.key"))?,
    )
    .alpn(&[b"http/1.1"])
    .build()?)
}

/// Every name resolves to loopback.
struct Loopback;
impl Resolver for Loopback {
    fn resolve<'a>(
        &'a self,
        _: &'a rivulet_core::addr::DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, std::result::Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Ok(vec![IpAddr::from([127, 0, 0, 1])]) })
    }
}

/// Rivulet's request for `case`, captured on a loopback port.
async fn ours(case: Case, dir: &Path) -> Result<(u16, String)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let config = case.secure.then(|| tls_server(dir)).transpose()?;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await?;
        match config {
            Some(config) => {
                capture(config.accept(socket).await.map_err(std::io::Error::other)?).await
            }
            None => capture(socket).await,
        }
    });
    let mut errors = Vec::new();
    let tls_value = case.secure.then(|| {
        json!({"enabled": true, "server_name": case.host, "certificate_path": dir.join("ca.pem")})
    });
    let tls = Tls::parse(
        tls_value.as_ref(),
        "/tls",
        Requirement::Optional,
        &mut errors,
    );
    let transport = Transport::parse(
        &json!({"type": "ws", "path": "/ray"}),
        "/transport",
        &mut errors,
    );
    if !errors.is_empty() {
        return Err(format!("{errors:?}").into());
    }
    let extra_ca = match &tls {
        Some(tls) => tls.certificates(None, "tls.certificate_path")?,
        None => None,
    };
    let pool = BufPool::new(16 << 20);
    let resolver: Arc<dyn Resolver> = Arc::new(Loopback);
    let cancel = CancellationToken::new();
    let dialer = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        cancel.clone(),
        DialOptions::default(),
    ));
    let ctx = BuildContext::new(dialer, resolver, pool, cancel.clone());
    let server_ = Server::parse(case.host, port)?;
    let connector = carrier::assemble(
        Assembly {
            server: server_.clone(),
            tls: tls.as_ref(),
            extra_ca: extra_ca.as_deref(),
            alpn: &[],
            transport: transport.as_ref(),
        },
        &ctx,
    )
    .map_err(|e| e.to_string())?;
    let flow: FlowContext = server_.flow(rivulet_core::tag::Tag::new("websocket")?);
    // The capture answers 404: the handshake is refused, as expected.
    let _ = connector.connect(&flow).await;
    cancel.cancel();
    let head = timeout(Duration::from_secs(10), server).await???;
    Ok((port, head))
}

const PAGE: &str = "<html><script>new WebSocket(location.protocol.replace('http','ws')+'//'+location.host+'/ray')</script></html>";

/// Serves the page that opens the WebSocket, and captures the upgrade.
async fn chrome_server(
    listener: TcpListener,
    config: Option<ServerConfig>,
    found: mpsc::UnboundedSender<String>,
) {
    while let Ok((socket, _)) = listener.accept().await {
        let (config, found) = (config.clone(), found.clone());
        tokio::spawn(async move {
            async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
                mut io: S,
                found: mpsc::UnboundedSender<String>,
            ) -> std::io::Result<()> {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if io.read(&mut byte).await? == 0 {
                        return Ok(());
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                if head.starts_with("GET /ray ") {
                    let _ = found.send(head);
                    io.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                } else {
                    io.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                            PAGE.len()
                        )
                        .as_bytes(),
                    )
                    .await?;
                }
                io.shutdown().await
            }
            let _ = match config {
                Some(config) => match config.accept(socket).await {
                    Ok(tls) => serve(tls, found).await,
                    Err(_) => Ok(()),
                },
                None => serve(socket, found).await,
            };
        });
    }
}

/// That Chrome's request for `case`.
async fn chrome(path: &Path, case: Case, dir: &Path) -> Result<(u16, String)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let config = case.secure.then(|| tls_server(dir)).transpose()?;
    let (found, mut heads) = mpsc::unbounded_channel();
    let server = tokio::spawn(chrome_server(listener, config.clone(), found));
    let profile = tempfile::Builder::new().prefix("chrome-").tempdir()?;
    let scheme = if case.secure { "https" } else { "http" };
    let mut child = Command::new(path)
        .arg("--headless=new")
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg("--no-first-run")
        .arg("--ignore-certificate-errors")
        .arg(format!("--host-resolver-rules=MAP {} 127.0.0.1", case.host))
        .arg("--virtual-time-budget=5000")
        .arg("--dump-dom")
        .arg(format!("{scheme}://{}:{port}/", case.host))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let head = timeout(Duration::from_secs(30), heads.recv()).await;
    let _ = child.kill().await;
    server.abort();
    match head {
        Ok(Some(head)) => Ok((port, head)),
        _ => Err("Chrome did not open the WebSocket".into()),
    }
}

/// `websocket [--chrome PATH]`.
pub async fn run(args: &[String]) -> Result<()> {
    let chrome_path = match args {
        [] => None,
        [flag, path] if flag == "--chrome" => Some(Path::new(path).to_owned()),
        _ => return Err("usage: websocket [--chrome PATH]".into()),
    };
    let answer = answer()?;
    let pinned = upstream::pinned();
    if answer.commit != pinned.commit {
        return Err(format!(
            "websocket-handshake.json is for {} ({}), the pinned naiveproxy is {} ({}): re-derive it",
            answer.tag, answer.commit, pinned.tag, pinned.commit
        )
        .into());
    }
    println!(
        "standard answer: Chromium at {} ({}); last checked against {}",
        answer.tag, answer.commit, answer.verified_with
    );
    let mut report = Report {
        rows: vec![],
        failed: false,
    };
    for case in CASES {
        let dir = tempfile::Builder::new().prefix("websocket-").tempdir()?;
        let outcome = match ours(case, dir.path()).await {
            Ok((port, head)) => compare(&answer, case, port, &head, Strictness::Exact)
                .map_err(|e| format!("{e}\n{head}").into()),
            Err(e) => Err(e),
        };
        report.check(&format!("rivulet {}", case.name), outcome);
    }
    if let Some(path) = &chrome_path {
        let version = std::process::Command::new(path)
            .arg("--version")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        println!("browser: {version}");
        for case in CASES {
            let dir = tempfile::Builder::new().prefix("websocket-").tempdir()?;
            let outcome = match chrome(path, case, dir.path()).await {
                Ok((port, head)) => compare(&answer, case, port, &head, Strictness::Browser)
                    .map_err(|e| format!("{e}\n{head}").into()),
                Err(e) => Err(e),
            };
            report.check(&format!("chrome {}", case.name), outcome);
        }
    }
    for (name, line) in &report.rows {
        println!("  {name:<24} {line}");
    }
    if report.failed {
        return Err("the WebSocket handshake differs".into());
    }
    Ok(())
}
