//! The SOCKS5 and HTTP outbounds end to end: `rivulet run` sends flows
//! from mixed inbounds through them to SOCKS5 and HTTP proxy servers, TCP
//! and (for SOCKS5) UDP, with wrong credentials refused clearly, and a Naive
//! outbound chained through the SOCKS5 outbound (`detour`). Against
//! sing-box, the SOCKS5 outbound also carries UDP over TCP (versions 1 and
//! 2), which only sing-box serves.
//!
//! The servers are Rivulet's own inbounds in the same daemon (with an
//! in-process stand-in for an HTTPS proxy, which Rivulet does not serve),
//! and in `sing_box_servers` the pinned sing-box release. That test is ignored by
//! default; it needs `cargo run -p rivulet-conformance -- fetch` first:
//!
//! ```sh
//! cargo test -p rivulet-e2e --test outbounds -- --ignored sing_box_servers
//! ```
mod support;

#[path = "../../tools/conformance/src/reality/fixture.rs"]
mod reality_fixture;

use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use support::{program::free_port, *};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USER: &str = "alice";
const PASSWORD: &str = "secret";

fn users() -> Value {
    json!([{"username": USER, "password": PASSWORD}])
}

fn mixed(tag: &str) -> Value {
    json!({"type": "mixed", "name": tag, "listen": "127.0.0.1", "listen_port": 0})
}

/// Outbounds named `socks`, `http` (and `https` when `https` is given) to servers on loopback, plus `socks-bad` and `http-bad` with a
/// wrong password, each used by the mixed inbound `via-<outbound>`.
/// Flows from `extra_inbounds` go direct.
fn client_config(
    socks_port: u16,
    http_port: u16,
    https: Option<(u16, &str)>,
    extra_inbounds: Vec<Value>,
    extra_outbounds: Vec<Value>,
) -> FixtureConfig {
    let server = |kind: &str, port: u16, password: &str| {
        json!({"type": kind, "server": format!("127.0.0.1:{port}"),
               "username": USER, "password": password})
    };
    let mut outbounds = vec![json!({"type": "direct", "name": "direct"})];
    for (tag, kind, port, password) in [
        ("socks", "socks", socks_port, PASSWORD),
        ("socks-bad", "socks", socks_port, "wrong"),
        ("http", "http", http_port, PASSWORD),
        ("http-bad", "http", http_port, "wrong"),
    ] {
        let mut outbound = server(kind, port, password);
        outbound["name"] = json!(tag);
        outbounds.push(outbound);
    }
    if let Some((port, ca)) = https {
        let mut outbound = server("http", port, PASSWORD);
        outbound["name"] = json!("https");
        outbound["tls"] = json!({"enabled": true, "certificate": ca});
        outbounds.push(outbound);
    }
    outbounds.extend(extra_outbounds);
    let mut inbounds = extra_inbounds.clone();
    let mut rules = Vec::new();
    let direct: Vec<_> = extra_inbounds.iter().map(|i| i["name"].clone()).collect();
    if !direct.is_empty() {
        rules.push(json!({"inbound": direct, "to": "direct"}));
    }
    for outbound in &outbounds[1..] {
        let tag = outbound["name"].as_str().unwrap();
        let inbound = format!("via-{tag}");
        inbounds.push(mixed(&inbound));
        rules.push(json!({"inbound": [inbound], "to": tag}));
    }
    FixtureConfig {
        profile: json!({"nodes":outbounds,"rules":rules,"final":"direct"}),
        device: json!({"inbounds":inbounds}),
    }
}

/// TCP (with a client that half-closes) through `socks` and `http`, UDP
/// through `socks`, and refusals through the outbounds with the wrong
/// password.
fn check_outbounds(daemon: &Daemon) {
    let echo = echo_server();
    let payload = pattern(1 << 20);
    let via = |tag: &str| daemon.listen_addr(&format!("via-{tag}"));

    echo_bulk(socks5(via("socks"), echo).unwrap(), &payload);
    echo_bulk(http_connect(via("http"), echo).unwrap(), &payload);
    echo_bulk(http_connect(via("https"), echo).unwrap(), &payload);
    // The mixed inbound speaks SOCKS5 too, so the HTTP outbound also serves
    // SOCKS5 clients (and the other way round).
    echo_bulk(socks5(via("http"), echo).unwrap(), b"hello");
    echo_bulk(http_connect(via("socks"), echo).unwrap(), b"hello");
    // A client that half-closes still gets the answer, which the server
    // sends only after the end of the request.
    let late = eof_reply_server();
    for tag in ["socks", "http", "https"] {
        half_close(socks5(via(tag), late).unwrap(), tag.as_bytes());
    }

    let udp = udp_echo();
    for size in [1, 1200, 8000] {
        let datagram = pattern(size);
        let answer = socks5_udp(via("socks"), "127.0.0.1", udp.port(), &datagram).unwrap();
        assert_eq!(answer, datagram, "{size}-byte datagram");
    }

    // A refused password is the outbound's error (kind `auth`): the client
    // gets "not allowed" (SOCKS5 2) or 502, never a request for its own
    // credentials, and the component error says why.
    let (_events, lines) = daemon.stream(&["events", "--kind", "component_error"]);
    let mut seen = String::new();
    let deadline = std::time::Instant::now() + WAIT;
    while !(seen.contains("socks-bad") && seen.contains("http-bad")) {
        assert!(std::time::Instant::now() < deadline, "events: {seen}");
        assert_eq!(socks5(via("socks-bad"), echo).unwrap_err(), 2);
        assert_eq!(http_connect(via("http-bad"), echo).unwrap_err(), 502);
        while let Ok(line) = lines.recv_timeout(std::time::Duration::from_millis(200)) {
            seen.push_str(&line);
            seen.push('\n');
        }
    }
    assert!(seen.contains("Auth: the SOCKS5 server rejected"), "{seen}");
    assert!(
        seen.contains("the SOCKS5 server rejected the username or password"),
        "{seen}"
    );
    assert!(
        seen.contains("the HTTP proxy rejected the username or password (407"),
        "{seen}"
    );
}

/// A SOCKS5 UDP association through a mixed inbound: the control
/// connection, held open, and a socket talking to the relay.
struct Association {
    _control: TcpStream,
    socket: UdpSocket,
    relay: SocketAddr,
}

impl Association {
    fn open(proxy: SocketAddr) -> Self {
        let mut control = TcpStream::connect(proxy).unwrap();
        control.set_read_timeout(Some(WAIT)).unwrap();
        control.write_all(&[5, 1, 0]).unwrap();
        let mut choice = [0; 2];
        control.read_exact(&mut choice).unwrap();
        control.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        let mut reply = [0; 10];
        control.read_exact(&mut reply).unwrap();
        assert_eq!(&reply[..4], &[5, 0, 0, 1], "UDP ASSOCIATE");
        let port = u16::from_be_bytes([reply[8], reply[9]]);
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Self {
            _control: control,
            socket,
            relay: SocketAddr::new(proxy.ip(), port),
        }
    }

    fn send(&self, to: SocketAddrV4, payload: &[u8]) {
        let mut datagram = vec![0, 0, 0, 1];
        datagram.extend_from_slice(&to.ip().octets());
        datagram.extend_from_slice(&to.port().to_be_bytes());
        datagram.extend_from_slice(payload);
        self.socket.send_to(&datagram, self.relay).unwrap();
    }

    /// The next answer's source and payload.
    fn recv(&self) -> (SocketAddr, Vec<u8>) {
        let mut buf = vec![0; 65_535];
        let n = self.socket.recv(&mut buf).expect("an answer");
        assert_eq!(&buf[..4], &[0, 0, 0, 1], "IPv4 source");
        let from = SocketAddr::from((
            Ipv4Addr::new(buf[4], buf[5], buf[6], buf[7]),
            u16::from_be_bytes([buf[8], buf[9]]),
        ));
        (from, buf[10..n].to_vec())
    }
}

/// UDP through each outbound in `tags` in one association, small and
/// large datagrams alternating between two destinations, each answer from
/// its own source.
fn check_udp_sessions(daemon: &Daemon, tags: &[&str], large: usize) {
    let echoes = [udp_echo(), udp_echo()].map(|a| match a {
        SocketAddr::V4(a) => a,
        SocketAddr::V6(_) => unreachable!("IPv4 echo"),
    });
    for tag in tags {
        let association = Association::open(daemon.listen_addr(&format!("via-{tag}")));
        for size in [1, 1200, large] {
            for (i, echo) in echoes.iter().enumerate() {
                let datagram = pattern(size + i);
                association.send(*echo, &datagram);
                let (from, answer) = association.recv();
                assert_eq!(from, SocketAddr::V4(*echo), "{tag}");
                assert!(answer == datagram, "{tag}: {}-byte datagram", size + i);
            }
        }
        // Several in flight at once.
        for (i, echo) in echoes.iter().cycle().take(8).enumerate() {
            association.send(*echo, &pattern(100 + i));
        }
        let mut sizes: Vec<_> = (0..8).map(|_| association.recv().1.len()).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, (100..108).collect::<Vec<_>>(), "{tag}");
    }
}

/// An HTTPS proxy stand-in on loopback: TLS with a leaf for 127.0.0.1
/// (signed by the returned CA), then one `CONNECT` per connection,
/// answered 200 and relayed when it carries [`USER`] and [`PASSWORD`],
/// 407 otherwise.
fn start_https_proxy(runtime: &tokio::runtime::Runtime) -> (u16, String) {
    let (ca, leaf, key) = naive::pki();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = Arc::new(
        rivulet_tls::ServerConfig::builder(&leaf, &key)
            .alpn(&[b"http/1.1"])
            .build()
            .unwrap(),
    );
    // Basic credentials of USER and PASSWORD.
    const CREDENTIALS: &str = "Proxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n";
    runtime.spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let server = server.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = server.accept(tcp).await else {
                    return;
                };
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if tls.read(&mut byte).await.unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8(head).unwrap();
                if !head.contains(CREDENTIALS) {
                    let _ = tls
                        .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
                        .await;
                    return;
                }
                let target = head.split(' ').nth(1).unwrap().to_owned();
                let Ok(mut upstream) = tokio::net::TcpStream::connect(target).await else {
                    let _ = tls.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                tls.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut tls, &mut upstream).await;
            });
        }
    });
    (port, ca)
}

#[test]
fn own_servers() {
    let (socks_port, http_port) = (free_port(), free_port());
    let servers = vec![
        json!({"type": "socks", "name": "socks-in", "listen": "127.0.0.1",
               "listen_port": socks_port, "users": users()}),
        json!({"type": "http", "name": "http-in", "listen": "127.0.0.1",
               "listen_port": http_port, "users": users()}),
    ];
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (https_port, https_ca) = start_https_proxy(&runtime);
    let (naive_port, ca, seen) = naive::start_proxy(&runtime);
    // Naive reaches its server through the SOCKS5 outbound, which reaches
    // the SOCKS5 inbound of the same daemon.
    let chained = vec![json!({
        "type": "naive", "name": "naive", "server": format!("127.0.0.1:{naive_port}"),
        "tls": {"certificate": ca}, "detour": "socks",
    })];
    let daemon = client_config(
        socks_port,
        http_port,
        Some((https_port, &https_ca)),
        servers,
        chained,
    )
    .start();
    check_outbounds(&daemon);

    let echo = echo_server();
    let mut tunnel = socks5(daemon.listen_addr("via-naive"), echo).unwrap();
    roundtrip(&mut tunnel, b"through naive and socks");
    drop(tunnel);
    // The first Naive tunnel opens a session and waits for the server's
    // answer to the CONNECT.
    let timing = answered_timing(&daemon, "naive");
    for stage in ["connect_ms", "tls_ms", "node_rtt_ms", "site_ms"] {
        assert!(timing[stage].is_number(), "{stage}: {timing}");
    }
    assert!(timing.get("site_estimated").is_none(), "{timing}");
    // Like the official client, Naive ends the whole tunnel when the client
    // half-closes: no answer, but no hang either.
    let mut tunnel = socks5(daemon.listen_addr("via-naive"), eof_reply_server()).unwrap();
    tunnel.write_all(b"half-closed through naive").unwrap();
    tunnel.shutdown(std::net::Shutdown::Write).unwrap();
    let mut answer = Vec::new();
    match tunnel.read_to_end(&mut answer) {
        Ok(_) => assert!(answer.is_empty(), "{answer:?}"),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}"),
    }
    assert!(
        seen.lock().unwrap().contains(&echo.to_string()),
        "{:?}",
        seen.lock().unwrap()
    );
    // While the tunnel is open, the SOCKS5 inbound carries the connection
    // to the Naive server.
    let flows = daemon.json(&["flows", "list", "--via", "direct"]);
    let naive_server = format!("127.0.0.1:{naive_port}");
    assert!(
        flows["flows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| { f["inbound"] == "socks-in" && f["destination"] == naive_server.as_str() }),
        "{flows}"
    );
}

/// How long [`slow_node`] takes to answer each step.
const NEGOTIATING: Duration = Duration::from_millis(250);
const SOCKS_REACHING: Duration = Duration::from_millis(300);
const HTTP_REACHING: Duration = Duration::from_millis(100);

/// A SOCKS5 server with a password that answers every message late. It
/// echoes what follows, or for a tunnel to port 1 is an HTTP proxy that
/// echoes.
fn slow_node() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            std::thread::spawn(move || -> std::io::Result<()> {
                let mut buf = [0; 1024];
                stream.read_exact(&mut buf[..4])?;
                std::thread::sleep(NEGOTIATING);
                stream.write_all(&[5, 2])?;
                stream.read_exact(&mut buf[..3 + USER.len() + PASSWORD.len()])?;
                std::thread::sleep(NEGOTIATING);
                stream.write_all(&[1, 0])?;
                stream.read_exact(&mut buf[..10])?;
                let http = buf[8..10] == [0, 1];
                std::thread::sleep(SOCKS_REACHING);
                stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
                if http {
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        stream.read_exact(&mut buf[..1])?;
                        head.push(buf[0]);
                    }
                    std::thread::sleep(HTTP_REACHING);
                    stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
                }
                let mut reader = stream.try_clone()?;
                std::io::copy(&mut reader, &mut stream)?;
                Ok(())
            });
        }
    });
    port
}

/// The time the node takes to reach the site starts when it is asked to:
/// neither what SOCKS5 negotiates first nor the hop before in a chain
/// counts.
#[test]
fn reaching_the_site_starts_with_the_request() {
    let node = slow_node();
    let daemon = client_config(
        node,
        node,
        None,
        Vec::new(),
        vec![json!({"type": "http", "name": "behind", "server": "127.0.0.1:1", "detour": "socks"})],
    )
    .start();
    for (outbound, reaching) in [("socks", SOCKS_REACHING), ("behind", HTTP_REACHING)] {
        let via = daemon.listen_addr(&format!("via-{outbound}"));
        let mut tunnel = socks5(via, "192.0.2.1:443".parse().unwrap()).unwrap();
        roundtrip(&mut tunnel, b"hello");
        drop(tunnel);
        let site = answered_timing(&daemon, outbound)["site_ms"]
            .as_f64()
            .unwrap();
        let reaching = reaching.as_secs_f64() * 1000.0;
        assert!(
            (reaching - 20.0..reaching + 180.0).contains(&site),
            "{outbound}: {site} ms"
        );
    }
}

#[test]
fn vless_tcp_and_udp() {
    const UUID: &str = "00000000-0000-4000-8000-000000000001";
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let tcp = echo_server();
    let udp = udp_echo();
    let server = runtime.spawn(async move {
        for (command, target) in [(1, tcp), (2, udp)] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 26];
            stream.read_exact(&mut request).await.unwrap();
            assert_eq!(
                &request[..19],
                &[
                    0, 0, 0, 0, 0, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, 1, 0, command
                ]
            );
            assert_eq!(&request[19..21], &target.port().to_be_bytes());
            assert_eq!(&request[21..], &[1, 127, 0, 0, 1]);
            stream.write_all(&[0, 0]).await.unwrap();
            if command == 1 {
                let mut upstream = tokio::net::TcpStream::connect(target).await.unwrap();
                tokio::io::copy_bidirectional(&mut stream, &mut upstream)
                    .await
                    .unwrap();
            } else {
                let upstream = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
                upstream.connect(target).await.unwrap();
                for _ in 0..2 {
                    let size = usize::from(stream.read_u16().await.unwrap());
                    let mut packet = vec![0; size];
                    stream.read_exact(&mut packet).await.unwrap();
                    upstream.send(&packet).await.unwrap();
                    let received = upstream.recv(&mut packet).await.unwrap();
                    stream.write_u16(received as u16).await.unwrap();
                    stream.write_all(&packet[..received]).await.unwrap();
                }
            }
        }
    });
    let daemon = FixtureConfig {
        profile: json!({"nodes":[{
            "type": "vless", "name": "vless", "server": format!("127.0.0.1:{port}"),
            "uuid": UUID, "packet_encoding": "",
        }],"final":"vless"}),
        device: json!({"inbounds":[mixed("via-vless")]}),
    }
    .start();
    let proxy = daemon.listen_addr("via-vless");
    echo_bulk(socks5(proxy, tcp).unwrap(), b"VLESS TCP echo");

    let association = Association::open(proxy);
    let SocketAddr::V4(udp) = udp else {
        unreachable!("IPv4 loopback");
    };
    for payload in [b"VLESS UDP echo".as_slice(), b"second datagram"] {
        association.send(udp, payload);
        let (from, answer) = association.recv();
        assert_eq!(from, SocketAddr::V4(udp));
        assert_eq!(answer, payload);
    }
    runtime.block_on(server).unwrap();
}

#[test]
#[ignore = "needs the pinned Xray fixture and OpenSSL 3.5"]
fn vless_reality_tcp_and_xudp() {
    reality_tcp_and_xudp(None);
}

#[test]
#[ignore = "needs the pinned Xray fixture and OpenSSL 3.5"]
fn vless_reality_vision_tcp_and_xudp() {
    reality_tcp_and_xudp(Some("xtls-rprx-vision"));
}

fn reality_tcp_and_xudp(flow: Option<&str>) {
    let logs = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("../target/agent/reality-e2e");
    std::fs::create_dir_all(&logs).unwrap();
    let dir = tempfile::tempdir_in(logs).unwrap().keep();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = dir.as_path();
    println!("REALITY fixture logs in {}", dir.display());
    let (_target, _xray, addr) = runtime.block_on(async {
        reality_fixture::certificate(dir).await.unwrap();
        let (target, target_addr) = reality_fixture::openssl_target(dir, "X25519MLKEM768:X25519")
            .await
            .unwrap();
        let (xray, addr) = reality_fixture::start_xray(
            &fixtures().join("xray"),
            dir,
            target_addr,
            &json!({}),
            flow,
        )
        .await
        .unwrap();
        (target, xray, addr)
    });
    let daemon = FixtureConfig {profile:json!({"nodes":[{
            "type": "vless", "name": "reality", "server":addr.to_string(),
            "uuid": reality_fixture::VLESS_UUID, "tls": reality_fixture::client_tls(dir), "flow": flow,
        }],"final":"reality"}),device:json!({"inbounds":[mixed("via-reality")]})}.start();
    let proxy = daemon.listen_addr("via-reality");
    let payload = pattern(256 << 10);
    // Xray may wait for its TLS ticket probes before admitting the first
    // connection, especially where the target certificate is untrusted.
    let mut tunnel = socks5_with_timeout(proxy, echo_server(), Duration::from_secs(25))
        .unwrap_or_else(|code| panic!("REALITY SOCKS5 failure {code}: {}", daemon.log()));
    roundtrip(&mut tunnel, &payload);
    check_udp_sessions(
        &daemon,
        &["reality"],
        if flow.is_some() { 7525 } else { 8000 },
    );
}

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

#[test]
#[ignore = "needs the sing-box fixture from `rivulet-conformance fetch`"]
fn sing_box_servers() {
    let dir = tempfile::tempdir().unwrap();
    let (ca, leaf, key) = naive::pki();
    std::fs::write(dir.path().join("leaf.pem"), leaf).unwrap();
    std::fs::write(dir.path().join("key.pem"), key).unwrap();
    let (socks_port, http_port, https_port) = (free_port(), free_port(), free_port());
    let server = |kind: &str, port: u16| {
        json!({"type": kind, "tag": format!("{kind}-{port}"), "listen": "127.0.0.1",
               "listen_port": port, "users": users()})
    };
    let mut https = server("http", https_port);
    https["tls"] = json!({"enabled": true, "certificate_path": "leaf.pem", "key_path": "key.pem"});
    let config = json!({
        "log": {"level": "info"},
        "inbounds": [server("socks", socks_port), server("http", http_port), https],
        "outbounds": [{"type": "direct", "tag": "direct"}],
    });
    std::fs::write(
        dir.path().join("sing-box.json"),
        serde_json::to_vec_pretty(&config).unwrap(),
    )
    .unwrap();
    let log = std::fs::File::create(dir.path().join("sing-box.log")).unwrap();
    let _sing_box = Process(
        Command::new(fixtures().join("sing-box"))
            .args(["run", "-c", "sing-box.json"])
            .current_dir(dir.path())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .stdin(Stdio::null())
            .spawn()
            .expect("sing-box fixture; run `rivulet-conformance fetch`"),
    );
    for port in [socks_port, http_port, https_port] {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        wait_until("sing-box to listen", || {
            std::net::TcpStream::connect(addr).is_ok()
        });
    }
    // UDP over TCP, which sing-box recognizes in its router.
    let uot = |tag: &str, version: u8| {
        json!({"type": "socks", "name": tag, "server": format!("127.0.0.1:{socks_port}"),
               "username": USER, "password": PASSWORD,
               "udp_over_tcp": {"enabled": true, "version": version}})
    };
    let daemon = client_config(
        socks_port,
        http_port,
        Some((https_port, &ca)),
        vec![],
        vec![uot("socks-uot", 2), uot("socks-uot1", 1)],
    )
    .start();
    check_outbounds(&daemon);
    check_udp_sessions(&daemon, &["socks", "socks-uot", "socks-uot1"], 8000);
    // sing-box saw both versions of UDP over TCP, not UDP ASSOCIATE.
    let log = std::fs::read_to_string(dir.path().join("sing-box.log")).unwrap();
    for magic in ["sp.v2.udp-over-tcp.arpa", "sp.udp-over-tcp.arpa"] {
        assert!(log.contains(magic), "{magic}: {log}");
    }
}
