//! The TUN inbound end to end: `rivulet run` opens a TUN interface with
//! `auto_route` and system DNS, and `curl` reaches servers through it, both
//! directly and through a Naive outbound to a local HTTP/2 CONNECT proxy.
//! Checked: routing rules, DNS hijacking, the reverse mapping, sniffing,
//! FakeIP, a reload that keeps the interface and an open connection, and
//! recovery after `kill -9` with `rivulet cleanup`, DNS over TLS to the
//! interface's DNS address refused; `rivulet upgrade` (`tun_upgrade`); the
//! protocols besides TCP and UDP (`tun_protocols`: ping, QUIC sniffing,
//! fragments, GRE); and (Linux) clients that half-close, directly and
//! through a SOCKS5 outbound, which carries UDP too (`tun_half_close`).
//!
//! These tests need root and change the system's network, so they are ignored
//! by default. **Never run them on a machine in daily use**; run them in the
//! test VMs:
//!
//! ```sh
//! cargo test -p rivulet-e2e --test tun \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored --test-threads=1
//! ```
//!
//! On Linux everything happens inside private network and mount namespaces:
//! the test's namespace gets a veth "uplink" to a second namespace that
//! plays the internet (HTTP servers on 203.0.113.80-82, a DNS server and the
//! proxy on 10.99.0.2), and `/etc` is a private tmpfs. On macOS there are no
//! namespaces: the VM's own network is used, with servers on the internet,
//! for about half a minute.
#![cfg(any(target_os = "linux", target_os = "macos"))]
// Linux namespace setup needs `unshare`; see `isolated`.
#![allow(unsafe_code)]

mod support;

use boring::{
    asn1::Asn1Time,
    bn::BigNum,
    ec::{EcGroup, EcKey},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    x509::{
        X509, X509Name,
        extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
    },
};
use bytes::Bytes;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The proxy's TLS name.
const PROXY_NAME: &str = "proxy.test";

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}

/// A CA certificate, or a leaf for [`PROXY_NAME`] issued by `issuer`
/// that also names `padding` more hosts.
fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>, padding: usize) -> X509 {
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text(
        "CN",
        if issuer.is_none() {
            "Test CA"
        } else {
            PROXY_NAME
        },
    )
    .unwrap();
    let name = name.build();
    let mut x = X509::builder().unwrap();
    x.set_version(2).unwrap();
    let serial = BigNum::from_u32(if issuer.is_some() { 2 } else { 1 })
        .unwrap()
        .to_asn1_integer()
        .unwrap();
    x.set_serial_number(&serial).unwrap();
    x.set_subject_name(&name).unwrap();
    x.set_issuer_name(issuer.map_or(&*name, |(ca, _)| ca.subject_name()))
        .unwrap();
    x.set_pubkey(key).unwrap();
    x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
    x.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    if let Some((ca, _)) = issuer {
        let mut san = SubjectAlternativeName::new();
        san.dns(PROXY_NAME);
        for i in 0..padding {
            san.dns(&format!("padding-{i}.{PROXY_NAME}"));
        }
        let san = san.build(&x.x509v3_context(Some(ca), None)).unwrap();
        x.append_extension(&san).unwrap();
    } else {
        x.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        x.append_extension(&KeyUsage::new().critical().key_cert_sign().build().unwrap())
            .unwrap();
    }
    x.sign(issuer.map_or(key, |(_, k)| k), MessageDigest::sha256())
        .unwrap();
    x.build()
}

/// A test CA (PEM) and a TLS server configuration for [`PROXY_NAME`].
#[cfg(target_os = "macos")]
fn tls() -> (String, rivulet_tls::ServerConfig) {
    let (ca, server, _) = tls_with_large();
    (ca, server)
}

/// [`tls`], and a second server configuration of the same CA whose first
/// flight is several full-size segments: its certificate names many
/// hosts.
fn tls_with_large() -> (String, rivulet_tls::ServerConfig, rivulet_tls::ServerConfig) {
    let ca_key = key();
    let ca = cert(&ca_key, None, 0);
    let server = |padding| {
        let leaf_key = key();
        let leaf = cert(&leaf_key, Some((&ca, &ca_key)), padding);
        rivulet_tls::ServerConfig::builder(
            &leaf.to_pem().unwrap(),
            &leaf_key.private_key_to_pem_pkcs8().unwrap(),
        )
        .alpn(&[b"h2"])
        .build()
        .unwrap()
    };
    let (small, large) = (server(0), server(150));
    (
        String::from_utf8(ca.to_pem().unwrap()).unwrap(),
        small,
        large,
    )
}

/// An HTTP/2 CONNECT proxy, as Naive servers are, counting the tunnels it
/// opened. Serves on `listener` from the current Tokio runtime.
/// With `bind`, connections to targets are bound to that interface index
/// (macOS), so a proxy on the same machine is not routed into the TUN.
async fn serve_proxy(
    listener: tokio::net::TcpListener,
    server: Arc<rivulet_tls::ServerConfig>,
    tunnels: Arc<AtomicUsize>,
    bind: Option<u32>,
) {
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            return;
        };
        let (server, tunnels) = (server.clone(), tunnels.clone());
        tokio::spawn(async move {
            let Ok(tls) = server.accept(tcp).await else {
                return;
            };
            let Ok(mut conn) = h2::server::handshake(tls).await else {
                return;
            };
            while let Some(Ok((request, respond))) = conn.accept().await {
                tokio::spawn(tunnel(request, respond, tunnels.clone(), bind));
            }
        });
    }
}

async fn tunnel(
    request: http::Request<h2::RecvStream>,
    mut respond: h2::server::SendResponse<Bytes>,
    tunnels: Arc<AtomicUsize>,
    bind: Option<u32>,
) {
    let status = |code: u16| http::Response::builder().status(code).body(()).unwrap();
    let Some(authority) = request.uri().authority().map(|a| a.to_string()) else {
        let _ = respond.send_response(status(400), true);
        return;
    };
    if request.method() != http::Method::CONNECT {
        let _ = respond.send_response(status(405), true);
        return;
    }
    let Ok(target) = connect(&authority, bind).await else {
        let _ = respond.send_response(status(502), true);
        return;
    };
    tunnels.fetch_add(1, Ordering::SeqCst);
    let Ok(mut send) = respond.send_response(status(200), false) else {
        return;
    };
    let mut body = request.into_body();
    let (mut read, mut write) = target.into_split();
    let up = async move {
        while let Some(Ok(data)) = body.data().await {
            let _ = body.flow_control().release_capacity(data.len());
            if write.write_all(&data).await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    };
    let down = async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = match read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            send.reserve_capacity(n);
            let mut sent = 0;
            while sent < n {
                let Some(Ok(cap)) = std::future::poll_fn(|cx| send.poll_capacity(cx)).await else {
                    return;
                };
                let take = cap.min(n - sent);
                if send
                    .send_data(Bytes::copy_from_slice(&buf[sent..sent + take]), false)
                    .is_err()
                {
                    return;
                }
                sent += take;
            }
        }
        let _ = send.send_data(Bytes::new(), true);
    };
    tokio::join!(up, down);
}

async fn connect(authority: &str, bind: Option<u32>) -> std::io::Result<tokio::net::TcpStream> {
    let addr = tokio::net::lookup_host(authority)
        .await?
        .find(SocketAddr::is_ipv4)
        .ok_or(std::io::ErrorKind::NotFound)?;
    let socket = tokio::net::TcpSocket::new_v4()?;
    #[cfg(target_vendor = "apple")]
    if let Some(index) = bind {
        socket2::SockRef::from(&socket)
            .bind_device_by_index_v4(std::num::NonZeroU32::new(index))?;
    }
    #[cfg(not(target_vendor = "apple"))]
    let _ = bind;
    socket.connect(addr).await
}

/// Runs `curl` and returns its exit status success, HTTP code, body and the
/// address it connected to.
fn curl(args: &[&str]) -> (bool, String, String) {
    let out = Command::new("curl")
        .args([
            "-s",
            "--max-time",
            "10",
            "-o",
            "-",
            "-w",
            "\n%{http_code} %{remote_ip}",
        ])
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, tail) = text.rsplit_once('\n').unwrap_or(("", &text));
    (out.status.success(), body.to_owned(), tail.to_owned())
}

/// A request over an open connection: writes `request`, reads until `marker`.
fn exchange(stream: &mut TcpStream, request: &[u8], marker: &str) -> String {
    stream.write_all(request).unwrap();
    let mut seen = Vec::new();
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&seen).contains(marker) {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "closed early: {}", String::from_utf8_lossy(&seen));
        seen.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&seen).into_owned()
}

#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_end_to_end() {
    platform::run();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs root and changes the system's network; run in the macOS test VM"]
fn tun_system_dns_follows_network_change() {
    platform::system_dns_follows_network_change();
}

/// `rivulet upgrade` with a TUN interface: the interface, its routes and
/// the system DNS stay, connections through it keep working in the old
/// process, new ones and DNS lookups go on without failures, FakeIP
/// addresses keep their names, and after the new process is killed the
/// cleanup still knows every change.
/// Protocols other than TCP and UDP through a TUN interface: pings go
/// out directly with their real round trip and are refused with ICMP
/// unreachable when routed to a proxy; QUIC is routed by the name sniffed
/// from its Initial packets; fragmented datagrams arrive whole; and (Linux)
/// a GRE tunnel runs through the interface over the direct outbound.
#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_protocols() {
    platform::protocols();
}

#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_rejects_quic() {
    platform::reject_quic();
}

/// Runs `f` with a network of its own where there are namespaces; macOS has
/// none, and the VM's own is used.
fn alone(f: impl FnOnce() + Send + 'static) {
    #[cfg(target_os = "linux")]
    support::netns::isolated("nameserver 127.0.0.54\n", f);
    #[cfg(target_os = "macos")]
    f();
}

/// A change of the network the machine is in: a way out where there was none,
/// or (macOS) one more address on the one there is, until this is dropped.
struct AnotherNetwork {
    #[cfg(target_os = "macos")]
    uplink: String,
}

impl AnotherNetwork {
    #[cfg(target_os = "macos")]
    const ADDRESS: &str = "198.18.240.16";

    #[cfg(target_os = "linux")]
    fn join() -> Self {
        for args in [
            "link add wan type dummy",
            "addr add 10.99.0.1/24 dev wan",
            "link set wan up",
            "route add default via 10.99.0.2",
        ] {
            run("ip", args);
        }
        Self {}
    }

    #[cfg(target_os = "macos")]
    fn join() -> Self {
        let uplink = platform::default_ipv4_interface();
        let alias = "netmask 255.255.255.255 alias";
        run(
            "ifconfig",
            &format!("{uplink} inet {} {alias}", Self::ADDRESS),
        );
        Self { uplink }
    }
}

#[cfg(target_os = "macos")]
impl Drop for AnotherNetwork {
    fn drop(&mut self) {
        let args = [&self.uplink, "inet", Self::ADDRESS, "-alias"];
        let _ = Command::new("ifconfig").args(args).status();
    }
}

fn run(program: &str, args: &str) {
    let status = Command::new(program).args(args.split(' ')).status();
    assert!(status.unwrap().success(), "{program} {args}");
}

/// UDP that is refused for any reason hears so at once, every time it tries,
/// so that a browser goes on over TCP; each socket is listed once. Only a rule
/// that drops stays silent.
#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_refused_udp_hears_port_unreachable() {
    alone(|| {
        let cfg = FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{"name":"vpn","address":["172.19.0.1/30"],"auto_route":true,
                "route_address":["203.0.113.7/32"],"system_dns":false}}),
            profile: json!({"nodes": [{"type":"http","name":"tcp","server":"127.0.0.1:9"}],
            "groups": [{"type":"selector","name":"choose","members":["tcp","direct"]}],
            "rules": [
                {"port":[1001],"action":"reject"},
                {"port":[1002],"to":"block"},
                {"port":[1003],"to":"tcp"},
                {"port":[1004],"action":"reject","method":"drop"},
            ],
            "final":"choose"}),
        };
        let daemon = cfg.start();
        routed("203.0.113.7");
        let heard = |port: u16| {
            let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            let wait = Duration::from_secs(if port == 1004 { 1 } else { 3 });
            socket.set_read_timeout(Some(wait)).unwrap();
            socket.connect(("203.0.113.7", port)).unwrap();
            [(); 3].map(|()| {
                socket.send(b"unavailable").unwrap();
                socket.recv(&mut [0; 16]).unwrap_err().kind()
            })
        };
        for port in [443, 1001, 1002, 1003] {
            let refused = std::io::ErrorKind::ConnectionRefused;
            assert_eq!(heard(port), [refused; 3], "port {port}");
        }
        assert_eq!(heard(1004), [std::io::ErrorKind::WouldBlock; 3]);
        let list = daemon.json(&["flows", "rejected"]);
        for (port, code) in [
            (443, "group.no_udp_member"),
            (1001, "route.rule_rejected"),
            (1002, "route.blocked"),
            (1003, "route.unsupported"),
            (1004, "route.rule_rejected"),
        ] {
            let of_port = format!("203.0.113.7:{port}");
            let listed: Vec<_> = list["flows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["destination"] == of_port)
                .map(|f| f["rejection"]["code"].as_str().unwrap())
                .collect();
            assert_eq!(listed, [code], "{list}");
        }
    });
}

/// What was refused is routed again as soon as the answer may be another one,
/// not a minute later: a game keeps its port when an automatic group moves
/// its UDP to another node, or when the network changes.
#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_refused_udp_is_routed_again_after_a_change() {
    alone(|| {
        let site = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let probed = format!("http://{}/", site.local_addr().unwrap());
        let cfg = FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{"name":"vpn","address":["172.19.0.1/30"],"auto_route":true,
                "route_address":["203.0.113.7/32"],"system_dns":false}}),
            profile: json!({"nodes": [
                {"type":"socks","name":"gone","server":"127.0.0.1:9"},
                {"type":"direct","name":"there"}],
            "groups": [{"type":"fallback","name":"auto","members":["gone","there"],"interval":"1h","idle_timeout":"2h"}],
            "rules": [{"port":[1001],"action":"reject"}],
            "latency_test": {"url":probed,"timeout":"2s"},
            "final":"auto"}),
        };
        let daemon = cfg.start();
        routed("203.0.113.7");
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        // The refusals listed after another datagram from the same port.
        let refused = || {
            socket.send_to(b"anyone?", "203.0.113.7:1001").unwrap();
            std::thread::sleep(Duration::from_millis(200));
            let list = daemon.json(&["flows", "rejected"]);
            list["flows"].as_array().unwrap().len()
        };
        // What starting announces may still count as a change.
        std::thread::sleep(Duration::from_secs(1));
        let first = refused();
        assert_eq!((refused(), refused()), (first, first));

        let udp = || daemon.json(&["groups", "list"])["groups"]["auto"]["udp"].clone();
        assert_eq!(udp(), "gone");
        std::thread::spawn(move || {
            for stream in site.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 1024]);
                let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
                let _ = stream.read(&mut [0; 1024]);
                let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
            }
        });
        daemon.json(&["nodes", "test", "auto"]);
        assert_eq!(udp(), "there");
        assert_eq!(refused(), first + 1, "after the group moved");
        assert_eq!(refused(), first + 1);

        let changes = || daemon.log().matches("network changed:").count();
        let before = changes();
        let _network = AnotherNetwork::join();
        wait_until("the change of network to be seen", || changes() > before);
        assert!(refused() > first + 1, "after the network changed");
    });
}

/// Without `auto_route` Rivulet's own sockets are not bound past the
/// interface: what a route set by hand leads into it comes straight back, and
/// so would what is addressed to its subnet.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root and isolated TUN routes in the Linux test VM"]
fn tun_without_auto_route_stops_its_own_loops() {
    support::netns::isolated("nameserver 127.0.0.54\n", || {
        let interface = "rvloop";
        let cfg = FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{"name":"vpn","interface_name":interface,"address":["172.19.0.1/29"],"auto_route":false}}),
            profile: json!({"final":"direct"}),
        };
        let daemon = cfg.start();
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        socket.set_broadcast(true).unwrap();
        let sent = |daemon: &Daemon, to: &str| {
            let flows = daemon.json(&["flows", "list"]);
            let flows = flows["flows"].as_array().unwrap();
            flows.iter().filter(|f| f["destination"] == to).count()
        };
        // A NetBIOS announcement, which Windows sends on every interface.
        socket.send_to(b"announcement", "172.19.0.7:137").unwrap();
        let nobody = std::net::TcpStream::connect("172.19.0.5:9").unwrap_err();
        assert_eq!(nobody.kind(), std::io::ErrorKind::ConnectionRefused);
        let routed = Command::new("ip")
            .args(["route", "add", "203.0.113.7", "dev", interface])
            .status()
            .unwrap();
        assert!(routed.success());
        socket.send_to(b"looping", "203.0.113.7:9").unwrap();
        wait_until("the loop to be reported", || {
            daemon.log().contains("routing loop")
        });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(sent(&daemon, "203.0.113.7:9"), 1, "{}", daemon.log());
        assert_eq!(sent(&daemon, "172.19.0.7:137"), 0, "{}", daemon.log());
    });
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root and isolated TUN routes in the Linux test VM"]
fn tun_names_of_a_links_domain_go_to_its_servers() {
    platform::split_dns::run("tun_names_of_a_links_domain_go_to_its_servers");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root and isolated TUN routes in the Linux test VM"]
fn tun_reports_unmapped_fake_addresses() {
    support::netns::isolated("nameserver 127.0.0.54\n", || {
        let ip = "198.18.0.99";
        let mut cfg = FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{"name":"vpn","address":["172.19.0.1/30"],"auto_route":true,
                "route_address":["198.18.0.0/24"],"system_dns":false}}),
            profile: json!({"final":"direct"}),
        };
        let daemon = cfg.start();
        routed(ip);
        let destination: std::net::SocketAddr = format!("{ip}:443").parse().unwrap();
        assert!(
            std::net::TcpStream::connect_timeout(&destination, Duration::from_secs(2)).is_err()
        );
        let udp = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        udp.send_to(b"missing mapping", destination).unwrap();
        wait_until("both unmapped TUN destinations to be recorded", || {
            let rejected = daemon.json(&["flows", "rejected"]);
            ["udp", "tcp"].iter().all(|network| {
                rejected["flows"].as_array().unwrap().iter().any(|flow| {
                    flow["network"] == *network
                        && flow["destination"] == destination.to_string()
                        && flow["rejection"]["code"] == "route.fakeip_unmapped"
                })
            })
        });
        let rejected = daemon.json(&["flows", "rejected"]);
        for flow in rejected["flows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["destination"] == destination.to_string())
        {
            let output = daemon.ok(&["why", "--flow", &flow["id"].to_string()]);
            assert!(
                output.contains("route.fakeip_unmapped") && output.contains("no domain mapping"),
                "{output}"
            );
        }
        let probe = daemon.json(&["why", "-v", &destination.to_string(), "--inbound", "vpn"]);
        assert_eq!(probe["route"]["code"], "route.fakeip_unmapped");
        let real = daemon.json(&["why", "-v", "203.0.113.7:443", "--inbound", "vpn"]);
        assert_eq!(real["route"]["outbound"], "direct");
        assert!(real["route"]["code"].is_null());

        // The smaller IPv6 range evicts the first mapping while its IPv4 slot
        // has yet to wrap, so the old address is unambiguously unmapped.
        cfg.profile["dns"] = json!({"servers":[{"type":"fakeip","name":"fake","inet6_range":"2001:2::/125"}],"final":"fake"});
        let file = daemon.write_file("small-fake-pool.json", &cfg.profile);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        let allocate = |i| {
            let answer = daemon.rpc(
                "dns.query",
                json!({"domain":format!("number-{i}.test"),"origin":"hijack","query_type":"A"}),
            );
            answer["result"]["addresses"][0]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let first = format!("{}:443", allocate(0));
        assert!(
            daemon.json(&["why", "-v", &first, "--inbound", "vpn"])["route"]["error"].is_null()
        );
        for i in 1..=7 {
            allocate(i);
        }
        let expired = daemon.json(&["why", "-v", &first, "--inbound", "vpn"]);
        assert_eq!(expired["route"]["code"], "route.fakeip_unmapped");
        assert!(
            std::net::TcpStream::connect_timeout(&first.parse().unwrap(), Duration::from_secs(2))
                .is_err()
        );
        wait_until("reclaimed FakeIP refusal", || {
            daemon.json(&["flows", "rejected"])["flows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|flow| {
                    flow["destination"] == first
                        && flow["rejection"]["code"] == "route.fakeip_unmapped"
                })
        });
    });
}

/// Waits until the system routes `address` into the TUN interface, which is
/// after the daemon answers: what is sent before goes around it, and a
/// connection made before is reset once the routes are there.
fn routed(address: &str) {
    let (program, args): (_, &[&str]) = if cfg!(target_os = "macos") {
        ("route", &["-n", "get", address])
    } else {
        ("ip", &["route", "get", address])
    };
    // `tun0` or `utun4` unless the configuration names it.
    wait_until("the route into the TUN interface", || {
        let route = Command::new(program).args(args).output().unwrap();
        route.status.success() && String::from_utf8_lossy(&route.stdout).contains("tun")
    });
}

fn assert_tun_quic_rejected() {
    let address = "203.0.113.80";
    let config = FixtureConfig {
        device: json!({"capture":{"tun":true},"tun":{
            "name": "tun-in",
            "address": ["172.19.0.1/30"], "auto_route": true,
            "route_address": [format!("{address}/32")], "system_dns": false,
        }}),
        profile: json!({"nodes": [{"type": "direct", "name": "direct"}],
        "rules": [{"port": [443], "protocol": ["quic"], "action": "reject"}],
            "final": "direct",}),
    };
    let daemon = config.start();
    let packet = include_str!("../../crates/engine/src/testdata/quic-curl-ngtcp2.txt")
        .lines()
        .find(|l| !l.starts_with('#') && !l.is_empty())
        .unwrap()
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect::<Vec<_>>();
    let destination = format!("{address}:443");
    routed(address);
    let client = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    client.send_to(&packet, &destination).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    wait_until("QUIC to be rejected by the TUN route", || {
        let list = daemon.json(&["flows", "rejected"]);
        let rejected = list["flows"].as_array().unwrap().iter().any(|flow| {
            flow["destination"] == destination
                && flow["inbound"] == "tun-in"
                && flow["rejection"]["cause"] == "rule"
                && flow["sniff"]["protocol"] == "quic"
        });
        assert!(
            rejected || std::time::Instant::now() < deadline,
            "{list}\n{}\n{}",
            daemon.json(&["flows", "list"]),
            daemon.log()
        );
        rejected
    });
}

/// A client that half-closes still gets the answer, which the server sends
/// only after the end of the request, directly and through a SOCKS5
/// outbound; UDP goes through that outbound too.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_half_close() {
    platform::half_close();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn ios_tun_releases_answered_udp_dns_sessions() {
    platform::release_answered_dns();
}

#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_upgrade() {
    platform::upgrade();
}

/// `rivulet standby on` with a TUN interface: the interface, its routes and
/// the system DNS go and the change journal is empty (after `kill -9`
/// there is nothing to clean up); a restart stays on standby; resuming
/// brings everything back.
#[test]
#[ignore = "needs root and changes the system's network; run in the test VMs"]
fn tun_standby() {
    platform::standby();
}

/// Stops a process by its ID when dropped (the new kernel, which the
/// harness did not start).
struct StopPid(u32);
impl StopPid {
    fn kill(&self) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.0 as i32) {
            let _ = rustix::process::kill_process(pid, Signal::KILL);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while alive(self.0) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for StopPid {
    fn drop(&mut self) {
        if alive(self.0) {
            if let Some(pid) = rustix::process::Pid::from_raw(self.0 as i32) {
                let _ = rustix::process::kill_process(pid, Signal::TERM);
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while alive(self.0) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            self.kill();
        }
    }
}

fn alive(pid: u32) -> bool {
    rustix::process::Pid::from_raw(pid as i32)
        .is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
}

/// Calls `attempt` every `every` until stopped; counts what failed.
struct Probe {
    stop: Arc<std::sync::atomic::AtomicBool>,
    failed: Arc<AtomicUsize>,
    tried: Arc<AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Probe {
    fn start(every: Duration, attempt: impl Fn() -> Result<(), String> + Send + 'static) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let failed = Arc::new(AtomicUsize::new(0));
        let tried = Arc::new(AtomicUsize::new(0));
        let (s, f, t) = (stop.clone(), failed.clone(), tried.clone());
        let thread = std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                t.fetch_add(1, Ordering::SeqCst);
                if let Err(e) = attempt() {
                    eprintln!("probe failed: {e}");
                    f.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::sleep(every);
            }
        });
        Self {
            stop,
            failed,
            tried,
            thread: Some(thread),
        }
    }
    /// Stops and returns (tried, failed).
    fn finish(mut self) -> (usize, usize) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap();
        (
            self.tried.load(Ordering::SeqCst),
            self.failed.load(Ordering::SeqCst),
        )
    }
}

#[cfg(target_os = "linux")]
mod platform {
    mod adaptation;
    mod captive;
    mod mtu;
    pub mod split_dns;
    mod transfer;
    use super::*;
    use serde_json::Value;
    use std::{fs, net::UdpSocket, sync::mpsc, thread};

    const RESOLV: &str = "nameserver 10.99.0.2\n";
    const DIRECT: &str = "203.0.113.80";
    const PROXIED: &str = "203.0.113.81";
    const UNMAPPED: &str = "203.0.113.82";
    /// Reached through the SOCKS5 outbound in `half_close`.
    const SOCKSED: &str = "203.0.113.83";
    /// A second proxy server's address, where nothing listens.
    const NODE2: &str = "203.0.113.84";
    /// A captive portal's login page ([`portal_server`]).
    const PORTAL: &str = "203.0.113.90";

    /// Waits until the kernel's file of network conclusions satisfies
    /// `holds`: the file is written off the runtime's threads after the
    /// change, so it can trail what the control socket reports.
    fn kept_until(daemon: &Daemon, holds: impl Fn(&str) -> bool) -> String {
        let path = daemon.path("state/network-conclusions.json");
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let kept = fs::read_to_string(&path).unwrap_or_default();
            if holds(&kept) {
                return kept;
            }
            assert!(std::time::Instant::now() < deadline, "{kept}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn run_cmd(program: &str, args: &[&str]) -> String {
        let out = Command::new(program).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn isolated(f: impl FnOnce() + Send + 'static) {
        support::netns::isolated(RESOLV, f);
    }

    /// The "internet": a thread in its own network namespace, reached over
    /// a veth pair, with HTTP servers that report the client's address, a
    /// TCP echo server, a DNS server and the proxy.
    struct Remote {
        tunnels: Arc<AtomicUsize>,
        /// The MSS of each connection to a [`hello_server`].
        mss: Arc<std::sync::Mutex<Vec<u32>>>,
        /// Datagrams to UDP port 443 of [`UNMAPPED`].
        quic: Arc<AtomicUsize>,
        /// The DNS server answers every name with [`PORTAL`].
        hijack: Arc<std::sync::atomic::AtomicBool>,
        ca: String,
        /// The thread whose network namespace this is.
        tid: String,
        _stop: mpsc::Sender<()>,
    }
    impl Remote {
        /// Runs a command in the remote namespace.
        fn run(&self, program: &str, args: &[&str]) -> String {
            let ns = format!("--net=/proc/{}/ns/net", self.tid);
            let mut all = vec![&ns[..], program];
            all.extend_from_slice(args);
            run_cmd("nsenter", &all)
        }
    }

    fn remote() -> Remote {
        let (tid_tx, tid_rx) = mpsc::channel();
        let (moved_tx, moved_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        support::netns::spawn(RESOLV, move || {
            tid_tx
                .send(rustix::thread::gettid().as_raw_nonzero().get())
                .unwrap();
            moved_rx.recv().unwrap();
            for args in [
                &["link", "set", "lo", "up"][..],
                &["addr", "add", "10.99.0.2/24", "dev", "up1"],
                &["link", "set", "up1", "up"],
                &["addr", "add", "203.0.113.80/32", "dev", "lo"],
                &["addr", "add", "203.0.113.81/32", "dev", "lo"],
                &["addr", "add", "203.0.113.82/32", "dev", "lo"],
                &["addr", "add", "203.0.113.83/32", "dev", "lo"],
                &["addr", "add", "203.0.113.84/32", "dev", "lo"],
                &["addr", "add", "203.0.113.90/32", "dev", "lo"],
                &["addr", "add", "fd99::2/64", "dev", "up1", "nodad"],
                &["addr", "add", "2001:db8::80/128", "dev", "lo", "nodad"],
            ] {
                run_cmd("ip", args);
            }
            for ip in [DIRECT, PROXIED, UNMAPPED] {
                http_peer_server(format!("{ip}:80").parse().unwrap());
            }
            echo(format!("{DIRECT}:7").parse().unwrap());
            portal_server(format!("{PORTAL}:80").parse().unwrap());
            for ip in [DIRECT, SOCKSED] {
                eof_reply(format!("{ip}:8").parse().unwrap());
            }
            // Port 443 of two hosts answers every datagram as a QUIC
            // server would, and TCP there echoes.
            for addr in [
                format!("{DIRECT}:9"),
                format!("{SOCKSED}:9"),
                "[2001:db8::80]:9".into(),
                format!("{DIRECT}:443"),
                format!("{SOCKSED}:443"),
            ] {
                udp_echo(UdpSocket::bind(addr).unwrap());
            }
            echo(format!("{DIRECT}:443").parse().unwrap());
            let quic = Arc::new(AtomicUsize::new(0));
            udp_count(
                UdpSocket::bind(format!("{UNMAPPED}:443")).unwrap(),
                quic.clone(),
            );
            let hijack = Arc::new(std::sync::atomic::AtomicBool::new(false));
            dns(UdpSocket::bind("10.99.0.2:53").unwrap(), hijack.clone());
            for ip in [DIRECT, SOCKSED] {
                source(format!("{ip}:{SOURCE_PORT}").parse().unwrap());
            }
            let mss = Arc::new(std::sync::Mutex::new(Vec::new()));
            for ip in [DIRECT, PROXIED, SOCKSED] {
                hello_server(format!("{ip}:{HELLO_PORT}").parse().unwrap(), mss.clone());
            }
            let (ca, server, large) = tls_with_large();
            let tunnels = Arc::new(AtomicUsize::new(0));
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let listener = runtime
                .block_on(tokio::net::TcpListener::bind("10.99.0.2:8443"))
                .unwrap();
            runtime.spawn(serve_proxy(
                listener,
                Arc::new(server),
                tunnels.clone(),
                None,
            ));
            let listener = runtime
                .block_on(tokio::net::TcpListener::bind(format!(
                    "10.99.0.2:{LARGE_PORT}"
                )))
                .unwrap();
            runtime.spawn(serve_proxy(
                listener,
                Arc::new(large),
                tunnels.clone(),
                None,
            ));
            ready_tx.send((ca, tunnels, quic, mss, hijack)).unwrap();
            let _ = stop_rx.recv();
            drop(runtime);
        });
        let tid = tid_rx.recv().unwrap().to_string();
        run_cmd(
            "ip",
            &["link", "add", "up0", "type", "veth", "peer", "name", "up1"],
        );
        run_cmd("ip", &["link", "set", "up1", "netns", &tid]);
        moved_tx.send(()).unwrap();
        run_cmd("ip", &["addr", "add", "10.99.0.1/24", "dev", "up0"]);
        run_cmd("ip", &["link", "set", "up0", "up"]);
        run_cmd("ip", &["route", "add", "default", "via", "10.99.0.2"]);
        run_cmd("ip", &["addr", "add", "fd99::1/64", "dev", "up0", "nodad"]);
        run_cmd("ip", &["-6", "route", "add", "default", "via", "fd99::2"]);
        let (ca, tunnels, quic, mss, hijack) = ready_rx.recv().unwrap();
        Remote {
            tunnels,
            mss,
            quic,
            hijack,
            ca,
            tid,
            _stop: stop_tx,
        }
    }

    /// Port of the [`source`]s.
    const SOURCE_PORT: u16 = 4480;
    /// How fast a [`source`] sends: 64 KiB every 16 ms, about 4 MiB/s.
    const SOURCE_CHUNK: usize = 64 << 10;

    /// For each request, a big-endian `u32` count of KiB, sends that many
    /// bytes at about 4 MiB/s, as a server streaming a video does.
    fn source(addr: SocketAddr) {
        let listener = std::net::TcpListener::bind(addr).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                thread::spawn(move || {
                    let chunk = pattern(SOURCE_CHUNK);
                    let mut request = [0u8; 4];
                    while stream.read_exact(&mut request).is_ok() {
                        let mut left = (u32::from_be_bytes(request) as usize) << 10;
                        while left > 0 {
                            let n = left.min(SOURCE_CHUNK);
                            if stream.write_all(&chunk[..n]).is_err() {
                                return;
                            }
                            left -= n;
                            thread::sleep(Duration::from_millis(16));
                        }
                    }
                });
            }
        });
    }

    /// Port of the [`hello_server`]s.
    const HELLO_PORT: u16 = 4443;
    /// Port of the Naive proxy whose TLS certificate takes several
    /// segments.
    const LARGE_PORT: u16 = 8444;
    /// What a [`hello_server`] answers a ClientHello with: several
    /// full-size segments, as a TLS server's first flight is.
    const HELLO_ANSWER: usize = 4000;

    /// Answers a TLS ClientHello record (any content) with
    /// [`HELLO_ANSWER`] bytes, as a TLS server answers with its first
    /// flight, then echoes. Records the MSS of each connection.
    fn hello_server(addr: SocketAddr, mss: Arc<std::sync::Mutex<Vec<u32>>>) {
        let listener = std::net::TcpListener::bind(addr).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mss = mss.clone();
                thread::spawn(move || {
                    let mut header = [0u8; 5];
                    if stream.read_exact(&mut header).is_err() || header[0] != 0x16 {
                        return;
                    }
                    let len = usize::from(u16::from_be_bytes([header[3], header[4]]));
                    let mut record = vec![0; len];
                    if stream.read_exact(&mut record).is_err() {
                        return;
                    }
                    if let Ok(m) = socket2::SockRef::from(&stream).tcp_mss() {
                        mss.lock().unwrap().push(m);
                    }
                    if stream.write_all(&pattern(HELLO_ANSWER)).is_err() {
                        return;
                    }
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = stream.read(&mut buf) {
                        if n == 0 || stream.write_all(&buf[..n]).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }

    /// Writes an HTTP answer line by line with a pause after each, as a
    /// server that does not gather its head does: no read gets it whole.
    fn write_in_pieces(stream: &mut TcpStream, answer: &str) {
        let _ = stream.set_nodelay(true);
        for line in answer.split_inclusive("\r\n") {
            if stream.write_all(line.as_bytes()).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Answers every request with `peer <client address>`.
    fn http_peer_server(addr: SocketAddr) {
        let listener = std::net::TcpListener::bind(addr).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                thread::spawn(move || {
                    let mut seen = Vec::new();
                    let mut buf = [0u8; 2048];
                    while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => seen.extend_from_slice(&buf[..n]),
                        }
                    }
                    let peer = stream.peer_addr().unwrap().ip();
                    let body = format!("peer {peer}");
                    write_in_pieces(
                        &mut stream,
                        &format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                    );
                });
            }
        });
    }

    /// A login page: requests for it (by [`PORTAL`] or `portal.test`) get
    /// `login`, any other host a redirect to it, as a portal answers what
    /// the network sends it.
    fn portal_server(addr: SocketAddr) {
        let listener = std::net::TcpListener::bind(addr).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                thread::spawn(move || {
                    let mut seen = Vec::new();
                    let mut buf = [0u8; 2048];
                    while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => seen.extend_from_slice(&buf[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&seen).to_ascii_lowercase();
                    let host = head
                        .lines()
                        .find_map(|l| l.strip_prefix("host:"))
                        .map(|h| h.trim().split(':').next().unwrap_or_default().to_owned())
                        .unwrap_or_default();
                    let answer = if host == PORTAL || host == "portal.test" {
                        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nlogin"
                    } else {
                        "HTTP/1.1 302 Found\r\nLocation: http://portal.test/login?mac=00-11\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    };
                    write_in_pieces(&mut stream, answer);
                });
            }
        });
    }

    fn echo(addr: SocketAddr) {
        let listener = std::net::TcpListener::bind(addr).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = stream.read(&mut buf) {
                        if n == 0 || stream.write_all(&buf[..n]).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }

    /// Answers once the client half-closed, like `support::eof_reply_server`.
    fn eof_reply(addr: SocketAddr) {
        let listener = std::net::TcpListener::bind(addr).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                thread::spawn(move || {
                    let mut got = Vec::new();
                    if stream.read_to_end(&mut got).is_err() {
                        return;
                    }
                    let _ = write!(stream, "got {}: ", got.len());
                    let _ = stream.write_all(&got);
                });
            }
        });
    }

    /// Sends every datagram back.
    fn udp_echo(socket: UdpSocket) {
        thread::spawn(move || {
            let mut buf = vec![0u8; 65536];
            while let Ok((n, peer)) = socket.recv_from(&mut buf) {
                let _ = socket.send_to(&buf[..n], peer);
            }
        });
    }

    /// Counts the datagrams it receives and never answers.
    fn udp_count(socket: UdpSocket, count: Arc<AtomicUsize>) {
        thread::spawn(move || {
            let mut buf = vec![0u8; 65536];
            while socket.recv_from(&mut buf).is_ok() {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
    }

    /// A DNS server: names under `direct.test` and `fake.test` resolve to
    /// [`DIRECT`], names under `proxied.test` to [`PROXIED`], under
    /// `socks.test` to [`SOCKSED`], `portal.test` to [`PORTAL`], others to
    /// no records. With `hijack`, every name resolves to [`PORTAL`].
    fn dns(socket: UdpSocket, hijack: Arc<std::sync::atomic::AtomicBool>) {
        thread::spawn(move || {
            let mut buf = [0u8; 1500];
            loop {
                let Ok((n, peer)) = socket.recv_from(&mut buf) else {
                    return;
                };
                let mut labels = Vec::new();
                let mut i = 12;
                while i < n && buf[i] != 0 {
                    let len = buf[i] as usize;
                    labels.push(
                        String::from_utf8_lossy(&buf[i + 1..(i + 1 + len).min(n)]).into_owned(),
                    );
                    i += 1 + len;
                }
                let end = i + 5;
                if n < 12 || end > n {
                    continue;
                }
                let name = labels.join(".").to_ascii_lowercase();
                let a = u16::from_be_bytes([buf[i + 1], buf[i + 2]]) == 1;
                let ip: Option<[u8; 4]> = if hijack.load(Ordering::SeqCst) || name == "portal.test"
                {
                    Some([203, 0, 113, 90])
                } else if name.ends_with("direct.test") || name.ends_with("fake.test") {
                    Some([203, 0, 113, 80])
                } else if name.ends_with("proxied.test") {
                    Some([203, 0, 113, 81])
                } else if name.ends_with("socks.test") {
                    Some([203, 0, 113, 83])
                } else {
                    None
                };
                let dual = name == "dual.direct.test" && buf[i + 2] == 28;
                let answer = ip.filter(|_| a);
                let mut out = buf[..end].to_vec();
                out[2] = 0x81;
                out[3] = 0x80;
                out[6..12].copy_from_slice(&[0, (answer.is_some() || dual) as u8, 0, 0, 0, 0]);
                if let Some(ip) = answer {
                    out.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0x01, 0x2c, 0, 4]);
                    out.extend_from_slice(&ip);
                }
                if dual {
                    out.extend_from_slice(&[0xc0, 0x0c, 0, 28, 0, 1, 0, 0, 0x01, 0x2c, 0, 16]);
                    out.extend_from_slice(
                        &"2001:db8::80"
                            .parse::<std::net::Ipv6Addr>()
                            .unwrap()
                            .octets(),
                    );
                }
                let _ = socket.send_to(&out, peer);
            }
        });
    }

    fn config(fakeip: bool) -> FixtureConfig {
        let mut dns_rules = vec![];
        if fakeip {
            dns_rules.push(json!({
                "domain_suffix": ["fake.test"], "origin": "hijack", "server": "fake"
            }));
        }
        FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{
                "name": "tun-in",
                "interface_name": "rvtun0",
                "address": ["172.19.0.1/30"],
                "mtu": 1500,
                "auto_route": true,
            }}),
            profile: json!({"nodes": [
                {"type": "direct", "name": "direct"},
                {"type": "naive", "name": "node", "server": "10.99.0.2:8443",
                 "tls": {"server_name": PROXY_NAME, "certificate_path": "ca.pem"}},
            ],
            "rules": [{"domain_suffix": ["proxied.test"], "to": "node"}],
                "final": "direct",
            "dns": {
                "servers": [
                    {"type": "udp", "name": "up", "server": "10.99.0.2"},
                    {"type": "fakeip", "name": "fake"},
                ],
                "rules": dns_rules,
                "final": "up",
            },}),
        }
    }

    /// Where the name of a recently closed TCP flow shown as `domain` came
    /// from, if there is one.
    fn shown_source(daemon: &Daemon, domain: &str) -> Option<String> {
        let closed = daemon.json(&["flows", "closed", "--transport", "tcp"]);
        closed["flows"]
            .as_array()?
            .iter()
            .find(|f| f["domain"] == domain)
            .and_then(|f| f["domain_source"].as_str().map(str::to_owned))
    }

    fn interface_index() -> Option<String> {
        let out = Command::new("ip")
            .args(["-o", "link", "show", "rvtun0"])
            .output()
            .unwrap();
        out.status.success().then(|| {
            String::from_utf8_lossy(&out.stdout)
                .split(':')
                .next()
                .unwrap()
                .to_owned()
        })
    }

    pub fn run() {
        isolated(|| {
            let remote = remote();
            let mut daemon = config(false).spawn_with_files(&[("ca.pem", &remote.ca)]);
            daemon.wait_ready();
            wait_until("the TUN interface and its routes", || {
                run_cmd("ip", &["route", "show", "dev", "rvtun0"]).contains("0.0.0.0/1")
                    && fs::read_to_string("/etc/resolv.conf")
                        .unwrap()
                        .contains("172.19.0.2")
            });
            let index = interface_index().unwrap();

            // DNS over TLS to the interface's DNS address is refused at
            // once, so that the system falls back to plain DNS.
            let err = TcpStream::connect_timeout(
                &"172.19.0.2:853".parse().unwrap(),
                Duration::from_secs(3),
            )
            .expect_err("DNS over TLS to the TUN's DNS address");
            assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused, "{err}");

            // DNS goes to the TUN, is hijacked and answered by the upstream;
            // the connection goes through the TUN and out the uplink.
            let (ok, body, tail) = curl(&["http://www.direct.test/"]);
            assert!(ok, "{body} {tail}\n{}", daemon.log());
            assert_eq!(body, "peer 10.99.0.1", "{tail}");
            assert!(tail.ends_with(DIRECT), "{tail}");
            assert_eq!(remote.tunnels.load(Ordering::SeqCst), 0);

            // The reverse mapping names the address, a rule sends it to the
            // proxy, which connects from inside the remote namespace.
            let (ok, body, tail) = curl(&["http://www.proxied.test/"]);
            assert!(ok, "{body} {tail}\n{}", daemon.log());
            assert_ne!(body, "peer 10.99.0.1", "{tail}");
            assert_eq!(remote.tunnels.load(Ordering::SeqCst), 1);

            // No DNS lookup at all: routing sniffs the Host header.
            let (ok, body, _) = curl(&[
                "--resolve",
                &format!("sniffed.proxied.test:80:{UNMAPPED}"),
                "http://sniffed.proxied.test/",
            ]);
            assert!(ok && body.starts_with("peer "), "{body}");
            assert_eq!(remote.tunnels.load(Ordering::SeqCst), 2);
            // Without a name to sniff, the same address goes direct.
            let (ok, body, _) = curl(&[&format!("http://{UNMAPPED}/")]);
            assert!(ok, "{body}");
            assert_eq!(remote.tunnels.load(Ordering::SeqCst), 2);
            // The closed flows show those names and where they came from.
            wait_until("the names among the closed flows", || {
                shown_source(&daemon, "sniffed.proxied.test").is_some()
            });
            assert_eq!(
                shown_source(&daemon, "www.proxied.test").as_deref(),
                Some("reverse")
            );
            assert_eq!(
                shown_source(&daemon, "sniffed.proxied.test").as_deref(),
                Some("sniff")
            );

            // A connection through the TUN survives a reload that keeps the
            // interface, here turning FakeIP on.
            let mut held = TcpStream::connect(format!("{DIRECT}:7")).unwrap();
            held.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            assert_eq!(exchange(&mut held, b"before", "before"), "before");
            daemon.write_config(&config(true).profile);
            daemon.ok(&["config", "apply"]);
            assert_eq!(interface_index().unwrap(), index, "interface recreated");
            assert_eq!(exchange(&mut held, b"after", "after"), "after");
            drop(held);

            // FakeIP: the name resolves into 198.18.0.0/15, and the
            // connection to it goes out by name.
            let hosts = run_cmd("getent", &["ahostsv4", "app.fake.test"]);
            assert!(hosts.starts_with("198.18."), "{hosts}");
            let (ok, body, tail) = curl(&["http://app.fake.test/"]);
            assert!(ok, "{body} {tail}\n{}", daemon.log());
            assert_eq!(body, "peer 10.99.0.1");
            assert!(tail.contains(" 198.18."), "{tail}");
            assert!(daemon.path("cache/fakeip.json").exists());
            wait_until("the FakeIP flow among the closed flows", || {
                shown_source(&daemon, "app.fake.test").as_deref() == Some("fakeip")
            });

            // While it runs, cleanup refuses.
            let out = daemon.cli(&["cleanup"]);
            assert!(!out.status.success());

            // kill -9: the kernel removes the interface and its routes; the
            // rewritten resolv.conf (no systemd-resolved in this namespace)
            // waits for `rivulet cleanup`.
            daemon.signal(Signal::KILL);
            daemon.wait_exit(Duration::from_secs(5));
            wait_until("the TUN interface to disappear", || {
                interface_index().is_none()
            });
            assert!(!run_cmd("ip", &["route"]).contains("0.0.0.0/1"));
            assert!(
                fs::read_to_string("/etc/resolv.conf")
                    .unwrap()
                    .contains("172.19.0.2")
            );
            let report = daemon.ok(&["cleanup"]);
            assert!(report.contains("resolv.conf"), "{report}");
            assert_eq!(fs::read_to_string("/etc/resolv.conf").unwrap(), RESOLV);
            assert_eq!(daemon.ok(&["cleanup"]).trim(), "nothing to clean up");
        });
    }

    /// Runs `ping` (or `ping -6`) and returns whether it succeeded, the
    /// round trips it reported in milliseconds and its output.
    fn ping(args: &[&str]) -> (bool, Vec<f64>, String) {
        let out = Command::new("ping").args(args).output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let times = text
            .split("time=")
            .skip(1)
            .filter_map(|t| t.split_whitespace().next()?.parse().ok())
            .collect();
        (out.status.success(), times, text)
    }

    /// The active flows of `network` (as `rivulet flows list --network` names it).
    fn active(daemon: &Daemon, network: &str) -> Vec<Value> {
        daemon.json(&["flows", "list", "--transport", network])["flows"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// A datagram of `size` bytes to `server`, which sends it back.
    fn udp_round_trip(bind: &str, server: &str, size: usize) {
        let socket = UdpSocket::bind(bind).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let sent: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        socket.send_to(&sent, server).unwrap();
        let mut back = vec![0u8; size + 1];
        let (n, _) = socket.recv_from(&mut back).expect("the echoed datagram");
        assert_eq!(&back[..n], &sent[..], "{size} bytes to {server}");
    }

    pub fn release_answered_dns() {
        isolated(|| {
            let _remote = remote();
            let config = FixtureConfig {
                device: json!({"capture":{"tun":true},"tun":{
                    "name": "tun-in", "interface_name": "rvtun0",
                    "address": ["172.19.0.1/30"], "auto_route": true,
                    "route_address": ["10.99.0.2/32"], "dns_hijack": false, "system_dns": false,
                }}),
                profile: json!({"nodes": [{"type": "direct", "name": "direct"}],
                "final": "direct",}),
            };
            let mut daemon = config.spawn(&["--shape", "ios"]);
            daemon.wait_ready();
            wait_until("DNS routed through the TUN", || {
                run_cmd("ip", &["route", "get", "10.99.0.2"]).contains("dev rvtun0")
            });
            let client = UdpSocket::bind("0.0.0.0:0").unwrap();
            client.connect("10.99.0.2:53").unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reply = [0; 512];
            for ids in [[1, 2], [3, 4]] {
                for id in ids {
                    let mut query =
                        *b"\0\0\x01\0\0\x01\0\0\0\0\0\0\x06direct\x04test\0\0\x01\0\x01";
                    query[1] = id;
                    client.send(&query).unwrap();
                }
                let mut replies = ids.map(|_| {
                    let n = client.recv(&mut reply).unwrap();
                    assert!(n >= 12 && reply[2] & 0x80 != 0);
                    reply[1]
                });
                replies.sort_unstable();
                assert_eq!(replies, ids);
                assert_eq!(active(&daemon, "udp").len(), 1);
                wait_until("answered DNS session released", || {
                    active(&daemon, "udp").is_empty()
                });
            }
            let stats = daemon.json(&["insight", "traffic"]);
            assert_eq!(stats["reclaimed_flows"], 0);
            assert_eq!(stats["rejected_flows"], 0);
        });
    }

    pub fn half_close() {
        isolated(|| {
            let _remote = remote();
            let config = FixtureConfig {
                device: json!({"capture":{"tun":true},"tun":{
                        "name": "tun-in",
                        "interface_name": "rvtun0",
                        "address": ["172.19.0.1/30"],
                        "mtu": 1500,
                        "auto_route": true,
                    }, "inbounds":[// The SOCKS5 server the outbound below reaches.
                    {"type": "socks", "name": "socks-in", "listen": "127.0.0.1", "listen_port": 1080}]}),
                profile: json!({"nodes": [
                    {"type": "direct", "name": "direct"},
                    {"type": "socks", "name": "socks-out", "server": "127.0.0.1:1080"},
                ],
                "rules": [
                        {"inbound": ["socks-in"], "to": "direct"},
                        {"domain_suffix": ["socks.test"], "to": "socks-out"},
                    ],
                    "final": "direct",
                "dns": {
                    "servers": [{"type": "udp", "name": "up", "server": "10.99.0.2"}],
                    "final": "up",
                },}),
            };
            let mut daemon = config.spawn(&[]);
            daemon.wait_ready();
            wait_until("the TUN interface and its routes", || {
                run_cmd("ip", &["route", "show", "dev", "rvtun0"]).contains("0.0.0.0/1")
            });
            let open = |ip: &str| {
                let stream = TcpStream::connect(format!("{ip}:8")).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
            };

            crate::support::half_close(open(DIRECT), b"direct through the TUN");
            // The lookup puts the name in the reverse mapping, which sends
            // the address to the SOCKS5 outbound.
            let hosts = run_cmd("getent", &["ahostsv4", "www.socks.test"]);
            assert!(hosts.starts_with(SOCKSED), "{hosts}");
            crate::support::half_close(open(SOCKSED), b"through the SOCKS5 outbound");
            for size in [1, 1200, 8000] {
                udp_round_trip("0.0.0.0:0", &format!("{SOCKSED}:9"), size);
            }
            let closed = daemon.json(&["flows", "closed", "--transport", "tcp"]);
            let routed = |outbound: &str| {
                closed["flows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f["inbound"] == "tun-in" && f["route"]["outbound"] == outbound)
            };
            assert!(routed("direct") && routed("socks-out"), "{closed}");
            let udp = daemon.json(&["flows", "list", "--transport", "udp"]);
            assert!(
                udp["flows"].as_array().unwrap().iter().any(|f| {
                    f["destination"] == format!("{SOCKSED}:9")
                        && f["route"]["outbound"] == "socks-out"
                }),
                "{udp}"
            );
        });
    }

    pub fn reject_quic() {
        isolated(|| {
            let _remote = remote();
            assert_tun_quic_rejected();
        });
    }

    pub fn protocols() {
        isolated(|| {
            let remote = remote();
            let config = FixtureConfig {
                device: json!({"capture":{"tun":true},"tun":{
                    "name": "tun-in",
                    "interface_name": "rvtun0",
                    "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"],
                    "mtu": 1500,
                    "auto_route": true,
                }}),
                profile: json!({"nodes": [
                    {"type": "direct", "name": "direct"},
                    {"type": "direct", "name": "quic-direct"},
                    {"type": "naive", "name": "node", "server": "10.99.0.2:8443",
                     "tls": {"server_name": PROXY_NAME, "certificate_path": "ca.pem"}},
                ],
                "rules": [
                        {"network": "icmp", "ip_cidr": [format!("{PROXIED}/32")], "to": "node"},
                        {"network": "udp", "domain_suffix": ["quic.test"], "to": "quic-direct"},
                    ],
                    "final": "direct",
                "dns": {
                    "servers": [{"type": "udp", "name": "up", "server": "10.99.0.2"}],
                    "final": "up",
                },}),
            };
            let mut daemon = config.spawn_with_files(&[("ca.pem", &remote.ca)]);
            daemon.wait_ready();
            wait_until("the TUN interface and its routes", || {
                let routes = run_cmd("ip", &["route", "show", "dev", "rvtun0"]);
                let routes6 = run_cmd("ip", &["-6", "route", "show", "dev", "rvtun0"]);
                routes.contains("0.0.0.0/1") && routes6.contains("::/1")
            });

            // Pings go out directly and are really answered: with a delay
            // added on the remote side, the round trip shows it.
            let delayed = Command::new("nsenter")
                .args([
                    &format!("--net=/proc/{}/ns/net", remote.tid)[..],
                    "tc",
                    "qdisc",
                ])
                .args(["add", "dev", "up1", "root", "netem", "delay", "40ms"])
                .status()
                .is_ok_and(|s| s.success());
            let (ok, times, text) = ping(&["-c", "3", "-i", "0.2", "-W", "3", DIRECT]);
            assert!(ok && times.len() == 3, "{text}\n{}", daemon.log());
            if delayed {
                assert!(times.iter().all(|t| *t >= 40.0), "{text}");
                eprintln!("round trips with 40 ms added: {times:?}");
            } else {
                eprintln!("no netem here: the round trips are not checked ({times:?})");
            }
            let (ok, times, text) =
                ping(&["-6", "-c", "3", "-i", "0.2", "-W", "3", "2001:db8::80"]);
            assert!(ok && times.len() == 3, "{text}\n{}", daemon.log());
            if delayed {
                assert!(times.iter().all(|t| *t >= 40.0), "{text}");
                remote.run("tc", &["qdisc", "del", "dev", "up1", "root"]);
            }
            // Nobody answers this address: no reply is made up.
            let (ok, _, text) = ping(&["-c", "1", "-W", "2", "203.0.113.99"]);
            assert!(!ok, "{text}");
            let pings = active(&daemon, "icmp");
            assert!(
                pings
                    .iter()
                    .any(|f| f["destination"].as_str().unwrap().starts_with(DIRECT)
                        && f["route"]["outbound"] == "direct"),
                "{pings:?}"
            );
            assert!(
                pings
                    .iter()
                    .any(|f| f["destination"].as_str().unwrap().contains("2001:db8::80")),
                "{pings:?}"
            );

            // Routed to a proxy, which cannot carry ICMP: unreachable,
            // "administratively prohibited" (ping says "Packet filtered").
            // Each request is answered, but the conversation is refused
            // once: one rejection, not one per packet.
            let (ok, _, text) = ping(&["-c", "3", "-i", "0.3", "-W", "3", PROXIED]);
            assert!(!ok, "{text}");
            assert_eq!(text.matches("filtered").count(), 3, "{text}");
            let stats = daemon.json(&["insight", "traffic"]);
            assert_eq!(stats["unsupported_flows"], 1, "{stats}");
            let explained =
                daemon.json(&["why", "-v", &format!("{PROXIED}:0"), "--transport", "icmp"]);
            assert!(
                explained["route"]["unsupported"]
                    .as_str()
                    .is_some_and(|s| s.contains("cannot carry ICMP")),
                "{explained}"
            );
            // The refusal is held for a while, for the same conversation (the
            // same echo identifier); a reload ends that at once: without the
            // rule its next ping goes out directly.
            let held = ["-e", "4242", "-c", "1", "-W", "2", PROXIED];
            let (ok, _, text) = ping(&held);
            assert!(!ok && text.contains("filtered"), "{text}");
            let (ok, _, text) = ping(&held);
            assert!(!ok && text.contains("filtered"), "held: {text}");
            let mut direct = config.clone();
            direct.profile["rules"].as_array_mut().unwrap().remove(0);
            daemon.write_config(&direct.profile);
            daemon.ok(&["config", "apply"]);
            let (ok, _, text) = ping(&held);
            assert!(ok, "still refused after the reload: {text}");
            daemon.write_config(&config.profile);
            daemon.ok(&["config", "apply"]);

            // QUIC by name: no DNS lookup, the rule matches the server name
            // in curl's Initial packets (split over two of them, since
            // the ClientHello is large); the packets after them still go.
            let out = Command::new("curl")
                .args(["-sv", "--http3-only", "--max-time", "3", "--cacert"])
                // `/etc` is empty here: any CA file will do.
                .arg(daemon.path("config/ca.pem"))
                .arg("--resolve")
                .arg(format!("h3.quic.test:443:{UNMAPPED}"))
                .arg("https://h3.quic.test/")
                .output()
                .unwrap();
            assert!(!out.status.success(), "nobody speaks HTTP/3 there");
            let quic = active(&daemon, "udp");
            let flow = quic
                .iter()
                .find(|f| f["destination"] == format!("{UNMAPPED}:443"))
                .unwrap_or_else(|| {
                    let closed = daemon.json(&["flows", "closed", "--transport", "udp"]);
                    panic!(
                        "{quic:?}\n{closed}\n{}\n{}",
                        String::from_utf8_lossy(&out.stderr),
                        daemon.log()
                    )
                });
            assert_eq!(flow["domain"], "h3.quic.test", "{flow}");
            assert_eq!(flow["domain_source"], "sniff", "{flow}");
            assert_eq!(flow["route"]["outbound"], "quic-direct", "{flow}");
            assert!(remote.quic.load(Ordering::SeqCst) >= 2);

            // Fragments: larger than the interface's MTU both ways.
            udp_round_trip("0.0.0.0:0", &format!("{DIRECT}:9"), 4000);
            udp_round_trip("[::]:0", "[2001:db8::80]:9", 4000);
            udp_round_trip("0.0.0.0:0", &format!("{DIRECT}:9"), 20000);

            // GRE: a tunnel from this namespace (its end on the TUN
            // address) to the remote one runs over the direct outbound.
            run_cmd(
                "ip",
                &[
                    "tunnel",
                    "add",
                    "gre1",
                    "mode",
                    "gre",
                    "local",
                    "172.19.0.1",
                    "remote",
                    DIRECT,
                    "ttl",
                    "64",
                ],
            );
            run_cmd("ip", &["addr", "add", "10.200.0.1/30", "dev", "gre1"]);
            run_cmd("ip", &["link", "set", "gre1", "up"]);
            remote.run(
                "ip",
                &[
                    "tunnel",
                    "add",
                    "gre1",
                    "mode",
                    "gre",
                    "local",
                    DIRECT,
                    "remote",
                    "10.99.0.1",
                    "ttl",
                    "64",
                ],
            );
            remote.run("ip", &["addr", "add", "10.200.0.2/30", "dev", "gre1"]);
            remote.run("ip", &["link", "set", "gre1", "up"]);
            let (ok, times, text) = ping(&["-c", "3", "-i", "0.2", "-W", "3", "10.200.0.2"]);
            assert!(ok && times.len() == 3, "{text}\n{}", daemon.log());
            let gre = active(&daemon, "ip");
            assert!(
                gre.iter()
                    .any(|f| f["destination"].as_str().unwrap().starts_with(DIRECT)
                        && f["route"]["outbound"] == "direct"),
                "{gre:?}"
            );
            run_cmd("ip", &["link", "del", "gre1"]);
        });
    }

    pub fn standby() {
        isolated(|| {
            let remote = remote();
            let rules = run_cmd("ip", &["rule"]);
            let rules6 = run_cmd("ip", &["-6", "rule"]);
            let routes = run_cmd("ip", &["route", "show", "table", "all"]);
            let mut daemon = config(false).spawn_with_files(&[("ca.pem", &remote.ca)]);
            daemon.wait_ready();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                wait_until("the TUN interface and its routes", || {
                    interface_index().is_some()
                        && fs::read_to_string("/etc/resolv.conf")
                            .unwrap()
                            .contains("172.19.0.2")
                });
                assert_ne!(run_cmd("ip", &["route", "show", "table", "all"]), routes);

                assert_eq!(daemon.json(&["standby", "on"]), json!({"standby": true}));
                wait_until("the interface to go", || interface_index().is_none());
                assert_eq!(fs::read_to_string("/etc/resolv.conf").unwrap(), RESOLV);
                assert_eq!(run_cmd("ip", &["rule"]), rules);
                assert_eq!(run_cmd("ip", &["-6", "rule"]), rules6);
                assert_eq!(run_cmd("ip", &["route", "show", "table", "all"]), routes);
                let capture = daemon.json(&["capture", "status"]);
                assert_eq!(capture["standby"], true, "{capture}");
                assert_eq!(capture["desired"]["tun"], true, "{capture}");
                assert_ne!(capture["actual"]["tun"], true, "{capture}");

                // Nothing journaled: a killed kernel leaves nothing behind.
                daemon.signal(Signal::KILL);
                daemon.wait_exit(Duration::from_secs(5));
                assert_eq!(daemon.ok(&["cleanup"]).trim(), "nothing to clean up");
                daemon.respawn(&[]);
                daemon.wait_ready();
                assert_eq!(daemon.json(&["status"])["standby"], true);
                std::thread::sleep(Duration::from_millis(500));
                assert!(interface_index().is_none());
                assert_eq!(fs::read_to_string("/etc/resolv.conf").unwrap(), RESOLV);

                assert_eq!(daemon.json(&["standby", "off"]), json!({"standby": false}));
                wait_until("the TUN interface again", || {
                    interface_index().is_some()
                        && fs::read_to_string("/etc/resolv.conf")
                            .unwrap()
                            .contains("172.19.0.2")
                });
                let (ok, body, tail) = curl(&["http://www.direct.test/"]);
                assert!(ok, "{body} {tail}\n{}", daemon.log());
            }));
            if let Err(panic) = result {
                daemon.signal(Signal::KILL);
                let _ = daemon.wait_exit(Duration::from_secs(5));
                let _ = daemon.cli(&["cleanup"]);
                std::panic::resume_unwind(panic);
            }
        });
    }

    pub fn upgrade() {
        isolated(|| {
            let _remote = remote();
            let mut daemon = config(true).spawn_with_files(&[("ca.pem", &_remote.ca)]);
            daemon.wait_ready();
            wait_until("the TUN interface and its routes", || {
                run_cmd("ip", &["route", "show", "dev", "rvtun0"]).contains("0.0.0.0/1")
                    && fs::read_to_string("/etc/resolv.conf")
                        .unwrap()
                        .contains("172.19.0.2")
            });
            let index = interface_index().unwrap();
            let routes = run_cmd("ip", &["route", "show", "dev", "rvtun0"]);
            let fake = run_cmd("getent", &["ahostsv4", "app.fake.test"]);
            let fake = fake.split_whitespace().next().unwrap().to_owned();
            assert!(fake.starts_with("198.18."), "{fake}");

            // Held across the upgrade: one by address, one by FakeIP name.
            let mut held = TcpStream::connect(format!("{DIRECT}:7")).unwrap();
            held.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            assert_eq!(exchange(&mut held, b"before", "before"), "before");
            let mut by_name = TcpStream::connect(format!("{fake}:7")).unwrap();
            by_name
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            assert_eq!(exchange(&mut by_name, b"before", "before"), "before");
            let connects = Probe::start(Duration::from_millis(50), || {
                let mut s = TcpStream::connect_timeout(
                    &format!("{DIRECT}:7").parse().unwrap(),
                    Duration::from_secs(3),
                )
                .map_err(|e| e.to_string())?;
                s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                s.write_all(b"ping").map_err(|e| e.to_string())?;
                let mut back = [0u8; 4];
                s.read_exact(&mut back).map_err(|e| e.to_string())
            });
            let lookups = Probe::start(Duration::from_millis(100), || {
                let out = Command::new("getent")
                    .args(["ahostsv4", "probe.direct.test"])
                    .output()
                    .map_err(|e| e.to_string())?;
                if String::from_utf8_lossy(&out.stdout).contains(DIRECT) {
                    Ok(())
                } else {
                    Err(format!("lookup failed: {out:?}"))
                }
            });
            // A ping conversation does not hold the old process up.
            let (ok, _, text) = ping(&["-c", "1", "-W", "3", DIRECT]);
            assert!(ok, "{text}");
            std::thread::sleep(Duration::from_millis(500));

            let result = daemon.json(&["upgrade", "--drain-timeout", "60"]);
            let new = StopPid(result["new_pid"].as_u64().unwrap() as u32);
            assert!(result["tun_flows"].as_u64().unwrap() >= 2, "{result}");
            std::thread::sleep(Duration::from_millis(500));
            let (tried, failed) = connects.finish();
            assert_eq!(
                failed,
                0,
                "connections failed ({tried} tried):\n{}",
                daemon.log()
            );
            // Neither process's own connections went into the interface.
            assert!(!daemon.log().contains("routing loop"), "{}", daemon.log());
            let (tried, failed) = lookups.finish();
            assert_eq!(
                failed,
                0,
                "lookups failed ({tried} tried):\n{}",
                daemon.log()
            );

            // Nothing in the system changed.
            assert_eq!(interface_index().unwrap(), index, "interface recreated");
            assert_eq!(run_cmd("ip", &["route", "show", "dev", "rvtun0"]), routes);
            assert!(
                fs::read_to_string("/etc/resolv.conf")
                    .unwrap()
                    .contains("172.19.0.2")
            );
            // The held connections live on in the old process; the new one
            // passes their packets on.
            assert_eq!(exchange(&mut held, b"after", "after"), "after");
            assert_eq!(exchange(&mut by_name, b"after", "after"), "after");
            let status = daemon.json(&["status"]);
            assert_eq!(status["pid"].as_u64().unwrap() as u32, new.0, "{status}");
            assert!(
                status["previous"]["passed_packets"].as_u64().unwrap() > 0,
                "{status}"
            );
            // The FakeIP address keeps its name in the new process.
            let again = run_cmd("getent", &["ahostsv4", "app.fake.test"]);
            assert!(again.starts_with(&fake), "{again} vs {fake}");
            let mut fresh = TcpStream::connect(format!("{fake}:7")).unwrap();
            fresh
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            assert_eq!(exchange(&mut fresh, b"fresh", "fresh"), "fresh");
            drop(fresh);

            drop(held);
            drop(by_name);
            let exit = daemon.wait_exit(Duration::from_secs(30));
            assert!(exit.success(), "{exit}:\n{}", daemon.log());
            assert_eq!(interface_index().unwrap(), index);
            assert!(
                fs::read_to_string("/etc/resolv.conf")
                    .unwrap()
                    .contains("172.19.0.2")
            );
            let (ok, body, tail) = curl(&["http://www.direct.test/"]);
            assert!(ok, "{body} {tail}\n{}", daemon.log());
            let (ok, _, text) = ping(&["-c", "1", "-W", "3", DIRECT]);
            assert!(ok, "{text}");

            // The new process holds every change: kill -9 leaves only the
            // journaled one, which the cleanup still finds.
            new.kill();
            wait_until("the TUN interface to disappear", || {
                interface_index().is_none()
            });
            let report = daemon.ok(&["cleanup"]);
            assert!(report.contains("resolv.conf"), "{report}");
            assert_eq!(fs::read_to_string("/etc/resolv.conf").unwrap(), RESOLV);
        });
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    const DNS_KEY: &str = "State:/Network/Service/82EBE82F-74D3-4074-B5D2-728A635F0475/DNS";
    /// The key a process that took over adds (the second service ID).
    const DNS_KEY_2: &str = "State:/Network/Service/82EBE82F-74D3-4074-B5D2-728A635F0476/DNS";

    fn output(program: &str, args: &[&str]) -> String {
        let out = Command::new(program).args(args).output().unwrap();
        assert!(out.status.success(), "{program} {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn key_exists() -> bool {
        has_key(DNS_KEY)
    }

    fn has_key(key: &str) -> bool {
        !dns_state(key).contains("No such key")
    }

    fn dns_state(key: &str) -> String {
        let mut child = Command::new("scutil")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "show {key}").unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn system_dns_follows_network_change() {
        const SERVICE: &str = "Ethernet";
        const GLOBAL_DNS: &str = "State:/Network/Global/DNS";
        const CONFIG: &str = "/etc/resolv.conf";
        const TEST_ADDR: &str = "198.18.240.15";
        const TEST_MASK: &str = "255.255.255.255";

        struct UplinkAlias(String);
        impl Drop for UplinkAlias {
            fn drop(&mut self) {
                let _ = Command::new("ifconfig")
                    .args([&self.0, "inet", TEST_ADDR, "-alias"])
                    .status();
            }
        }
        struct DnsPreferences(Vec<String>);
        impl Drop for DnsPreferences {
            fn drop(&mut self) {
                let _ = Command::new("networksetup")
                    .args(["-setdnsservers", SERVICE])
                    .args(&self.0)
                    .status();
            }
        }

        let original_global = dns_state(GLOBAL_DNS);
        let original_config = std::fs::read_to_string(CONFIG).unwrap();
        let original_preference = output("networksetup", &["-getdnsservers", SERVICE]);
        let old_servers = if original_preference.starts_with("There aren't any DNS Servers set") {
            vec!["Empty".to_owned()]
        } else {
            original_preference
                .split_whitespace()
                .map(|address| address.parse::<std::net::IpAddr>().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert!(!old_servers.is_empty());
        assert!(!old_servers.iter().any(|address| address == "127.0.0.1"));

        let primary = dns_state("State:/Network/Global/IPv4");
        let primary = primary
            .lines()
            .find_map(|line| line.trim().strip_prefix("PrimaryService : "))
            .expect("a primary IPv4 service");
        let preference_key = format!("Setup:/Network/Service/{primary}/DNS");
        let uplink = default_ipv4_interface();
        assert!(!output("ifconfig", &[&uplink]).contains(TEST_ADDR));
        let answer = "198.51.100.21".parse().unwrap();
        serve_dns(std::net::UdpSocket::bind("127.0.0.1:53").unwrap(), answer);
        let daemon = FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{
                "name": "tun-in", "address": ["172.19.0.1/30"], "auto_route": true
            }}),
            profile: json!({"nodes": [{"type": "direct", "name": "direct"}],
            "final": "direct",
            "dns": {
                "servers": [{"type": "system", "name": "sys", "cache": {"enabled": false}}],
                "final": "sys"
            }}),
        }
        .start_with(&[]);
        wait_until("the Rivulet resolver to shadow the uplink", || {
            dns_state(GLOBAL_DNS).contains("172.19.0.2")
                && std::fs::read_to_string(CONFIG)
                    .unwrap()
                    .contains("nameserver 172.19.0.2")
        });
        let tun_config = std::fs::read_to_string(CONFIG).unwrap();
        let before = daemon.ok(&["dns", "query", "example.com"]);
        assert!(before.contains("NOERROR"), "{before}");

        // Make configd publish the replacement DNS after the routing socket
        // has already reported the uplink change.
        let changes = || daemon.log().matches("network changed:").count();
        let before = changes();
        output(
            "ifconfig",
            &[&uplink, "inet", TEST_ADDR, "netmask", TEST_MASK, "alias"],
        );
        let alias = UplinkAlias(uplink.clone());
        wait_until("an uplink address change", || changes() > before);
        let preferences = DnsPreferences(old_servers);
        output("networksetup", &["-setdnsservers", SERVICE, "127.0.0.1"]);

        wait_until("configd to publish the new service DNS", || {
            dns_state(&preference_key).contains("127.0.0.1")
        });
        assert!(dns_state(GLOBAL_DNS).contains("172.19.0.2"));
        assert_eq!(std::fs::read_to_string(CONFIG).unwrap(), tun_config);
        wait_until("the system DNS notification to reach Rivulet", || {
            daemon
                .ok(&["dns", "query", "rivulet-new-uplink.test"])
                .contains(&answer.to_string())
        });

        drop(preferences);
        drop(alias);
        drop(daemon);
        wait_until("the original network DNS", || {
            !key_exists()
                && dns_state(GLOBAL_DNS) == original_global
                && std::fs::read_to_string(CONFIG).as_deref().ok() == Some(&original_config)
        });
        assert_eq!(
            output("networksetup", &["-getdnsservers", SERVICE]),
            original_preference
        );
        assert!(!output("ifconfig", &[&uplink]).contains(TEST_ADDR));
    }

    /// Direct connections go to servers on the internet, found by DNS over
    /// HTTPS: a Rivulet on the VM's host answers the VM's own queries with
    /// fake addresses, which mean nothing here.
    fn config(fakeip: bool, proxy: SocketAddr) -> FixtureConfig {
        let mut dns_rules = vec![];
        if fakeip {
            dns_rules.push(json!({
                "domain_suffix": ["example.net"], "origin": "hijack", "server": "fake"
            }));
        }
        dns_rules.push(json!({
            "domain_suffix": ["example.com", "example.net", "example.org"], "server": "public"
        }));
        FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{
                "name": "tun-in",
                "address": ["172.19.0.1/30"],
                "mtu": 1500,
                "auto_route": true,
                "strict_route": true,
            }}),
            profile: json!({"nodes": [
                {"type": "direct", "name": "direct"},
                {"type": "naive", "name": "node", "server": proxy.to_string(),
                 "tls": {"server_name": PROXY_NAME, "certificate_path": "ca.pem"}},
            ],
            "rules": [{"domain_suffix": ["example.org"], "to": "node"}],
                "final": "direct",
            "dns": {
                "servers": [
                    {"type": "system", "name": "sys"},
                    {"type": "fakeip", "name": "fake"},
                    {"type": "doh", "name": "public", "server": "1.1.1.1"},
                ],
                "rules": dns_rules,
                "final": "sys",
            },}),
        }
    }

    /// The local proxy client stays open while the system returns to
    /// normal. It must not pin the TUN interface until process exit.
    #[test]
    #[ignore = "changes routes, DNS and system proxy; run as root only in sandbox-mac"]
    fn shutdown_restores_capture_before_cutting_a_lingering_proxy_flow() {
        let proxies = || output("scutil", &["--proxy"]);
        let route = || output("route", &["-n", "get", "198.51.100.42"]);
        let original = proxies();
        let mut fixture = listening(&standard_profile(json!([])));
        fixture.device["capture"] = json!({"tun":true, "system_proxy":true, "inbound":"mixed-in"});
        fixture.device["tun"] = json!({
            "name":"vpn", "address":["172.19.0.1/30"], "auto_route":true,
            "system_dns":true, "route_address":["198.51.100.0/24"]
        });
        let mut daemon = fixture.start();
        wait_until("both forms of capture", || {
            route().contains("interface: utun") && key_exists() && proxies() != original
        });
        let status = daemon.json(&["capture", "status"]);
        let name = status["tun"]["interface"].as_str().unwrap();
        let mut flow = socks5(daemon.listen_addr("mixed-in"), echo_server()).unwrap();
        roundtrip(&mut flow, b"before stop");
        let start = std::time::Instant::now();
        daemon.signal(Signal::TERM);
        wait_until("system networking to be restored while draining", || {
            proxies() == original
                && !key_exists()
                && !route().contains("interface: utun")
                && !output("ifconfig", &["-l"])
                    .split_whitespace()
                    .any(|n| n == name)
        });
        roundtrip(&mut flow, b"last response");
        let limit = Duration::from_secs(2);
        assert!(
            daemon
                .wait_exit(limit.saturating_sub(start.elapsed()))
                .success()
        );
        assert!(start.elapsed() < limit, "{}", daemon.log());
        assert!(closed(&mut flow));
        assert!(!daemon.path("state/tun-journal.json").exists());
    }

    fn utun() -> Option<String> {
        let routes = output("netstat", &["-rn", "-f", "inet"]);
        routes
            .lines()
            .find(|l| l.starts_with("0/1 "))
            .and_then(|l| l.split_whitespace().nth(3))
            .map(str::to_owned)
    }

    pub fn run() {
        let (ca, server) = tls();
        let tunnels = Arc::new(AtomicUsize::new(0));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let proxy = listener.local_addr().unwrap();
        // The proxy shares the machine with the TUN: its own connections
        // leave through the physical interface, as Rivulet's do.
        let uplink = rivulet_tun_index_of_default();
        runtime.spawn(serve_proxy(
            listener,
            Arc::new(server),
            tunnels.clone(),
            Some(uplink),
        ));

        let mut daemon = config(false, proxy).spawn_with_files(&[("ca.pem", &ca)]);
        daemon.wait_ready();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            checks(&mut daemon, proxy, &tunnels)
        }));
        if let Err(panic) = result {
            // Leave the VM as it was: kill, then revert what the journal
            // holds before the temporary state directory goes away.
            daemon.signal(Signal::KILL);
            let _ = daemon.wait_exit(Duration::from_secs(5));
            let _ = daemon.cli(&["cleanup"]);
            std::panic::resume_unwind(panic);
        }
        drop(runtime);
    }

    pub fn standby() {
        let proxy: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let (ca, _) = tls();
        let mut daemon = config(false, proxy).spawn_with_files(&[("ca.pem", &ca)]);
        daemon.wait_ready();
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| standby_checks(&mut daemon)));
        if let Err(panic) = result {
            daemon.signal(Signal::KILL);
            let _ = daemon.wait_exit(Duration::from_secs(5));
            let _ = daemon.cli(&["cleanup"]);
            std::panic::resume_unwind(panic);
        }
    }

    fn standby_checks(daemon: &mut Daemon) {
        wait_until("routes and system DNS", || utun().is_some() && key_exists());
        let name = utun().unwrap();
        assert_eq!(daemon.json(&["standby", "on"]), json!({"standby": true}));
        wait_until("the interface, its routes and the DNS key to go", || {
            utun().is_none() && !output("netstat", &["-rn"]).contains(&name) && !key_exists()
        });
        assert!(!output("ifconfig", &["-l"]).contains(&name));
        assert!(!output("scutil", &["--dns"]).contains("172.19.0.2"));
        let capture = daemon.json(&["capture", "status"]);
        assert_eq!(capture["standby"], true, "{capture}");
        assert_eq!(capture["desired"]["tun"], true, "{capture}");
        assert_ne!(capture["actual"]["tun"], true, "{capture}");

        // Nothing journaled: a killed kernel leaves nothing behind.
        daemon.signal(Signal::KILL);
        daemon.wait_exit(Duration::from_secs(5));
        assert_eq!(daemon.ok(&["cleanup"]).trim(), "nothing to clean up");
        daemon.respawn(&[]);
        daemon.wait_ready();
        assert_eq!(daemon.json(&["status"])["standby"], true);
        std::thread::sleep(Duration::from_millis(500));
        assert!(utun().is_none() && !key_exists());

        assert_eq!(daemon.json(&["standby", "off"]), json!({"standby": false}));
        wait_until("routes and system DNS again", || {
            utun().is_some() && key_exists()
        });
        // An address, not a name: the VM's resolver answers with its host's fake IPs.
        let (_, _, tail) = curl(&["http://1.1.1.1/"]);
        assert!(!tail.starts_with("000"), "{tail}\n{}", daemon.log());
    }

    pub fn upgrade() {
        let proxy: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let (ca, _) = tls();
        let mut daemon = config(false, proxy).spawn_with_files(&[("ca.pem", &ca)]);
        daemon.wait_ready();
        let mut new = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            upgrade_checks(&mut daemon, &mut new)
        }));
        if let Err(panic) = result {
            if let Some(new) = &new {
                StopPid::kill(new);
            }
            daemon.signal(Signal::KILL);
            let _ = daemon.wait_exit(Duration::from_secs(5));
            let _ = daemon.cli(&["cleanup"]);
            std::panic::resume_unwind(panic);
        }
    }

    fn upgrade_checks(daemon: &mut Daemon, new: &mut Option<StopPid>) {
        wait_until("routes and system DNS", || utun().is_some() && key_exists());
        let name = utun().unwrap();
        let mut held = TcpStream::connect("example.com:80").unwrap();
        held.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        held.write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\n")
            .unwrap();
        // New connections, each with a lookup through the system resolver.
        let connects = Probe::start(Duration::from_millis(100), || {
            use std::net::ToSocketAddrs;
            let addr = ("example.com", 80)
                .to_socket_addrs()
                .map_err(|e| format!("lookup: {e}"))?
                .next()
                .ok_or("no address")?;
            TcpStream::connect_timeout(&addr, Duration::from_secs(5))
                .map(drop)
                .map_err(|e| format!("connect: {e}"))
        });
        std::thread::sleep(Duration::from_millis(500));
        let result = daemon.json(&["upgrade", "--drain-timeout", "60"]);
        *new = Some(StopPid(result["new_pid"].as_u64().unwrap() as u32));
        std::thread::sleep(Duration::from_millis(1000));
        let (tried, failed) = connects.finish();
        assert_eq!(failed, 0, "{tried} tried:\n{}", daemon.log());
        assert_eq!(
            utun().as_deref(),
            Some(name.as_str()),
            "interface recreated"
        );
        // The new process's key replaced the old one's.
        assert!(has_key(DNS_KEY_2));
        assert!(!key_exists());
        assert!(output("scutil", &["--dns"]).contains("172.19.0.2"));
        let reply = exchange(&mut held, b"\r\n", "Example Domain");
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        drop(held);
        let exit = daemon.wait_exit(Duration::from_secs(30));
        assert!(exit.success(), "{exit}:\n{}", daemon.log());
        assert_eq!(utun().as_deref(), Some(name.as_str()));
        assert!(has_key(DNS_KEY_2));
        let (ok, body, tail) = curl(&["http://example.com/"]);
        assert!(
            ok && body.contains("Example Domain"),
            "{tail}\n{}",
            daemon.log()
        );

        new.take().unwrap().kill();
        wait_until("routes to disappear", || {
            !output("netstat", &["-rn"]).contains(&name)
        });
        wait_until("the DNS key to disappear", || !has_key(DNS_KEY_2));
        let report = daemon.ok(&["cleanup"]);
        assert!(report.contains("scoped to"), "{report}");
        assert!(
            report.contains("strict_route routes and pf anchor"),
            "{report}"
        );
    }

    pub fn reject_quic() {
        assert_tun_quic_rejected();
    }

    /// Pings through the interface. The VM's network passes no ICMP beyond
    /// its gateway (whose own route cannot be taken into the interface), so
    /// what is checked here is that a ping goes out directly, sent and not
    /// answered by anything made up, and that routed to a proxy it is
    /// refused with ICMP unreachable. Real replies on macOS are covered by
    /// the transport and engine tests over loopback; QUIC, fragments and
    /// GRE on Linux, where a second namespace plays the other end.
    pub fn protocols() {
        let mut config = config(false, "127.0.0.1:9".parse().unwrap());
        config.profile["rules"] = json!([
            {"network": "icmp", "ip_cidr": ["1.0.0.1/32"], "to": "node"},
        ]);
        let (ca, _) = tls();
        let mut daemon = config.spawn_with_files(&[("ca.pem", &ca)]);
        daemon.wait_ready();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait_until("routes and system DNS", || utun().is_some() && key_exists());
            let ping = |args: &[&str]| {
                let out = Command::new("ping").args(args).output().unwrap();
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                (out.status.success(), text)
            };
            let (_, text) = ping(&["-c", "2", "-i", "0.2", "-t", "3", "1.1.1.1"]);
            let pings = daemon.json(&["flows", "list", "--transport", "icmp"]);
            let flow = pings["flows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["destination"].as_str().unwrap().starts_with("1.1.1.1"))
                .unwrap_or_else(|| panic!("{pings}\n{text}\n{}", daemon.log()))
                .clone();
            assert_eq!(flow["route"]["outbound"], "direct", "{flow}");
            assert!(flow["uploaded_bytes"].as_u64().unwrap() > 0, "{flow}");
            let (ok, text) = ping(&["-c", "1", "-t", "3", "1.0.0.1"]);
            assert!(!ok, "{text}");
            assert!(text.to_lowercase().contains("prohibited"), "{text}");
            let stats = daemon.json(&["insight", "traffic"]);
            assert!(stats["unsupported_flows"].as_u64().unwrap() >= 1, "{stats}");
        }));
        daemon.signal(Signal::TERM);
        let _ = daemon.wait_exit(Duration::from_secs(10));
        if let Err(panic) = result {
            let _ = daemon.cli(&["cleanup"]);
            std::panic::resume_unwind(panic);
        }
    }

    /// Index of the interface of the default IPv4 route.
    fn rivulet_tun_index_of_default() -> u32 {
        let name = std::ffi::CString::new(default_ipv4_interface()).unwrap();
        // SAFETY: `name` is a valid NUL-terminated string.
        unsafe { libc::if_nametoindex(name.as_ptr()) }
    }

    pub(super) fn default_ipv4_interface() -> String {
        let out = output("route", &["-n", "get", "default"]);
        out.lines()
            .find_map(|l| l.trim().strip_prefix("interface: "))
            .expect("a default route")
            .to_owned()
    }

    fn checks(daemon: &mut Daemon, proxy: SocketAddr, tunnels: &AtomicUsize) {
        wait_until("routes and system DNS", || utun().is_some() && key_exists());
        let name = utun().unwrap();

        // DNS through the system resolver, hijacked; the `system` server
        // queries the network's real resolver, not Rivulet's.
        let found = std::net::ToSocketAddrs::to_socket_addrs(&("www.iana.org", 80));
        assert!(
            found.is_ok_and(|mut found| found.next().is_some()),
            "{}",
            daemon.log()
        );
        let (ok, body, tail) = curl(&["http://example.com/"]);
        assert!(ok, "{body} {tail}\n{}", daemon.log());
        assert!(body.contains("Example Domain"), "{tail}");
        assert_eq!(tunnels.load(Ordering::SeqCst), 0);
        // Through the proxy by the reverse mapping.
        let (ok, body, tail) = curl(&["http://example.org/"]);
        assert!(ok, "{body} {tail}\n{}", daemon.log());
        assert_eq!(tunnels.load(Ordering::SeqCst), 1);
        // By sniffing, without a DNS lookup.
        let ip = tail.split_whitespace().nth(1).unwrap().to_owned();
        let (ok, _, _) = curl(&[
            "--resolve",
            &format!("sniffed.example.org:80:{ip}"),
            "http://sniffed.example.org/",
        ]);
        assert!(ok);
        assert_eq!(tunnels.load(Ordering::SeqCst), 2);

        // An open connection survives a reload that turns FakeIP on.
        let mut held = TcpStream::connect("example.com:80").unwrap();
        held.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        held.write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\n")
            .unwrap();
        daemon.write_config(&config(true, proxy).profile);
        daemon.ok(&["config", "apply"]);
        assert_eq!(
            utun().as_deref(),
            Some(name.as_str()),
            "interface recreated"
        );
        let reply = exchange(&mut held, b"\r\n", "Example Domain");
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        drop(held);

        // FakeIP.
        let (ok, body, tail) = curl(&["http://example.net/"]);
        assert!(ok, "{body} {tail}\n{}", daemon.log());
        assert!(tail.contains(" 198.18."), "{tail}");

        if std::env::var_os("RIVULET_NO_SENDMSG_X").is_some_and(|v| v == "1") {
            let stats = daemon.json(&["insight", "traffic"]);
            assert_eq!(stats["utun_batch_fallbacks"].as_u64(), Some(0), "{stats}");
        }

        let out = daemon.cli(&["cleanup"]);
        assert!(!out.status.success());

        // kill -9: utun, its routes and the DNS session key all go away.
        daemon.signal(Signal::KILL);
        daemon.wait_exit(Duration::from_secs(5));
        wait_until("routes to disappear", || {
            !output("netstat", &["-rn"]).contains(&name)
        });
        wait_until("the DNS key to disappear", || !key_exists());
        assert!(!output("scutil", &["--dns"]).contains("172.19.0.2"));
        // The journal removes the scoped default route, the reject routes
        // and the pf changes that survived the process.
        let report = daemon.ok(&["cleanup"]);
        assert!(report.contains("scoped to"), "{report}");
        assert!(
            report.contains("strict_route routes and pf anchor"),
            "{report}"
        );
        assert!(
            !output("netstat", &["-rn", "-f", "inet"])
                .lines()
                .any(|l| l.starts_with("default") && l.contains("1cI"))
        );
        assert_eq!(daemon.ok(&["cleanup"]).trim(), "nothing to clean up");
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root and isolated TUN routes in the Linux test VM"]
fn capture_releases_the_range_shared_with_network_dns_at_once() {
    support::netns::isolated("nameserver 127.0.0.54\n", || {
        let theirs = "198.18.0.119";
        serve_dns(
            std::net::UdpSocket::bind("127.0.0.54:53").unwrap(),
            theirs.parse().unwrap(),
        );
        let daemon = FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{
                "name":"vpn","interface_name":"rvtun",
                "address":["172.19.0.1/30","fdfe:dcba:9876::1/126"],
                "route_address":["198.18.0.0/15","2001:2::/48"]
            }}),
            profile: json!({"final":"direct","rules":[{"domain":"cached.example.test","to":"proxy"}],
                "nodes":[{"name":"proxy","type":"socks","server":"127.0.0.1:9"}]}),
        }
        .start();
        routed(theirs);
        let ask = |name: &str, kind: &str| {
            daemon.rpc(
                "dns.query",
                json!({"domain":name,"origin":"hijack","query_type":kind}),
            )
        };
        let ours = ask("direct.example.test", "A");
        assert_eq!(ours["result"]["kind"], "fake_ip", "{ours}");
        let cached = ask("cached.example.test", "AAAA");
        let v6 = cached["result"]["addresses"][0].as_str().unwrap();
        routed(v6);
        daemon.rpc("capture.set", json!({"tun":false}));
        let route = Command::new("ip")
            .args(["route", "get", theirs])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&route.stdout).contains("dev rvtun"));
        // The other family still needs its cached addresses redeemed.
        routed(v6);
    });
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root and isolated TUN routes in the Linux test VM"]
fn desktop_capture_redeems_cached_addresses_for_one_minute() {
    use std::{
        fs,
        net::{TcpStream, UdpSocket},
        time::Instant,
    };
    let original_dns = "nameserver 127.0.0.54\n";
    support::netns::isolated(original_dns, move || {
        serve_dns(
            UdpSocket::bind("127.0.0.54:53").unwrap(),
            std::net::Ipv4Addr::LOCALHOST,
        );
        let tcp = echo_server();
        let udp = udp_echo();
        let cfg = FixtureConfig {
            device: json!({"capture":{"tun":true},"tun":{"name":"vpn","interface_name":"rvgrace","address":["172.19.0.1/30"],"auto_route":true,"system_dns":true,"route_address":["198.18.0.0/15","203.0.113.9/32"]}}),
            profile: json!({// The proxy cannot accept a connection. Redemption uses restored DNS and direct transport.
            "nodes": [{"type":"socks","name":"offline","server":"127.0.0.1:9"}],
            "final":"offline"}),
        };
        let mut daemon = cfg.start();
        let ifindex = || {
            let link = std::process::Command::new("ip")
                .args(["-o", "link", "show", "dev", "rvgrace"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&link.stdout)
                .split_once(':')
                .and_then(|(index, _)| index.parse::<u32>().ok())
        };
        let route = |addr: &str| {
            String::from_utf8_lossy(
                &std::process::Command::new("ip")
                    .args(["route", "get", addr])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .contains("dev rvgrace")
        };
        wait_until("desktop capture to install DNS and routes", || {
            route("203.0.113.9")
                && fs::read_to_string("/etc/resolv.conf")
                    .unwrap()
                    .contains("172.19.0.2")
        });
        let index = ifindex().unwrap();
        let query = daemon.rpc(
            "dns.query",
            json!({"domain":"cached.example.test","origin":"hijack","query_type":"A"}),
        );
        let ip = query["result"]["addresses"][0].as_str().unwrap();
        let addr = std::net::SocketAddr::new(ip.parse().unwrap(), tcp.port());
        daemon.rpc("capture.set", json!({"tun":false}));
        assert_eq!(
            fs::read_to_string("/etc/resolv.conf").unwrap(),
            original_dns
        );
        assert!(!route("203.0.113.9"));
        assert!(route(ip));
        assert!(
            daemon
                .ok(&["status"])
                .contains("\nfakeip   redeemable for ")
        );
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
        roundtrip(&mut stream, b"direct during exit");
        let sock = UdpSocket::bind("0.0.0.0:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        sock.send_to(b"direct udp", (ip, udp.port())).unwrap();
        let mut buf = [0; 32];
        let (size, peer) = sock.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..size], b"direct udp");
        assert_eq!(peer.ip(), addr.ip());
        daemon.rpc("capture.set", json!({"tun":true}));
        assert_eq!(ifindex(), Some(index));
        assert!(route("203.0.113.9"));
        assert!(daemon.json(&["status"])["fakeip_grace_remaining_s"].is_null());
        assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_err());

        daemon.rpc("capture.set", json!({"tun":false}));
        let remaining = daemon.json(&["status"])["fakeip_grace_remaining_s"]
            .as_u64()
            .unwrap();
        assert!((58..=60).contains(&remaining));
        let start = Instant::now();
        std::thread::sleep(Duration::from_secs(remaining));
        wait_until("redemption routes to be released", || {
            ifindex().is_none() && !route(ip)
        });
        assert!(start.elapsed() >= Duration::from_secs(58));
        assert!(daemon.json(&["status"])["fakeip_grace_remaining_s"].is_null());
        let log = daemon.ok(&["logs"]);
        assert!(
            log.contains("dns.exit_started") && log.contains("dns.exit_ended"),
            "{log}"
        );
        daemon.rpc("capture.set", json!({"tun":true}));
        wait_until("the reopened TUN to be running", || route("203.0.113.9"));
        daemon.rpc("capture.set", json!({"tun":false}));
        assert!(daemon.json(&["status"])["fakeip_grace_remaining_s"].is_u64());
        daemon.signal(rustix::process::Signal::TERM);
        assert!(daemon.wait_exit(Duration::from_secs(5)).success());
        assert!(ifindex().is_none());
    });
}

#[cfg(target_os = "macos")]
#[path = "platform/wake_dns.rs"]
mod wake_dns;
