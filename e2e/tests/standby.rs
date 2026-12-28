//! `rivulet standby on` under `rivulet supervise`: the ports close, and
//! standby lasts through an upgrade, a crashed kernel and the supervisor
//! restarting on a new executable; resuming listens again. Loopback only; the
//! TUN interface and the system network are covered as root in `tun.rs`.
mod support;
use rustix::process::{Pid, kill_process};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};
use support::*;

const SLOW: Duration = Duration::from_secs(30);

fn supervisor(daemon: &Daemon) -> Value {
    std::fs::read(daemon.path("state/supervisor.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

/// Waits for a running kernel that passes `check` and answers.
fn kernel(daemon: &Daemon, what: &str, mut check: impl FnMut(u32) -> bool) -> u32 {
    let deadline = Instant::now() + SLOW;
    loop {
        let s = supervisor(daemon);
        if s["state"] == "running"
            && let Some(pid) = s["kernel_pid"].as_u64()
            && check(pid as u32)
            && daemon.cli(&["status"]).status.success()
        {
            return pid as u32;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {s}\n{}",
            daemon.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// On standby: `daemon.info` says so, nothing listens, the old ports refuse.
fn assert_standby(daemon: &Daemon, ports: &[SocketAddr]) {
    let status = daemon.json(&["status"]);
    assert_eq!(status["standby"], true, "{status}");
    assert_eq!(status["listeners"], json!([]), "{status}");
    for port in ports {
        assert!(TcpStream::connect(port).is_err(), "{port} still accepts");
    }
    assert_eq!(daemon.ok(&["standby", "status"]), "standby: on\n");
}

#[test]
fn standby_lasts_through_upgrades_crashes_and_restarts() {
    let echo = echo_server();
    let mut daemon = listening(&standard_profile(json!([]))).supervise(&[
        "--check-interval",
        "1",
        "--hang-timeout",
        "2",
        "--restart-delay-ms",
        "100",
    ]);
    let first = kernel(&daemon, "the kernel", |_| true);
    let ports = daemon.ports();
    let mut held = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut held, b"before");
    let all = [ports.mixed(), ports.socks(), ports.http()];

    let reply = daemon.json(&["standby", "on"]);
    assert_eq!(reply, json!({"standby": true}));
    assert!(
        closed(&mut held),
        "the connection through the inbound stays open"
    );
    assert_standby(&daemon, &all);
    let capture = daemon.json(&["capture", "status"]);
    assert_eq!(capture["standby"], true, "{capture}");

    // An upgrade keeps standby.
    let result = daemon.json(&["upgrade", "--drain-timeout", "1"]);
    let second = result["new_pid"].as_u64().unwrap() as u32;
    assert_eq!(kernel(&daemon, "the new kernel", |p| p == second), second);
    assert_ne!(second, first);
    assert_standby(&daemon, &all);

    // So does a crash.
    kill_process(Pid::from_raw(second as i32).unwrap(), Signal::KILL).unwrap();
    let third = kernel(&daemon, "a restarted kernel", |p| p != second);
    assert_standby(&daemon, &all);

    // And the supervisor restarting on an executable (as `daemon.update`
    // asks when the two kernels cannot hand over): the kernel stops, the
    // supervisor runs the executable's supervisor, keeping its process ID.
    let supervisor_pid = daemon.pid();
    let mut asked = UnixStream::connect(daemon.path("run/supervisor.sock")).unwrap();
    writeln!(asked, "{}", json!({"restart": {"binary": BIN}})).unwrap();
    let mut answer = String::new();
    BufReader::new(&asked).read_line(&mut answer).unwrap();
    assert_eq!(answer.trim(), r#""restarting""#);
    drop(asked);
    let fourth = kernel(&daemon, "the kernel after the restart", |p| p != third);
    assert!(daemon.running());
    assert_eq!(daemon.pid(), supervisor_pid);
    assert_eq!(
        supervisor(&daemon)["pid"].as_u64().unwrap() as u32,
        supervisor_pid
    );
    assert!(daemon.log().contains("restarting on"), "{}", daemon.log());
    assert_ne!(fourth, third);
    assert_standby(&daemon, &all);

    // Resuming listens again, on new ports (they were port 0).
    assert_eq!(daemon.json(&["standby", "off"]), json!({"standby": false}));
    assert_eq!(daemon.json(&["status"])["standby"], false);
    let mut fresh = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut fresh, b"after");
    assert_eq!(daemon.ok(&["standby", "status"]), "standby: off\n");
}

#[test]
fn a_restart_on_a_missing_executable_is_refused() {
    let daemon = listening(&standard_profile(json!([]))).supervise(&[]);
    let pid = kernel(&daemon, "the kernel", |_| true);
    let mut asked = UnixStream::connect(daemon.path("run/supervisor.sock")).unwrap();
    let missing = daemon.path("missing");
    writeln!(
        asked,
        "{}",
        json!({"restart": {"binary": missing.to_str().unwrap()}})
    )
    .unwrap();
    let mut answer = String::new();
    BufReader::new(&asked).read_line(&mut answer).unwrap();
    assert!(answer.contains("failed"), "{answer}");
    drop(asked);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(supervisor(&daemon)["kernel_pid"].as_u64(), Some(pid as u64));
}
