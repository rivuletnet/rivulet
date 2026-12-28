use super::*;
use rustix::process::Signal;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};

fn store(script: &str) -> String {
    let mut child = Command::new("scutil")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{script}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "changes DNS inside the macOS VM; needs root"]
fn wake_dns_restores_only_a_missing_owned_key() {
    assert_eq!(
        String::from_utf8(
            Command::new("sysctl")
                .args(["-n", "kern.hv_vmm_present"])
                .output()
                .unwrap()
                .stdout
        )
        .unwrap()
        .trim(),
        "1"
    );
    const OWN: &str = "State:/Network/Service/82EBE82F-74D3-4074-B5D2-728A635F0475/DNS";
    const OTHER: &str = "State:/Network/Service/09E2CA3A-3651-45A3-B8E4-5E2ECB05A384/DNS";
    for key in [OWN, OTHER] {
        assert!(store(&format!("show {key}")).contains("No such key"));
    }
    struct Clean;
    impl Drop for Clean {
        fn drop(&mut self) {
            for key in [OWN, OTHER] {
                store(&format!("remove {key}"));
            }
        }
    }
    let _clean = Clean;
    let my_ip = Ipv4Addr::new(192, 0, 2, 20);
    let other_ip = Ipv4Addr::new(192, 0, 2, 30);
    let ours = dns_server(my_ip);
    let external = dns_server(other_ip);
    let daemon = FixtureConfig {
        device: json!({"capture":{"tun":true},"tun":{"address":["172.19.0.1/30"],"auto_route":true,"route_address":["172.19.0.0/30"],"system_dns":true}}),
        profile: json!({"final":"direct","dns":{"servers":[{"name":"local","type":"udp","server":"127.0.0.1","port":ours.port()}],"final":"local"}}),
    }.start();
    let seq = AtomicUsize::new(0);
    let query = |domain: &str, expected: Ipv4Addr| {
        wait_until("application DNS answer", || {
            let n = seq.fetch_add(1, Ordering::Relaxed);
            (format!("wake-{n}.{domain}"), 80)
                .to_socket_addrs()
                .is_ok_and(|mut addrs| addrs.any(|a| a.ip() == IpAddr::V4(expected)))
        });
    };
    let observed = || daemon.json(&["capture", "status"])["tun"]["wake_dns"].clone();
    let wake = |expected| {
        daemon.signal(Signal::CONT);
        wait_until("DNS wake verification", || observed()["code"] == expected);
    };
    let publish = |key, domain| {
        store(&format!(
            "d.init\nd.add ServerAddresses * 127.0.0.1\nd.add ServerPort # {}\nd.add SupplementalMatchDomains * \"{domain}\"\nd.add SupplementalMatchOrders * # 1\nset {key}",
            external.port()
        ));
    };

    let external_addr = json!(format!("127.0.0.1#{}", external.port()));
    let domain = "lab.example.net";
    query(domain, my_ip);
    let intact = store(&format!("show {OWN}"));
    wake("capture.dns_wake_intact");
    assert_eq!(store(&format!("show {OWN}")), intact);
    store(&format!("remove {OWN}"));
    wake("capture.dns_wake_restored");
    assert_eq!(store(&format!("show {OWN}")), intact);
    query(domain, my_ip);

    publish(OTHER, domain);
    query(domain, other_ip);
    wake("capture.dns_wake_external");
    assert_eq!(
        observed()["params"]["scopes"][domain],
        json!([external_addr])
    );
    assert_eq!(store(&format!("show {OWN}")), intact);
    query("elsewhere.example.net", my_ip);

    publish(OTHER, "");
    query("elsewhere.example.net", other_ip);
    store(&format!("remove {OWN}"));
    daemon.signal(Signal::CONT);
    wait_until("foreign default scope", || {
        observed()["params"]["scopes"]["."] == json!([external_addr])
    });
    assert!(store(&format!("show {OWN}")).contains("No such key"));
    query(domain, other_ip);
    store(&format!("remove {OTHER}"));
    wake("capture.dns_wake_restored");
    query(domain, my_ip);

    publish(OWN, domain);
    let replacement = store(&format!("show {OWN}"));
    query(domain, other_ip);
    wake("capture.dns_wake_external");
    drop(daemon);
    assert_eq!(store(&format!("show {OWN}")), replacement);
}
