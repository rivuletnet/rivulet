//! Names under a domain systemd-resolved keeps for one link, against a real
//! `systemd-resolved` in namespaces of its own.
use super::*;
use std::process::Child;
use support::{dns_ask_type, serve_dns_records};

/// Names the test function re-run as the first process of the namespaces.
const INSIDE: &str = "RIVULET_TEST_SPLIT_DNS";
const PUBLIC: &str = "198.51.100.1";
const CORP: &str = "10.77.0.9";

/// Runs `test` in its own network, process and mount namespaces:
/// systemd-resolved must be of the same network as the first process.
pub fn run(test: &str) {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    let status = Command::new("unshare")
        .args(["--net", "--mount", "--pid", "--fork", "--kill-child"])
        .args(["--mount-proc", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "--nocapture", test])
        .env(INSIDE, "1")
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

/// Private `/run` and `/etc`, with a system bus and resolved running on them,
/// which end with the namespaces.
fn start_resolved() -> [Child; 2] {
    run_cmd("mount", &["-t", "tmpfs", "tmpfs", "/run"]);
    for dir in ["/run/etc", "/run/dbus", "/run/systemd"] {
        fs::create_dir(dir).unwrap();
    }
    run_cmd("cp", &["-a", "/etc/.", "/run/etc"]);
    run_cmd("mount", &["--bind", "/run/etc", "/etc"]);
    let _ = fs::remove_file("/etc/resolv.conf");
    std::os::unix::fs::symlink("/run/systemd/resolve/stub-resolv.conf", "/etc/resolv.conf")
        .unwrap();
    let _ = fs::remove_dir_all("/etc/systemd/resolved.conf.d");
    fs::write(
        "/etc/systemd/resolved.conf",
        "[Resolve]\nFallbackDNS=\nCache=no\nLLMNR=no\nMulticastDNS=no\nDNSSEC=no\n",
    )
    .unwrap();
    let bus = Command::new("dbus-daemon")
        .args(["--system", "--nofork", "--nopidfile"])
        .spawn()
        .unwrap();
    wait_until("the system bus", || {
        std::path::Path::new("/run/dbus/system_bus_socket").exists()
    });
    let resolved = Command::new("/usr/lib/systemd/systemd-resolved")
        .spawn()
        .unwrap();
    wait_until("resolved", || {
        Command::new("resolvectl")
            .arg("dns")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    [bus, resolved]
}

/// A link to a network whose DNS server answers names under `corp.test` with
/// `corp` and the others with [`PUBLIC`], and notes the names it is asked for.
fn link(
    name: &'static str,
    subnet: &'static str,
    corp: &str,
) -> Arc<std::sync::Mutex<Vec<String>>> {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (log, corp) = (asked.clone(), corp.parse().unwrap());
    let (tid_tx, tid_rx) = mpsc::channel();
    let (moved_tx, moved_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel();
    support::netns::spawn("", move || {
        let tid = rustix::thread::gettid().as_raw_nonzero().get();
        tid_tx.send(tid).unwrap();
        moved_rx.recv().unwrap();
        run_cmd(
            "ip",
            &["addr", "add", &format!("{subnet}.2/24"), "dev", "peer"],
        );
        run_cmd("ip", &["link", "set", "peer", "up"]);
        let socket = UdpSocket::bind(format!("{subnet}.2:53")).unwrap();
        serve_dns_records(socket, move |name| {
            log.lock().unwrap().push(name.to_ascii_lowercase());
            if name == "corp.test" || name.ends_with(".corp.test") {
                Some(corp)
            } else {
                Some(PUBLIC.parse().unwrap())
            }
        });
        ready_tx.send(()).unwrap();
        loop {
            thread::park();
        }
    });
    let tid = tid_rx.recv().unwrap().to_string();
    run_cmd(
        "ip",
        &[
            "link", "add", name, "type", "veth", "peer", "name", "peer", "netns", &tid,
        ],
    );
    moved_tx.send(()).unwrap();
    run_cmd(
        "ip",
        &["addr", "add", &format!("{subnet}.1/24"), "dev", name],
    );
    run_cmd("ip", &["link", "set", name, "up"]);
    ready_rx.recv().unwrap();
    asked
}

/// The addresses of `name`; none when the lookup fails.
fn resolve(daemon: &Daemon, name: &str) -> Vec<String> {
    let answer = daemon.rpc("dns.query", json!({"domain": name}));
    let addresses = answer["result"]["addresses"].as_array().cloned();
    addresses
        .unwrap_or_default()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect()
}

fn inside() {
    run_cmd("ip", &["link", "set", "lo", "up"]);
    let _services = start_resolved();
    let public = link("up0", "10.99.0", PUBLIC);
    let corp = link("corp0", "10.77.0", CORP);
    run_cmd("resolvectl", &["dns", "up0", "10.99.0.2"]);
    run_cmd("ip", &["route", "add", "default", "via", "10.99.0.2"]);

    let daemon = FixtureConfig {
        device: json!({"capture": {"tun": true},
            "tun": {"name": "vpn", "address": ["172.19.0.1/30"], "auto_route": true}}),
        profile: json!({
            "final": "direct",
            "dns": {"servers": [{"type": "system", "name": "network"}], "final": "network"},
        }),
    }
    .start();
    // Rivulet is the system's resolver now.
    wait_until("the system DNS to lead to Rivulet", || {
        run_cmd("resolvectl", &["domain"]).contains("~.")
    });
    let stub = "127.0.0.53:53".parse().unwrap();
    assert_ne!(dns_ask_type(stub, "www.test", 1)[3] & 0x0f, 2, "SERVFAIL");
    assert!(public.lock().unwrap().contains(&"www.test".to_owned()));

    // Before the split the answer is the public one, and cached.
    assert_eq!(resolve(&daemon, "wiki.corp.test"), [PUBLIC]);
    assert_eq!(resolve(&daemon, "wiki.corp.test"), [PUBLIC]);
    assert!(corp.lock().unwrap().is_empty());

    // The VPN comes up.
    run_cmd("resolvectl", &["dns", "corp0", "10.77.0.2"]);
    run_cmd("resolvectl", &["domain", "corp0", "~corp.test"]);
    wait_until("the domain's own server to answer", || {
        resolve(&daemon, "wiki.corp.test") == [CORP]
    });
    public.lock().unwrap().clear();
    assert_eq!(resolve(&daemon, "corp.test"), [CORP]);
    assert_eq!(resolve(&daemon, "other.test"), [PUBLIC]);
    assert_eq!(resolve(&daemon, "notcorp.test"), [PUBLIC]);
    let internal = |name: &String| name == "corp.test" || name.ends_with(".corp.test");
    assert!(!public.lock().unwrap().iter().any(internal));
    assert!(corp.lock().unwrap().iter().all(internal));

    // Another domain alone is a change too, and the longer one wins.
    run_cmd("resolvectl", &["domain", "up0", "~www.corp.test"]);
    wait_until("the longer domain's server to answer", || {
        resolve(&daemon, "a.www.corp.test") == [PUBLIC]
    });
    assert_eq!(resolve(&daemon, "wiki.corp.test"), [CORP]);

    // Its server does not answer: the name fails, nobody else is asked.
    run_cmd("resolvectl", &["domain", "up0", ""]);
    run_cmd("resolvectl", &["dns", "corp0", "10.77.0.3"]);
    public.lock().unwrap().clear();
    wait_until("the domain's new server to be asked", || {
        resolve(&daemon, "wiki.corp.test").is_empty()
    });
    assert!(!public.lock().unwrap().iter().any(internal));

    // The VPN goes away with its interface.
    run_cmd("ip", &["link", "del", "corp0"]);
    wait_until("the domain to go", || {
        resolve(&daemon, "wiki.corp.test") == [PUBLIC]
    });
}
