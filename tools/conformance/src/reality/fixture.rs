//! Loopback fixtures shared by the REALITY conformance and end-to-end tests.
use serde_json::{Value, json};
use std::{fs, net::SocketAddr, path::Path, process::Stdio, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::{Instant, sleep},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) const LOOPBACK: &str = "127.0.0.1:0";
pub(crate) const SERVER_NAME: &str = "naive.test";
pub(crate) const VLESS_UUID: &str = "00000000-0000-4000-8000-000000000001";
const SHORT_ID: &str = "0123456789abcdef";
// RFC 7748 section 6.1 test keys, used only by loopback fixtures.
const PRIVATE: &str = "dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo";
const PUBLIC: &str = "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmo";

pub(crate) fn client_tls(directory: &Path) -> Value {
    json!({
        "enabled": true, "server_name": SERVER_NAME,
        "certificate_path": directory.join("certificate.pem"),
        "reality": {"enabled": true, "public_key": PUBLIC, "short_id": SHORT_ID},
    })
}

pub(crate) async fn certificate(dir: &Path) -> Result<()> {
    let names = std::iter::once(format!("DNS:{SERVER_NAME}"))
        .chain((0..120).map(|i| format!("DNS:{i}.reality-fixture.example.test")))
        .collect::<Vec<_>>()
        .join(",");
    let output = Command::new("openssl")
        .current_dir(dir)
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-sha256",
            "-days",
            "1",
            "-subj",
            "/CN=naive.test",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            &format!("subjectAltName={names}"),
            "-keyout",
            "private.pem",
            "-out",
            "certificate.pem",
        ])
        .output()
        .await?;
    if !output.status.success() {
        return Err(format!("openssl req: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(())
}

pub(crate) async fn openssl_target(dir: &Path, groups: &str) -> Result<(Child, SocketAddr)> {
    let addr = TcpListener::bind(LOOPBACK).await?.local_addr()?;
    let log = fs::File::create(dir.join("target.log"))?;
    let mut child = Command::new("openssl")
        .current_dir(dir)
        .args([
            "s_server",
            "-accept",
            &addr.to_string(),
            "-tls1_3",
            "-groups",
            groups,
            "-alpn",
            "h2",
            "-servername",
            SERVER_NAME,
            "-cert",
            "certificate.pem",
            "-key",
            "private.pem",
            "-cert2",
            "certificate.pem",
            "-key2",
            "private.pem",
            "-num_tickets",
            "2",
            "-www",
            "-state",
        ])
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?;
    wait_until_listening(&mut child, addr, "openssl s_server").await?;
    Ok((child, addr))
}

async fn wait_until_listening(child: &mut Child, addr: SocketAddr, name: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(addr).await.is_err() {
        if let Some(status) = child.try_wait()? {
            return Err(format!("{name} exited with {status}").into());
        }
        if Instant::now() >= deadline {
            return Err(format!("{name} did not listen on {addr}").into());
        }
        sleep(Duration::from_millis(25)).await;
    }
    Ok(())
}

pub(crate) async fn start_xray(
    binary: &Path,
    dir: &Path,
    target: SocketAddr,
    overrides: &Value,
    flow: Option<&str>,
) -> Result<(Child, SocketAddr)> {
    let addr = TcpListener::bind(LOOPBACK).await?.local_addr()?;
    let mut reality = json!({
        "show": true, "target": target.to_string(), "xver": 0,
        "serverNames": [SERVER_NAME], "privateKey": PRIVATE, "shortIds": [SHORT_ID],
    });
    if let Some(overrides) = overrides.as_object() {
        reality
            .as_object_mut()
            .expect("fixture settings are an object")
            .extend(overrides.clone());
    }
    let mut client = json!({"id": VLESS_UUID});
    if let Some(flow) = flow {
        client["flow"] = json!(flow);
    }
    let config = json!({
        "log": {"loglevel": "debug"},
        "inbounds": [{
            "protocol": "vless", "listen": "127.0.0.1", "port": addr.port(),
            "settings": {"clients": [client], "decryption": "none"},
            "streamSettings": {"network": "raw", "security": "reality", "realitySettings": reality},
        }],
        "outbounds": [{
            "protocol": "freedom",
            "settings": {"finalRules": [
                {"action": "allow", "ip": ["127.0.0.0/8"]},
                {"action": "block", "blockDelay": "0"},
            ]},
        }],
    });
    let path = dir.join("xray.json");
    fs::write(&path, serde_json::to_vec_pretty(&config)?)?;
    let log = fs::File::create(dir.join("xray.log"))?;
    let mut child = Command::new(fs::canonicalize(binary)?)
        .arg("run")
        .arg("-c")
        .arg(path)
        .env("SSL_CERT_FILE", dir.join("certificate.pem"))
        .env("XRAY_BUF_SPLICE", "disable")
        .env("XRAY_LOCATION_ASSET", dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?;
    wait_until_listening(&mut child, addr, "Xray").await?;
    // Give the server's startup probe a chance to collect ticket record lengths.
    sleep(Duration::from_millis(250)).await;
    Ok((child, addr))
}
