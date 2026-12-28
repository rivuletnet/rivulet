use crate::{Result, fetch::official_naive};
use rivulet_tls::{ClientConfig, ServerName};
use serde_json::json;
use std::future::Future;
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    time::{sleep, timeout},
};

const LOOPBACK: &str = "127.0.0.1:0";

pub(crate) async fn receive(listener: &TcpListener) -> Result<Vec<u8>> {
    let (mut peer, _) = listener.accept().await?;
    let mut wire = vec![];
    let mut body = vec![];
    loop {
        let mut header = [0; 5];
        peer.read_exact(&mut header).await?;
        let n = u16::from_be_bytes([header[3], header[4]]) as usize;
        if header[0] != 22 || !(1..=16384).contains(&n) || body.len() + n > 65536 {
            return Err("invalid first flight record".into());
        }
        let start = body.len();
        body.resize(start + n, 0);
        peer.read_exact(&mut body[start..]).await?;
        wire.extend(header);
        wire.extend_from_slice(&body[start..]);
        if body.len() >= 4 {
            let len = u32::from_be_bytes([0, body[1], body[2], body[3]]) as usize;
            if body.len() >= len + 4 {
                return Ok(wire);
            }
        }
    }
}

pub async fn rivulet(config: &ClientConfig) -> Result<Vec<u8>> {
    let listener = TcpListener::bind(LOOPBACK).await?;
    let stream = TcpStream::connect(listener.local_addr()?).await?;
    let name = ServerName::Dns("naive.test".into());
    // The capture endpoint closes after the first flight.
    tokio::select! {
        biased;
        wire = receive(&listener) => wire,
        result = config.connect(&name, stream) => Err(format!("TLS ended before capture: {result:?}").into()),
    }
}

pub async fn naive() -> Result<Vec<u8>> {
    let listener = TcpListener::bind(LOOPBACK).await?;
    naive_first_flight("https", listener.local_addr()?.port(), receive(&listener)).await
}

pub(crate) async fn naive_first_flight<T>(
    scheme: &str,
    proxy_port: u16,
    capture: impl Future<Output = Result<T>>,
) -> Result<T> {
    let local = TcpListener::bind(LOOPBACK).await?.local_addr()?;
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("config.json");
    std::fs::write(
        &path,
        json!({
            "listen": format!("socks://{local}"),
            "proxy": format!("{scheme}://user:test@naive.test:{proxy_port}"),
            "host-resolver-rules": "MAP naive.test 127.0.0.1, MAP * ~NOTFOUND"
        })
        .to_string(),
    )?;
    let mut child = Command::new(official_naive())
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let captured = timeout(Duration::from_secs(10), async {
        let mut app = loop {
            if let Some(exit) = child.try_wait()? {
                return Err(format!("naive exited during startup: {exit}").into());
            }
            match TcpStream::connect(local).await {
                Ok(stream) => break stream,
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    sleep(Duration::from_millis(10)).await
                }
                Err(e) => return Err(e.into()),
            }
        };
        app.write_all(&[5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1, 1, 187])
            .await?;
        app.write_all(b"hello").await?;
        capture.await
    })
    .await;
    if child.try_wait()?.is_none() {
        child.kill().await?;
    }
    captured?
}
