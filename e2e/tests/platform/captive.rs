//! A captive portal in front of the network, through TUN, the remote's
//! firewall and DNS, and the control socket.
use super::adaptation::{change_address, fixture, observations, start_tun};
use super::*;

/// Puts a portal in front of the remote: plain HTTP to anywhere else is
/// sent to [`PORTAL`], connections to the proxy port are refused.
fn close(remote: &Remote) {
    remote.run("nft", &["add", "table", "inet", "captive"]);
    remote.run(
        "nft",
        &[
            "add",
            "chain",
            "inet",
            "captive",
            "pre",
            "{ type nat hook prerouting priority -100; }",
        ],
    );
    remote.run(
        "nft",
        &[
            "add",
            "rule",
            "inet",
            "captive",
            "pre",
            "iifname",
            "up1",
            "ip",
            "daddr",
            "!=",
            PORTAL,
            "tcp",
            "dport",
            "80",
            "dnat",
            "ip",
            "to",
            "203.0.113.90:80",
        ],
    );
    remote.run(
        "nft",
        &[
            "add",
            "chain",
            "inet",
            "captive",
            "input",
            "{ type filter hook input priority 0; }",
        ],
    );
    remote.run(
        "nft",
        &[
            "add", "rule", "inet", "captive", "input", "iifname", "up1", "tcp", "dport", "8443",
            "reject", "with", "tcp", "reset",
        ],
    );
}

/// Logs in: the portal lets everything through.
fn open(remote: &Remote) {
    remote.run("nft", &["delete", "table", "inet", "captive"]);
    remote.hijack.store(false, Ordering::SeqCst);
}

/// [`fixture`] with a second node: [`PROXIED`] goes through it, the rest
/// through the first; DNS is the network's.
fn captive_fixture() -> FixtureConfig {
    let mut cfg = fixture();
    cfg.profile["nodes"].as_array_mut().unwrap().push(
        json!({"type": "naive", "name": "node2", "server": format!("{NODE2}:8443"),
            "tls": {"server_name": PROXY_NAME, "certificate_path": "ca.pem"}}),
    );
    cfg.profile["rules"] = json!([{"ip_cidr": [format!("{PROXIED}/32")], "to": "node2"}]);
    cfg.profile["final"] = json!("node");
    cfg.profile["dns"] = json!({"servers":[{"type":"system","name":"sys"}],"final":"sys"});
    cfg
}

fn portal(daemon: &Daemon) -> Option<Value> {
    observations(daemon)
        .into_iter()
        .find(|o| o["fact"]["kind"] == "captive_portal")
}

/// The `route.captive_portal` reasons of recent flows.
fn portal_reasons(daemon: &Daemon) -> Vec<Value> {
    let mut found = Vec::new();
    for args in [&["flows", "list"][..], &["flows", "closed"][..]] {
        for flow in daemon.json(args)["flows"].as_array().unwrap() {
            if let Some(reasons) = flow["route"]["adaptations"].as_array() {
                found.extend(
                    reasons
                        .iter()
                        .filter(|r| r["code"] == "route.captive_portal")
                        .cloned(),
                );
            }
        }
    }
    found
}

/// Both nodes fail behind the portal.
fn fail_nodes() {
    for ip in [DIRECT, PROXIED] {
        let (ok, _, tail) = curl(&[&format!("http://{ip}/")]);
        assert!(!ok || !tail.starts_with("200"), "{ip}: {tail}");
    }
}

#[test]
#[ignore = "requires isolated Linux networking"]
fn a_portal_answering_every_name_takes_its_host_direct() {
    isolated(|| {
        let remote = remote();
        close(&remote);
        remote.hijack.store(true, Ordering::SeqCst);
        let daemon = start_tun(&captive_fixture(), &remote);
        for name in ["a.example", "b.example", "c.example"] {
            let answer = daemon.rpc("dns.query", json!({"domain": name}));
            assert_eq!(answer["result"]["addresses"], json!([PORTAL]), "{answer}");
        }
        assert!(portal(&daemon).is_none());
        fail_nodes();
        let seen = portal(&daemon).expect("the portal is concluded");
        assert_eq!(seen["path"]["kind"], "direct");
        assert_eq!(seen["fact"]["portal"], format!("http://{PORTAL}/"));
        let (ok, body, _) = curl(&[&format!("http://{PORTAL}/")]);
        assert!(ok && body == "login", "{body}");
        let reasons = portal_reasons(&daemon);
        assert!(
            reasons
                .iter()
                .any(|r| r["params"]["observation"] == seen["id"] && r["params"]["host"] == PORTAL),
            "{reasons:?}"
        );

        // Logged in: the node answers and the portal is gone, kept for
        // the network.
        open(&remote);
        let (ok, body, _) = curl(&[&format!("http://{DIRECT}/")]);
        assert!(ok && body.starts_with("peer "), "{body}");
        wait_until("the portal ends", || portal(&daemon).is_none());
        kept_until(&daemon, |kept| {
            kept.contains("captive_portal") && kept.contains(PORTAL)
        });

        // The same network again: its login page goes direct before any
        // evidence.
        change_address(&daemon);
        let (ok, body, _) = curl(&[&format!("http://{PORTAL}/")]);
        assert!(ok && body == "login", "{body}");
        assert!(
            portal_reasons(&daemon)
                .iter()
                .any(|r| r["params"]["observation"].is_null()),
            "{:?}",
            portal_reasons(&daemon)
        );
        assert!(portal(&daemon).is_none());
    });
}

#[test]
#[ignore = "requires isolated Linux networking"]
fn a_redirecting_portal_is_found_by_asking_a_failed_node() {
    isolated(|| {
        let remote = remote();
        close(&remote);
        let daemon = start_tun(&captive_fixture(), &remote);
        fail_nodes();
        wait_until("the plain HTTP request finds the portal", || {
            portal(&daemon).is_some()
        });
        let seen = portal(&daemon).unwrap();
        assert_eq!(seen["fact"]["portal"], "http://portal.test/login?mac=00-11");
        let listed = daemon.ok(&["networks", "conclusions"]);
        assert!(listed.contains("needs a web login"), "{listed}");
        let status = daemon.ok(&["status"]);
        assert!(
            status.contains("open http://portal.test/login?mac=00-11"),
            "{status}"
        );

        // The login page goes direct by name.
        let ports = daemon.ports();
        let mut page = socks5_domain(ports.socks(), "portal.test", 80).unwrap();
        let answer = exchange(
            &mut page,
            b"GET /login HTTP/1.1\r\nHost: portal.test\r\n\r\n",
            "login",
        );
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");

        // Everything goes direct for a while: plain HTTP reaches the
        // portal instead of the failing node.
        let added = daemon.ok(&["networks", "bypass-portal"]);
        assert!(added.contains("added temporary modification"), "{added}");
        let overlays = daemon.json(&["overlays", "list"]);
        assert_eq!(overlays.as_array().unwrap().len(), 1, "{overlays}");
        let (_, _, tail) = curl(&[&format!("http://{DIRECT}/")]);
        assert!(tail.starts_with("302 "), "{tail}");

        // Logged in: an ordinary answer ends the portal and its bypass.
        open(&remote);
        let (ok, body, _) = curl(&[&format!("http://{DIRECT}/")]);
        assert!(ok && body.starts_with("peer "), "{body}");
        wait_until("the portal and its bypass end", || {
            portal(&daemon).is_none() && daemon.json(&["overlays", "list"]) == json!([])
        });
    });
}

/// The kernel moves the first flight of a flow that opens with a TLS
/// ClientHello before its relay starts: the rest of an answer's head that
/// began there is read in the relay.
#[test]
#[ignore = "requires isolated Linux networking"]
fn an_answer_that_began_before_the_relay_ends_a_portal() {
    isolated(|| {
        let remote = remote();
        close(&remote);
        let daemon = start_tun(&captive_fixture(), &remote);
        fail_nodes();
        wait_until("the portal is concluded", || portal(&daemon).is_some());
        daemon.ok(&["networks", "bypass-portal"]);
        open(&remote);
        let mut hello = vec![0x16, 3, 1, 0, 200, 1];
        hello.resize(5 + 200 - 4, 0);
        hello.extend_from_slice(b"\r\n\r\n");
        let web = format!("{DIRECT}:80").parse().unwrap();
        let mut stream = socks5(daemon.ports().socks(), web).unwrap();
        let answer = exchange(&mut stream, &hello, "peer ");
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        wait_until("the portal ends", || portal(&daemon).is_none());
    });
}
