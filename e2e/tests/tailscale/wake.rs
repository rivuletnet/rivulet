use super::*;
use rustix::process::Signal;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Stop forwarding only the connections that were open before the simulated
/// sleep. Both TCP endpoints stay open, and newly accepted streams forward.
fn gate(target: SocketAddr) -> (SocketAddr, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let epoch = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::new(AtomicUsize::new(0));
    let generation = epoch.clone();
    let count = accepted.clone();
    thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let backend = TcpStream::connect(target).unwrap();
            let at = generation.load(Ordering::SeqCst);
            count.fetch_add(1, Ordering::SeqCst);
            let pairs = [
                (client.try_clone().unwrap(), backend.try_clone().unwrap()),
                (backend, client),
            ];
            for (mut src, mut dst) in pairs {
                let generation = generation.clone();
                thread::spawn(move || {
                    let mut buf = [0; 8192];
                    while let Ok(n) = src.read(&mut buf) {
                        if n == 0
                            || (generation.load(Ordering::SeqCst) == at
                                && dst.write_all(&buf[..n]).is_err())
                        {
                            break;
                        }
                    }
                    let _ = dst.shutdown(std::net::Shutdown::Write);
                });
            }
        }
    });
    (addr, epoch, accepted)
}

#[test]
#[ignore = "needs Headscale in a test VM"]
fn relay_only_wake_checks_the_session_independently_of_the_peer() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let (ca, leaf, leaf_key) = pki();
    std::fs::write(dir.join("ca.pem"), &ca).unwrap();
    std::fs::write(dir.join("server.pem"), leaf).unwrap();
    std::fs::write(dir.join("server.key"), leaf_key).unwrap();
    let hs = Headscale::start(dir, MAGIC_DNS_ONLY);
    let user = hs.cli(&["users", "create", "lab"]);
    let key = hs.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user["id"].to_string(),
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let backend = SocketAddr::from((Ipv4Addr::LOCALHOST, hs.port));
    let (control, _, _) = gate(backend);
    let (relay, drop_old, opens) = gate(backend);
    let socks = redirecting_socks(backend, relay);
    let proxy_port = free_port();
    let start = |name, subject| {
        let mut ep = json!({"type":"tailscale","name":"ts","direct":false,
            "control_url": if subject { format!("https://{control}") } else { hs.url.clone() },
            "tls":{"certificate":ca}});
        if subject {
            ep["detour"] = json!("gate");
        }
        FixtureConfig {
            profile: json!({"endpoints":[ep],"nodes":[{"type":"socks","name":"gate","server":socks.to_string()}],"final":"direct"}),
            device: json!({"proxy":{"port":if subject { proxy_port } else { 0 }},"endpoints":{"ts":{"hostname":name,"state_directory":dir.join(name),"auth_key":key["key"]}}}),
        }.start()
    };
    let other = start("peer", false);
    let subject = start("subject", true);
    wait_for("same online peer", SETTLE, || {
        peer(&status(&subject)).is_some()
    });
    let ip = peer(&status(&subject)).unwrap()["addresses"][0]
        .as_str()
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let http = http_on((Ipv4Addr::LOCALHOST, 0).into(), "peer-ok");
    let url = format!("http://{ip}:{}/", http.port());
    let proxy = format!("127.0.0.1:{proxy_port}");
    let request = || {
        Command::new("curl")
            .args([
                "-fsS",
                "--max-time",
                "1",
                "--noproxy",
                "",
                "--proxy",
                &proxy,
                &url,
            ])
            .output()
            .unwrap()
            .stdout
            == b"peer-ok"
    };
    wait_for("baseline peer response", SETTLE, request);
    let wake = || subject.signal(Signal::CONT);
    let healthy = opens.load(Ordering::SeqCst);
    assert!(healthy > 0);
    wake();
    wait_for("healthy wake response", WAIT, request);
    let code = || {
        status(&subject)["wake_relay"]["code"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    };
    wait_for("verified relay", WAIT, || {
        code() == "tailscale.wake_verified"
    });
    assert_eq!(opens.load(Ordering::SeqCst), healthy);

    subject.signal(Signal::STOP);
    drop_old.fetch_add(1, Ordering::SeqCst);
    let started = Instant::now();
    wake();
    wait_for(
        "peer response over fresh DERP",
        Duration::from_secs(15),
        request,
    );
    eprintln!(
        "silent DERP to verified HTTP response: {:?}",
        started.elapsed()
    );
    assert_eq!(code(), "tailscale.wake_reconnected");
    assert_eq!(opens.load(Ordering::SeqCst), healthy + 1);

    drop(other);
    wake();
    wait_for("offline peer and healthy relay", WAIT, || {
        !request() && code() == "tailscale.wake_verified"
    });
    assert_eq!(opens.load(Ordering::SeqCst), healthy + 1);

    // An explicit opt-out on the same running endpoint leaves even a
    // silent session to normal read timeouts and reconnects.
    let mut profile: Value =
        serde_json::from_slice(&std::fs::read(subject.config_file()).unwrap()).unwrap();
    profile["endpoints"][0]["wake_relay_probe"] = json!(false);
    subject.write_config(&profile);
    subject.ok(&["config", "apply"]);
    let before = opens.load(Ordering::SeqCst);
    let last_result = status(&subject)["wake_relay"].clone();
    drop_old.fetch_add(1, Ordering::SeqCst);
    wake();
    let until = Instant::now() + Duration::from_secs(6);
    while Instant::now() < until {
        assert!(!request());
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(opens.load(Ordering::SeqCst), before);
    assert_eq!(status(&subject)["wake_relay"], last_result);
}
