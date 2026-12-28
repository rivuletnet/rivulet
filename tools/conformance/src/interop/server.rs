//! Standalone helpers shared with the daemon end-to-end tests.
use crate::Result;
use serde_json::Value;
use std::{fs, net::SocketAddr, path::Path, process::Stdio, time::Duration};
use tokio::{
    net::UdpSocket,
    process::{Child, Command},
    time::{Instant, sleep},
};

pub(crate) async fn free_udp_address() -> Result<SocketAddr> {
    Ok(UdpSocket::bind("127.0.0.1:0").await?.local_addr()?)
}

pub(crate) async fn spawn(
    binary: &Path,
    dir: &Path,
    subcommand: &str,
    ready: &str,
    config: Value,
) -> Result<Child> {
    let config_path = dir.join("server.json");
    fs::write(&config_path, serde_json::to_vec_pretty(&config)?)?;
    let mut command = Command::new(fs::canonicalize(binary)?);
    if subcommand == "server" {
        command
            .args(["--log-level", "debug"])
            .env("HYSTERIA_DISABLE_UPDATE_CHECK", "1");
    }
    command
        .arg(subcommand)
        .arg("-c")
        .arg(fs::canonicalize(config_path)?);
    spawn_command(command, dir, ready).await
}

pub(crate) async fn spawn_command(mut command: Command, dir: &Path, ready: &str) -> Result<Child> {
    let log_path = dir.join("server.log");
    let log = fs::File::create(&log_path)?;
    let fixture = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let logs = fs::read_to_string(&log_path)?;
        if let Some(status) = child.try_wait()? {
            return Err(format!("{fixture} exited with {status}: {logs}").into());
        }
        if logs.contains(ready) {
            return Ok(child);
        }
        if Instant::now() >= deadline {
            return Err(format!("{fixture} did not start: {logs}").into());
        }
        sleep(Duration::from_millis(20)).await;
    }
}
