//! End to end against a real Headscale and an official `tailscaled`, both
//! on loopback: registration with an auth key, the network map, a WireGuard
//! handshake through Headscale's embedded DERP and an ICMP echo to the peer;
//! then a restart without credentials, one without the control server, a login through the auth URL and the
//! node key rotation after expiry.
//!
//! Ignored by default. Run it only in the `sandbox-bench` VM, after
//! `cargo run -p rivulet-conformance -- fetch` put the pinned Headscale and
//! tailscale into `target/conformance/fixtures/`:
//!
//! ```sh
//! cargo test -p rivulet-proto-tailscale --test headscale -- --ignored --nocapture
//! ```
use rivulet_core::{
    addr::DomainName,
    buf::BufPool,
    cancel::CancellationToken,
    component::{BoxFuture, ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
    tag::Tag,
};
use rivulet_proto_tailscale::{Login, Node, NodeConfig, Status, key::NodePublic};
use rivulet_transport::{DialOptions, SystemDialer};
use std::{
    net::{IpAddr, Ipv4Addr, TcpListener, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::watch, time::timeout};

const WAIT: Duration = Duration::from_secs(90);

/// The node knows the control server as `localhost` and the relay, which is
/// the same process, by its address: without an answer here only the control
/// server is out of reach.
struct ControlName(Reach);
#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Control,
    RelayOnly,
}
impl Resolver for ControlName {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async move {
            if self.0 == Reach::Control && name.as_str() == "localhost" {
                return Ok(vec![Ipv4Addr::LOCALHOST.into()]);
            }
            Err(FlowError::new(FlowErrorKind::Dns, "out of reach"))
        })
    }
}

/// A child process killed when the test ends.
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fixtures() -> PathBuf {
    std::env::var_os("RIVULET_TS_FIXTURES").map_or_else(
        || {
            Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
                .join("../../../target/conformance/fixtures")
        },
        PathBuf::from,
    )
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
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

/// A CA and a certificate for this machine signed by it.
fn certificates(dir: &Path) {
    let openssl = |args: &[&str]| run(Command::new("openssl").args(args).current_dir(dir));
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "2",
        "-subj",
        "/CN=rivulet test CA",
    ]);
    openssl(&[
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
        "-subj",
        "/CN=127.0.0.1",
    ]);
    std::fs::write(
        dir.join("ext.cnf"),
        "subjectAltName=IP:127.0.0.1,DNS:localhost\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n",
    )
    .unwrap();
    openssl(&[
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "server.pem",
        "-days",
        "2",
        "-extfile",
        "ext.cnf",
    ]);
}

struct Headscale {
    _process: Process,
    config: PathBuf,
    url: String,
}

impl Headscale {
    fn start(dir: &Path) -> Self {
        let port = free_port();
        let stun = free_udp_port();
        let config = dir.join("headscale.yaml");
        let d = dir.display();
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
  override_local_dns: false
  nameservers:
    global: []
unix_socket: {d}/headscale.sock
unix_socket_permission: "0770"
logtail:
  enabled: false
"#,
                metrics = free_port(),
                grpc = free_port(),
            ),
        )
        .unwrap();
        let log = std::fs::File::create(dir.join("headscale.log")).unwrap();
        let process = Process(
            Command::new(fixtures().join("headscale"))
                .args(["serve", "-c"])
                .arg(&config)
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .expect("headscale starts"),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < deadline, "headscale did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        Self {
            _process: process,
            config,
            url: format!("https://127.0.0.1:{port}"),
        }
    }

    fn cli(&self, args: &[&str]) -> serde_json::Value {
        let out = run(Command::new(fixtures().join("headscale"))
            .arg("-c")
            .arg(&self.config)
            .args(args)
            .args(["-o", "json"]));
        serde_json::from_str(&out).unwrap_or(serde_json::Value::String(out))
    }
}

/// tailscaled in userspace mode, logged in with `auth_key`.
fn start_tailscaled(dir: &Path, headscale: &Headscale, auth_key: &str) -> (Process, PathBuf) {
    let socket = dir.join("tailscaled.sock");
    let log = std::fs::File::create(dir.join("tailscaled.log")).unwrap();
    let process = Process(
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
    let deadline = Instant::now() + Duration::from_secs(30);
    while !socket.exists() {
        assert!(Instant::now() < deadline, "tailscaled did not start");
        std::thread::sleep(Duration::from_millis(100));
    }
    run(Command::new(fixtures().join("tailscale"))
        .arg(format!("--socket={}", socket.display()))
        .arg("up")
        .arg(format!("--login-server={}", headscale.url))
        .arg(format!("--auth-key={auth_key}"))
        .args(["--hostname=peer", "--timeout=60s"]));
    (process, socket)
}

fn node(headscale: &Headscale, state: &Path, ca: &[u8], auth_key: Option<&str>) -> Node {
    node_with(Reach::Control, headscale, state, ca, auth_key)
}

fn node_with(
    reach: Reach,
    headscale: &Headscale,
    state: &Path,
    ca: &[u8],
    auth_key: Option<&str>,
) -> Node {
    let pool = BufPool::new(1 << 24);
    let dialer = SystemDialer::new(
        Arc::new(ControlName(reach)),
        pool.clone(),
        CancellationToken::new(),
        DialOptions::default(),
    );
    Node::start(
        NodeConfig {
            tag: Tag::new("ts").unwrap(),
            control_url: headscale
                .url
                .replace("127.0.0.1", "localhost")
                .parse()
                .unwrap(),
            state_dir: state.to_owned(),
            hostname: "rivulet".into(),
            auth_key: auth_key.map(str::to_owned),
            ephemeral: false,
            extra_ca_pem: Some(ca.to_vec()),
            accept_routes: false,
            exit_node: None,
            routable_ips: Vec::new(),
            request_tags: Vec::new(),
            version: "test".into(),
            direct: true,
            direct_udp: Some(Arc::new(rivulet_transport::EgressPolicy::default())),
            listen_port: 0,
            lan_dialer: None,
        },
        Arc::new(dialer),
        pool,
    )
    .unwrap()
}

async fn wait_for(
    status: &mut watch::Receiver<Status>,
    what: &str,
    mut done: impl FnMut(&Status) -> bool,
) -> Status {
    let result = timeout(WAIT, async {
        loop {
            {
                let current = status.borrow_and_update();
                if done(&current) {
                    return current.clone();
                }
            }
            status.changed().await.unwrap();
        }
    })
    .await;
    match result {
        Ok(status) => status,
        Err(_) => panic!("timed out waiting for {what}: {:?}", status.borrow()),
    }
}

fn ipv4(net: &ipnet::IpNet) -> Option<Ipv4Addr> {
    match net.addr() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

/// Waits until this node is logged in and sees the peer named `peer`
/// reachable through the home region. Returns our address and the peer's.
async fn ready(node: &Node) -> (Status, Ipv4Addr, Ipv4Addr) {
    let mut status = node.status();
    let status = wait_for(&mut status, "login, network map and home DERP", |s| {
        s.login == Login::LoggedIn
            && s.home_derp == Some(999)
            && s.netmap.as_ref().is_some_and(|m| {
                m.node.as_ref().is_some_and(|n| Some(n.key) == s.node_key)
                    && m.peers
                        .values()
                        .any(|p| p.hostinfo.hostname == "peer" && p.derp_region() == 999)
            })
    })
    .await;
    let netmap = status.netmap.clone().unwrap();
    let me = netmap.node.as_ref().unwrap();
    let mine = me.addresses.iter().find_map(ipv4).unwrap();
    let peer = netmap
        .peers
        .values()
        .find(|p| p.hostinfo.hostname == "peer")
        .unwrap();
    let theirs = peer.addresses.iter().find_map(ipv4).unwrap();
    (status, mine, theirs)
}

fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = data
        .chunks(2)
        .map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])))
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn echo_request(src: Ipv4Addr, dst: Ipv4Addr, id: u16, seq: u16) -> Vec<u8> {
    let mut icmp = vec![8, 0, 0, 0];
    icmp.extend_from_slice(&id.to_be_bytes());
    icmp.extend_from_slice(&seq.to_be_bytes());
    icmp.extend_from_slice(b"rivulet tailscale ping");
    let sum = checksum(&icmp);
    icmp[2..4].copy_from_slice(&sum.to_be_bytes());
    let mut packet = vec![0x45, 0];
    packet.extend_from_slice(&((20 + icmp.len()) as u16).to_be_bytes());
    packet.extend_from_slice(&[0, 0, 0x40, 0, 64, 1, 0, 0]);
    packet.extend_from_slice(&src.octets());
    packet.extend_from_slice(&dst.octets());
    let sum = checksum(&packet);
    packet[10..12].copy_from_slice(&sum.to_be_bytes());
    packet.extend_from_slice(&icmp);
    packet
}

/// Pings `peer` until an echo reply comes back.
async fn ping(node: &mut Node, mine: Ipv4Addr, peer: Ipv4Addr) {
    let id = 0x5254;
    let deadline = Instant::now() + WAIT;
    for seq in 0.. {
        assert!(Instant::now() < deadline, "no echo reply from {peer}");
        node.send(echo_request(mine, peer, id, seq)).unwrap();
        let reply = timeout(Duration::from_secs(2), async {
            loop {
                let packet = node.recv().await.expect("node running");
                let is_reply = packet.len() >= 28
                    && packet[9] == 1
                    && packet[12..16] == peer.octets()
                    && packet[16..20] == mine.octets()
                    && packet[20] == 0
                    && packet[24..26] == id.to_be_bytes();
                if is_reply {
                    return packet;
                }
            }
        })
        .await;
        if reply.is_ok() {
            eprintln!("echo reply from {peer} (seq {seq})");
            return;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Headscale and tailscaled; run in the sandbox-bench VM"]
async fn headscale_and_tailscaled() {
    if std::env::var_os("RUST_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .try_init();
    }
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    certificates(dir);
    let ca = std::fs::read(dir.join("ca.pem")).unwrap();
    let headscale = Headscale::start(dir);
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
    let (_tailscaled, _) = start_tailscaled(dir, &headscale, &auth_key);

    // Register with the auth key, reach the peer through DERP.
    let state = dir.join("rivulet");
    let mut first = node(&headscale, &state, &ca, Some(&auth_key));
    let (status, mine, peer) = ready(&first).await;
    let node_key = status.node_key.unwrap();
    ping(&mut first, mine, peer).await;
    drop(first);

    // A restart reuses the keys: no credentials, same node, same address.
    let mut again = node(&headscale, &state, &ca, None);
    let (status, mine_again, peer) = ready(&again).await;
    assert_eq!(status.node_key, Some(node_key));
    assert_eq!(mine_again, mine);
    ping(&mut again, mine, peer).await;
    let stored = state.join("netmap.json");
    timeout(WAIT, async {
        while !stored.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the network map is kept");
    drop(again);

    // So does one without the control server, with the last network map.
    let mut alone = node_with(Reach::RelayOnly, &headscale, &state, &ca, None);
    let started = Instant::now();
    let (status, mine_alone, peer) = ready(&alone).await;
    assert!(!status.map_connected);
    assert_eq!((status.node_key, mine_alone), (Some(node_key), mine));
    ping(&mut alone, mine, peer).await;
    eprintln!("without the control server: {:?}", started.elapsed());
    drop(alone);

    // Expiring the node key makes the node register a new one with the
    // reusable auth key, replacing the old.
    let mut rotating = node(&headscale, &state, &ca, Some(&auth_key));
    let (status, _, _) = ready(&rotating).await;
    assert_eq!(
        status.node_key,
        Some(node_key),
        "an existing key needs no new registration"
    );
    let me = status.netmap.as_ref().unwrap().node.as_ref().unwrap().id;
    let mut watch = rotating.status();
    headscale.cli(&["nodes", "expire", "-i", &me.to_string()]);
    let status = wait_for(&mut watch, "a new node key", |s| {
        s.login == Login::LoggedIn
            && s.node_key.is_some_and(|k| k != node_key)
            && s.netmap
                .as_ref()
                .is_some_and(|m| m.node.as_ref().is_some_and(|n| Some(n.key) == s.node_key))
    })
    .await;
    assert_ne!(status.node_key, Some(NodePublic::default()));
    let (_, mine_rotated, peer) = ready(&rotating).await;
    assert_eq!(mine_rotated, mine, "the same node, with a new key");
    ping(&mut rotating, mine_rotated, peer).await;
    drop(rotating);

    // Without an auth key, a new node waits for a user to approve its URL.
    let interactive = node(&headscale, &dir.join("interactive"), &ca, None);
    let mut status = interactive.status();
    let waiting = wait_for(&mut status, "a login URL", |s| {
        matches!(s.login, Login::NeedsLogin { .. })
    })
    .await;
    let Login::NeedsLogin { url } = waiting.login else {
        unreachable!()
    };
    let auth_id = url.rsplit('/').next().unwrap();
    headscale.cli(&["auth", "register", "--user", "test", "--auth-id", auth_id]);
    wait_for(&mut status, "login after approval", |s| {
        s.login == Login::LoggedIn
    })
    .await;
}
