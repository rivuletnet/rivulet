//! How a relayed flow ended, through the daemon: one that was answered ended
//! normally whichever side reset it, and the record keeps which. Otherwise
//! only the remote end (the destination or the node's session) fails a flow,
//! and an app resetting its own connection ends it with an error that names
//! the app.
mod support;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    thread,
    time::Duration,
};
use support::*;

/// Closes `stream` with a reset rather than a FIN.
fn reset(stream: TcpStream) {
    socket2::SockRef::from(&stream)
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(stream);
}

/// A loopback server running `serve` on each connection.
fn server(serve: fn(TcpStream)) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || serve(stream));
        }
    });
    addr
}

/// The `n`th closed flow's record, once there are `n`.
fn closed(daemon: &Daemon, n: usize) -> Value {
    let mut flows = Value::Null;
    wait_until("the flow to close", || {
        flows = daemon.json(&["flows", "closed"])["flows"].clone();
        flows.as_array().is_some_and(|f| f.len() >= n)
    });
    flows[0].clone()
}

/// `flow` ended normally, though `by` dropped it as `how` says.
fn hung_up(flow: &Value, by: &str, how: &str) {
    assert_eq!(flow["end"]["reason"], "completed", "{flow}");
    assert_eq!(flow["detail"]["closed_by"], by, "{flow}");
    let dropped = flow["detail"]["dropped"].as_str().unwrap_or_default();
    assert!(dropped.starts_with(how), "{flow}");
    let why = &flow["detail"]["dropped_reason"];
    assert_eq!(why["code"], "flow.relay_failed");
    assert_eq!(
        why["params"]["peer"],
        if by == "client" { "app" } else { "remote" }
    );
    assert!(dropped.ends_with(why["params"]["io_kind"].as_str().unwrap()));
    assert_eq!(flow["end"]["code"], "flow.completed");
    assert!(flow["timing"]["failed_stage"].is_null(), "{flow}");
}

#[test]
fn an_app_reset_ends_the_flow_without_failing_it() {
    let daemon = start_listening(&standard_profile(json!([])));
    let socks = daemon.ports().socks();
    // The app resets while the destination is quiet...
    let mut tunnel = socks5(socks, echo_server()).unwrap();
    roundtrip(&mut tunnel, b"hello");
    reset(tunnel);
    hung_up(
        &closed(&daemon, 1),
        "client",
        "app upload: connection reset",
    );
    // ...and while it streams: on Linux the error comes from writing to
    // the app (spliced), elsewhere from reading it; either way the app's.
    let streaming = server(|mut s| {
        let _ = s.read(&mut [0u8; 16]);
        let chunk = vec![7u8; 64 << 10];
        while s.write_all(&chunk).is_ok() {}
    });
    let mut tunnel = socks5(socks, streaming).unwrap();
    tunnel.write_all(b"go").unwrap();
    tunnel.read_exact(&mut vec![0u8; 100_000]).unwrap();
    drop(tunnel);
    hung_up(&closed(&daemon, 2), "client", "app ");
    // ...before it said anything, and before the first answer reaches it,
    // when no relay runs yet.
    let tunnel = socks5(socks, echo_server()).unwrap();
    thread::sleep(Duration::from_millis(100));
    reset(tunnel);
    let flow = closed(&daemon, 3);
    assert_eq!(flow["end"]["params"]["peer"], "app", "{flow}");
    let late = server(|mut s| {
        let _ = s.read(&mut [0u8; 16]);
        thread::sleep(Duration::from_millis(100));
        let _ = s.write_all(b"answer");
        let _ = s.read(&mut [0u8; 16]);
    });
    let mut tunnel = socks5(socks, late).unwrap();
    // A whole ClientHello, if a short one.
    tunnel
        .write_all(&[0x16, 3, 1, 0, 5, 1, 0, 0, 1, 0])
        .unwrap();
    thread::sleep(Duration::from_millis(50));
    reset(tunnel);
    // Linux tells a write that it was a reset, and tells it once; macOS only
    // that the connection is over.
    let how = if cfg!(target_os = "linux") {
        "app download: connection reset"
    } else {
        "app "
    };
    hung_up(&closed(&daemon, 4), "client", how);
}

#[test]
fn a_destination_reset_fails_only_a_flow_without_an_answer() {
    let daemon = start_listening(&standard_profile(json!([])));
    let resetting = server(|mut s| {
        let _ = s.read(&mut [0u8; 16]);
        s.write_all(b"answer").unwrap();
        thread::sleep(Duration::from_millis(100));
        reset(s);
    });
    let mut tunnel = socks5(daemon.ports().socks(), resetting).unwrap();
    tunnel.write_all(b"go").unwrap();
    tunnel.read_exact(&mut [0u8; 6]).unwrap();
    let _ = tunnel.read(&mut [0u8; 16]);
    hung_up(
        &closed(&daemon, 1),
        "remote",
        "remote download: connection reset",
    );
    // One that resets before answering was never reached.
    let silent = server(|mut s| {
        let _ = s.read(&mut [0u8; 16]);
        reset(s);
    });
    let mut tunnel = socks5(daemon.ports().socks(), silent).unwrap();
    tunnel.write_all(b"go").unwrap();
    let _ = tunnel.read(&mut [0u8; 16]);
    let flow = closed(&daemon, 2);
    assert_eq!(flow["timing"]["failed_stage"], "confirm", "{flow}");
    assert_eq!(flow["downloaded_bytes"], 0, "{flow}");
}

/// A Naive session the node cuts fails each tunnel in it: they count as
/// failures, unlike the app's own resets.
#[test]
fn a_cut_naive_session_fails_its_tunnels() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (port, ca, _, cut) = naive::start_cuttable_proxy(&runtime);
    let daemon = start_listening(&json!({
        "nodes": [{"type": "naive", "name": "naive", "server": format!("127.0.0.1:{port}"),
                   "tls": {"certificate": ca}}],
        "final": "naive",
    }));
    let mut tunnel = socks5(daemon.ports().socks(), echo_server()).unwrap();
    roundtrip(&mut tunnel, b"through naive");
    cut.notify_waiters();
    let _ = tunnel.read(&mut [0u8; 16]);
    let flow = closed(&daemon, 1);
    assert_eq!(flow["end"]["reason"], "error", "{flow}");
    assert_eq!(flow["end"]["params"]["peer"], "remote", "{flow}");
    assert_eq!(flow["timing"]["failed_stage"], "transfer", "{flow}");
}
