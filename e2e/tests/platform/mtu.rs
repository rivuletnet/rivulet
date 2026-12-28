//! Paths that lose large packets (MTU black holes) through real sockets:
//! the "internet" namespace drops packets over 1280 bytes without telling
//! anyone, as a broken tunnel or PPPoE link on the way does.
use super::adaptation::{change_address, continues};
use super::*;
use serde_json::Value;
use std::time::Instant;

/// Segments to or from the hello servers that a path MTU of 1280 would
/// not carry are dropped silently, in the direction that leaves the
/// namespace through `interface`: `up1` drops what the servers send,
/// `up0` what the client side sends.
fn black_hole(remote: Option<&Remote>, interface: &str, port: u16) {
    let rule = format!(
        "oifname {interface} tcp {} {port} meta length > 1280 counter drop",
        if remote.is_some() { "sport" } else { "dport" }
    );
    let run = |args: &[&str]| match remote {
        Some(remote) => remote.run("nft", args),
        None => run_cmd("nft", args),
    };
    run(&["add", "table", "inet", "mtu"]);
    run(&[
        "add",
        "chain",
        "inet",
        "mtu",
        "out",
        "{ type filter hook output priority 0; }",
    ]);
    run(&["add", "rule", "inet", "mtu", "out"]
        .into_iter()
        .chain(rule.split(' '))
        .collect::<Vec<_>>());
    // The kernel would otherwise hand the device segments larger than the
    // link, cut up only after the rule saw them.
    let ethtool = ["-K", interface, "tso", "off", "gso", "off"];
    match remote {
        Some(remote) => remote.run("ethtool", &ethtool),
        None => run_cmd("ethtool", &ethtool),
    };
}

fn repair(remote: Option<&Remote>) {
    let args = ["delete", "table", "inet", "mtu"];
    match remote {
        Some(remote) => remote.run("nft", &args),
        None => run_cmd("nft", &args),
    };
}

/// A TLS ClientHello record of `len` bytes after its header: enough for
/// the servers and for the kernel to tell it is one.
fn hello(len: u16) -> Vec<u8> {
    let mut record = vec![0x16, 3, 1];
    record.extend_from_slice(&len.to_be_bytes());
    record.push(1);
    record.extend(pattern(usize::from(len) - 1));
    record
}

/// Sends a ClientHello of `len` bytes and reads the server's answer;
/// how long it took.
fn exchange_hello(stream: &mut TcpStream, len: u16) -> Duration {
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let start = Instant::now();
    stream.write_all(&hello(len)).unwrap();
    let mut answer = vec![0; HELLO_ANSWER];
    stream.read_exact(&mut answer).unwrap();
    assert_eq!(answer, pattern(HELLO_ANSWER));
    start.elapsed()
}

fn observations(daemon: &Daemon) -> Vec<Value> {
    daemon
        .rpc("observations.list", json!({}))
        .as_array()
        .unwrap()
        .clone()
}

/// The adaptations of the flows to `destination`, open or closed.
fn adaptations(daemon: &Daemon, destination: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for args in [&["flows", "list"][..], &["flows", "closed"][..]] {
        for flow in daemon.json(args)["flows"].as_array().unwrap() {
            if flow["destination"] == destination
                && let Some(reasons) = flow["route"]["adaptations"].as_array()
            {
                out.extend(reasons.iter().cloned());
            }
        }
    }
    out
}

fn clamped(daemon: &Daemon, destination: &str) -> Option<Value> {
    adaptations(daemon, destination)
        .into_iter()
        .find(|r| r["code"] == "route.mtu_clamped")
}

fn network_id(daemon: &Daemon) -> Option<String> {
    daemon.json(&["status"])["network"]["id"]
        .as_str()
        .map(str::to_owned)
}

fn start(cfg: &FixtureConfig, remote: &Remote) -> Daemon {
    let mut daemon = cfg.spawn_with_files(&[("ca.pem", &remote.ca)]);
    daemon.wait_ready();
    routed(DIRECT);
    wait_until("the network is known", || network_id(&daemon).is_some());
    daemon
}

fn fixture() -> FixtureConfig {
    let mut cfg = config(false);
    cfg.device["inbounds"] = standard_device()["inbounds"].clone();
    cfg.profile["rules"] = json!([]);
    cfg
}

/// Direct connections through the TUN and through SOCKS5: a handshake
/// stalled by the black hole (either way) is rescued by a clamped
/// connection, two destinations conclude it, later connections are
/// clamped from their SYN, and once the black hole is gone the network's
/// remembered conclusion is overturned by an unclamped shadow attempt.
#[test]
#[ignore = "requires isolated Linux networking"]
fn direct_mtu_blackhole_is_rescued_then_clamped_then_overturned() {
    isolated(|| {
        let remote = remote();
        let daemon = start(&fixture(), &remote);
        let socks = daemon.listen_addr("socks-in");

        // The client's large ClientHello is lost: an upload black hole.
        black_hole(None, "up0", HELLO_PORT);
        let to = format!("{DIRECT}:{HELLO_PORT}");
        let mut stream = TcpStream::connect(&to).unwrap();
        let took = exchange_hello(&mut stream, 3000);
        assert!(took > Duration::from_millis(1500), "{took:?}");
        assert!(clamped(&daemon, &to).unwrap()["params"]["observation"].is_null());
        assert!(observations(&daemon).is_empty());
        drop(stream);
        repair(None);

        // The server's first flight is lost: a download black hole.
        black_hole(Some(&remote), "up1", HELLO_PORT);
        let to = format!("{PROXIED}:{HELLO_PORT}");
        let mut stream = socks5(socks, to.parse().unwrap()).unwrap();
        let took = exchange_hello(&mut stream, 512);
        assert!(took > Duration::from_millis(1500), "{took:?}");
        assert!(clamped(&daemon, &to).is_some());
        drop(stream);
        let rows = observations(&daemon);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["path"]["kind"], "direct");
        assert_eq!(rows[0]["fact"]["kind"], "mtu_blackhole");
        assert_eq!(rows[0]["evidence"], 2);
        assert!(rows[0]["expires_ms"].is_null(), "{rows:?}");
        let id = rows[0]["id"].clone();
        let listing = daemon.ok(&["networks", "conclusions"]);
        assert!(listing.contains("large packets lost"), "{listing}");

        // From now on the SYN asks for segments that fit: no stall.
        let to = format!("{SOCKSED}:{HELLO_PORT}");
        remote.mss.lock().unwrap().clear();
        let mut stream = TcpStream::connect(&to).unwrap();
        let took = exchange_hello(&mut stream, 512);
        assert!(took < Duration::from_millis(1000), "{took:?}");
        assert_eq!(clamped(&daemon, &to).unwrap()["params"]["observation"], id);
        let mss = remote.mss.lock().unwrap().clone();
        assert!(!mss.is_empty() && mss.iter().all(|m| *m <= 1240), "{mss:?}");
        drop(stream);
        kept_until(&daemon, |kept| kept.contains("mtu_blackhole"));

        // The black hole goes; a change on the same network continues the
        // conclusion, and the next connection's unclamped shadow overturns
        // it.
        repair(Some(&remote));
        change_address(&daemon);
        continues(observations(&daemon).first(), &id);
        let to = format!("{DIRECT}:{HELLO_PORT}");
        let mut stream = TcpStream::connect(&to).unwrap();
        exchange_hello(&mut stream, 512);
        wait_until("the shadow overturns the conclusion", || {
            observations(&daemon).is_empty()
        });
        kept_until(&daemon, |kept| {
            !kept.is_empty() && !kept.contains("mtu_blackhole")
        });
    });
}

/// A proxy node whose certificate takes several segments, behind a path
/// that loses them: its TLS handshake is rescued by a clamped connection,
/// two rescues conclude it for the node, and new sessions to it are
/// clamped from their SYN. Direct connections are not.
#[test]
#[ignore = "requires isolated Linux networking"]
fn node_mtu_blackhole_is_rescued_then_clamped() {
    isolated(|| {
        let remote = remote();
        let mut cfg = fixture();
        cfg.profile["nodes"].as_array_mut().unwrap().push(
            json!({"type": "naive", "name": "large", "server": format!("10.99.0.2:{LARGE_PORT}"),
                 "tls": {"server_name": PROXY_NAME, "certificate_path": "ca.pem"}}),
        );
        cfg.profile["rules"] = json!([{"ip_cidr": [format!("{SOCKSED}/32")], "to": "direct"}]);
        cfg.profile["final"] = json!("large");
        let daemon = start(&cfg, &remote);
        let proxy = daemon.listen_addr("http-in");
        black_hole(Some(&remote), "up1", LARGE_PORT);
        let echo_to = format!("{DIRECT}:7");
        // Every session to the node is cut before the next tunnel, so
        // each one makes a TLS handshake.
        let cut = || {
            run_cmd("ss", &["-K", "dport", "=", &format!(":{LARGE_PORT}")]);
        };
        let open = |to: &str| {
            http_connect(proxy, to.parse().unwrap()).unwrap_or_else(|status| {
                panic!(
                    "CONNECT {to}: {status}\n{}",
                    daemon.json(&["flows", "closed"])
                )
            })
        };
        for round in 0..2 {
            let start = Instant::now();
            let mut tunnel = open(&echo_to);
            tunnel.set_read_timeout(Some(WAIT)).unwrap();
            roundtrip(&mut tunnel, b"through the node");
            assert!(
                start.elapsed() > Duration::from_millis(1500),
                "round {round}: {:?}",
                start.elapsed()
            );
            drop(tunnel);
            cut();
        }
        let rows = observations(&daemon);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["path"]["kind"], "node");
        assert_eq!(rows[0]["path"]["tag"], "large");
        assert_eq!(rows[0]["fact"]["kind"], "mtu_blackhole");
        let id = rows[0]["id"].clone();
        let start = Instant::now();
        let mut tunnel = open(&echo_to);
        tunnel.set_read_timeout(Some(WAIT)).unwrap();
        roundtrip(&mut tunnel, b"clamped from the start");
        assert!(
            start.elapsed() < Duration::from_millis(1000),
            "{:?}",
            start.elapsed()
        );
        assert!(
            adaptations(&daemon, &echo_to)
                .iter()
                .any(|r| r["code"] == "route.mtu_clamped" && r["params"]["observation"] == id),
            "{}",
            daemon.json(&["flows", "closed"])
        );
        // The node's conclusion is its own: direct connections are not
        // clamped.
        let to = format!("{SOCKSED}:{HELLO_PORT}");
        let mut stream = open(&to);
        exchange_hello(&mut stream, 512);
        assert!(clamped(&daemon, &to).is_none());
        assert_eq!(observations(&daemon).len(), 1);
    });
}
