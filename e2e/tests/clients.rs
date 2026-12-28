//! The proxy inbounds used by other people's clients: curl (SOCKS5, HTTP
//! CONNECT and plain HTTP forwarding) and sing-box and Xray (SOCKS5 with UDP
//! ASSOCIATE, HTTP CONNECT), against `socks`, `http` and `mixed`, with and
//! without users. `rivulet-conformance fetch clients` installs the pinned
//! programs.
mod support;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use support::{
    Daemon, FixtureConfig, WAIT, echo_bulk, pattern,
    program::{Program, fixture, free_port},
    wait_until,
};

const USER: &str = "alice";
const PASSWORD: &str = "s3cret pass:word";
const NAME: &str = "origin.test";

/// The client side of every inbound: `(name, SOCKS5, HTTP, needs a user)`.
const INBOUNDS: [(&str, bool, bool, bool); 6] = [
    ("socks", true, false, false),
    ("http", false, true, false),
    ("mixed", true, true, false),
    ("socks-users", true, false, true),
    ("http-users", false, true, true),
    ("mixed-users", true, true, true),
];

/// Every inbound on loopback, direct exits, and `origin.test` fixed to both
/// loopback addresses: only Rivulet can resolve it.
fn daemon() -> Daemon {
    let mut inbounds: Vec<Value> = INBOUNDS
        .iter()
        .map(|&(name, _, _, users)| {
            let mut inbound = json!({"name": name, "type": name.trim_end_matches("-users"),
                "listen": "127.0.0.1", "listen_port": 0});
            if users {
                inbound["users"] = json!([
                    {"username": "bob", "password": "other"},
                    {"username": USER, "password": PASSWORD}
                ]);
            }
            inbound
        })
        .collect();
    inbounds.push(json!({"name": "mixed-v6", "type": "mixed", "listen": "::1", "listen_port": 0}));
    FixtureConfig {
        device: json!({"inbounds": inbounds}),
        profile: json!({
            "nodes": [{"name": "out", "type": "direct"}],
            "dns": {"hosts": {NAME: ["127.0.0.1", "::1"]}},
            "rules": [{"port": [1], "to": "block"}],
            "final": "out"
        }),
    }
    .start()
}

/// A TCP listener on one port of both loopback addresses.
fn both_loopbacks() -> [TcpListener; 2] {
    loop {
        let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = v4.local_addr().unwrap().port();
        if let Ok(v6) = TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
            return [v4, v6];
        }
    }
}

/// Request heads the origin received, one list per connection.
type Heads = Arc<Mutex<Vec<Vec<String>>>>;

/// An HTTP/1.1 origin that keeps connections open. It answers with the
/// method, the address family it was reached on and the body it received.
fn origin() -> (u16, Heads) {
    let heads = Heads::default();
    let listeners = both_loopbacks();
    let port = listeners[0].local_addr().unwrap().port();
    for listener in listeners {
        let heads = heads.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let heads = heads.clone();
                thread::spawn(move || serve_http(stream, &heads));
            }
        });
    }
    (port, heads)
}

fn line(stream: &mut impl Read) -> Option<String> {
    let mut line = Vec::new();
    let mut byte = [0];
    while !line.ends_with(b"\r\n") {
        stream.read_exact(&mut byte).ok()?;
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    Some(String::from_utf8(line).unwrap())
}

fn serve_http(stream: TcpStream, heads: &Heads) -> Option<()> {
    let family = if stream.local_addr().ok()?.is_ipv6() {
        "v6"
    } else {
        "v4"
    };
    let mut write = stream.try_clone().ok()?;
    let mut read = std::io::BufReader::new(stream);
    let connection = {
        let mut heads = heads.lock().unwrap();
        heads.push(Vec::new());
        heads.len() - 1
    };
    loop {
        let mut head = vec![line(&mut read)?];
        while !head.last()?.is_empty() {
            head.push(line(&mut read)?);
        }
        let field = |name: &str| {
            head.iter()
                .filter_map(|l| l.split_once(": "))
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.to_owned())
        };
        if field("expect").is_some() {
            write.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok()?;
        }
        let mut body = Vec::new();
        if field("transfer-encoding").as_deref() == Some("chunked") {
            loop {
                let size = usize::from_str_radix(&line(&mut read)?, 16).unwrap();
                let start = body.len();
                body.resize(start + size, 0);
                read.read_exact(&mut body[start..]).ok()?;
                line(&mut read)?;
                if size == 0 {
                    break;
                }
            }
        } else if let Some(n) = field("content-length") {
            body.resize(n.parse().unwrap(), 0);
            read.read_exact(&mut body).ok()?;
        }
        let method = head[0].split(' ').next()?.to_owned();
        let old = head[0].ends_with("HTTP/1.0");
        let close = old || field("connection").as_deref() == Some("close");
        heads.lock().unwrap()[connection].push(head.join("\n"));
        let mut answer = format!("{method} {family} ").into_bytes();
        answer.extend_from_slice(&body);
        write!(
            write,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{}\r\n",
            answer.len(),
            if close { "Connection: close\r\n" } else { "" }
        )
        .ok()?;
        if method != "HEAD" {
            write.write_all(&answer).ok()?;
        }
        if close {
            return None;
        }
    }
}

/// What curl printed, its exit code and the status of the last response.
struct Curl {
    body: Vec<u8>,
    exit: i32,
    /// `<response status> <CONNECT status>`.
    codes: String,
    stderr: String,
}

fn curl(args: &[&str]) -> Curl {
    let out = Command::new(fixture("curl"))
        // The caller's environment and ~/.curlrc may name proxies.
        .env_clear()
        .args(["-q", "-sS", "--max-time", "10", "--noproxy", ""])
        .args(["-w", "%{stderr}\n%{http_code} %{http_connect}"])
        .args(args)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    Curl {
        body: out.stdout,
        exit: out.status.code().expect("curl exits by itself"),
        codes: stderr.lines().last().unwrap_or_default().to_owned(),
        stderr,
    }
}

/// curl options selecting `inbound` through `scheme`.
fn proxy(daemon: &Daemon, inbound: &str, scheme: &str) -> Vec<String> {
    vec![
        "--proxy".into(),
        format!("{scheme}://{}", daemon.listen_addr(inbound)),
    ]
}

fn with<'a>(base: &'a [String], more: &[&'a str]) -> Vec<&'a str> {
    base.iter()
        .map(String::as_str)
        .chain(more.iter().copied())
        .collect()
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn curl_reaches_every_target_through_every_inbound() {
    let (port, heads) = origin();
    let daemon = daemon();
    let user = format!("{USER}:{PASSWORD}");
    let upload = pattern(300_000);
    let file = daemon.path("upload");
    fs::write(&file, &upload).unwrap();
    let file = format!("@{}", file.display());
    let mut combinations = 0;
    for (inbound, socks, http, users) in INBOUNDS {
        // (proxy scheme, extra options): remote and local resolution over
        // SOCKS5; forwarding and CONNECT, from HTTP/1.1 and 1.0 clients.
        let mut ways: Vec<(&str, &[&str])> = vec![];
        if socks {
            ways.extend([("socks5h", &[][..]), ("socks5", &[][..])]);
        }
        if http {
            ways.extend([
                ("http", &[][..]),
                ("http", &["--http1.0"][..]),
                ("http", &["--proxytunnel"][..]),
            ]);
        }
        for (scheme, extra) in ways {
            for (host, family) in [("127.0.0.1", "v4"), ("[::1]", "v6"), (NAME, "v4")] {
                let what = format!("{scheme} {extra:?} to {host} through {inbound}");
                let mut base = proxy(&daemon, inbound, scheme);
                if users {
                    base.extend(["--proxy-user".into(), user.clone()]);
                }
                base.extend(extra.iter().map(|s| s.to_string()));
                if scheme == "socks5" {
                    // Resolved by curl, so the inbound is given an address.
                    base.extend(["--resolve".into(), format!("{NAME}:{port}:127.0.0.1")]);
                }
                let url = format!("http://{host}:{port}/path?q=1");
                let got = curl(&with(&base, &[&url]));
                let text = String::from_utf8_lossy(&got.body).into_owned();
                assert_eq!(
                    (got.exit, text),
                    (0, format!("GET {family} ")),
                    "{what}: {}",
                    got.stderr
                );
                // The target must not see the proxy's credentials or the
                // form of request meant for the proxy.
                let head = heads
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .last()
                    .unwrap()
                    .clone();
                assert!(head.starts_with("GET /path?q=1 HTTP/1."), "{what}: {head}");
                assert!(
                    head.contains(&format!("\nHost: {host}:{port}\n")),
                    "{what}: {head}"
                );
                assert!(!head.to_lowercase().contains("proxy-"), "{what}: {head}");

                let mut expected = format!("POST {family} ").into_bytes();
                expected.extend_from_slice(&upload);
                let mut bodies = vec![vec!["-H", "Expect: 100-continue"]];
                if !extra.contains(&"--http1.0") {
                    bodies.push(vec!["-H", "Transfer-Encoding: chunked"]);
                }
                for options in bodies {
                    let mut args = with(&base, &["--data-binary", &file, &url]);
                    args.extend(options);
                    let got = curl(&args);
                    assert!(
                        got.exit == 0 && got.body == expected,
                        "upload, {what}: {}",
                        got.stderr
                    );
                }
                combinations += 1;
            }
        }
    }
    println!("{combinations} combinations of inbound, scheme and target");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn curl_reuses_a_connection_and_reaches_an_ipv6_listener() {
    let (port, heads) = origin();
    let daemon = daemon();
    let url = format!("http://{NAME}:{port}/[1-5]");
    for (scheme, extra) in [
        ("http", None),
        ("http", Some("--proxytunnel")),
        ("socks5h", None),
    ] {
        heads.lock().unwrap().clear();
        let base = proxy(&daemon, "mixed", scheme);
        let mut args = with(&base, &["-w", "", &url]);
        args.extend(extra);
        let got = curl(&args);
        assert_eq!(got.exit, 0, "{scheme}: {}", got.stderr);
        assert_eq!(got.body, b"GET v4 ".repeat(5), "{scheme}");
        let counts: Vec<usize> = heads.lock().unwrap().iter().map(Vec::len).collect();
        assert_eq!(counts, [5], "{scheme} {extra:?}: requests per connection");
    }
    // HEAD has a length but no body; the next request follows it.
    let base = proxy(&daemon, "http", "http");
    let url = format!("http://{NAME}:{port}/");
    let got = curl(&with(&base, &["--head", &url, &url]));
    assert_eq!(got.exit, 0, "{}", got.stderr);

    for scheme in ["http", "socks5h"] {
        let base = proxy(&daemon, "mixed-v6", scheme);
        let got = curl(&with(&base, &[&url]));
        assert_eq!(
            (got.exit, got.body),
            (0, b"GET v4 ".to_vec()),
            "{scheme}: {}",
            got.stderr
        );
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn curl_is_told_why_it_was_refused() {
    let (port, heads) = origin();
    let daemon = daemon();
    let url = format!("http://127.0.0.1:{port}/");
    // CURLE_PROXY: a refusal by a SOCKS5 proxy.
    const PROXY: i32 = 97;
    let wrong_password = format!("{USER}:wrong");
    let wrong_user = format!("nobody:{PASSWORD}");
    for credentials in [None, Some(&wrong_password), Some(&wrong_user)] {
        let options: Vec<&str> = credentials
            .iter()
            .flat_map(|c| ["--proxy-user", c.as_str()])
            .collect();
        for inbound in ["socks-users", "mixed-users"] {
            let base = proxy(&daemon, inbound, "socks5h");
            let mut args = with(&base, &options);
            args.push(&url);
            assert_eq!(curl(&args).exit, PROXY, "{inbound} {credentials:?}");
        }
        for inbound in ["http-users", "mixed-users"] {
            let base = proxy(&daemon, inbound, "http");
            let mut args = with(&base, &options);
            args.push(&url);
            let got = curl(&args);
            assert_eq!(
                (got.exit, got.codes.as_str()),
                (0, "407 000"),
                "{inbound} {credentials:?}"
            );
            args.push("--proxytunnel");
            let got = curl(&args);
            assert!(
                got.exit != 0 && got.codes == "000 407",
                "{inbound} {credentials:?}: {}",
                got.stderr
            );
        }
    }
    assert!(
        heads.lock().unwrap().is_empty(),
        "a refused request arrived"
    );

    // A client that waits for the challenge before it sends credentials.
    let user = format!("{USER}:{PASSWORD}");
    for extra in [&[][..], &["--proxytunnel"][..]] {
        let base = proxy(&daemon, "mixed-users", "http");
        let mut args = with(&base, &["--proxy-anyauth", "--proxy-user", &user, &url]);
        args.extend(extra);
        let got = curl(&args);
        assert!(
            got.exit == 0 && got.body.ends_with(b"GET v4 "),
            "{extra:?}: {}",
            got.stderr
        );
    }
    // Credentials for an inbound without users are ignored, as curl offers
    // both SOCKS5 methods.
    for (inbound, scheme) in [("mixed", "socks5h"), ("mixed", "http")] {
        let base = proxy(&daemon, inbound, scheme);
        let got = curl(&with(&base, &["--proxy-user", &user, &url]));
        assert_eq!(got.exit, 0, "{scheme}: {}", got.stderr);
    }

    // A closed port and a rule's rejection.
    let closed = format!("http://127.0.0.1:{}/", free_port());
    for (url, http, reason) in [
        (closed.as_str(), "502", "(5)"),
        ("http://127.0.0.1:1/", "403", "(2)"),
    ] {
        let base = proxy(&daemon, "mixed", "http");
        assert_eq!(
            curl(&with(&base, &[url])).codes,
            format!("{http} 000"),
            "{url}"
        );
        let got = curl(&with(&base, &["--proxytunnel", url]));
        assert!(
            got.exit != 0 && got.codes == format!("000 {http}"),
            "{url}: {}",
            got.stderr
        );
        let base = proxy(&daemon, "mixed", "socks5h");
        let got = curl(&with(&base, &[url]));
        assert!(
            got.exit == PROXY && got.stderr.contains(reason),
            "{url}: {}",
            got.stderr
        );
    }

    // SOCKS4 is not served: refused at once, not left hanging.
    for inbound in ["socks", "mixed"] {
        let base = proxy(&daemon, inbound, "socks4");
        let start = Instant::now();
        assert_ne!(curl(&with(&base, &[&url])).exit, 0, "{inbound}");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{inbound}: SOCKS4 hung"
        );
    }
}

/// One way through another proxy program: it listens on `listen` and sends
/// everything it gets there to `target` through a proxy outbound of its own.
struct Path {
    listen: SocketAddr,
    /// `socks` or `http`.
    outbound: &'static str,
    inbound: &'static str,
    server: SocketAddr,
    credentials: Option<(&'static str, &'static str)>,
    udp: bool,
    target: (&'static str, u16),
}

fn sing_box(paths: &[Path]) -> Value {
    let mut inbounds = vec![];
    let mut outbounds = vec![];
    let mut rules = vec![];
    for (i, path) in paths.iter().enumerate() {
        let (entry, exit) = (format!("in-{i}"), format!("out-{i}"));
        inbounds.push(json!({
            "type": "direct", "tag": entry, "network": if path.udp { "udp" } else { "tcp" },
            "listen": path.listen.ip(), "listen_port": path.listen.port(),
            "override_address": path.target.0, "override_port": path.target.1
        }));
        let mut outbound = json!({"type": path.outbound, "tag": exit,
            "server": path.server.ip(), "server_port": path.server.port()});
        if let Some((user, password)) = path.credentials {
            outbound["username"] = json!(user);
            outbound["password"] = json!(password);
        }
        outbounds.push(outbound);
        rules.push(json!({"inbound": entry, "outbound": exit}));
    }
    json!({"log": {"level": "debug"}, "inbounds": inbounds, "outbounds": outbounds,
           "route": {"rules": rules}})
}

fn xray(paths: &[Path]) -> Value {
    let mut inbounds = vec![];
    let mut outbounds = vec![];
    let mut rules = vec![];
    for (i, path) in paths.iter().enumerate() {
        let (entry, exit) = (format!("in-{i}"), format!("out-{i}"));
        inbounds.push(json!({
            "protocol": "dokodemo-door", "tag": entry,
            "listen": path.listen.ip(), "port": path.listen.port(),
            "settings": {"address": path.target.0, "port": path.target.1,
                         "network": if path.udp { "udp" } else { "tcp" }}
        }));
        let mut server = json!({"address": path.server.ip(), "port": path.server.port()});
        if let Some((user, pass)) = path.credentials {
            server["users"] = json!([{"user": user, "pass": pass}]);
        }
        outbounds.push(json!({"protocol": path.outbound, "tag": exit,
            "settings": {"servers": [server]}}));
        rules.push(json!({"type": "field", "inboundTag": [entry], "outboundTag": exit}));
    }
    json!({"log": {"loglevel": "debug"}, "inbounds": inbounds, "outbounds": outbounds,
           "routing": {"rules": rules}})
}

/// Echo servers on one port of both loopback addresses, and the sources the
/// UDP one saw.
fn echo_both(udp: bool) -> (u16, Arc<Mutex<HashSet<SocketAddr>>>) {
    let sources = Arc::new(Mutex::new(HashSet::new()));
    if !udp {
        let listeners = both_loopbacks();
        let port = listeners[0].local_addr().unwrap().port();
        for listener in listeners {
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    thread::spawn(move || {
                        let mut write = stream.try_clone().unwrap();
                        let _ = std::io::copy(&mut { stream }, &mut write);
                        let _ = write.shutdown(std::net::Shutdown::Write);
                    });
                }
            });
        }
        return (port, sources);
    }
    let sockets = loop {
        let v4 = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = v4.local_addr().unwrap().port();
        if let Ok(v6) = UdpSocket::bind((Ipv6Addr::LOCALHOST, port)) {
            break [v4, v6];
        }
    };
    let port = sockets[0].local_addr().unwrap().port();
    for socket in sockets {
        let sources = sources.clone();
        thread::spawn(move || {
            let mut buf = [0; 65_535];
            while let Ok((n, peer)) = socket.recv_from(&mut buf) {
                sources.lock().unwrap().insert(peer);
                let _ = socket.send_to(&buf[..n], peer);
            }
        });
    }
    (port, sources)
}

/// Runs `program` as a client of every inbound and checks each path.
fn relays_through_every_inbound(program: &str, config: fn(&[Path]) -> Value) {
    let (tcp, _) = echo_both(false);
    let (udp, sources) = echo_both(true);
    let daemon = daemon();
    let mut paths = vec![];
    let mut wrong = vec![];
    for (inbound, socks, http, users) in INBOUNDS {
        let server = daemon.listen_addr(inbound);
        let kinds = [
            ("socks", socks, false),
            ("http", http, false),
            ("socks", socks, true),
        ];
        for (outbound, _, is_udp) in kinds.into_iter().filter(|(_, served, _)| *served) {
            let path = |credentials, host| Path {
                listen: (Ipv4Addr::LOCALHOST, free_port()).into(),
                outbound,
                inbound,
                server,
                credentials,
                udp: is_udp,
                target: (host, if is_udp { udp } else { tcp }),
            };
            for host in ["127.0.0.1", "::1", NAME] {
                paths.push(path(users.then_some((USER, PASSWORD)), host));
            }
            if users {
                wrong.push(path(Some((USER, "wrong")), "127.0.0.1"));
                wrong.push(path(None, "127.0.0.1"));
            }
        }
    }
    let good = paths.len();
    paths.extend(wrong);
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("config.json"), config(&paths).to_string()).unwrap();
    let client = Program::start(
        Command::new(fixture(program))
            .args(["run", "-c", "config.json"])
            .current_dir(dir.path()),
        &dir.path().join("log"),
    );
    // The TCP listeners come up together with the UDP ones.
    for path in paths.iter().filter(|p| !p.udp) {
        let deadline = Instant::now() + WAIT;
        while TcpStream::connect(path.listen).is_err() {
            assert!(
                Instant::now() < deadline,
                "{program} does not listen on {}\n{}",
                path.listen,
                client.log()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
    let payload = pattern(300_000);
    for (i, path) in paths.iter().enumerate() {
        let what = format!(
            "{program} {} udp={} to {} through {} as {:?}",
            path.outbound, path.udp, path.target.0, path.inbound, path.credentials
        );
        if path.udp {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            socket.connect(path.listen).unwrap();
            let refused = i >= good;
            socket
                .set_read_timeout(Some(if refused {
                    Duration::from_millis(700)
                } else {
                    WAIT
                }))
                .unwrap();
            let before = sources.lock().unwrap().len();
            let mut buf = [0; 65_535];
            for size in [1, 512, 1200, 1472, 8000] {
                socket.send(&payload[..size]).unwrap();
                match socket.recv(&mut buf) {
                    Ok(n) if !refused => assert!(buf[..n] == payload[..size], "{what}: {size}"),
                    Err(_) if refused => break,
                    other => panic!("{what}, {size} bytes: {other:?}\n{}", client.log()),
                }
            }
            // One association keeps one source port at the target.
            let new = sources.lock().unwrap().len() - before;
            assert_eq!(new, usize::from(!refused), "{what}");
            continue;
        }
        let mut stream = match TcpStream::connect(path.listen) {
            // The client refuses with a reset, which may come before the
            // system told of the connection.
            Err(e) if i >= good && e.kind() == ErrorKind::ConnectionReset => continue,
            stream => stream.unwrap(),
        };
        stream.set_read_timeout(Some(WAIT)).unwrap();
        if i < good {
            // Xray does not pass a half-close on and ends the connection two
            // seconds after it, so the exchange ends without one there.
            if program == "xray" {
                let mut write = stream.try_clone().unwrap();
                let sent = payload.clone();
                let writer = thread::spawn(move || write.write_all(&sent).unwrap());
                let mut echoed = vec![0; payload.len()];
                stream.read_exact(&mut echoed).unwrap();
                writer.join().unwrap();
                assert!(echoed == payload, "{what}");
            } else {
                echo_bulk(stream, &payload);
            }
        } else {
            // Xray keeps the client waiting while it tries again.
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let _ = stream.write_all(b"must not arrive");
            let mut answer = Vec::new();
            let _ = stream.read_to_end(&mut answer);
            assert!(answer.is_empty(), "{what}: {answer:?}");
        }
    }
    // Names reached Rivulet unresolved, and users under their names.
    let flows = daemon.json(&["flows", "closed", "--limit", "500"]);
    let named = flows["flows"].as_array().unwrap().iter();
    let named = named.filter(|f| f.to_string().contains(NAME)).count();
    assert!(named > 0, "{flows}");
    println!(
        "{program}: {good} paths relayed, {} refused",
        paths.len() - good
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn sing_box_relays_tcp_and_udp_through_every_inbound() {
    relays_through_every_inbound("sing-box", sing_box);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn xray_relays_tcp_and_udp_through_every_inbound() {
    relays_through_every_inbound("xray", xray);
}

/// The UDP relay's address is one the client can reach: the family and
/// address it connected to, also for a listener on IPv6.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn sing_box_associates_through_an_ipv6_listener() {
    let (udp, _) = echo_both(true);
    let daemon = daemon();
    let server = daemon.listen_addr("mixed-v6");
    assert_eq!(server.ip(), IpAddr::V6(Ipv6Addr::LOCALHOST));
    let path = Path {
        listen: (Ipv4Addr::LOCALHOST, free_port()).into(),
        outbound: "socks",
        inbound: "mixed-v6",
        server,
        credentials: None,
        udp: true,
        target: ("127.0.0.1", udp),
    };
    let listen = path.listen;
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("config.json"),
        sing_box(&[path]).to_string(),
    )
    .unwrap();
    let client = Program::start(
        Command::new(fixture("sing-box"))
            .args(["run", "-c", "config.json"])
            .current_dir(dir.path()),
        &dir.path().join("log"),
    );
    wait_until("sing-box to start", || {
        client.log().contains("sing-box started")
    });
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    socket.connect(listen).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    socket.send(b"over IPv6").unwrap();
    let mut buf = [0; 64];
    let n = socket
        .recv(&mut buf)
        .unwrap_or_else(|e| panic!("{e}\n{}", client.log()));
    assert_eq!(&buf[..n], b"over IPv6");
}
