//! Keep this PID assertion in its own test binary. On Linux a child forked
//! by a sibling test can briefly own the client socket too, until exec.
//! Poll the control socket directly for the same reason.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpStream,
};
use support::*;

/// A local client a rule refuses is answered at once; its record names
/// the process when the attribution batch finds it, which it can while the
/// client still holds its socket.
#[test]
fn a_refused_local_client_names_its_process() {
    let echo = echo_server();
    let executable = std::env::current_exe().unwrap();
    let name = executable.file_name().unwrap().to_str().unwrap();
    let daemon = start_listening(&standard_profile(json!([
        {"port": [echo.port()], "action": "reject"},
    ])));
    let std::net::SocketAddr::V4(target) = echo else {
        panic!("IPv4 only")
    };
    let mut client = TcpStream::connect(daemon.ports().socks()).unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    client.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0; 2];
    client.read_exact(&mut choice).unwrap();
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&target.ip().octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    client.write_all(&request).unwrap();
    let mut reply = [0; 10];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(reply[1], 2, "refused by the rule: {reply:?}");
    // The record gains the process after the refusal; the client keeps
    // its socket meanwhile, as an app that has not closed it yet does.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let list = daemon.rpc("flows.list", json!({"scope": "rejected"}));
        if list["flows"][0]["process"].is_string() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{list}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    drop(client);
    let list = daemon.json(&["flows", "rejected"]);
    let flow = &list["flows"][0];
    assert_eq!(flow["process"], name, "{flow}");
    assert_eq!(flow["detail"]["pid"], std::process::id(), "{flow}");
    assert!(
        flow["detail"]["process_path"]
            .as_str()
            .is_some_and(|path| path.ends_with(name)),
        "{flow}"
    );
    let stats = daemon.json(&["insight", "traffic"]);
    assert_eq!(stats["process_lookup_batches"], 1, "{stats}");
}
