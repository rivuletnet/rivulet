//! The Tailscale endpoint end to end: `rivulet run` joins a tailnet run by
//! a real Headscale, next to an official `tailscaled` that publishes a
//! subnet, and `curl` reaches the peer's MagicDNS name and the subnet
//! through a mixed inbound. The endpoint's control and DERP connections go
//! through a Naive outbound (`detour`) to a local HTTP/2 CONNECT proxy.
//! Checked: `preferred_by` routing, the `tailscale` DNS server,
//! `rivulet tailscale status`, a reload that changes the endpoint without a
//! new login or a dropped connection, and a restart without credentials.
//!
//! Headscale and `tailscaled` run on loopback, with a temporary CA; nothing
//! talks to Tailscale's servers. The inferred case runs in an isolated Linux
//! network namespace during the shared check. The other scenarios run in the
//! `sandbox-bench` VM, after `cargo run -p rivulet-conformance -- fetch`:
//!
//! ```sh
//! cargo test -p rivulet-e2e --test tailscale -- --ignored --nocapture tailscale_endpoint
//! ```
//!
//! `tailscale_features` covers the rest (exit node, connections from the
//! tailnet, an advertised subnet, split DNS, UDP to names) and needs root;
//! see its documentation.
// The feature test's private network namespaces need `unshare`; see
// `private_network`.
#![allow(unsafe_code)]
mod support;

use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use support::{naive::*, program::free_port, *};

/// How long the tailnet may take to settle.
const SETTLE: Duration = Duration::from_secs(90);

fn fixtures() -> PathBuf {
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("../target/conformance/fixtures")
}

/// A child process killed when the test ends.
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(command: &mut Command) -> String {
    let output = command.output().expect("command runs");
    assert!(
        output.status.success(),
        "{command:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn wait_for(what: &str, limit: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(250));
    }
}

struct Headscale {
    _process: Process,
    config: PathBuf,
    log: PathBuf,
    url: String,
    port: u16,
    /// Where its debug pages are (`metrics_listen_addr`).
    metrics: u16,
}

/// Headscale's default DNS settings: MagicDNS only.
const MAGIC_DNS_ONLY: &str = "  override_local_dns: false\n  nameservers:\n    global: []\n";

impl Headscale {
    /// Starts Headscale; `dns` continues its `dns` section after
    /// `base_domain`.
    fn start(dir: &Path, dns: &str) -> Self {
        let port = free_port();
        let metrics = free_port();
        let config = dir.join("headscale.yaml");
        let d = dir.display();
        let stun = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            &config,
            format!(
                r#"server_url: https://127.0.0.1:{port}
listen_addr: 127.0.0.1:{port}
metrics_listen_addr: 127.0.0.1:{metrics}
grpc_listen_addr: 127.0.0.1:{grpc}
tls_cert_path: {d}/server.pem
tls_key_path: {d}/server.key
noise:
  private_key_path: {d}/noise_private.key
prefixes:
  v4: 100.64.0.0/10
  v6: fd7a:115c:a1e0::/48
derp:
  server:
    enabled: true
    region_id: 999
    region_code: headscale
    region_name: Headscale Embedded DERP
    stun_listen_addr: 127.0.0.1:{stun}
    private_key_path: {d}/derp_server_private.key
    automatically_add_embedded_derp_region: true
    ipv4: 127.0.0.1
  urls: []
  paths: []
  auto_update_enabled: false
disable_check_updates: true
database:
  type: sqlite
  sqlite:
    path: {d}/db.sqlite
log:
  level: info
policy:
  mode: file
  path: ""
dns:
  magic_dns: true
  base_domain: tailnet.test
{dns}unix_socket: {d}/headscale.sock
unix_socket_permission: "0770"
logtail:
  enabled: false
"#,
                metrics = metrics,
                grpc = free_port(),
            ),
        )
        .unwrap();
        let log = dir.join("headscale.log");
        let file = std::fs::File::create(&log).unwrap();
        let process = Process(
            Command::new(fixtures().join("headscale"))
                .args(["serve", "-c"])
                .arg(&config)
                .stdout(file.try_clone().unwrap())
                .stderr(file)
                .spawn()
                .expect("headscale starts"),
        );
        wait_for("headscale", Duration::from_secs(30), || {
            TcpStream::connect(("127.0.0.1", port)).is_ok()
        });
        Self {
            _process: process,
            config,
            log,
            url: format!("https://127.0.0.1:{port}"),
            port,
            metrics,
        }
    }

    fn cli(&self, args: &[&str]) -> Value {
        let out = run(Command::new(fixtures().join("headscale"))
            .arg("-c")
            .arg(&self.config)
            .args(args)
            .args(["-o", "json"]));
        serde_json::from_str(&out).unwrap_or(Value::String(out))
    }

    /// How many registrations Headscale answered so far.
    fn registrations(&self) -> usize {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("path=/machine/register"))
            .count()
    }
}

/// This machine's address towards the outside, where the subnet server
/// listens (no packet is sent).
fn lan_address() -> Ipv4Addr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").unwrap();
    match socket.local_addr().unwrap().ip() {
        IpAddr::V4(ip) if !ip.is_loopback() => ip,
        other => panic!("no LAN address ({other})"),
    }
}

/// An HTTP server answering `body` on `addr`.
fn http_on(addr: SocketAddr, body: &'static str) -> SocketAddr {
    let listener = TcpListener::bind(addr).unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    addr
}

/// `curl` through the mixed inbound.
fn curl(proxy: SocketAddr, url: &str) -> Result<String, String> {
    let out = Command::new("curl")
        .args([
            "--fail",
            "-sS",
            "-m",
            "20",
            "-x",
            &format!("http://{proxy}"),
            url,
        ])
        .output()
        .unwrap();
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

/// The endpoint's state from `rivulet tailscale status`.
fn status(daemon: &Daemon) -> Value {
    daemon.json(&["tailscale", "status", "ts"])[0].clone()
}

fn peer(status: &Value) -> Option<&Value> {
    status["peers"]
        .as_array()?
        .iter()
        .find(|p| p["name"] == "peer.tailnet.test")
}

/// Waits until the endpoint runs with the peer and its subnet in view.
fn settled(daemon: &Daemon, subnet: &str) -> Value {
    let deadline = Instant::now() + SETTLE;
    loop {
        let last = status(daemon);
        if last["state"] == "running"
            && last["home_relay"] == "headscale"
            && peer(&last).is_some_and(|p| {
                p["subnets"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|n| n == subnet))
            })
        {
            return last;
        }
        assert!(
            Instant::now() < deadline,
            "endpoint did not settle: {last}\n{}",
            daemon.log()
        );
        thread::sleep(Duration::from_millis(500));
    }
}

/// Retries `curl` until it answers: the first request may wait for the
/// WireGuard handshake.
fn fetch(proxy: SocketAddr, url: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match curl(proxy, url) {
            Ok(body) => return body,
            Err(e) => assert!(Instant::now() < deadline, "curl {url}: {e}"),
        }
        thread::sleep(Duration::from_secs(1));
    }
}

/// Sends a line on the tunnel and reads it back.
fn echo(stream: &mut TcpStream, line: &[u8]) {
    stream.write_all(line).unwrap();
    let mut back = vec![0; line.len()];
    stream.read_exact(&mut back).unwrap();
    assert_eq!(back, line);
}

#[test]
#[ignore = "needs Headscale and tailscaled; run in the sandbox-bench VM"]
fn tailscale_endpoint() {
    endpoint_scenario(false, None);
}

#[test]
#[cfg(target_os = "linux")]
fn tailnet_names_and_routes_need_no_explicit_rules() {
    if !rustix::process::geteuid().is_root() {
        let status = Command::new("unshare")
            .args(["-Ur"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tailnet_names_and_routes_need_no_explicit_rules",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    private_network(|_| endpoint_scenario(true, None));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux TUN and the official arm64 Snell server"]
fn converted_daily_routes_tun_udp_and_reaches_the_tailnet() {
    private_network(|peer_tid| endpoint_scenario(true, Some(peer_tid)));
}

fn endpoint_scenario(inferred: bool, daily_peer: Option<i32>) {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();

    let mut headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let user = headscale.cli(&["users", "create", "test"]);
    let user_id = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user_id,
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let auth_key = key["key"].as_str().unwrap().to_owned();

    // The peer: tailscaled in userspace mode. It forwards tailnet
    // connections to its own loopback and publishes this machine's LAN
    // address as a subnet.
    let lan = lan_address();
    let subnet = format!("{lan}/32");
    let tailnet_http = http_on((Ipv4Addr::LOCALHOST, 0).into(), "hello from the tailnet");
    let tailnet_echo = echo_server();
    let subnet_http = http_on((lan, 0).into(), "hello from the subnet");
    let socket = dir.join("tailscaled.sock");
    let log = std::fs::File::create(dir.join("tailscaled.log")).unwrap();
    let mut tailscaled = Process(
        Command::new(fixtures().join("tailscaled"))
            .arg("--tun=userspace-networking")
            .arg(format!("--statedir={}", dir.join("tailscaled").display()))
            .arg(format!("--socket={}", socket.display()))
            .args(["--port=0", "--no-logs-no-support"])
            .env("SSL_CERT_FILE", dir.join("ca.pem"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .stdin(Stdio::null())
            .spawn()
            .expect("tailscaled starts"),
    );
    wait_for("tailscaled", Duration::from_secs(30), || socket.exists());
    run(Command::new(fixtures().join("tailscale"))
        .arg(format!("--socket={}", socket.display()))
        .arg("up")
        .arg(format!("--login-server={}", headscale.url))
        .arg(format!("--auth-key={auth_key}"))
        .arg(format!("--advertise-routes={subnet}"))
        .args(["--hostname=peer", "--timeout=60s"]));
    let nodes = headscale.cli(&["nodes", "list"]);
    let peer_id = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "peer")
        .expect("peer registered")["id"]
        .as_u64()
        .unwrap()
        .to_string();
    headscale.cli(&["nodes", "approve-routes", "-i", &peer_id, "-r", &subnet]);

    // The detour: a local HTTP/2 CONNECT proxy behind a Naive outbound.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let proxy_listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let server = rivulet_tls::ServerConfig::builder(&leaf, &leaf_key)
        .alpn(&[b"h2"])
        .build()
        .unwrap();
    runtime.spawn(serve_proxy(proxy_listener, Arc::new(server), seen.clone()));

    let state = dir.join("rivulet-ts");
    let device = |auth_key: Option<&str>| {
        let mut local = json!({
            "proxy": {"name":"mixed-in", "port":0},
            "endpoints": {"ts": {"hostname":"rivulet", "state_directory":state}}
        });
        if let Some(key) = auth_key {
            local["endpoints"]["ts"]["auth_key"] = json!(key);
        }
        local
    };
    let config = |detour: bool| {
        let mut endpoint = json!({
            "type":"tailscale", "name":"ts", "control_url":headscale.url,
            "accept_routes":true, "tls":{"certificate":ca}
        });
        if detour && !inferred {
            endpoint["detour"] = json!("proxy");
        }
        let mut cfg = json!({

            "nodes": [
                {"type": "direct", "name": "direct"},
                {"type": "naive", "name": "proxy", "server": format!("127.0.0.1:{proxy_port}"),
                 "tls": {"certificate": ca}}
            ],
            "endpoints": [endpoint],
            "rules": [{"preferred_by": "ts", "to": "ts"}], "final": "direct",
            "dns": {
                "servers": [{"type": "tailscale", "name": "magic", "endpoint": "ts", "accept_search_domain": true, "accept_default_resolvers": true}],
                "rules": [{"preferred_by": "magic", "server": "magic"}],
                "final": "magic"
            }
        });
        if inferred {
            cfg.as_object_mut().unwrap().remove("dns");
            cfg["rules"] = json!([
                {"ip_cidr":"127.0.0.1/32","port":headscale.port,"to":"proxy"},
                {"network":"udp","to":"block"},
                {"mode":"global","to":"block"}
            ]);
        }
        cfg
    };

    let _snell;
    let mut daemon = if let Some(tid) = daily_peer {
        let legacy = include_str!("../../crates/cli/tests/fixtures/legacy/examples/daily.jsonc");
        let mut daily = rivulet_config::structure::document(legacy).unwrap();
        let snell_port = free_port();
        let address: SocketAddr = (LAN_HOST, snell_port).into();
        let psk = daily["outbounds"][1]["psk"].as_str().unwrap();
        let path = dir.join("snell.conf");
        std::fs::write(
            &path,
            format!("[snell-server]\nlisten = {address}\npsk = {psk}\n"),
        )
        .unwrap();
        _snell = Process(
            Command::new("nsenter")
                .arg(format!("--net=/proc/{tid}/ns/net"))
                .arg(fixtures().join("snell-server-v6.0.0"))
                .arg("-c")
                .arg(path)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_for("Snell listener", WAIT, || {
            TcpStream::connect(address).is_ok()
        });
        daily["inbounds"][0]["route_address"] = json!([format!("{BEHIND_EXIT}/32")]);
        daily["inbounds"][0]["system_dns"] = json!(false);
        daily["inbounds"][1]["listen_port"] = json!(0);
        daily["control"]["http"]["listen_port"] = json!(0);
        daily["outbounds"][0]["server"] = json!("127.0.0.1");
        daily["outbounds"][0]["server_port"] = json!(proxy_port);
        daily["outbounds"][0]["tls"] = json!({"certificate":ca});
        daily["outbounds"][1]["server"] = json!(LAN_HOST);
        daily["outbounds"][1]["server_port"] = json!(snell_port);
        daily["endpoints"][0]["state_directory"] = json!(state);
        daily["endpoints"][0]["control_url"] = json!(headscale.url);
        daily["endpoints"][0]["tls"] = json!({"certificate":ca});
        daily["endpoints"][0]["auth_key"] = json!(auth_key);
        Daemon::start(&daily)
    } else {
        FixtureConfig {
            profile: config(true),
            device: device(Some(&auth_key)),
        }
        .start()
    };
    for explicit in [false, true].into_iter().filter(|_| daily_peer.is_none()) {
        let mut candidate = config(false);
        if explicit {
            candidate["endpoints"][0]["detour"] = json!("proxy");
        }
        let plan = daemon.rpc(
            "config.plan",
            json!({"config":candidate.to_string(),"facts":"all"}),
        );
        let facts = plan["facts"].as_array().unwrap();
        let control = facts
            .iter()
            .find(|f| f["key"] == "endpoints.ts.control_route")
            .unwrap();
        let peer = facts
            .iter()
            .find(|f| f["key"] == "endpoints.ts.peer_route")
            .unwrap();
        assert_eq!(
            peer["source"]["derived"]["reason"]["code"],
            "config.kernel_peer_udp"
        );
        if explicit {
            assert_eq!(control["source"]["explicit"]["path"], "/endpoints/0/detour");
            assert_eq!(control["value"]["text"], "proxy");
            assert_eq!(control["supersedes"]["value"]["text"], "request");
        } else {
            assert_eq!(
                control["source"]["derived"]["reason"]["code"],
                "config.kernel_request_route"
            );
        }
    }
    let mixed = daemon.listen_addr("mixed-in");
    let first = settled(&daemon, &subnet);
    if inferred && daily_peer.is_none() {
        daemon.ok(&["mode", "global"]);
    }
    let address = first["node"]["addresses"][0].as_str().unwrap().to_owned();
    assert!(address.starts_with("100.64."), "{first}");
    let peer_address = peer(&first).unwrap()["addresses"][0]
        .as_str()
        .unwrap()
        .to_owned();
    // Control and DERP went through the detour.
    if daily_peer.is_none() {
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|a| a == &format!("127.0.0.1:{}", headscale.port)),
            "{:?}",
            seen.lock().unwrap()
        );
    }
    // The peer by its MagicDNS name, and the subnet behind it.
    // Each end receives its own map. Rivulet knowing the peer does not mean
    // tailscaled has installed the return route to Rivulet.
    wait_for("tailscaled to install Rivulet's peer", SETTLE, || {
        let status = Command::new(fixtures().join("tailscale"))
            .arg(format!("--socket={}", socket.display()))
            .args(["status", "--json"])
            .output()
            .unwrap();
        let map: Value = serde_json::from_slice(&status.stdout).unwrap();
        map["Peer"].as_object().is_some_and(|peers| {
            peers.values().any(|p| {
                p["InNetworkMap"] == true
                    && p["InMagicSock"] == true
                    && p["TailscaleIPs"]
                        .as_array()
                        .is_some_and(|ips| ips.iter().any(|ip| ip.as_str() == Some(&address)))
            })
        })
    });
    let url = format!("http://peer.tailnet.test:{}/", tailnet_http.port());
    assert_eq!(curl(mixed, &url).unwrap(), "hello from the tailnet");
    assert_eq!(
        fetch(mixed, &format!("http://{subnet_http}/")),
        "hello from the subnet"
    );
    let closed = daemon.json(&["flows", "closed"]);
    let outbounds: Vec<&str> = closed["flows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["route"]["outbound"].as_str())
        .collect();
    assert!(
        outbounds.iter().filter(|o| **o == "ts").count() >= 2,
        "{closed}"
    );
    // The path is sampled once a second. Both sides are on loopback, so
    // the path may already be direct.
    wait_for("an active path", Duration::from_secs(5), || {
        let path = &status(&daemon)["peers"][0]["path"];
        path == "relay" || path == "direct"
    });

    if daily_peer.is_some() {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        let bytes = b"converted daily Snell datagram";
        socket.send_to(bytes, (BEHIND_EXIT, 5300)).unwrap();
        let mut reply = [0; 128];
        let count = socket.recv(&mut reply).unwrap();
        assert_eq!(&reply[..count], bytes);
        let flows = daemon.json(&["flows", "list"]);
        assert!(
            flows["flows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|flow| flow["inbound"] == "tun-in" && flow["route"]["outbound"] == "snell-hk"),
            "{flows}"
        );
        assert!(
            daemon
                .json(&["config", "history"])
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["source"] == "conversion" && entry["profile"] == "默认")
        );
        return;
    }

    // MagicDNS through the DNS rules and the tailscale server.
    let answer = daemon.json(&["dns", "query", "peer.tailnet.test"]);
    assert!(answer.to_string().contains(&peer_address), "{answer}");
    if inferred {
        wait_for(
            "direct STUN transaction despite the UDP block",
            Duration::from_secs(15),
            || {
                let closed = daemon.json(&["flows", "closed"]);
                closed["flows"].as_array().unwrap().iter().any(|f| {
                    f["route"]["kernel"]["key"] == "endpoints.ts.peer_route"
                        && f["route"]["reason"] == "STUN"
                        && f["route"]["outbound"] == "direct"
                })
            },
        );
        assert_eq!(answer["fact_key"], "dns.tailnet.ts", "{answer}");
        let to_peer = daemon.json(&["why", "-v", &format!("{peer_address}:443")]);
        assert_eq!(to_peer["trace"]["decision"]["inferred"], "route.tailnet.ts");
        let overlapping = daemon.json(&["why", "-v", &format!("{lan}:443")]);
        assert_eq!(
            overlapping["trace"]["decision"]["inferred"],
            "route.tailnet.ts"
        );
        assert!(
            overlapping["trace"]["inference_note"]
                .as_str()
                .unwrap()
                .contains("more specific")
        );
        let hits = daemon.json(&["rules", "list"]);
        assert!(
            hits["inferred"]["route.tailnet.ts"]["hits"]
                .as_u64()
                .unwrap()
                >= 2,
            "{hits}"
        );
        let daily = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
            .join("../examples/daily.jsonc");
        let plan = daemon.ok(&["config", "plan", daily.to_str().unwrap()]);
        println!(
            "daily plan\n{plan}MagicDNS\n{}peer\n{}advertised subnet\n{}",
            daemon.ok(&["dns", "query", "peer.tailnet.test"]),
            daemon.ok(&["why", "-v", &format!("{peer_address}:443")]),
            daemon.ok(&["why", "-v", &format!("{lan}:443")])
        );
        assert_eq!(answer["result"]["kind"], "real");
        let current = daemon.rpc("config.facts", json!({}));
        let tailnet = current["facts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == "route.tailnet.ts")
            .unwrap();
        assert_eq!(
            tailnet["source"]["derived"]["reason"]["params"]["map_source"],
            "live"
        );
        let mut explicit = config(true);
        explicit["dns"] = json!({
            "servers": [{"type":"tailscale","name":"user-magic","endpoint":"ts","accept_search_domain":true,"accept_default_resolvers":true}],
            "rules": [{"preferred_by":"ts","server":"user-magic"}], "final":"user-magic"
        });
        explicit["rules"] = json!([{"ip_cidr":subnet, "network":"udp","to":"block"}]);
        daemon.write_config(&explicit);
        daemon.ok(&["config", "apply"]);
        let delegated = daemon.json(&["dns", "query", "peer.tailnet.test"]);
        assert_eq!(delegated["rules"]["decision"]["rule"], 0, "{delegated}");
        assert_eq!(delegated["answer_server"], "user-magic", "{delegated}");
        let delegated = daemon.json(&["why", "-v", &format!("{lan}:443")]);
        assert_eq!(
            delegated["trace"]["decision"]["inferred"], "route.tailnet.ts",
            "{delegated}"
        );
        assert_eq!(
            delegated["trace"]["events"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["reason"],
            "network"
        );
        daemon.write_config(&config(true));
        daemon.ok(&["config", "apply"]);
        let echo_target: SocketAddr = format!("{peer_address}:{}", tailnet_echo.port())
            .parse()
            .unwrap();
        let mut held = http_connect(mixed, echo_target).unwrap();
        echo(&mut held, b"live map\n");
        let active = daemon.json(&["flows", "list"]);
        let flow_id = active["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["destination"] == echo_target.to_string())
            .unwrap()["id"]
            .to_string();
        // Headscale's relay goes away with it: the path has to be direct.
        wait_for("a direct path", SETTLE, || {
            peer(&status(&daemon)).unwrap()["path"] == "direct"
        });
        let stored = state.join("netmap.json");
        wait_for("the network map on disk", SETTLE, || {
            std::fs::read_to_string(&stored).is_ok_and(|map| map.contains("peer.tailnet.test"))
        });
        headscale._process.0.kill().unwrap();
        headscale._process.0.wait().unwrap();
        // The last network map goes on working, for names, routes and
        // connections, and says that it is the last one.
        let last_known = |daemon: &Daemon| {
            let report = daemon.rpc("config.facts", json!({}));
            report["facts"].as_array().unwrap().iter().any(|f| {
                f["key"] == "route.tailnet.ts"
                    && f["status"]["invalid"].is_null()
                    && f["source"]["derived"]["reason"]["params"]["map_source"] == "last_known"
            })
        };
        wait_for("the retained network map", SETTLE, || last_known(&daemon));
        let in_use = |daemon: &Daemon| {
            let answer = daemon.json(&["dns", "query", "peer.tailnet.test"]);
            assert_eq!(answer["fact_key"], "dns.tailnet.ts", "{answer}");
            assert!(answer.to_string().contains(&peer_address), "{answer}");
            let route = daemon.json(&["why", "-v", &format!("{peer_address}:443")]);
            assert_eq!(
                route["trace"]["decision"]["inferred"], "route.tailnet.ts",
                "{route}"
            );
        };
        in_use(&daemon);
        echo(&mut held, b"without the control server\n");
        let mut new = http_connect(mixed, echo_target).unwrap();
        echo(&mut new, b"a new connection\n");
        let historical = daemon.json(&["why", "--flow", &flow_id]);
        assert_eq!(
            historical["trace"]["decision"]["action"]["route"], "ts",
            "{historical}"
        );
        // So does a restart, from the map on disk.
        daemon.signal(Signal::TERM);
        daemon.wait_exit(Duration::from_secs(20));
        drop(daemon);
        let daemon = FixtureConfig {
            profile: config(true),
            device: device(None),
        }
        .start();
        wait_for("the network map of the last run", SETTLE, || {
            last_known(&daemon)
        });
        in_use(&daemon);
        return;
    }
    let searched = daemon.json(&["dns", "query", "peer"]);
    assert!(searched.to_string().contains(&peer_address), "{searched}");

    // A connection to the peer stays open across a reload that changes the
    // endpoint (no detour now) and a new rule; the node does not log in
    // again.
    let echo_target: SocketAddr = format!("{peer_address}:{}", tailnet_echo.port())
        .parse()
        .unwrap();
    let mut held = http_connect(mixed, echo_target).expect("CONNECT through the tailnet");
    echo(&mut held, b"before the reload\n");
    let registrations = headscale.registrations();
    let mut next = config(false);
    next["rules"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"domain": ["blocked.test"], "action": "reject"}));
    daemon.write_config(&next);
    daemon.ok(&["config", "apply"]);
    thread::sleep(Duration::from_secs(3));
    echo(&mut held, b"after the reload\n");
    assert_eq!(
        headscale.registrations(),
        registrations,
        "a reload must not register again"
    );
    assert_eq!(status(&daemon)["state"], "running");
    assert_eq!(fetch(mixed, &url), "hello from the tailnet");
    drop(held);

    // A restart without credentials keeps the node: same address, no new
    // node in Headscale.
    daemon.signal(Signal::TERM);
    daemon.wait_exit(Duration::from_secs(20));
    drop(daemon);
    let daemon = FixtureConfig {
        profile: config(false),
        device: device(None),
    }
    .start();
    let mixed = daemon.listen_addr("mixed-in");
    let again = settled(&daemon, &subnet);
    assert_eq!(again["node"]["addresses"][0], address.as_str());
    assert_eq!(
        headscale.cli(&["nodes", "list"]).as_array().unwrap().len(),
        2
    );
    assert_eq!(fetch(mixed, &url), "hello from the tailnet");
    let text = daemon.ok(&["tailscale", "status"]);
    assert!(
        text.contains("peer.tailnet.test") && text.contains("running"),
        "{text}"
    );

    // The peer goes away: connections to it are still tried, and say that
    // it is offline and since when.
    tailscaled.0.kill().unwrap();
    tailscaled.0.wait().unwrap();
    wait_for("the peer to be offline", SETTLE, || {
        peer(&status(&daemon)).unwrap()["online"] == false
    });
    wait_for("an attempt that names the offline peer", SETTLE, || {
        // The kernel gives a connection 30 seconds.
        let mut attempt = TcpStream::connect(mixed).unwrap();
        attempt
            .set_read_timeout(Some(Duration::from_secs(45)))
            .unwrap();
        write!(attempt, "CONNECT {echo_target} HTTP/1.1\r\n\r\n").unwrap();
        let mut reply = [0; 12];
        attempt.read_exact(&mut reply).unwrap();
        assert_ne!(&reply, b"HTTP/1.1 200");
        let closed = daemon.json(&["flows", "closed"]);
        closed["flows"].as_array().unwrap().iter().any(|f| {
            f["end"]["code"] == "tailscale.peer_offline"
                && f["end"]["params"]["device"] == "peer"
                && f["end"]["params"]["last_seen_ms"].is_u64()
        })
    });
}

/// A UDP DNS server on `addr` answering every A query with `ip`.
fn dns_on(addr: SocketAddr, ip: Ipv4Addr) -> SocketAddr {
    let socket = UdpSocket::bind(addr).unwrap_or_else(|e| {
        panic!("cannot bind {addr} ({e}); this test needs root, see the module documentation")
    });
    let addr = socket.local_addr().unwrap();
    thread::spawn(move || {
        let mut buf = [0u8; 1500];
        loop {
            let Ok((n, peer)) = socket.recv_from(&mut buf) else {
                return;
            };
            let mut i = 12;
            while i < n && buf[i] != 0 {
                i += 1 + buf[i] as usize;
            }
            let end = i + 5;
            if n < 12 || end > n {
                continue;
            }
            let a = u16::from_be_bytes([buf[i + 1], buf[i + 2]]) == 1;
            let mut out = buf[..end].to_vec();
            out[2] = 0x81;
            out[3] = 0x80;
            out[6..12].copy_from_slice(&[0, a as u8, 0, 0, 0, 0]);
            if a {
                out.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0x01, 0x2c, 0, 4]);
                out.extend_from_slice(&ip.octets());
            }
            let _ = socket.send_to(&out, peer);
        }
    });
    addr
}

/// GET `/` from `target` through `tailscaled`'s SOCKS5 proxy.
fn get_through(socks: SocketAddr, target: SocketAddr) -> Result<String, String> {
    let tunnel = socks5(socks, target).map_err(|code| format!("SOCKS5 reply {code}"))?;
    let mut tunnel = tunnel;
    write!(
        tunnel,
        "GET / HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n"
    )
    .map_err(|e| e.to_string())?;
    let mut response = String::new();
    tunnel
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;
    response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .ok_or(response)
}

fn retry<T>(what: &str, mut attempt: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match attempt() {
            Ok(value) => return value,
            Err(e) => assert!(Instant::now() < deadline, "{what}: {e}"),
        }
        thread::sleep(Duration::from_secs(1));
    }
}

/// Whether a closed flow came in through `inbound` to `target`.
fn inbound_flow(daemon: &Daemon, inbound: &str, target: &str) -> bool {
    let closed = daemon.json(&["flows", "closed"]);
    let open = daemon.json(&["flows", "list"]);
    [closed, open].iter().any(|list| {
        list["flows"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|f| f["inbound"] == inbound && f.to_string().contains(&format!("\"{target}\"")))
    })
}

#[cfg(target_os = "linux")]
fn ip_command(args: &[&str]) {
    let out = Command::new("ip").args(args).output().unwrap();
    assert!(
        out.status.success(),
        "ip {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Where the exit node's side has a service: an address outside every
/// network the machine running `tailscaled` is on, since an exit node does
/// not forward to its own local networks.
const BEHIND_EXIT: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 80);
/// The subnet Rivulet routes for the tailnet: also outside `tailscaled`'s
/// own networks, which it never sends into the tailnet.
const SUBNET: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 81);
/// The far side of the veth pair: a local network of this machine, which
/// the exit node does not carry, with an HTTP server on port 8081 and a UDP
/// echo on port 5300.
const LAN_HOST: Ipv4Addr = Ipv4Addr::new(10, 99, 0, 2);

/// Runs `f` on a thread with a private network namespace (only loopback),
/// joined by a veth pair (`10.99.0.1/24`, default route) to a second one
/// that holds [`BEHIND_EXIT`] with an HTTP server on port 80 and a DNS
/// server answering `10.2.2.2`, and [`SUBNET`] with an HTTP server on port
/// 80. Child processes inherit the namespace.
fn private_network(f: impl FnOnce(i32) + Send + 'static) {
    #[cfg(target_os = "linux")]
    thread::spawn(move || {
        use rustix::thread::{UnshareFlags, unshare_unsafe};
        // SAFETY: only this thread's network namespace changes; it exists
        // to run this test.
        unsafe { unshare_unsafe(UnshareFlags::NEWNET) }.expect("unshare");
        ip_command(&["link", "set", "lo", "up"]);
        let (tid_tx, tid_rx) = std::sync::mpsc::channel();
        let (moved_tx, moved_rx) = std::sync::mpsc::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        thread::spawn(move || {
            // SAFETY: as above, for the remote side's own thread.
            unsafe { unshare_unsafe(UnshareFlags::NEWNET) }.expect("unshare");
            tid_tx
                .send(rustix::thread::gettid().as_raw_nonzero().get())
                .unwrap();
            moved_rx.recv().unwrap();
            let behind = format!("{BEHIND_EXIT}/32");
            let subnet = format!("{SUBNET}/32");
            for args in [
                &["link", "set", "lo", "up"][..],
                &["addr", "add", "10.99.0.2/24", "dev", "up1"],
                &["link", "set", "up1", "up"],
                &["addr", "add", &behind, "dev", "lo"],
                &["addr", "add", &subnet, "dev", "lo"],
            ] {
                ip_command(args);
            }
            http_on((BEHIND_EXIT, 80).into(), "hello through the exit node");
            dns_on((BEHIND_EXIT, 53).into(), Ipv4Addr::new(10, 2, 2, 2));
            http_on((SUBNET, 80).into(), "hello from rivulet's subnet");
            http_on((LAN_HOST, 8081).into(), "hello from the lan");
            for address in [LAN_HOST, BEHIND_EXIT] {
                let lan_echo = UdpSocket::bind((address, 5300)).unwrap();
                thread::spawn(move || {
                    let mut buf = [0u8; 1500];
                    while let Ok((n, peer)) = lan_echo.recv_from(&mut buf) {
                        let _ = lan_echo.send_to(&buf[..n], peer);
                    }
                });
            }
            ready_tx.send(()).unwrap();
            loop {
                thread::park();
            }
        });
        let tid = tid_rx.recv().unwrap();
        ip_command(&["link", "add", "up0", "type", "veth", "peer", "name", "up1"]);
        ip_command(&["link", "set", "up1", "netns", &tid.to_string()]);
        moved_tx.send(()).unwrap();
        ip_command(&["addr", "add", "10.99.0.1/24", "dev", "up0"]);
        ip_command(&["link", "set", "up0", "up"]);
        ip_command(&["route", "add", "default", "via", "10.99.0.2"]);
        ready_rx.recv().unwrap();
        f(tid);
    })
    .join()
    .unwrap_or_else(|e| std::panic::resume_unwind(e));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = f;
        panic!("needs Linux network namespaces");
    }
}

/// The endpoint's features against a `tailscaled` peer: the peer as exit
/// node, connections and pings from the tailnet to this node, split DNS and
/// default resolvers, UDP to a MagicDNS name, then (after a reload) a
/// subnet this node routes for the tailnet.
///
/// Needs root and Linux: everything runs in a private network namespace
/// (see [`private_network`]), and the DNS servers listen on port 53
/// (Headscale takes plain DNS servers only as addresses, without a port):
///
/// ```sh
/// cargo test -p rivulet-e2e --test tailscale --config 'target."cfg(all())".runner="sudo -E"' \
///     -- --ignored --nocapture tailscale_features
/// ```
#[test]
#[ignore = "needs root, Headscale and tailscaled; run in the sandbox-bench VM"]
fn tailscale_features() {
    private_network(|_| features());
}

fn features() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    // The peer registers first and gets the first address, where its
    // userspace stack forwards DNS to this machine's loopback.
    let peer_ip = Ipv4Addr::new(100, 64, 0, 1);
    let dns = format!(
        "  override_local_dns: true\n  nameservers:\n    global: [\"{BEHIND_EXIT}\"]\n    split:\n      corp.test: [\"{peer_ip}\"]\n"
    );
    let headscale = Headscale::start(dir, &dns);
    let user = headscale.cli(&["users", "create", "test"]);
    let user_id = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user_id,
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let auth_key = key["key"].as_str().unwrap().to_owned();
    dns_on((Ipv4Addr::LOCALHOST, 53).into(), Ipv4Addr::new(10, 1, 1, 1));
    // The resolver of this machine (`/etc/resolv.conf` names 127.0.0.53 in
    // the VM): what the exit node's peerAPI DNS proxy asks.
    dns_on(
        (Ipv4Addr::new(127, 0, 0, 53), 53).into(),
        Ipv4Addr::new(10, 3, 3, 3),
    );

    // The peer accepts routes and has a SOCKS5 proxy into the tailnet; it
    // becomes an exit node later.
    let socks: SocketAddr = (Ipv4Addr::LOCALHOST, free_port()).into();
    let socket = dir.join("tailscaled.sock");
    let log = std::fs::File::create(dir.join("tailscaled.log")).unwrap();
    let _tailscaled = Process(
        Command::new(fixtures().join("tailscaled"))
            .arg("--tun=userspace-networking")
            .arg(format!("--statedir={}", dir.join("tailscaled").display()))
            .arg(format!("--socket={}", socket.display()))
            .arg(format!("--socks5-server={socks}"))
            .args(["--port=0", "--no-logs-no-support"])
            .env("SSL_CERT_FILE", dir.join("ca.pem"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .stdin(Stdio::null())
            .spawn()
            .expect("tailscaled starts"),
    );
    wait_for("tailscaled", Duration::from_secs(30), || socket.exists());
    let tailscale = |args: &[&str]| -> std::process::Output {
        Command::new(fixtures().join("tailscale"))
            .arg(format!("--socket={}", socket.display()))
            .args(args)
            .output()
            .unwrap()
    };
    let up = tailscale(&[
        "up",
        &format!("--login-server={}", headscale.url),
        &format!("--auth-key={auth_key}"),
        "--accept-routes",
        "--accept-dns=false",
        "--hostname=peer",
        "--timeout=60s",
    ]);
    assert!(up.status.success(), "{up:?}");
    let node_id = |name: &str| {
        headscale
            .cli(&["nodes", "list"])
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == name)
            .unwrap_or_else(|| panic!("{name} registered"))["id"]
            .as_u64()
            .unwrap()
            .to_string()
    };
    let peer_id = node_id("peer");

    // Services: behind the exit node, in the subnet this node routes, on
    // this node's loopback, and a UDP echo on the peer's loopback.
    let behind_exit = SocketAddr::from((BEHIND_EXIT, 80));
    let subnet_service = SocketAddr::from((SUBNET, 80));
    let local = http_on((Ipv4Addr::LOCALHOST, 0).into(), "hello from rivulet's host");
    let echo = udp_echo();

    let state = dir.join("rivulet-ts");
    let device = json!({"proxy":{"name":"mixed-in","port":0},"endpoints":{"ts":{
        "auth_key": auth_key, "state_directory": state.to_str().unwrap(),
        "hostname": "rivulet", "advertise_routes": [format!("{SUBNET}/32")],
    }}});
    let config = |lan_access: bool| {
        // `final` blocks, so control and DERP leave through `direct`.
        let mut endpoint = json! {{
            "type": "tailscale", "name": "ts",
            "control_url": headscale.url,
            "tls": {"certificate": ca},
            "detour": "direct",
        }};
        if lan_access {
            endpoint["exit_node_allow_lan_access"] = json!(true);
        }
        // `final` blocks: connections to this node's own tailnet address
        // need no rule, only the routed subnet does.
        json!({
            "nodes": [{"type": "direct", "name": "direct"}, {"type": "block", "name": "block"}],
            "endpoints": [endpoint],
            "rules": [
                    {"inbound": "ts", "ip_cidr": [format!("{SUBNET}/32")], "to": "direct"},
                    {"preferred_by": "ts", "to": "ts"},
                    {"ip_cidr": [format!("{BEHIND_EXIT}/32"), "10.99.0.0/24"], "to": "ts"}
                ],
                "final": "block",
            "dns": {
                "servers": [{"type": "tailscale", "name": "magic", "endpoint": "ts",
                             "accept_default_resolvers": true}],
                "final": "magic"
            }
        })
    };
    // Which exit node to use is this device's own setting.
    let exit_node = |node: Option<&str>| {
        let mut own = device["endpoints"]["ts"].clone();
        if let Some(node) = node {
            own["exit_node"] = json!(node);
        }
        json!({"endpoints": {"ts": own}})
    };
    let mut daemon = FixtureConfig {
        profile: config(false),
        device: device.clone(),
    }
    .start();
    // Without the detour, the plan reports that `final` would refuse the
    // control connection.
    let mut undetoured = config(false);
    undetoured["endpoints"][0]
        .as_object_mut()
        .unwrap()
        .remove("detour");
    let plan = daemon.rpc(
        "config.plan",
        json!({"config": undetoured.to_string(),"facts":"all"}),
    );
    let control = plan["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "endpoints.ts.control_route")
        .unwrap();
    assert_eq!(
        control["status"]["invalid"],
        json!({"code": "config.kernel_request_blocked", "params": {"policy": "final"}}),
        "{control}"
    );
    let mixed = daemon.listen_addr("mixed-in");
    let logs = || {
        let peers = tailscale(&["status", "--json"]);
        format!(
            "{}\n--- rivulet status ---\n{}\n--- tailscale status ---\n{}\n--- tailscaled ---\n{}",
            daemon.log(),
            status(&daemon),
            String::from_utf8_lossy(&peers.stdout),
            std::fs::read_to_string(dir.join("tailscaled.log")).unwrap_or_default()
        )
    };

    // The subnet this node routes, once approved.
    wait_for("rivulet registered", SETTLE, || {
        headscale.cli(&["nodes", "list"]).as_array().unwrap().len() == 2
    });
    let rivulet_id = node_id("rivulet");
    let subnet = format!("{SUBNET}/32");
    wait_for("the advertised route", Duration::from_secs(30), || {
        headscale
            .cli(&["nodes", "list-routes", "-i", &rivulet_id])
            .to_string()
            .contains(&subnet)
    });
    headscale.cli(&["nodes", "approve-routes", "-i", &rivulet_id, "-r", &subnet]);
    let first = {
        let deadline = Instant::now() + SETTLE;
        loop {
            let last = status(&daemon);
            if last["state"] == "running"
                && peer(&last).is_some()
                && last["node"]["approved_routes"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|n| n == subnet.as_str()))
            {
                break last;
            }
            assert!(
                Instant::now() < deadline,
                "route not approved: {last}\n{}",
                logs()
            );
            thread::sleep(Duration::from_millis(500));
        }
    };
    assert_eq!(
        peer(&first).unwrap()["addresses"][0],
        peer_ip.to_string(),
        "the peer has the first address"
    );
    let address = first["node"]["addresses"][0].as_str().unwrap().to_owned();
    let me: Ipv4Addr = address.parse().unwrap();
    // The peer routes the subnet to this node once its map says so.
    wait_for("the peer's route to the subnet", SETTLE, || {
        let out = tailscale(&["status", "--json"]);
        let view: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        view["Peer"].as_object().is_some_and(|peers| {
            peers.values().any(|p| {
                p["AllowedIPs"]
                    .as_array()
                    .is_some_and(|ips| ips.iter().any(|ip| ip == subnet.as_str()))
            })
        })
    });
    assert_eq!(
        retry("tailnet to the subnet", || {
            get_through(socks, subnet_service).map_err(|e| format!("{e}\n{}", logs()))
        }),
        "hello from rivulet's subnet"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !inbound_flow(&daemon, "ts", &subnet_service.to_string()) {
        assert!(
            Instant::now() < deadline,
            "no flow of the endpoint's inbound to the subnet: {}\n{}",
            daemon.json(&["flows", "closed"]),
            logs()
        );
        thread::sleep(Duration::from_millis(250));
    }
    // Pings of the subnet go to it (the rule's direct outbound) and back.
    let subnet_ip = SUBNET.to_string();
    let pong = retry("ping of the routed subnet", || {
        let out = tailscale(&["ping", "--icmp", "-c", "1", "--timeout=5s", &subnet_ip]);
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if text.contains("pong") {
            Ok(text)
        } else {
            Err(format!(
                "{text}{}\n{}",
                String::from_utf8_lossy(&out.stderr),
                logs()
            ))
        }
    });
    eprintln!("ping of the subnet: {}", pong.trim());

    // The tailnet connects to this node: to a service on its loopback
    // (delivered straight there, not by the routing rules, which would
    // block it), and pings it.
    let to_local = SocketAddr::from((me, local.port()));
    assert_eq!(
        retry("tailnet to rivulet", || get_through(socks, to_local)),
        "hello from rivulet's host"
    );
    // It shows among the flows, delivered by the endpoint without the
    // rules (`final` blocks), and counts in its traffic.
    wait_for("the flow to this node", Duration::from_secs(10), || {
        let closed = daemon.json(&["flows", "closed"]);
        closed["flows"].as_array().into_iter().flatten().any(|f| {
            let text = f.to_string();
            f["inbound"] == "ts"
                && text.contains(&format!("\"{local}\""))
                && text.contains("to this node: delivered by the inbound")
                && text.contains("\"outbound\":\"ts\"")
        })
    });
    let ping = retry("ping", || {
        let out = tailscale(&["ping", "--icmp", "-c", "1", "--timeout=5s", &address]);
        if out.status.success() {
            Ok(out)
        } else {
            Err(String::from_utf8_lossy(&out.stdout).into_owned())
        }
    });
    assert!(
        String::from_utf8_lossy(&ping.stdout).contains("pong"),
        "{ping:?}"
    );
    // Traffic and the handshake show per peer.
    wait_for("peer traffic", Duration::from_secs(5), || {
        let s = status(&daemon);
        let p = peer(&s).unwrap();
        p["rx_bytes"].as_u64().unwrap_or(0) > 0 && p["last_handshake_ms"].is_u64()
    });

    // Split DNS through the peer, the default server directly, MagicDNS.
    let answer = daemon.json(&["dns", "query", "db.corp.test"]);
    assert!(answer.to_string().contains("10.1.1.1"), "{answer}");
    let answer = daemon.json(&["dns", "query", "www.example.test"]);
    assert!(answer.to_string().contains("10.2.2.2"), "{answer}");
    let answer = daemon.json(&["dns", "query", "peer.tailnet.test"]);
    assert!(
        answer.to_string().contains(&peer_ip.to_string()),
        "{answer}"
    );

    // UDP to a MagicDNS name.
    let back = retry("UDP to a name", || {
        socks5_udp(mixed, "peer.tailnet.test", echo.port(), b"ping over udp")
    });
    assert_eq!(back, b"ping over udp");

    // Without an exit node, an address outside the tailnet fails at once.
    let refused = curl(mixed, &format!("http://{behind_exit}/"));
    assert!(
        !matches!(&refused, Ok(body) if body.contains("hello")),
        "{refused:?}"
    );
    let closed = daemon.json(&["flows", "closed"]);
    assert!(
        closed["flows"].as_array().unwrap().iter().any(|f| {
            f["destination"] == behind_exit.to_string()
                && f["end"]["error"] == "connect: unsupported"
        }),
        "refused by the endpoint: {closed}"
    );

    // The peer becomes an exit node, and a reload makes it this node's.
    let set = tailscale(&["set", "--advertise-exit-node"]);
    assert!(set.status.success(), "{set:?}");
    headscale.cli(&[
        "nodes",
        "approve-routes",
        "-i",
        &peer_id,
        "-r",
        "0.0.0.0/0,::/0",
    ]);
    let registrations = headscale.registrations();
    daemon.set_device(exit_node(Some("peer")));
    let deadline = Instant::now() + SETTLE;
    loop {
        let last = status(&daemon);
        if last["exit_node"]["usable"] == true {
            assert_eq!(peer(&last).unwrap()["exit_node_in_use"], true, "{last}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "exit node not usable: {last}\n{}",
            logs()
        );
        thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(
        retry("through the exit node", || {
            curl(mixed, &format!("http://{behind_exit}/")).map_err(|e| format!("{e}\n{}", logs()))
        }),
        "hello through the exit node"
    );
    // The exit node proxies DNS: default names go to its peerAPI, which
    // asks its own resolver.
    let answer = retry("DNS through the exit node's peerAPI", || {
        let answer = daemon.json(&["dns", "query", "www2.example.test"]);
        if answer.to_string().contains("10.3.3.3") {
            Ok(answer)
        } else {
            Err(format!("{answer}\n{}", logs()))
        }
    });
    assert!(answer.to_string().contains("10.3.3.3"), "{answer}");

    // A local network goes to the exit node, which does not carry it...
    let lan_url = format!("http://{LAN_HOST}:8081/");
    let through_exit = curl(mixed, &lan_url);
    assert!(
        !matches!(&through_exit, Ok(body) if body.contains("hello")),
        "{through_exit:?}"
    );
    // ...until exit_node_allow_lan_access sends it out directly, TCP and
    // UDP.
    daemon.write_config(&config(true));
    daemon.ok(&["config", "apply"]);
    assert_eq!(
        retry("the lan, directly", || curl(mixed, &lan_url)
            .map_err(|e| format!("{e}\n{}", logs()))),
        "hello from the lan"
    );
    let back = retry("UDP to the lan, directly", || {
        socks5_udp(mixed, &LAN_HOST.to_string(), 5300, b"lan over udp")
    });
    assert_eq!(back, b"lan over udp");
    assert_eq!(
        headscale.registrations(),
        registrations,
        "a reload must not register again"
    );
    // The direct path to the peer carries its round trip.
    let deadline = Instant::now() + SETTLE;
    loop {
        let last = status(&daemon);
        let p = peer(&last).unwrap();
        if p["path"] == "direct" && p["latency_ms"].as_f64().is_some_and(|ms| ms > 0.0) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no latency on a direct path: {last}"
        );
        let _ = curl(mixed, &format!("http://{behind_exit}/"));
        thread::sleep(Duration::from_millis(500));
    }

    // The exit node chosen at runtime, over the setting: with the setting
    // naming none, `rivulet tailscale exit-node` chooses the peer; the
    // choice survives a restart, and --clear drops it.
    daemon.set_device(exit_node(None));
    daemon.write_config(&config(false));
    daemon.ok(&["config", "apply"]);
    let blocked = |mixed: SocketAddr| !matches!(curl(mixed, &format!("http://{behind_exit}/")), Ok(body) if body.contains("hello"));
    wait_for("no exit node without the setting", SETTLE, || {
        blocked(mixed)
    });
    let chosen = daemon.json(&["tailscale", "exit-node", "peer"]);
    assert_eq!(chosen["exit_node"]["selector"], "peer", "{chosen}");
    assert_eq!(chosen["exit_node"]["chosen"], true, "{chosen}");
    assert!(chosen.get("configured_exit_node").is_none(), "{chosen}");
    let through_exit = |mixed: SocketAddr| match curl(mixed, &format!("http://{behind_exit}/")) {
        Ok(body) if body.contains("hello") => Ok(body),
        other => Err(format!("{other:?}")),
    };
    assert_eq!(
        retry("through the chosen exit node", || through_exit(mixed)),
        "hello through the exit node"
    );
    daemon.signal(Signal::TERM);
    daemon.wait_exit(Duration::from_secs(20));
    drop(daemon);
    let daemon = FixtureConfig {
        profile: config(false),
        device: device.clone(),
    }
    .start();
    let mixed = daemon.listen_addr("mixed-in");
    assert_eq!(
        retry("through the exit node chosen before the restart", || {
            through_exit(mixed).map_err(|e| format!("{e}\n{}", status(&daemon)))
        }),
        "hello through the exit node"
    );
    let after = status(&daemon);
    assert_eq!(after["exit_node"]["chosen"], true, "{after}");
    // A configured exit node is reported beside the choice, which wins.
    daemon.set_device(exit_node(Some("peer")));
    let both = status(&daemon);
    assert_eq!(both["configured_exit_node"], "peer", "{both}");
    assert_eq!(both["exit_node"]["chosen"], true, "{both}");
    let text = daemon.ok(&["tailscale", "status"]);
    assert!(text.contains("chosen over peer"), "{text}");
    // --none turns the configured exit node off until cleared.
    let off = daemon.json(&["tailscale", "exit-node", "--none"]);
    assert_eq!(off["exit_node_off"], true, "{off}");
    assert!(off.get("exit_node").is_none(), "{off}");
    assert_eq!(off["configured_exit_node"], "peer", "{off}");
    wait_for("no exit node with --none", SETTLE, || blocked(mixed));
    let text = daemon.ok(&["tailscale", "status"]);
    assert!(text.contains("  exit    none, chosen over peer"), "{text}");
    daemon.set_device(exit_node(None));
    let cleared = daemon.json(&["tailscale", "exit-node", "--clear"]);
    assert!(cleared.get("exit_node").is_none(), "{cleared}");
    wait_for("no exit node after --clear", SETTLE, || blocked(mixed));
}

/// An official `tailscaled` in userspace mode with a SOCKS5 proxy into the
/// tailnet, logged in as `hostname` with `auth_key`.
struct Tailscaled {
    _process: Process,
    /// Where `tailscaled` and `tailscale` are.
    bin: PathBuf,
    socket: PathBuf,
    state: PathBuf,
    log: PathBuf,
    socks: SocketAddr,
}

impl Tailscaled {
    fn start(dir: &Path, hostname: &str, headscale: &Headscale, auth_key: &str) -> Self {
        Self::start_from(fixtures(), dir, hostname, headscale, auth_key)
    }

    /// Like [`Tailscaled::start`], with the programs in `bin`.
    fn start_from(
        bin: PathBuf,
        dir: &Path,
        hostname: &str,
        headscale: &Headscale,
        auth_key: &str,
    ) -> Self {
        let socket = dir.join(format!("{hostname}.sock"));
        let state = dir.join(hostname);
        let log = dir.join(format!("{hostname}.log"));
        let socks: SocketAddr = (Ipv4Addr::LOCALHOST, free_port()).into();
        let file = std::fs::File::create(&log).unwrap();
        let process = Process(
            Command::new(bin.join("tailscaled"))
                .arg("--tun=userspace-networking")
                .arg(format!("--statedir={}", state.display()))
                .arg(format!("--socket={}", socket.display()))
                .arg(format!("--socks5-server={socks}"))
                .args(["--port=0", "--no-logs-no-support"])
                .env("SSL_CERT_FILE", dir.join("ca.pem"))
                .stdout(file.try_clone().unwrap())
                .stderr(file)
                .stdin(Stdio::null())
                .spawn()
                .expect("tailscaled starts"),
        );
        wait_for("tailscaled", Duration::from_secs(30), || socket.exists());
        let node = Self {
            _process: process,
            bin,
            socket,
            state,
            log,
            socks,
        };
        node.ok(&[
            "up",
            &format!("--login-server={}", headscale.url),
            &format!("--auth-key={auth_key}"),
            &format!("--hostname={hostname}"),
            "--timeout=60s",
        ]);
        node
    }

    fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(self.bin.join("tailscale"))
            .arg(format!("--socket={}", self.socket.display()))
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        run(Command::new(self.bin.join("tailscale"))
            .arg(format!("--socket={}", self.socket.display()))
            .args(args))
    }

    /// The peer named `host` in `tailscale status --json`.
    fn peer(&self, host: &str) -> Option<Value> {
        let status: Value = serde_json::from_str(&self.ok(&["status", "--json"])).ok()?;
        status["Peer"]
            .as_object()?
            .values()
            .find(|p| p["HostName"] == host)
            .cloned()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

/// Bytes that differ from file to file.
fn content(seed: u8, len: usize) -> Vec<u8> {
    let mut state = u32::from(seed).wrapping_mul(2_654_435_761) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

/// An HTTP request to Rivulet's peerAPI through `tailscaled`'s SOCKS5
/// proxy, as that peer: answers the status and the body. With `cut`, sends
/// only that many bytes of the body and hangs up without an answer.
fn peerapi(
    socks: SocketAddr,
    target: SocketAddr,
    head: &str,
    body: &[u8],
    cut: Option<usize>,
) -> Option<(u16, String)> {
    let mut tunnel = socks5(socks, target).expect("SOCKS5 to the peerAPI");
    tunnel
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    tunnel.write_all(head.as_bytes()).unwrap();
    match cut {
        Some(n) => {
            tunnel.write_all(&body[..n]).unwrap();
            thread::sleep(Duration::from_millis(500));
            tunnel.shutdown(std::net::Shutdown::Both).unwrap();
            None
        }
        None => {
            tunnel.write_all(body).unwrap();
            let mut response = Vec::new();
            let _ = tunnel.read_to_end(&mut response);
            let text = String::from_utf8_lossy(&response).into_owned();
            let status = text.split(' ').nth(1)?.parse().ok()?;
            let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned())?;
            Some((status, body))
        }
    }
}

/// `PUT /v0/put/<escaped>` with a body of `len` bytes.
fn put_head(escaped: &str, len: usize) -> String {
    format!(
        "PUT /v0/put/{escaped} HTTP/1.1\r\nHost: peer\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    )
}

/// The command line that runs the rest in a user and mount namespace of
/// its own, with a 1 MiB tmpfs on `full`, or `None` where that is not
/// allowed.
fn tiny_disk(full: &Path) -> Option<Vec<String>> {
    let script = format!(
        "mount -t tmpfs -o size=1m tmpfs '{}' && exec \"$@\"",
        full.display()
    );
    let wrapper = vec![
        "unshare".to_owned(),
        namespaces().to_owned(),
        "--propagation".to_owned(),
        "private".to_owned(),
        "sh".to_owned(),
        "-c".to_owned(),
        script,
        "sh".to_owned(),
    ];
    let probe = tempfile::tempdir().unwrap();
    let works = Command::new("unshare")
        .args([namespaces(), "--propagation", "private", "sh", "-c"])
        .arg(format!(
            "mount -t tmpfs -o size=1m tmpfs '{}'",
            probe.path().display()
        ))
        .status()
        .is_ok_and(|s| s.success());
    works.then_some(wrapper)
}

/// Taildrop between Rivulet and official clients: files both ways with
/// their content intact, the CLI's clash handling, resuming in both
/// directions, a sender of another user refused, bad names refused, and a
/// full disk (`taildrop_directory` on a 1 MiB tmpfs, where unprivileged
/// user namespaces work).
///
/// ```sh
/// cargo test -p rivulet-e2e --test tailscale -- --ignored --nocapture taildrop
/// ```
#[test]
#[ignore = "needs Headscale and tailscaled; run in a test VM"]
fn taildrop() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    let headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let key_for = |user: &str| {
        let id = headscale.cli(&["users", "create", user])["id"]
            .as_u64()
            .unwrap()
            .to_string();
        let key = headscale.cli(&[
            "preauthkeys",
            "create",
            "-u",
            &id,
            "--reusable",
            "--expiration",
            "1h",
        ]);
        key["key"].as_str().unwrap().to_owned()
    };
    let auth_key = key_for("test");
    let other_key = key_for("other");
    let peer = Tailscaled::start(dir, "peer", &headscale, &auth_key);
    let other = Tailscaled::start(dir, "other", &headscale, &other_key);

    let state = dir.join("rivulet-ts");
    let endpoint = json! {{
        "type": "tailscale", "name": "ts",
        "control_url": headscale.url, "tls": {"certificate": ca},
    }};
    let profile = json!({"endpoints":[endpoint],"final":"direct"});
    let device = json!({"endpoints":{"ts":{
        "state_directory": state.to_str().unwrap(),
        "hostname": "rivulet", "auth_key": auth_key,
    }}});
    // The daemon runs in a user and mount namespace of its own when it
    // can, with a tiny tmpfs for the full-disk case.
    let mount_dir = tempfile::Builder::new()
        .prefix("rvtd")
        .tempdir_in("/tmp")
        .unwrap();
    let tmpfs = mount_dir.path().join("full");
    std::fs::create_dir_all(&tmpfs).unwrap();
    let (daemon, full) = match tiny_disk(&tmpfs) {
        Some(wrapper) => (
            Daemon::start_wrapped(&profile, &wrapper, |base| {
                let state = base.join("state");
                std::fs::create_dir_all(&state).unwrap();
                std::fs::write(state.join("device.jsonc"), device.to_string()).unwrap();
            }),
            Some(tmpfs),
        ),
        None => {
            eprintln!("no unprivileged user namespaces: the full-disk case is skipped");
            (
                FixtureConfig {
                    profile,
                    device: device.clone(),
                }
                .start(),
                None,
            )
        }
    };
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let out_str = out.to_str().unwrap();

    // Both sides see each other as file targets.
    let deadline = Instant::now() + SETTLE;
    loop {
        let s = status(&daemon);
        let ready = s["state"] == "running"
            && s["taildrop"]["enabled"] == true
            && peer_named(&s, "peer").is_some_and(|p| p["taildrop_target"] == true)
            && peer
                .cli(&["file", "cp", "--targets"])
                .stdout
                .windows(7)
                .any(|w| w == b"rivulet");
        if ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no file targets: {s}\n{}\n{}",
            daemon.log(),
            peer.log()
        );
        thread::sleep(Duration::from_millis(500));
    }
    // Another user's device is no target either way.
    assert!(
        peer_named(&status(&daemon), "other").is_some_and(|p| p.get("taildrop_target").is_none())
    );
    let targets = daemon.ok(&["tailscale", "file", "cp", "--targets"]);
    assert!(
        targets.contains("peer.tailnet.test") && !targets.contains("other"),
        "{targets}"
    );

    // The official client sends to Rivulet; the CLI takes it.
    let photo = content(1, 3 << 20);
    std::fs::write(dir.join("photo.jpg"), &photo).unwrap();
    peer.ok(&[
        "file",
        "cp",
        dir.join("photo.jpg").to_str().unwrap(),
        "rivulet:",
    ]);
    let listed = daemon.rpc("tailscale.file.list", json!({}));
    assert_eq!(listed[0]["name"], "ts", "{listed}");
    assert_eq!(listed[0]["filename"], "photo.jpg", "{listed}");
    assert_eq!(listed[0]["size"], photo.len());
    assert_eq!(status(&daemon)["taildrop"]["waiting"], 1);
    let got = daemon.ok(&["tailscale", "file", "get", out_str]);
    assert!(got.contains("photo.jpg"), "{got}");
    assert_eq!(std::fs::read(out.join("photo.jpg")).unwrap(), photo);
    assert_eq!(daemon.rpc("tailscale.file.list", json!({})), json!([]));
    assert_eq!(status(&daemon)["taildrop"]["waiting"], 0);

    // Clashes in the target directory: skip leaves it waiting, rename
    // picks the next name.
    std::fs::write(dir.join("photo.jpg"), b"another photo").unwrap();
    peer.ok(&[
        "file",
        "cp",
        dir.join("photo.jpg").to_str().unwrap(),
        "rivulet:",
    ]);
    let skipped = daemon.cli(&["tailscale", "file", "get", out_str]);
    assert!(!skipped.status.success());
    assert!(String::from_utf8_lossy(&skipped.stderr).contains("skipped photo.jpg"));
    assert_eq!(std::fs::read(out.join("photo.jpg")).unwrap(), photo);
    daemon.ok(&["tailscale", "file", "get", "--conflict=rename", out_str]);
    assert_eq!(
        std::fs::read(out.join("photo (1).jpg")).unwrap(),
        b"another photo"
    );

    // Rivulet sends to the official client.
    let big = content(2, 8 << 20);
    std::fs::write(dir.join("big.bin"), &big).unwrap();
    let sent = daemon.ok(&[
        "tailscale",
        "file",
        "cp",
        dir.join("big.bin").to_str().unwrap(),
        "peer:",
    ]);
    assert!(sent.contains("sent big.bin"), "{sent}");
    let peer_out = dir.join("peer-out");
    std::fs::create_dir_all(&peer_out).unwrap();
    peer.ok(&["file", "get", peer_out.to_str().unwrap()]);
    assert_eq!(std::fs::read(peer_out.join("big.bin")).unwrap(), big);

    // Resuming towards the official client: it keeps the start of the file
    // from an earlier attempt.
    let rivulet_id = peer.peer("rivulet").expect("rivulet in the peer's status")["ID"]
        .as_str()
        .unwrap()
        .to_owned();
    let inbox = std::fs::read_dir(peer.state.join("files"))
        .unwrap()
        .flatten()
        .next()
        .expect("the peer's Taildrop directory")
        .path();
    let resume = content(3, 5 << 20);
    std::fs::write(dir.join("resume.bin"), &resume).unwrap();
    let kept = 3 * (64 << 10) + 100;
    std::fs::write(
        inbox.join(format!("resume.bin.{rivulet_id}.partial")),
        &resume[..kept],
    )
    .unwrap();
    daemon.ok(&[
        "tailscale",
        "file",
        "cp",
        dir.join("resume.bin").to_str().unwrap(),
        "peer:",
    ]);
    peer.ok(&["file", "get", peer_out.to_str().unwrap()]);
    assert_eq!(std::fs::read(peer_out.join("resume.bin")).unwrap(), resume);
    assert!(
        daemon.log().contains(&format!("offset={kept}")),
        "no resume in the daemon log:\n{}",
        daemon.log()
    );

    // Resuming towards Rivulet: a put cut off half way, then the official
    // client sends the whole file.
    let peerapi_url = peer.peer("rivulet").unwrap()["PeerAPIURL"][0]
        .as_str()
        .expect("Rivulet's peerAPI in the peer's status")
        .to_owned();
    let rivulet_api: SocketAddr = peerapi_url.trim_start_matches("http://").parse().unwrap();
    let second = content(4, 4 << 20);
    std::fs::write(dir.join("second.bin"), &second).unwrap();
    peerapi(
        peer.socks,
        rivulet_api,
        &put_head("second.bin", second.len()),
        &second,
        Some(2 << 20),
    );
    wait_for("the partial file", Duration::from_secs(10), || {
        std::fs::read_dir(state.join("files"))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".partial"))
    });
    assert_eq!(
        daemon.rpc("tailscale.file.list", json!({})),
        json!([]),
        "a partial file is no file"
    );
    peer.ok(&[
        "file",
        "cp",
        dir.join("second.bin").to_str().unwrap(),
        "rivulet:",
    ]);
    assert!(
        peer.log().contains("resuming put at offset"),
        "{}",
        peer.log()
    );
    daemon.ok(&["tailscale", "file", "get", out_str]);
    assert_eq!(std::fs::read(out.join("second.bin")).unwrap(), second);

    // A device of another user may not send; bad names are refused.
    let (code, body) = peerapi(
        other.socks,
        rivulet_api,
        &put_head("x.txt", 3),
        b"abc",
        None,
    )
    .unwrap();
    assert_eq!(code, 403, "{body}");
    for bad in [
        "..%2Fescape.txt",
        "a%3Ab",
        "%2E%2E",
        "%2Fetc%2Fpasswd",
        "x.partial",
        "%zz",
    ] {
        let (code, body) =
            peerapi(peer.socks, rivulet_api, &put_head(bad, 3), b"abc", None).unwrap();
        assert_eq!(code, 400, "{bad}: {body}");
    }
    assert!(!state.join("escape.txt").exists() && !dir.join("escape.txt").exists());
    assert_eq!(daemon.rpc("tailscale.file.list", json!({})), json!([]));
    let (code, body) = peerapi(
        peer.socks,
        rivulet_api,
        "GET /v0/put/ HTTP/1.1\r\nHost: peer\r\nConnection: close\r\n\r\n",
        b"",
        None,
    )
    .unwrap();
    assert_eq!((code, body.trim()), (200, "[]"));

    // A full disk: taildrop_directory on 1 MiB.
    let Some(full) = full else {
        return;
    };
    let mut direct = device;
    direct["endpoints"]["ts"]["taildrop_directory"] = json!(full);
    daemon.set_device(direct);
    wait_for("direct mode", Duration::from_secs(10), || {
        status(&daemon)["taildrop"]["to_directory"] == true
    });
    let failed = peer.cli(&[
        "file",
        "cp",
        dir.join("big.bin").to_str().unwrap(),
        "rivulet:",
    ]);
    assert!(!failed.status.success());
    let message = String::from_utf8_lossy(&failed.stderr).into_owned()
        + &String::from_utf8_lossy(&failed.stdout);
    assert!(
        message.contains("507") || message.contains("not enough free disk space"),
        "{message}"
    );
    // A small file still fits, straight into the directory.
    std::fs::write(dir.join("small.txt"), b"small").unwrap();
    peer.ok(&[
        "file",
        "cp",
        dir.join("small.txt").to_str().unwrap(),
        "rivulet:",
    ]);
    let inside = Command::new("nsenter")
        .args(["-t", &daemon.pid().to_string(), "-m"])
        .args(if rustix::process::geteuid().is_root() {
            &[][..]
        } else {
            &["-U", "--preserve-credentials"][..]
        })
        .arg("cat")
        .arg(full.join("small.txt"))
        .output()
        .unwrap();
    assert_eq!(
        inside.stdout,
        b"small",
        "{}",
        String::from_utf8_lossy(&inside.stderr)
    );
    assert_eq!(daemon.rpc("tailscale.file.list", json!({})), json!([]));
    // Without a length the disk fills while writing.
    let chunked = {
        let mut body = Vec::new();
        for _ in 0..32 {
            body.extend_from_slice(format!("{:x}\r\n", 64 << 10).as_bytes());
            body.extend_from_slice(&content(5, 64 << 10));
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"0\r\n\r\n");
        body
    };
    let (code, body) = peerapi(
        peer.socks,
        rivulet_api,
        "PUT /v0/put/stream.bin HTTP/1.1\r\nHost: peer\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        &chunked,
        None,
    )
    .unwrap();
    assert_eq!(code, 507, "{body}");
    assert_eq!(status(&daemon)["state"], "running");
}

/// The namespaces for the full-disk case: a mount namespace, in a user
/// namespace of its own unless running as root (root in a new user
/// namespace could not even run the binary in a private home directory).
fn namespaces() -> &'static str {
    if rustix::process::geteuid().is_root() {
        "-m"
    } else {
        "-Urm"
    }
}

fn peer_named<'a>(status: &'a Value, host: &str) -> Option<&'a Value> {
    status["peers"]
        .as_array()?
        .iter()
        .find(|p| p["hostname"] == host)
}

/// Official clients with Rivulet as their exit node resolve names through
/// its peerAPI (DNS over HTTP at `/dns-query`, which they switch to for any
/// exit node of capability version 26 or later): a device of the same user,
/// and one of another user the ACL lets reach the internet. Rivulet answers
/// with its own DNS rules (here a local upstream with a fixed answer).
///
/// ```sh
/// cargo test -p rivulet-e2e --test tailscale -- --ignored --nocapture exit_node_dns
/// ```
#[test]
#[ignore = "needs Headscale and tailscaled; run in a test VM"]
fn exit_node_dns() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    let headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let key_for = |user: &str| {
        let id = headscale.cli(&["users", "create", user])["id"]
            .as_u64()
            .unwrap()
            .to_string();
        let key = headscale.cli(&[
            "preauthkeys",
            "create",
            "-u",
            &id,
            "--reusable",
            "--expiration",
            "1h",
        ]);
        key["key"].as_str().unwrap().to_owned()
    };
    let auth_key = key_for("test");
    let other_key = key_for("other");

    let answer = Ipv4Addr::new(192, 0, 2, 77);
    let upstream = dns_server(answer);
    let daemon = FixtureConfig {profile: json!({
        "nodes": [{"type": "direct", "name": "direct"}],
        "endpoints": [{"type": "tailscale",
"name": "ts",
"control_url": headscale.url,
"tls": {"certificate": ca}}],
        "final": "direct",
        "dns": {
            "servers": [{"type": "udp", "name": "up", "server": "127.0.0.1", "port": upstream.port()}],
            "final": "up"
        }
    }),device:json!({"endpoints":{"ts":{"state_directory": dir.join("rivulet-ts").to_str().unwrap(),
"hostname": "rivulet",
"auth_key": auth_key,
"advertise_exit_node": true}}})}.start();
    wait_for("Rivulet to run", SETTLE, || {
        status(&daemon)["state"] == "running"
    });
    let nodes = headscale.cli(&["nodes", "list"]);
    let rivulet_id = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "rivulet")
        .expect("rivulet registered")["id"]
        .as_u64()
        .unwrap()
        .to_string();
    headscale.cli(&[
        "nodes",
        "approve-routes",
        "-i",
        &rivulet_id,
        "-r",
        "0.0.0.0/0,::/0",
    ]);

    let peer = Tailscaled::start(dir, "peer", &headscale, &auth_key);
    let other = Tailscaled::start(dir, "other", &headscale, &other_key);
    for (who, node) in [("same user", &peer), ("other user", &other)] {
        wait_for(&format!("{who}: Rivulet as the exit node"), SETTLE, || {
            node.cli(&["set", "--exit-node=rivulet"]).status.success()
        });
        let deadline = Instant::now() + SETTLE;
        loop {
            let out = node.cli(&["dns", "query", "anything.example.test"]);
            let text = String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr);
            if text.contains(&answer.to_string()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{who}: no answer through the exit node: {text}\n{}\n{}",
                node.log(),
                daemon.log()
            );
            thread::sleep(Duration::from_secs(1));
        }
    }
}

/// The hybrid post-quantum WireGuard handshake against official clients
/// that support it (capability version 152, the pinned unstable build):
/// Rivulet answering one (`pq-in` connects to Rivulet) and starting one
/// (Rivulet connects to `pq-out`), and the classic handshake with a stable
/// client (1.104.7, capability version 148) in the same tailnet.
///
/// ```sh
/// cargo test -p rivulet-e2e --test tailscale -- --ignored --nocapture post_quantum
/// ```
#[test]
#[ignore = "needs Headscale and tailscaled; run in a test VM"]
fn post_quantum() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    let headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let user = headscale.cli(&["users", "create", "test"]);
    let user_id = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user_id,
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let auth_key = key["key"].as_str().unwrap().to_owned();
    let unstable = fixtures().join("tailscale-unstable");
    // Every tailscaled forwards tailnet connections to its own loopback.
    let served = http_on((Ipv4Addr::LOCALHOST, 0).into(), "hello over ML-KEM");
    let local = echo_server();
    let pq_in = Tailscaled::start_from(unstable.clone(), dir, "pq-in", &headscale, &auth_key);
    let pq_out = Tailscaled::start_from(unstable, dir, "pq-out", &headscale, &auth_key);
    let classic = Tailscaled::start(dir, "classic", &headscale, &auth_key);

    let daemon = FixtureConfig {profile: json!({
        "nodes": [{"type": "direct", "name": "direct"}],
        "endpoints": [{"type": "tailscale",
"name": "ts",
"control_url": headscale.url,
"tls": {"certificate": ca}}],
        "rules": [{"preferred_by": "ts", "to": "ts"}], "final": "direct",
    }),device:json!({"proxy":{"name":"mixed-in","port":0},"endpoints":{"ts":{"state_directory": dir.join("rivulet-ts").to_str().unwrap(),
"hostname": "rivulet",
"auth_key": auth_key}}})}.start();
    let mixed = daemon.listen_addr("mixed-in");
    let peer_of = |name: &str| -> Option<Value> { peer_named(&status(&daemon), name).cloned() };
    wait_for("the tailnet to settle", SETTLE, || {
        status(&daemon)["state"] == "running"
            && ["pq-in", "pq-out", "classic"]
                .iter()
                .all(|p| peer_of(p).is_some())
            && pq_in.peer("rivulet").is_some()
    });

    // pq-in starts the handshake: Rivulet answers with the hybrid form.
    let rivulet_ip: Ipv4Addr = status(&daemon)["node"]["addresses"][0]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let target = SocketAddr::from((rivulet_ip, local.port()));
    let deadline = Instant::now() + SETTLE;
    let mut tunnel = loop {
        match socks5(pq_in.socks, target) {
            Ok(tunnel) => break tunnel,
            Err(code) => assert!(
                Instant::now() < deadline,
                "pq-in cannot reach Rivulet (SOCKS5 {code})\n{}",
                daemon.log()
            ),
        }
        thread::sleep(Duration::from_secs(1));
    };
    echo(&mut tunnel, b"post-quantum from pq-in\n");
    wait_for(
        "a hybrid session with pq-in",
        Duration::from_secs(10),
        || peer_of("pq-in").is_some_and(|p| p["post_quantum"] == true),
    );

    // Rivulet starts the handshake with pq-out.
    let pq_out_ip = peer_of("pq-out").unwrap()["addresses"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let url = format!("http://{pq_out_ip}:{}/", served.port());
    assert_eq!(fetch(mixed, &url), "hello over ML-KEM");
    wait_for(
        "a hybrid session with pq-out",
        Duration::from_secs(10),
        || peer_of("pq-out").is_some_and(|p| p["post_quantum"] == true),
    );
    // The official clients count the same handshakes.
    for (node, metric) in [
        (&pq_in, "wireguard_handshake_hybrid_initiator_completed"),
        (&pq_out, "wireguard_handshake_hybrid_responder_completed"),
    ] {
        let metrics = node.ok(&["debug", "metrics"]);
        let count = metrics
            .lines()
            .find(|l| l.starts_with(metric))
            .and_then(|l| l.split_whitespace().last()?.parse::<u64>().ok())
            .unwrap_or(0);
        assert!(count >= 1, "{metric}: {metrics}");
    }

    // A client without it keeps the classic handshake.
    let classic_ip = peer_of("classic").unwrap()["addresses"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let url = format!("http://{classic_ip}:{}/", served.port());
    assert_eq!(fetch(mixed, &url), "hello over ML-KEM");
    wait_for("a session with classic", Duration::from_secs(10), || {
        peer_of("classic").is_some_and(|p| p["last_handshake_ms"].is_u64())
    });
    assert!(peer_of("classic").unwrap().get("post_quantum").is_none());
    let _ = classic.log();
}

/// Pings both ways between Rivulet and an official `tailscaled`:
/// `rivulet tailscale ping` of every kind, `tailscale ping` (disco, TSMP,
/// ICMP) of Rivulet, Headscale's debug ping (a `PingRequest`); then, with
/// `direct: false`, disco over DERP and the relayed peer's latency.
///
/// ```sh
/// cargo test -p rivulet-e2e --test tailscale -- --ignored --nocapture pings
/// ```
#[test]
#[ignore = "needs Headscale and tailscaled; run in the sandbox-linux VM"]
fn pings() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    let headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let user = headscale.cli(&["users", "create", "test"]);
    let user_id = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user_id,
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let auth_key = key["key"].as_str().unwrap().to_owned();
    let peer = Tailscaled::start(dir, "peer", &headscale, &auth_key);
    let config = |direct: bool| FixtureConfig {
        profile: json!({
            "nodes": [{"type": "direct", "name": "direct"}],
            "endpoints": [{"type": "tailscale",
        "name": "ts",
        "control_url": headscale.url,
        "tls": {"certificate": ca},
        "direct": direct}],
            "rules": [{"preferred_by": "ts", "to": "ts"}], "final": "direct",
        }),
        device: json!({"proxy":{"name":"mixed-in","port":0},"endpoints":{"ts":{"state_directory": dir.join("rivulet-ts").to_str().unwrap(),
"hostname": "rivulet",
"auth_key": auth_key}}}),
    };
    let mut daemon = config(true).start();
    wait_for("the tailnet to settle", SETTLE, || {
        status(&daemon)["state"] == "running"
            && peer_named(&status(&daemon), "peer").is_some()
            && peer.peer("rivulet").is_some()
    });
    let rivulet_ip = status(&daemon)["node"]["addresses"][0]
        .as_str()
        .unwrap()
        .to_owned();

    // Rivulet pings the official client, every kind.
    let ping = |daemon: &Daemon, kind: &str| -> Value {
        let deadline = Instant::now() + SETTLE;
        loop {
            let out = daemon.cli(&["--json", "tailscale", "ping", "peer", "--type", kind]);
            if out.status.success() {
                let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
                return reply;
            }
            assert!(
                Instant::now() < deadline,
                "{kind} ping: {}\n{}",
                String::from_utf8_lossy(&out.stderr),
                daemon.log()
            );
            thread::sleep(Duration::from_millis(500));
        }
    };
    for kind in ["disco", "tsmp", "icmp", "peerapi"] {
        let result = ping(&daemon, kind);
        eprintln!("{kind}: {result}");
        assert_eq!(result["peer"], "peer.tailnet.test", "{kind}: {result}");
        assert!(
            result["latency_ms"].as_f64().is_some_and(|ms| ms > 0.0),
            "{kind}: {result}"
        );
        match kind {
            "disco" => assert!(
                result.get("direct_address").is_some() || result.get("relay").is_some(),
                "{result}"
            ),
            "tsmp" | "peerapi" => assert!(
                result["peerapi_port"].as_u64().is_some(),
                "{kind}: {result}"
            ),
            _ => {}
        }
    }
    let text = daemon.ok(&["tailscale", "ping", "peer", "--count", "2"]);
    assert_eq!(
        text.matches("pong from peer.tailnet.test").count(),
        2,
        "{text}"
    );

    // The official client pings Rivulet.
    for kind in ["disco", "tsmp", "icmp", "peerapi"] {
        let deadline = Instant::now() + SETTLE;
        loop {
            // Disco is the default; the others have a flag.
            let flag = format!("--{kind}");
            let mut args = vec!["ping", "--c", "1", "--timeout", "5s"];
            if kind != "disco" {
                args.push(&flag);
            }
            args.push(&rivulet_ip);
            let out = peer.cli(&args);
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            // The peerAPI ping says "hit peerapi of ...".
            if text.contains("pong from rivulet") || text.contains("hit peerapi of 100.") {
                eprintln!("tailscale ping --{kind}: {}", text.trim());
                if kind == "tsmp" {
                    // The pong carries Rivulet's peerAPI port.
                    assert!(text.contains(&format!("({rivulet_ip}, ")), "{text}");
                }
                break;
            }
            assert!(
                Instant::now() < deadline,
                "tailscale ping --{kind}: {text}{}\n{}",
                String::from_utf8_lossy(&out.stderr),
                daemon.log()
            );
            thread::sleep(Duration::from_millis(500));
        }
    }

    // Headscale's debug ping: a PingRequest the node answers with a HEAD.
    let page = run(Command::new("curl").args([
        "-s",
        "--max-time",
        "40",
        &format!(
            "http://127.0.0.1:{}/debug/ping?node=rivulet",
            headscale.metrics
        ),
    ]));
    assert!(page.contains("Pong"), "Headscale's ping: {page}");

    // DERP only: disco answers over DERP, and the peer in use shows its
    // latency over DERP.
    daemon.signal(Signal::TERM);
    daemon.wait_exit(Duration::from_secs(20));
    drop(daemon);
    let daemon = config(false).start();
    wait_for("the tailnet to settle again", SETTLE, || {
        status(&daemon)["state"] == "running" && peer_named(&status(&daemon), "peer").is_some()
    });
    let result = ping(&daemon, "disco");
    assert_eq!(result["relay"], "headscale", "{result}");
    assert!(result.get("direct_address").is_none(), "{result}");
    let _ = ping(&daemon, "tsmp");
    wait_for("the relayed peer's latency", SETTLE, || {
        let _ = ping(&daemon, "icmp");
        peer_named(&status(&daemon), "peer")
            .is_some_and(|p| p["path"] == "relay" && p["latency_ms"].as_f64().is_some())
    });
    let _ = peer.log();
}

/// A SOCKS5 server (no authentication, `CONNECT` only) that sends
/// connections for `from` to `to` instead: how the test puts a proxy in
/// front of Headscale for Rivulet alone.
fn redirecting_socks(from: SocketAddr, to: SocketAddr) -> SocketAddr {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for client in listener.incoming() {
            let Ok(mut client) = client else { continue };
            thread::spawn(move || {
                let mut head = [0; 2];
                client.read_exact(&mut head)?;
                let mut methods = vec![0; usize::from(head[1])];
                client.read_exact(&mut methods)?;
                client.write_all(&[5, 0])?;
                let mut request = [0; 4];
                client.read_exact(&mut request)?;
                let target = match request[3] {
                    1 => {
                        let mut a = [0; 6];
                        client.read_exact(&mut a)?;
                        SocketAddr::from((
                            [a[0], a[1], a[2], a[3]],
                            u16::from_be_bytes([a[4], a[5]]),
                        ))
                    }
                    _ => return Err(std::io::Error::other("IPv4 targets only")),
                };
                let target = if target == from { to } else { target };
                let upstream = std::net::TcpStream::connect(target)?;
                client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
                let (mut a, mut b) = (client.try_clone()?, upstream.try_clone()?);
                let (mut c, mut d) = (upstream, client);
                thread::spawn(move || std::io::copy(&mut a, &mut b));
                std::io::copy(&mut c, &mut d)
            });
        }
    });
    addr
}

/// A paired device that is not on the host's network reaches it over the
/// tailnet, through its own endpoint, and follows it as before.
#[test]
#[cfg(target_os = "linux")]
fn a_followed_configuration_comes_over_the_tailnet() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    let headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let user = headscale.cli(&["users", "create", "test"]);
    let user = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&["preauthkeys", "create", "-u", &user, "--reusable"]);
    let profile = |node: &str| {
        json!({
            "nodes": [{"type": "socks", "name": node, "server": "192.0.2.1:1080"}],
            "endpoints": [{"type": "tailscale", "name": "ts", "control_url": headscale.url,
                           "tls": {"certificate": ca}}],
            "groups": [{"type": "selector", "name": "Proxy", "members": [node]}],
            "final": "direct",
        })
    };
    let start = |hostname: &str, node: &str| {
        let daemon = FixtureConfig {
            profile: profile(node),
            device: json!({"endpoints": {"ts": {
                "hostname": hostname, "auth_key": key["key"],
                "state_directory": dir.join(hostname),
            }}}),
        }
        .start();
        wait_for("the endpoint", SETTLE, || {
            status(&daemon)["state"] == "running"
        });
        daemon
    };
    let desk = start("desk", "tokyo");
    let mut phone = start("phone", "own");
    let code = desk.json(&["devices", "pair"])["code"].clone();
    let code = code.as_str().unwrap();
    assert!(code.contains("&t=100.64."), "no tailnet address offered");
    let joined = phone.json(&["devices", "join", code, "--name", "phone", "--follow"]);
    let host = joined["device"]["id"].as_str().unwrap();
    phone.ok(&[
        "follow", "start", host, "默认", "--name", "desk", "--select",
    ]);

    // Away: the host's own network is out of reach.
    phone.signal(Signal::TERM);
    phone.wait_exit(Duration::from_secs(20));
    let devices = phone.path("state/link/devices.json");
    let mut book: Value =
        serde_json::from_str(&std::fs::read_to_string(&devices).unwrap()).unwrap();
    book["devices"][0]["places"]["lan"] = json!(["192.0.2.1"]);
    std::fs::write(&devices, book.to_string()).unwrap();
    desk.write_config(&profile("osaka"));
    desk.ok(&["config", "apply"]);
    // It asks by itself, and again when the tailnet was not up yet.
    phone.respawn(&[]);
    phone.wait_ready();
    wait_for("the new version", SETTLE, || {
        let config = phone.config();
        config["config"]["groups"][0]["members"] == json!(["osaka"])
    });
    assert_eq!(
        phone.json(&["devices", "list"])["devices"][0]["via"],
        "tailnet"
    );
}

/// Makes `laptop` ask `desk` for a change over the pairing: what it hears,
/// and how long that took. It is the tests' own client: the wait is longer
/// than theirs for anything else.
#[cfg(target_os = "linux")]
fn change(laptop: &Daemon, method: &str, params: Value) -> (Value, Duration) {
    use std::os::unix::net::UnixStream;
    let there = laptop.json(&["--device", "desk", "status"]);
    let selectors = laptop.rpc(
        "link.query",
        json!({"device": "desk", "method": "state.get"}),
    );
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "link.change", "params": {
        "device": "desk", "method": method, "params": params,
        "base_generation": there["generation"], "base_member": selectors["selectors"]["Proxy"]}});
    let began = Instant::now();
    let mut socket = UnixStream::connect(laptop.socket()).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(100)))
        .unwrap();
    writeln!(socket, "{request}").unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(socket), &mut line).unwrap();
    let answer: Value = serde_json::from_str(&line).unwrap();
    println!("{method}: {:?} {answer}", began.elapsed());
    (answer, began.elapsed())
}

/// Two computers with nothing but a tailnet between them, each through its
/// own endpoint. What one changes on the other stays as long as the two still
/// meet, and is taken back by itself when it ends their only way, also by a
/// kernel that starts after the one that made it was killed.
#[test]
#[cfg(target_os = "linux")]
fn a_change_that_ends_the_only_way_is_taken_back() {
    let name = "a_change_that_ends_the_only_way_is_taken_back";
    if std::env::var_os("RIVULET_ALONE").is_none() {
        // With no interface but loopback, neither has an address to be
        // reached at besides the one in the tailnet.
        let status = Command::new("unshare")
            .args(["-n", "--map-current-user", "--keep-caps", "--"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("RIVULET_ALONE", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    ip_command(&["link", "set", "lo", "up"]);
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    let headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let user = headscale.cli(&["users", "create", "test"]);
    let user = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&["preauthkeys", "create", "-u", &user, "--reusable"]);
    let endpoint = |udp_timeout: &str| {
        json!([{"type": "tailscale", "name": "ts", "control_url": headscale.url,
                "tls": {"certificate": ca}, "udp_timeout": udp_timeout}])
    };
    let node = |name: &str| json!({"type": "socks", "name": name, "server": "192.0.2.1:1080"});
    let profile = |endpoints: Value| {
        json!({
            "nodes": [node("tokyo"), node("osaka")],
            "endpoints": endpoints,
            "groups": [{"type": "selector", "name": "Proxy", "members": ["tokyo", "osaka"]}],
            "final": "direct",
        })
    };
    let start = |hostname: &str| {
        let daemon = FixtureConfig {
            profile: profile(endpoint("1m")),
            device: json!({"endpoints": {"ts": {
                "hostname": hostname, "auth_key": key["key"],
                "state_directory": dir.join(hostname),
            }}}),
        }
        .start();
        wait_for("the endpoint", SETTLE, || {
            status(&daemon)["state"] == "running"
        });
        daemon
    };
    let mut desk = start("desk");
    let laptop = start("laptop");
    // One with another endpoint, and one with none: the way is gone.
    let profiles = desk.config_file().parent().unwrap().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    for (name, endpoints) in [("other", endpoint("2m")), ("without", json!([]))] {
        let text = profile(endpoints).to_string();
        std::fs::write(profiles.join(format!("{name}.jsonc")), text).unwrap();
    }
    let code = desk.json(&["devices", "pair"])["code"].clone();
    let joined = laptop.json(&[
        "devices",
        "join",
        code.as_str().unwrap(),
        "--name",
        "laptop",
    ]);
    let id = joined["device"]["id"].as_str().unwrap();
    laptop.ok(&["devices", "rename", id, "desk"]);
    desk.rpc("link.allow_manage", json!({"device": "laptop"}));
    let reaches = |laptop: &Daemon| laptop.cli(&["--device", "desk", "status"]).status.success();
    wait_for("the way over the tailnet", SETTLE, || reaches(&laptop));

    let current = |desk: &Daemon| {
        let list = desk.rpc("profile.list", json!({}));
        let list = list.as_array().unwrap().clone();
        let mut list = list.into_iter().filter(|p| p["current"] == true);
        list.next().unwrap()["name"].as_str().unwrap().to_owned()
    };
    // All that takes a way to come back: another node, a rule that takes the
    // endpoint's own connections elsewhere, another endpoint.
    let select = json!({"group": "Proxy", "member": "osaka"});
    let rule = json!([{"op": "insert_rule", "section": "rules",
        "value": {"domain": ["nowhere.test"], "to": "Proxy"}}]);
    let other = json!({"name": "other"});
    for (method, params) in [
        ("selector.select", select),
        ("config.write", json!({"patch": rule.to_string()})),
        ("profile.switch", other),
    ] {
        let (answer, _) = change(&laptop, method, params);
        assert!(answer.get("error").is_none(), "{answer}");
    }
    assert_eq!(current(&desk), "other");

    let without = json!({"name": "without"});
    let (answer, took) = change(&laptop, "profile.switch", without.clone());
    assert_eq!(answer["error"]["reason_code"], "link.change_unconfirmed");
    assert!(took > Duration::from_secs(25), "{took:?}");
    assert_eq!(current(&desk), "other");
    let told = desk.rpc("agent.changes", json!({}))[0].clone();
    assert_eq!(told["taken_back"]["code"], "link.change_unconfirmed");
    wait_for("the way back", SETTLE, || reaches(&laptop));

    // Killed while it waits.
    let (tell, heard) = std::sync::mpsc::channel();
    thread::scope(|scope| {
        let laptop = &laptop;
        scope.spawn(move || {
            let (answer, _) = change(laptop, "profile.switch", without);
            tell.send(answer).unwrap();
        });
        wait_for("the change", Duration::from_secs(20), || {
            current(&desk) == "without"
        });
        desk.signal(Signal::KILL);
        desk.wait_exit(Duration::from_secs(5));
        desk.respawn(&[]);
        desk.wait_ready();
        assert_eq!(current(&desk), "other");
        let told = desk.rpc("agent.changes", json!({}))[0].clone();
        assert_eq!(told["taken_back"]["code"], "link.change_interrupted");
        let answer = heard.recv().unwrap();
        assert_eq!(answer["error"]["reason_code"], "link.change_interrupted");
    });
}

/// DERP inside WebSocket: Rivulet reaches Headscale only through an HTTP
/// proxy (Caddy, terminating TLS) that refuses the `Upgrade: DERP` request
/// but passes WebSocket and the control protocol's upgrade, as some
/// sandboxes do. With `direct: false`, traffic to the official client then
/// goes through DERP over WebSocket.
///
/// ```sh
/// cargo test -p rivulet-e2e --test tailscale -- --ignored --nocapture derp_over_websocket
/// ```
#[test]
#[ignore = "needs Headscale, tailscaled and Caddy; run in the sandbox-linux VM"]
fn derp_over_websocket() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), &leaf).unwrap();
    std::fs::write(dir.join("server.key"), &leaf_key).unwrap();
    let headscale = Headscale::start(dir, MAGIC_DNS_ONLY);
    let user = headscale.cli(&["users", "create", "test"]);
    let user_id = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user_id,
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let auth_key = key["key"].as_str().unwrap().to_owned();
    let peer = Tailscaled::start(dir, "peer", &headscale, &auth_key);
    let served = http_on(
        (Ipv4Addr::LOCALHOST, 0).into(),
        "hello through DERP in WebSocket",
    );

    // The proxy: TLS with Headscale's certificate, the DERP upgrade
    // refused, everything else passed to Headscale.
    let proxy_port = free_port();
    let d = dir.display();
    std::fs::write(
        dir.join("Caddyfile"),
        format!(
            "{{\n  admin off\n  auto_https off\n}}\nhttps://127.0.0.1:{proxy_port} {{\n  tls {d}/server.pem {d}/server.key\n  @derp header Upgrade DERP\n  respond @derp \"DERP upgrade refused\" 403\n  reverse_proxy https://127.0.0.1:{hs} {{\n    transport http {{\n      tls_insecure_skip_verify\n    }}\n  }}\n}}\n",
            hs = headscale.port
        ),
    )
    .unwrap();
    let log = std::fs::File::create(dir.join("caddy.log")).unwrap();
    let _caddy = Process(
        Command::new(fixtures().join("caddy"))
            .args(["run", "--adapter", "caddyfile", "--config"])
            .arg(dir.join("Caddyfile"))
            .env("HOME", dir)
            .env("XDG_DATA_HOME", dir.join("caddy-data"))
            .env("XDG_CONFIG_HOME", dir.join("caddy-config"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .stdin(Stdio::null())
            .spawn()
            .expect("caddy starts"),
    );
    wait_for("caddy", Duration::from_secs(20), || {
        std::net::TcpStream::connect(("127.0.0.1", proxy_port)).is_ok()
    });
    let socks = redirecting_socks(
        SocketAddr::from((Ipv4Addr::LOCALHOST, headscale.port)),
        SocketAddr::from((Ipv4Addr::LOCALHOST, proxy_port)),
    );

    let daemon = FixtureConfig {profile: json!({
        "nodes": [
            {"type": "direct", "name": "direct"},
            {"type": "socks", "name": "proxy", "server":socks.to_string()}
        ],
        "endpoints": [{"type": "tailscale",
"name": "ts",
"detour": "proxy",
"direct": false,
"control_url": headscale.url,
"tls": {"certificate": ca}}],
        "rules": [{"preferred_by": "ts", "to": "ts"}], "final": "direct",
    }),device:json!({"proxy":{"name":"mixed-in","port":0},"endpoints":{"ts":{"state_directory": dir.join("rivulet-ts").to_str().unwrap(),
"hostname": "rivulet",
"auth_key": auth_key}}})}.start();
    let mixed = daemon.listen_addr("mixed-in");
    wait_for("the tailnet to settle", SETTLE, || {
        status(&daemon)["state"] == "running"
            && peer_named(&status(&daemon), "peer").is_some()
            && peer.peer("rivulet").is_some()
    });
    let peer_ip = peer_named(&status(&daemon), "peer").unwrap()["addresses"][0]
        .as_str()
        .unwrap()
        .to_owned();
    let url = format!("http://{peer_ip}:{}/", served.port());
    assert_eq!(
        retry("to the peer over DERP in WebSocket", || {
            match curl(mixed, &url) {
                Ok(body) if body.contains("hello") => Ok(body),
                other => Err(format!("{other:?}\n{}", daemon.log())),
            }
        }),
        "hello through DERP in WebSocket"
    );
    // The counters follow within a second or so.
    wait_for("the relayed session in the status", SETTLE, || {
        peer_named(&status(&daemon), "peer")
            .is_some_and(|p| p["path"] == "relay" && p["rx_bytes"].as_u64().is_some_and(|n| n > 0))
    });
    let log = daemon.log();
    assert!(
        log.contains("DERP upgrade refused; trying WebSocket"),
        "{log}"
    );
    assert!(log.contains("websocket=true"), "{log}");
    let caddy = std::fs::read_to_string(dir.join("caddy.log")).unwrap_or_default();
    let _ = (caddy, peer.log());
}

#[path = "tailscale/wake.rs"]
mod wake;
