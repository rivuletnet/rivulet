//! Runtime path observations through real listeners, DNS, TUN and the control socket.
use super::*;

fn apply(daemon: &Daemon, cfg: &Value) {
    daemon.rpc(
        "config.apply",
        json!({"base_generation":daemon.generation(),"input":{"config":cfg.to_string()}}),
    );
}

pub(super) fn observations(daemon: &Daemon) -> Vec<Value> {
    daemon
        .rpc("observations.list", json!({}))
        .as_array()
        .unwrap()
        .clone()
}

/// Starts the daemon with the gateway missing from the neighbor table and
/// no traffic yet, and waits until the network is known: evidence counts
/// toward the network it was seen on.
pub(super) fn start_tun(cfg: &FixtureConfig, remote: &Remote) -> Daemon {
    run_cmd("ip", &["neigh", "flush", "dev", "up0"]);
    let mut daemon = cfg.spawn_with_files(&[("ca.pem", &remote.ca)]);
    daemon.wait_ready();
    routed(DIRECT);
    wait_until("IPv6 target routed into the TUN", || {
        run_cmd("ip", &["-6", "route", "get", "2001:db8::80"]).contains("rvtun0")
    });
    wait_until("the network is known", || network_id(&daemon).is_some());
    daemon
}

fn network_id(daemon: &Daemon) -> Option<String> {
    daemon.json(&["status"])["network"]["id"]
        .as_str()
        .map(str::to_owned)
}

/// Adds an address to the uplink: a network change on the same network,
/// which keeps its identifier.
pub(super) fn change_address(daemon: &Daemon) {
    let before = network_id(daemon).unwrap();
    run_cmd("ip", &["addr", "add", "10.99.0.22/24", "dev", "up0"]);
    wait_until("the network is known again", || {
        daemon.log().contains("(address), was")
    });
    assert_eq!(network_id(daemon).unwrap(), before);
}

/// After a change on the same network a conclusion continues: the same
/// one, not restored from the record, with its next shadow due at once.
pub(super) fn continues(row: Option<&Value>, id: &Value) {
    let row = row.expect("the conclusion continues");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert_eq!(&row["id"], id, "{row}");
    assert!(row["remembered"] != true, "{row}");
    assert!(row["next_shadow_ms"].as_u64().unwrap() <= now, "{row}");
}

pub(super) fn fixture() -> FixtureConfig {
    let mut cfg = config(false);
    cfg.device["tun"]["address"] = json!(["172.19.0.1/30", "fd01::1/126"]);
    cfg.device["inbounds"] = standard_device()["inbounds"].clone();
    cfg
}

pub(super) fn reason(daemon: &Daemon, code: &str) -> Value {
    for args in [&["flows", "list"][..], &["flows", "closed"][..]] {
        for flow in daemon.json(args)["flows"].as_array().unwrap() {
            if let Some(found) = flow["route"]["adaptations"]
                .as_array()
                .and_then(|reasons| reasons.iter().find(|r| r["code"] == code))
            {
                return found.clone();
            }
        }
    }
    panic!("missing {code}: {}", daemon.json(&["flows", "closed"]));
}

fn dual(daemon: &Daemon) -> Value {
    daemon.rpc(
        "dns.query",
        json!({"domain":"dual.direct.test","query_type":"AAAA","origin":"hijack"}),
    )
}

#[test]
#[ignore = "requires isolated Linux networking"]
fn direct_ipv6_blackhole_changes_dns_and_dialing() {
    isolated(|| {
        let remote = remote();
        // Both destinations exist and route to the remote host. Drop its inbound SYNs.
        remote.run("ip", &["addr", "add", "2001:db8::81/128", "dev", "lo"]);
        remote.run("nft", &["add", "table", "ip6", "family"]);
        remote.run(
            "nft",
            &[
                "add",
                "chain",
                "ip6",
                "family",
                "input",
                "{ type filter hook input priority 0; }",
            ],
        );
        remote.run(
            "nft",
            &[
                "add", "rule", "ip6", "family", "input", "tcp", "dport", "80", "counter", "drop",
            ],
        );
        run_cmd("sysctl", &["-qw", "net.ipv4.tcp_syn_retries=1"]);
        let mut cfg = fixture();
        cfg.profile["rules"] = json!([]);
        let daemon = start_tun(&cfg, &remote);
        let proxy = daemon.listen_addr("http-in");
        assert_eq!(
            dual(&daemon)["result"]["addresses"],
            json!(["2001:db8::80"])
        );
        // IPv4 works between the two failures.
        assert!(http_connect(proxy, "[2001:db8::80]:80".parse().unwrap()).is_err());
        drop(http_connect(proxy, format!("{DIRECT}:80").parse().unwrap()).unwrap());
        assert!(http_connect(proxy, "[2001:db8::81]:80".parse().unwrap()).is_err());
        let rows = observations(&daemon);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["path"]["kind"], "direct");
        assert_eq!(rows[0]["fact"]["kind"], "ipv6_unreachable");
        assert_eq!(rows[0]["evidence"], 3);
        // It lasts. The next connection to a name is shadowed by an IPv6
        // attempt; when that fails the next one waits five minutes, so the
        // connection below sends no IPv6 packet.
        assert!(rows[0]["expires_ms"].is_null(), "{rows:?}");
        drop(http_connect_to(proxy, "dual.direct.test:80").unwrap());
        wait_until("the shadow failed", || {
            let row = &observations(&daemon)[0];
            let wait = row["next_shadow_ms"].as_u64().unwrap() as i64
                - row["last_evidence_ms"].as_u64().unwrap() as i64;
            wait > 290_000
        });
        assert_eq!(dual(&daemon)["reason"]["params"]["action"], "empty_aaaa");
        let wire = dns_ask_type("172.19.0.2:53".parse().unwrap(), "dual.direct.test", 28);
        assert_eq!((&wire[6..8], wire[3] & 15), (&[0, 0][..], 0));
        let before = remote.run("nft", &["list", "table", "ip6", "family"]);
        let _stream = http_connect_to(proxy, "dual.direct.test:80").unwrap();
        assert_eq!(
            reason(&daemon, "route.family_unavailable")["params"]["action"],
            "ipv4_only"
        );
        assert_eq!(
            before,
            remote.run("nft", &["list", "table", "ip6", "family"])
        );
        cfg.profile["dns"]["strategy"] = json!("prefer_ipv6");
        apply(&daemon, &cfg.profile);
        assert_eq!(
            dual(&daemon)["result"]["addresses"],
            json!(["2001:db8::80"])
        );
        cfg.profile["dns"]
            .as_object_mut()
            .unwrap()
            .remove("strategy");
        cfg.profile["dns"]["rules"] = json!([{"query_type":"AAAA","server":"up"}]);
        apply(&daemon, &cfg.profile);
        assert_eq!(
            dual(&daemon)["result"]["addresses"],
            json!(["2001:db8::80"])
        );
        cfg.profile["dns"]["rules"] = json!([]);
        cfg.profile["dns"]["final"] = json!("fake");
        apply(&daemon, &cfg.profile);
        let fake = dual(&daemon);
        assert!(
            fake["result"]["addresses"][0]
                .as_str()
                .unwrap()
                .starts_with("2001:2:"),
            "{fake}"
        );
        cfg.profile["dns"]["final"] = json!("up");
        apply(&daemon, &cfg.profile);
        // A change on the same network continues its conclusion;
        // clearing it forgets it.
        let id = observations(&daemon)[0]["id"].clone();
        change_address(&daemon);
        continues(observations(&daemon).first(), &id);
        assert_eq!(dual(&daemon)["reason"]["params"]["action"], "empty_aaaa");
        daemon.rpc("observations.clear", json!({"id": id}));
        assert!(observations(&daemon).is_empty());
        assert_eq!(
            dual(&daemon)["result"]["addresses"],
            json!(["2001:db8::80"])
        );
    });
}

#[test]
#[ignore = "requires isolated Linux networking"]
fn early_tun_connection_replays_its_entire_prefix() {
    isolated(|| {
        let remote = remote();
        let mut cfg = fixture();
        cfg.profile["rules"] = json!([{"domain_suffix":"direct.test","to":"direct"}]);
        let daemon = start_tun(&cfg, &remote);
        // No TCP echo at the IPv6 address. Only the IPv4 address serves port 7.
        let mut stream = TcpStream::connect("[2001:db8::80]:7").unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let mut request = b"GET / HTTP/1.1\r\nHost: replay.direct.test\r\n\r\n".to_vec();
        request.extend(pattern(32_768));
        roundtrip(&mut stream, &request);
        reason(&daemon, "route.prefix_replayed");
        assert!(observations(&daemon).is_empty());
        cfg.profile["dns"]["strategy"] = json!("prefer_ipv6");
        apply(&daemon, &cfg.profile);
        let mut rejected = TcpStream::connect("[2001:db8::80]:7").unwrap();
        rejected.set_read_timeout(Some(WAIT)).unwrap();
        rejected.write_all(&request[..48]).unwrap();
        assert!(matches!(rejected.read(&mut [0]), Ok(0) | Err(_)));
    });
}

#[test]
#[ignore = "requires isolated Linux networking"]
fn node_ipv6_failures_change_the_connect_authority() {
    isolated(|| {
        let remote = remote();
        let mut cfg = fixture();
        cfg.profile["final"] = json!("node");
        cfg.profile["rules"] = json!([{"domain_suffix":"direct.test","to":"node"}]);
        let daemon = start_tun(&cfg, &remote);
        let proxy = daemon.listen_addr("http-in");
        for addr in ["[2001:db8::80]:80", "[2001:db8::81]:80"] {
            // IPv4 works between the two failures.
            let answered = format!("{DIRECT}:80").parse().unwrap();
            exchange(
                &mut http_connect(proxy, answered).unwrap(),
                b"GET / HTTP/1.1\r\nHost: node.direct.test\r\n\r\n",
                "HTTP/1.1 200 OK",
            );
            // Fast Open admits the application before the node reports the refused target.
            let mut tunnel = http_connect(proxy, addr.parse().unwrap()).unwrap();
            tunnel.set_read_timeout(Some(WAIT)).unwrap();
            match tunnel.read(&mut [0]) {
                Ok(0) => {}
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                result => panic!("expected the late CONNECT failure, got {result:?}"),
            }
        }
        // Noted once the relay ended, which the client may see first.
        wait_until("the conclusion", || !observations(&daemon).is_empty());
        let rows = observations(&daemon);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["path"]["tag"], "node");
        let probe = || {
            curl(&[
                "--resolve",
                "node.direct.test:80:[2001:db8::80]",
                "http://node.direct.test/",
            ])
            .0
        };
        assert!(probe(), "{}", daemon.log());
        assert_eq!(
            reason(&daemon, "route.family_unavailable")["params"]["action"],
            "send_domain"
        );
        cfg.profile["rules"] = json!([{"ip_cidr":"2001:db8::80/128","to":"node"},{"domain_suffix":"direct.test","to":"node"}]);
        apply(&daemon, &cfg.profile);
        assert!(!probe());
        let listing = daemon.ok(&["networks", "conclusions"]);
        assert!(
            listing
                .lines()
                .any(|l| l.contains("IPv6 unreachable on node node")),
            "{listing}"
        );
        assert_eq!(
            daemon.ok(&["networks", "clear", "node"]).trim(),
            "cleared IPv6 unreachable on node node"
        );
        assert_eq!(
            daemon.ok(&["networks", "conclusions"]).trim(),
            "no conclusions"
        );
        assert!(observations(&daemon).is_empty());
    });
}

#[test]
#[ignore = "requires isolated Linux networking"]
fn suspect_network_dns_reroutes_once_and_yields_to_explicit_dns() {
    isolated(|| {
        let remote = remote();
        remote.run("nft", &["add", "table", "ip", "suspect"]);
        remote.run(
            "nft",
            &[
                "add",
                "chain",
                "ip",
                "suspect",
                "input",
                "{ type filter hook input priority 0; }",
            ],
        );
        // Only traffic arriving directly from the local network is refused.
        remote.run(
            "nft",
            &[
                "add", "rule", "ip", "suspect", "input", "iifname", "up1", "ip", "daddr", DIRECT,
                "tcp", "dport", "80", "counter", "reject", "with", "tcp", "reset",
            ],
        );
        let mut cfg = fixture();
        cfg.profile.as_object_mut().unwrap().remove("dns");
        cfg.profile["rules"] = json!([{"ip_cidr":"203.0.113.80/32","resolve":true,"to":"direct"}]);
        cfg.profile["final"] = json!("node");
        let daemon = start_tun(&cfg, &remote);
        let proxy = daemon.listen_addr("http-in");
        let destination = "suspect.direct.test:80";
        let fetch = || {
            let mut stream = http_connect_to(proxy, destination).unwrap();
            stream.set_read_timeout(Some(WAIT)).unwrap();
            let response = exchange(
                &mut stream,
                b"GET / HTTP/1.1\r\nHost: suspect.direct.test\r\n\r\n",
                "HTTP/1.1 200 OK",
            );
            assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        };
        fetch();
        let rows = observations(&daemon);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0]["fact"],
            json!({"kind":"suspect_dns","name":"suspect.direct.test"})
        );
        assert_eq!(
            rows[0]["expires_ms"].as_u64().unwrap() - rows[0]["started_ms"].as_u64().unwrap(),
            300_000
        );
        assert_eq!(
            reason(&daemon, "route.suspect_dns")["params"]["observation"],
            rows[0]["id"]
        );
        let rule = || remote.run("nft", &["list", "table", "ip", "suspect"]);
        let after_first = rule();
        assert!(!after_first.contains("counter packets 0 "), "{after_first}");
        fetch();
        assert_eq!(after_first, rule());
        assert_eq!(remote.tunnels.load(Ordering::SeqCst), 2);
        let rules = cfg.profile["rules"].as_array_mut().unwrap();
        rules.push(json!({"domain":"suspect.direct.test","action":"reject"}));
        apply(&daemon, &cfg.profile);
        assert!(http_connect_to(proxy, destination).is_err());
        let rejected = daemon.json(&["flows", "rejected"]);
        let flow = rejected["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["domain"] == "suspect.direct.test")
            .unwrap();
        assert_eq!(
            flow["route"]["adaptations"][0]["params"]["observation"],
            rows[0]["id"]
        );
        assert_eq!(after_first, rule());
        cfg.profile["rules"].as_array_mut().unwrap().pop();
        // A user-selected server deliberately bears the implicit resolver's name.
        cfg.profile["dns"] = json!({"servers":[{"type":"udp","name":"network-dns","server":"10.99.0.2"}],
            "rules":[{"domain":"suspect.direct.test","server":"network-dns"}],"final":"network-dns"});
        apply(&daemon, &cfg.profile);
        assert!(http_connect_to(proxy, destination).is_err());
        assert_ne!(after_first, rule());
        assert_eq!(remote.tunnels.load(Ordering::SeqCst), 2);
        daemon.rpc("observations.clear", json!({"id":rows[0]["id"]}));
        assert!(observations(&daemon).is_empty());
    });
}

/// The first datagram curl sent for an HTTP/3 request: a QUIC v1 Initial.
fn quic_initial() -> Vec<u8> {
    let line = include_str!("../../../crates/engine/src/testdata/quic-curl-ngtcp2.txt")
        .lines()
        .find(|l| !l.starts_with('#') && !l.is_empty())
        .unwrap();
    (0..line.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&line[i..i + 2], 16).unwrap())
        .collect()
}

/// Sends a QUIC Initial to `destination` through the TUN from a new
/// socket and returns what came back within `wait`, and how soon.
fn quic(destination: &str, wait: Duration) -> (std::io::Result<Vec<u8>>, Duration) {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.set_read_timeout(Some(wait)).unwrap();
    socket.connect(destination).unwrap();
    let started = std::time::Instant::now();
    socket.send(&quic_initial()).unwrap();
    let mut buf = vec![0; 2048];
    let got = socket.recv(&mut buf).map(|n| buf[..n].to_vec());
    (got, started.elapsed())
}

/// TCP to port 443 through the TUN, answered.
fn https() {
    let mut stream = TcpStream::connect(format!("{DIRECT}:443")).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    roundtrip(&mut stream, b"hello");
}

fn quic_rows(daemon: &Daemon) -> Vec<Value> {
    observations(daemon)
        .into_iter()
        .filter(|o| o["fact"]["kind"] == "quic_unreachable")
        .collect()
}

#[test]
#[ignore = "requires isolated Linux networking"]
fn direct_quic_blackhole_is_refused_at_once_until_a_shadow_is_answered() {
    isolated(|| {
        let remote = remote();
        let mut cfg = fixture();
        cfg.profile["rules"] = json!([]);
        let daemon = start_tun(&cfg, &remote);
        let direct = format!("{DIRECT}:443");
        // QUIC passes at first.
        let (echoed, _) = quic(&direct, WAIT);
        assert_eq!(echoed.unwrap(), quic_initial());
        // Then the way to the servers drops QUIC; TCP still passes.
        remote.run("nft", &["add", "table", "ip", "quic"]);
        remote.run(
            "nft",
            &[
                "add",
                "chain",
                "ip",
                "quic",
                "input",
                "{ type filter hook input priority 0; }",
            ],
        );
        remote.run(
            "nft",
            &[
                "add", "rule", "ip", "quic", "input", "udp", "dport", "443", "counter", "drop",
            ],
        );
        // HTTP/3 to two sites goes unanswered, two names at two addresses,
        // and TCP is answered in between.
        let ca = daemon.path("config/ca.pem");
        let unanswered: Vec<_> = [("one.quic.test", DIRECT), ("two.quic.test", SOCKSED)]
            .into_iter()
            .map(|(name, ip)| {
                let curl = Command::new("curl")
                    .args(["-s", "--http3-only", "--max-time", "5", "--cacert"])
                    .arg(&ca)
                    .arg("--resolve")
                    .arg(format!("{name}:443:{ip}"))
                    .arg(format!("https://{name}/"))
                    .spawn()
                    .unwrap();
                std::thread::sleep(Duration::from_secs(1));
                https();
                curl
            })
            .collect();
        for mut curl in unanswered {
            assert!(!curl.wait().unwrap().success());
        }
        wait_until("QUIC concluded unreachable", || {
            quic_rows(&daemon).len() == 1
        });
        let row = quic_rows(&daemon).remove(0);
        assert_eq!(row["path"]["kind"], "direct");
        assert!(row["expires_ms"].is_null(), "{row}");
        let listing = daemon.ok(&["networks", "conclusions"]);
        assert!(
            listing.contains("QUIC unreachable") && listing.contains("fall back to TCP"),
            "{listing}"
        );

        // The next attempt is refused and shadowed; the shadow goes
        // unanswered while TCP works.
        assert!(quic(&direct, WAIT).0.is_err());
        https();
        wait_until("the shadow failed", || {
            quic_rows(&daemon)[0]["next_shadow_ms"].as_u64().unwrap()
                > row["started_ms"].as_u64().unwrap() + 290_000
        });

        // Now QUIC is refused at once, before it leaves, and the client
        // falls back to TCP.
        let dropped = || remote.run("nft", &["list", "table", "ip", "quic"]);
        let before = dropped();
        assert!(!before.contains("counter packets 0 "), "{before}");
        let (refused, took) = quic(&direct, WAIT);
        assert_eq!(
            refused.unwrap_err().kind(),
            std::io::ErrorKind::ConnectionRefused
        );
        assert!(took < Duration::from_secs(1), "{took:?}");
        let rejected = daemon.json(&["flows", "rejected"]);
        let flow = rejected["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["rejection"]["cause"] == "observation")
            .unwrap_or_else(|| panic!("{rejected}"));
        assert_eq!(flow["destination"], direct.as_str());
        assert_eq!(flow["rejection"]["code"], "route.quic_unreachable");
        assert_eq!(flow["rejection"]["params"]["observation"], row["id"]);
        https();
        assert_eq!(before, dropped());

        // The network recovers. A change on it continues the conclusion,
        // and the first QUIC attempt there is shadowed: the client's
        // Initial is sent once, answered, and the conclusion overturned.
        remote.run("nft", &["delete", "table", "ip", "quic"]);
        change_address(&daemon);
        continues(quic_rows(&daemon).first(), &row["id"]);
        let (refused, _) = quic(&direct, WAIT);
        assert_eq!(
            refused.unwrap_err().kind(),
            std::io::ErrorKind::ConnectionRefused
        );
        wait_until("the shadow overturns it", || quic_rows(&daemon).is_empty());
        let (echoed, _) = quic(&direct, WAIT);
        assert_eq!(echoed.unwrap(), quic_initial());
    });
}
