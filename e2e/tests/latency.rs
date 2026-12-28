//! `rivulet nodes test`: latency through a direct outbound and through a Naive
//! outbound to a local HTTP/2 CONNECT proxy, to a loopback server answering
//! 204; failures when the test address does not answer; the last results
//! in `rivulet groups list --json` across a restart.
mod support;

use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::mpsc,
    thread,
};
use support::*;

/// A loopback HTTP/1.1 server answering every request with 204, keeping
/// the connection for more until a request asks to close it.
fn no_content_server() -> (SocketAddr, mpsc::Receiver<usize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let (observed, requests) = mpsc::channel();
    thread::spawn(move || {
        for (connection, mut stream) in listener.incoming().flatten().enumerate() {
            let observed = observed.clone();
            thread::spawn(move || {
                loop {
                    let mut head = Vec::new();
                    let mut byte = [0];
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let _ = observed.send(connection);
                    let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
                    if String::from_utf8_lossy(&head).contains("Connection: close") {
                        return;
                    }
                }
            });
        }
    });
    (addr, requests)
}

fn by_tag(results: &Value) -> std::collections::BTreeMap<String, Value> {
    results
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["outbound"].as_str().unwrap().to_owned(), r.clone()))
        .collect()
}

#[test]
fn latency_through_direct_and_naive() {
    let (target, requests) = no_content_server();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (proxy_port, ca, seen) = naive::start_proxy(&runtime);
    let config = json!({
        "nodes": [
            {"type": "direct", "name": "direct"},
            {"type": "naive", "name": "node", "server":format!("127.0.0.1:{proxy_port}"),
             "tls": {"certificate": ca}},
            {"type": "block", "name": "no"},
        ],
        "groups":[{"name":"proxy","members":["node","direct"]}],
        "final":"direct",
        "latency_test": {"url": format!("http://{target}/generate_204"), "timeout": "3s"},
    });
    let daemon = FixtureConfig {
        profile: config.clone(),
        device: json!({"proxy":{"name":"mixed-in","port":0}}),
    }
    .start();

    // No tags: the members of every selector.
    let results = by_tag(&daemon.json(&["nodes", "test"]));
    assert_eq!(results.keys().collect::<Vec<_>>(), ["direct", "node"]);
    for (tag, result) in &results {
        assert_eq!(result["status"], 204, "{tag}: {result}");
        assert!(result["cold_ms"].is_u64(), "{result}");
        assert!(result["unified_ms"].is_u64(), "{result}");
        assert!(result["segments"]["request_ms"].is_u64(), "{result}");
        assert!(result.get("error").is_none(), "{result}");
    }
    // Both outbounds made their cold and warm requests on the same connection.
    let mut connections: Vec<_> = requests.try_iter().collect();
    connections.sort_unstable();
    assert_eq!(connections, [0, 0, 1, 1]);
    assert!(
        seen.lock().unwrap().contains(&target.to_string()),
        "the Naive test went through the proxy: {:?}",
        seen.lock().unwrap()
    );

    // People get a table.
    let text = daemon.ok(&["nodes", "test", "node", "no"]);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("OUTBOUND"), "{text}");
    assert!(
        lines[1].starts_with("node") && lines[1].contains("ms") && lines[1].contains("HTTP 204"),
        "{text}"
    );
    assert!(
        lines[2].starts_with("no") && lines[2].contains("blocked"),
        "{text}"
    );
    assert!(
        text.contains(&format!("url: http://{target}/generate_204")),
        "{text}"
    );
    // With -v, where the new connection's time went.
    let text = daemon.ok(&["nodes", "test", "-v", "node"]);
    assert!(text.lines().next().unwrap().contains("HANDSHAKE"), "{text}");

    // A test address that does not answer, through either outbound.
    let (_connection, dead) = refusing_endpoint();
    let url = format!("http://{dead}/");
    let results =
        by_tag(&daemon.json(&["nodes", "test", "proxy", "--url", &url, "--timeout", "2s"]));
    assert_eq!(results["direct"]["error"]["kind"], "connect", "{results:?}");
    // The proxy answers 502 to the CONNECT; Naive opens tunnels
    // optimistically, so the refusal shows at the first read or earlier.
    let kind = results["node"]["error"]["kind"].as_str().unwrap();
    assert!(["connect", "http"].contains(&kind), "{results:?}");
    assert!(results["node"].get("cold_ms").is_none());

    // The last results, by tag, in the runtime state; kept across a restart.
    let members = daemon.ok(&["groups", "list", "proxy"]);
    assert!(
        members.contains("node") && members.contains("TCP") && members.contains(" ms"),
        "{members}"
    );
    let state = daemon.json(&["groups", "list"]);
    assert_eq!(
        state["groups"]["proxy"]["members"],
        json!(["node", "direct"])
    );
    // The test of another address left no trace.
    assert_eq!(
        state["latency"]["direct"]["url"],
        format!("http://{target}/generate_204"),
        "{state}"
    );
    assert_eq!(state["latency"]["no"]["error"]["kind"], "blocked");
    let mut daemon = daemon;
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let mut daemon = Daemon::spawn_in(dir, &config.to_string(), &[]);
    daemon.wait_ready();
    let again = daemon.json(&["groups", "list"]);
    assert_eq!(again["latency"], state["latency"]);
}

#[test]
fn group_choices_can_be_copied_even_after_a_typo() {
    let daemon = FixtureConfig {
        profile: json!({"nodes":[{"type":"socks","name":"日本 01","server":"127.0.0.1:1080"}],
            "groups":[{"name":"proxy","members":["direct","日本 01"]}],"final":"proxy"}),
        device: json!({"proxy":{"port":0}}),
    }
    .start();
    let list = daemon.ok(&["groups", "list", "proxy"]);
    assert!(list.contains("'日本 01'"), "{list}");
    let bad = daemon.cli(&["groups", "select", "proxy", "typo"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains(list.trim_end()));
    daemon.ok(&["groups", "select", "proxy", "日本 01"]);
    let group = daemon.json(&["groups", "list", "proxy"]);
    assert_eq!(group["members"], json!(["direct", "日本 01"]));
    assert_eq!(group["tcp"], "日本 01");
}
