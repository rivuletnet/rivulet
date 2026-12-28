use super::{Case, Trace};
use crate::{Result, fetch::official_naive};
use serde_json::json;
use std::{fs, net::SocketAddr, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::sleep,
};

pub async fn launch(home: &Path, ca: &Path, server: SocketAddr) -> Result<(Child, SocketAddr)> {
    let addr = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let path = home.join("config.json");
    fs::write(
        &path,
        json!({"listen":format!("socks://{addr}"),
        "proxy":format!("https://user:test@naive.test:{}",server.port()),
        "host-resolver-rules":"MAP naive.test 127.0.0.1, MAP * ~NOTFOUND"})
        .to_string(),
    )?;
    fs::create_dir(home.join("empty-roots"))?;
    let child = Command::new(official_naive())
        .arg(path)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("SSL_CERT_FILE", ca)
        .env("SSL_CERT_DIR", home.join("empty-roots"))
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    Ok((child, addr))
}

async fn connect(socks: SocketAddr, echo: SocketAddr, seed: u8) -> Result<TcpStream> {
    connect_traced(socks, echo, seed, None).await
}

// With `trace`, records when the SOCKS request goes out: naive starts the
// CONNECT once it has read it, and whether that is before a new session is
// ready decides whether its connection races the preamble's.
async fn connect_traced(
    socks: SocketAddr,
    echo: SocketAddr,
    seed: u8,
    trace: Option<&Trace>,
) -> Result<TcpStream> {
    let s = handshake(TcpStream::connect(socks).await?, echo, seed, trace).await?;
    first_echo(s, seed).await
}

async fn handshake(
    mut s: TcpStream,
    echo: SocketAddr,
    seed: u8,
    trace: Option<&Trace>,
) -> Result<TcpStream> {
    s.set_nodelay(true)?;
    s.write_all(&[5, 1, 0]).await?;
    let mut method = [0; 2];
    s.read_exact(&mut method).await?;
    if method != [5, 0] {
        return Err("SOCKS method rejected".into());
    }
    let mut req = vec![5, 1, 0, 1, 127, 0, 0, 1];
    req.extend(echo.port().to_be_bytes());
    req.push(seed);
    s.write_all(&req).await?;
    if let Some(trace) = trace {
        trace.event(0, json!({"event":"socks_request_sent"}))?;
    }
    let mut reply = [0; 10];
    s.read_exact(&mut reply).await?;
    if reply[..4] != [5, 0, 0, 1] {
        return Err(format!("unexpected SOCKS reply {reply:?}").into());
    }
    Ok(s)
}

async fn first_echo(mut s: TcpStream, seed: u8) -> Result<TcpStream> {
    if s.read_u8().await? != seed {
        return Err("first echo mismatch".into());
    }
    Ok(s)
}

async fn exchange(s: &mut TcpStream, data: &[u8]) -> Result<()> {
    s.write_all(data).await?;
    let mut reply = vec![0; data.len()];
    s.read_exact(&mut reply).await?;
    if data != reply {
        return Err("echo mismatch".into());
    }
    Ok(())
}

pub async fn exercise(
    child: &mut super::Client,
    socks: SocketAddr,
    echo: SocketAddr,
    case: Case,
    trace: &Trace,
) -> Result<()> {
    // The listening port is selected by the subprocess. Retry only the TCP
    // connection refused during startup, never a failed SOCKS/TLS exchange.
    let socket = loop {
        child.check()?;
        match TcpStream::connect(socks).await {
            Ok(socket) => break socket,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                sleep(Duration::from_millis(10)).await
            }
            Err(e) => return Err(e.into()),
        }
    };
    let socket = handshake(socket, echo, 42, None).await?;
    if case == Case::Invalid {
        let mut socket = socket;
        let outcome = match socket.read(&mut [0; 1]).await {
            Ok(0) => "eof",
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => "reset",
            Err(e) => return Err(e.into()),
            Ok(_) => return Err("unexpected echo after invalid padding selection".into()),
        };
        trace.event(
            0,
            json!({"event":"invalid_reply_socks_close","outcome":outcome}),
        )?;
        sleep(Duration::from_millis(250)).await;
        return Ok(());
    }
    let mut first = first_echo(socket, 42).await?;
    match case {
        Case::Bulk => {
            let mut data: Vec<_> = (0..131072).map(|j| j as u8).collect();
            for i in 0..576u32 {
                data[..4].copy_from_slice(&i.to_be_bytes());
                exchange(&mut first, &data).await?;
            }
            drop(first);
        }
        Case::Concurrent => {
            let mut second = connect(socks, echo, 43).await?;
            let third = connect(socks, echo, 44);
            tokio::pin!(third);
            let third = tokio::select! {
                result=&mut third=>result?,
                ()=sleep(Duration::from_millis(400))=>{
                    trace.event(0,json!({"event":"release_first_of_two"}))?;
                    drop(first);
                    third.await?
                }
            };
            exchange(&mut second, b"still open").await?;
            drop(third);
        }
        Case::Goaway => {
            // Complete another exchange on the accepted stream after GOAWAY.
            exchange(&mut first, b"after GOAWAY").await?;
            let mut next = connect_traced(socks, echo, 43, Some(trace))
                .await
                .map_err(|e| format!("new stream after GOAWAY: {e}"))?;
            exchange(&mut next, b"new tunnel").await?;
            exchange(&mut first, b"old tunnel").await?;
            drop(first);
        }
        Case::Dormant => {
            trace.event(0, json!({"event":"active_idle_start"}))?;
            let mut byte = [0];
            let outcome = match first.read(&mut byte).await {
                Ok(0) => "idle_socks_eof",
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => "idle_socks_reset",
                Err(e) => return Err(e.into()),
                Ok(_) => return Err("unexpected idle application data".into()),
            };
            trace.event(0, json!({"event":outcome}))?;
        }
        Case::Idle => {
            trace.event(0, json!({"event":"active_idle_start"}))?;
            sleep(Duration::from_secs(16)).await;
            exchange(&mut first, b"awake").await?;
            drop(first);
            trace.event(0, json!({"event":"empty_session_start"}))?;
            sleep(Duration::from_secs(50)).await;
        }
        _ => {
            for i in 1..=10 {
                exchange(&mut first, &[i; 32]).await?;
            }
            drop(first);
            if case != Case::Single {
                let mut warm = connect(socks, echo, 43).await?;
                exchange(&mut warm, b"warm").await?;
            }
        }
    }
    sleep(Duration::from_millis(250)).await;
    Ok(())
}
