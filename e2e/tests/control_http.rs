//! The control section: the HTTP port with accounts and the WebSocket
//! transport, local socket users, and their hot reload.
mod support;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    process::Stdio,
    time::Duration,
};
use support::*;
use tungstenite::{Message, WebSocket, client::IntoClientRequest, http::HeaderValue};

/// A cheap hash: the daemon is a debug build in these tests.
fn hash(password: &str) -> String {
    rivulet_control::hash_password_with(password, 8, 1, 1).unwrap()
}

fn with_control(control: Value) -> FixtureConfig {
    let mut device = standard_device();
    device["control"] = control;
    FixtureConfig {
        profile: standard_profile(json!([])),
        device,
    }
}

fn accounts() -> Value {
    json!([
        {"username": "admin", "password_hash": hash("admin-pw"), "level": "destructive"},
        {"username": "phone", "password_hash": hash("phone-pw"), "level": "read_only"},
        {"username": "tester", "password_hash": hash("tester-pw"), "level": "test_traffic"},
    ])
}

/// The HTTP port's address from the `n`th "listening" log line.
fn http_addr(daemon: &Daemon, n: usize) -> SocketAddr {
    let mut found = None;
    wait_until("the control HTTP port", || {
        found = daemon
            .log()
            .lines()
            .filter(|l| l.contains("control HTTP port listening"))
            .nth(n)
            .map(|l| {
                l.split("address=")
                    .nth(1)
                    .unwrap()
                    .split(' ')
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap()
            });
        found.is_some()
    });
    found.unwrap()
}

/// One HTTP/1.1 exchange; returns the status, the head and the body.
fn exchange(mut stream: impl Read + Write, request: &str) -> (u16, String, String) {
    stream.write_all(request.as_bytes()).unwrap();
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        head.push_str(&line);
        if line == "\r\n" {
            break;
        }
    }
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let length = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (status, head, String::from_utf8(body).unwrap())
}

fn login_request(addr: SocketAddr, user: &str, password: &str) -> String {
    let body = json!({"username": user, "password": password}).to_string();
    format!(
        "POST /api/login HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn try_login(addr: SocketAddr, user: &str, password: &str) -> (u16, Option<String>) {
    let (status, head, _) = exchange(
        TcpStream::connect(addr).unwrap(),
        &login_request(addr, user, password),
    );
    let cookie = head
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: rivulet_session="))
        .map(|v| v.split(';').next().unwrap().to_owned());
    (status, cookie)
}

fn login(addr: SocketAddr, user: &str, password: &str) -> String {
    let (status, cookie) = try_login(addr, user, password);
    assert_eq!(status, 200);
    cookie.unwrap()
}

fn websocket(addr: SocketAddr, cookie: &str) -> WebSocket<TcpStream> {
    let mut request = format!("ws://{addr}/api/control")
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert(
        "cookie",
        HeaderValue::from_str(&format!("rivulet_session={cookie}")).unwrap(),
    );
    headers.insert(
        "origin",
        HeaderValue::from_str(&format!("http://{addr}")).unwrap(),
    );
    let stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    tungstenite::client(request, stream).unwrap().0
}

fn call(ws: &mut WebSocket<TcpStream>, request: Value) -> Value {
    ws.send(Message::text(request.to_string())).unwrap();
    loop {
        match ws.read().unwrap() {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn websocket_runs_the_control_protocol_as_the_account() {
    let accounts = accounts();
    let daemon = with_control(json!({
        "http": {"listen_port": 0},
        "accounts": accounts,
    }))
    .start();
    let addr = http_addr(&daemon, 0);
    assert!(
        addr.ip().is_loopback(),
        "listens on this machine by default"
    );

    // The panel, or without the panel feature a page saying so.
    let (status, _, body) = exchange(
        TcpStream::connect(addr).unwrap(),
        &format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    if daemon.log().contains("panel=true") {
        assert_eq!(status, 200);
        assert!(body.contains("<html"), "{body}");
    } else {
        assert_eq!(status, 404);
        assert!(
            body.contains("without the <code>panel</code> feature"),
            "{body}"
        );
    }

    assert_eq!(try_login(addr, "admin", "wrong").0, 401);
    let admin = login(addr, "admin", "admin-pw");
    let mut ws = websocket(addr, &admin);

    // The same answer as the local socket.
    let info = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":1,"method":"daemon.info"}),
    );
    assert_eq!(info["result"], daemon.json(&["status"]));

    // Changes are recorded under the account's name. The configuration must
    // differ: a generation equal to the one before folds into it and keeps
    // the earlier source.
    let base = daemon.generation();
    let mut changed: Value =
        serde_json::from_str(&fs::read_to_string(daemon.config_file()).unwrap()).unwrap();
    changed["final"] = json!("b");
    let config = changed.to_string();
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":2,"method":"config.apply","params":{
            "base_generation": base, "input": {"config": config}, "actor": "someone else"}}),
    );
    assert_eq!(reply["result"]["generation"], base + 1, "{reply}");
    let history = daemon.json(&["config", "history"]);
    let last = history.as_array().unwrap().last().unwrap();
    assert_eq!(last["actor"], "admin", "{last}");

    // Events arrive on the WebSocket.
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":3,"method":"events.subscribe","params":{"kinds":["selector_changed"]}}),
    );
    assert_eq!(reply["result"], json!({}));
    daemon.ok(&["groups", "select", "proxy", "b"]);
    let Message::Text(text) = ws.read().unwrap() else {
        panic!("expected a notification")
    };
    let note: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(note["params"]["event"]["data"]["member"], "b", "{note}");

    // Account-scoped device reads hide hashes; shared history never contains them.
    let view = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":4,"method":"device.get"}),
    );
    assert_eq!(
        view["result"]["settings"]["control"]["accounts"][0]["password_hash"],
        "(redacted)"
    );
    for history in [
        call(
            &mut ws,
            json!({"jsonrpc":"2.0","id":5,"method":"config.history"}),
        ),
        daemon.json(&["config", "history"]),
    ] {
        assert!(!history.to_string().contains("$argon2id$"));
    }
    let before = daemon.generation();
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":6,"method":"device.set",
        "params":{"base_generation":before, "changes":{"control":null}}}),
    );
    assert_eq!(reply["error"]["code"], -32007, "{reply}");
    let mut current: Value = serde_json::from_str(&config).unwrap();
    current["final"] = json!("a");
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":7,"method":"config.apply",
        "params":{"base_generation":before, "input":{"config":current.to_string()}}}),
    );
    assert!(reply["result"]["generation"].is_u64(), "{reply}");
    // Rolling back a shared generation preserves the current local settings.
    let local = daemon.rpc("device.get", json!({}))["settings"].clone();
    daemon.ok(&["config", "rollback", &before.to_string(), "--actor", "me"]);
    assert_eq!(daemon.rpc("device.get", json!({}))["settings"], local);
    let history = daemon.json(&["config", "history"]);
    assert_eq!(history.as_array().unwrap().last().unwrap()["actor"], "me");

    // A read-only account cannot change anything.
    let phone = login(addr, "phone", "phone-pw");
    let mut ws = websocket(addr, &phone);
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":1,"method":"selector.select","params":{"group":"proxy","member":"a"}}),
    );
    assert_eq!(reply["error"]["code"], -32007, "{reply}");
    let patch = r#"[{"op":"set_rule_block","section":"rules","first":0,"above":"a"}]"#;
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":2,"method":"config.write","params":{"patch":patch}}),
    );
    assert_eq!(reply["error"]["code"], -32007, "{reply}");
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":2,"method":"state.get"}),
    );
    assert!(reply["result"].is_object(), "{reply}");
}

#[test]
fn listener_switches_survive_restart_and_reuse_both_ports() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let http = TcpListener::bind("127.0.0.1:0").unwrap();
    let local = proxy.local_addr().unwrap();
    let panel = http.local_addr().unwrap();
    let settings = |enabled| {
        json!({
            "proxy":{"enabled":enabled,"name":"local","port":local.port()},
            "control":{"http":{"enabled":enabled,"listen":"127.0.0.1","listen_port":panel.port(),"session_ttl":"2h"}}
        })
    };
    let mut daemon = Daemon::start(&json!({"final":"direct"}));
    drop((proxy, http));
    let open = |daemon: &Daemon| {
        daemon.set_device(settings(true));
        assert_eq!(daemon.listen_addr("local"), local);
        wait_until("both listeners", || {
            [local, panel]
                .iter()
                .all(|addr| daemon.owns_tcp_listener(*addr))
        });
    };
    let closed = |daemon: &Daemon| {
        assert_eq!(
            daemon.json(&["device", "show"])["settings"],
            settings(false)
        );
        assert_eq!(daemon.json(&["status"])["listeners"], json!([]));
        let facts = daemon.rpc("config.facts", json!({}));
        for fact in facts["facts"].as_array().unwrap() {
            let key = fact["key"].as_str().unwrap();
            assert!(
                !key.starts_with("device.proxy.") && !key.starts_with("device.control.http."),
                "{fact}"
            );
        }
        wait_until("both ports released", || {
            [local, panel]
                .iter()
                .all(|addr| !daemon.owns_tcp_listener(*addr))
        });
    };
    open(&daemon);
    daemon.set_device(settings(false));
    closed(&daemon);
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    let mut restarted = Daemon::spawn_in(dir, r#"{"final":"direct"}"#, &[]);
    restarted.wait_ready();
    closed(&restarted);
    open(&restarted);
}

#[test]
fn accounts_and_listen_address_reload() {
    let daemon = with_control(json!({
        "http": {"listen": "127.0.0.1", "listen_port": 0},
        "accounts": accounts(),
    }))
    .start();
    let old = http_addr(&daemon, 0);
    assert!(old.is_ipv4());
    let phone = login(old, "phone", "phone-pw");
    let mut ws = websocket(old, &phone);
    assert!(
        call(
            &mut ws,
            json!({"jsonrpc":"2.0","id":1,"method":"state.get"})
        )["result"]
            .is_object()
    );

    // Move between loopback addresses so both ports are allocated at bind time.
    let only_admin = json!([accounts()[0].clone()]);
    daemon.set_device(json!({"control":{
        "http": {"listen": "::1", "listen_port": 0},
        "accounts": only_admin,
    }}));
    let new = http_addr(&daemon, 1);
    assert!(new.is_ipv6());
    wait_until("the old port to close", || TcpStream::connect(old).is_err());
    assert_eq!(try_login(new, "phone", "phone-pw").0, 401);
    login(new, "admin", "admin-pw");
    // The removed account's connection was closed with the old port.
    assert!(!matches!(ws.read(), Ok(Message::Text(_))));

    // A port that cannot be opened is a warning; the current one stays.
    let busy = TcpListener::bind("[::1]:0").unwrap();
    daemon.set_device(json!({"control":{
        "http": {"listen": "::1", "listen_port": busy.local_addr().unwrap().port()},
        "accounts": accounts(),
    }}));
    wait_until("the warning", || daemon.log().contains("cannot listen on"));
    // Accounts still changed: the phone can log in again on the old port.
    login(new, "phone", "phone-pw");

    // Removing the section closes the port.
    daemon.set_device(json!({"control":null}));
    wait_until("the port to close", || TcpStream::connect(new).is_err());
}

#[test]
fn local_users_open_the_socket() {
    let me = rustix::process::geteuid().as_raw();
    let daemon = start_listening(&standard_profile(json!([])));
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let socket = daemon.socket();
    let dir = socket.parent().unwrap().to_path_buf();
    assert_eq!(mode(&socket), 0o600);
    let dir_before = mode(&dir);

    // Another user (root, by name) opens the socket to the peer check.
    daemon.set_device(json!({"control":{"unix_users": ["root", me]}}));
    // The socket and its directory change one after the other.
    wait_until("socket opened", || {
        mode(&socket) == 0o666 && mode(&dir) & 0o011 == 0o011
    });
    daemon.ok(&["status"]);

    // Only the daemon's own user again: private again.
    daemon.set_device(json!({"control":{"unix_users": [me]}}));
    wait_until("socket private", || {
        mode(&socket) == 0o600 && mode(&dir) == dir_before
    });

    // An unknown user name is a warning, not a failure.
    daemon.set_device(json!({"control":{"unix_users": ["rivulet-no-such-user"]}}));
    wait_until("the warning", || {
        daemon.log().contains("rivulet-no-such-user")
    });
}

#[test]
fn the_console_user_opens_the_socket() {
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    // The console user may be anyone, so the socket is left to the peer check.
    let daemon = Daemon::start_with(&standard_profile(json!([])), &["--allow-console-user"]);
    let socket = daemon.socket();
    assert_eq!(mode(&socket), 0o666);
    assert_eq!(mode(socket.parent().unwrap()) & 0o011, 0o011);
    daemon.ok(&["status"]);

    // The supervisor hands the option to the kernel it starts.
    let mut supervised = Daemon::spawn_supervisor(
        &standard_profile(json!([])).to_string(),
        &["--allow-console-user"],
    );
    supervised.wait_ready();
    assert_eq!(mode(&supervised.socket()), 0o666);
    let pid = supervised.rpc("daemon.info", json!({}))["pid"]
        .as_i64()
        .unwrap() as i32;
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    supervised.signal(Signal::TERM);
    assert!(supervised.wait_exit(WAIT).success());
    wait_until("the supervisor's kernel to exit", || {
        rustix::process::test_kill_process(pid).is_err()
    });
}

#[test]
fn passwd_hashes_for_the_config() {
    let daemon = start_listening(&standard_profile(json!([])));
    let mut child = daemon
        .command()
        .arg("passwd")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"s3cret\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let hash = String::from_utf8(out.stdout).unwrap();
    let hash = hash.trim();
    assert!(
        hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{hash}"
    );

    daemon.set_device(json!({"control":{
        "http": {"listen_port": 0},
        "accounts": [{"username": "me", "password_hash": hash, "level": "read_only"}],
    }}));
    let addr = http_addr(&daemon, 0);
    login(addr, "me", "s3cret");

    // An empty password is refused.
    let out = daemon
        .command()
        .arg("passwd")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn invalid_sections_and_busy_ports_fail_at_startup() {
    let daemon = start_listening(&standard_profile(json!([])));
    let bad = daemon.write_file(
        "bad.jsonc",
        &json!({"control":{
        "http":{"listen_port":0,"unknown":1},
        "accounts":[{"username":"x","password_hash":"plain","level":"root"}]}}),
    );
    let out = daemon.cli(&["device", "set", bad.to_str().unwrap()]);
    assert!(!out.status.success());
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    for needle in [
        "/control/http/unknown",
        "/control/accounts/0/password_hash",
        "rivulet passwd",
    ] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
    drop(daemon);

    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut daemon =
        with_control(json!({"http":{"listen_port":busy.local_addr().unwrap().port()}})).spawn(&[]);
    let status = daemon.wait_exit(Duration::from_secs(10));
    assert!(!status.success());
    assert!(
        daemon.log().contains("cannot start the control HTTP port"),
        "{}",
        daemon.log()
    );
}

mod tls {
    use super::*;
    use boring::{
        asn1::Asn1Time,
        bn::{BigNum, MsbOption},
        ec::{EcGroup, EcKey},
        hash::MessageDigest,
        nid::Nid,
        pkey::{PKey, Private},
        ssl::{SslConnector, SslMethod},
        x509::{X509, X509NameBuilder, extension::SubjectAlternativeName},
    };

    /// A self-signed certificate for 127.0.0.1 and its key, as PEM.
    fn self_signed() -> (Vec<u8>, Vec<u8>) {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let key: PKey<Private> = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let mut name = X509NameBuilder::new().unwrap();
        name.append_entry_by_text("CN", "localhost").unwrap();
        let name = name.build();
        let mut x = X509::builder().unwrap();
        x.set_version(2).unwrap();
        let mut serial = BigNum::new().unwrap();
        serial.rand(64, MsbOption::MAYBE_ZERO, false).unwrap();
        x.set_serial_number(&serial.to_asn1_integer().unwrap())
            .unwrap();
        x.set_subject_name(&name).unwrap();
        x.set_issuer_name(&name).unwrap();
        x.set_pubkey(&key).unwrap();
        x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
        x.set_not_after(&Asn1Time::days_from_now(1).unwrap())
            .unwrap();
        let san = SubjectAlternativeName::new()
            .ip("127.0.0.1")
            .build(&x.x509v3_context(None, None))
            .unwrap();
        x.append_extension(&san).unwrap();
        x.sign(&key, MessageDigest::sha256()).unwrap();
        (
            x.build().to_pem().unwrap(),
            key.private_key_to_pem_pkcs8().unwrap(),
        )
    }

    #[test]
    fn https_with_configured_files() {
        let (cert, key) = self_signed();
        let daemon = start_listening(&standard_profile(json!([])));
        fs::write(daemon.path("config/cert.pem"), &cert).unwrap();
        fs::write(daemon.path("config/key.pem"), &key).unwrap();
        // Relative paths resolve against the configuration's directory.
        daemon.set_device(json!({"control":{
            "http": {"listen_port": 0, "tls": {"certificate_path": "cert.pem", "key_path": "key.pem"}},
            "accounts": accounts(),
        }}));
        let addr = http_addr(&daemon, 0);
        assert!(daemon.log().contains("tls=true"), "{}", daemon.log());

        let ca = daemon.path("config/cert.pem");
        let mut connector = SslConnector::builder(SslMethod::tls()).unwrap();
        connector.set_ca_file(&ca).unwrap();
        let connector = connector.build();
        let mut config = connector.configure().unwrap();
        config.set_verify_hostname(false);
        config.param_mut().set_ip(addr.ip()).unwrap();
        let tls = config
            .connect("127.0.0.1", TcpStream::connect(addr).unwrap())
            .unwrap();
        let (status, head, _) = exchange(tls, &login_request(addr, "admin", "admin-pw"));
        assert_eq!(status, 200);
        assert!(head.contains("; Secure"), "{head}");

        // A missing key on reload is a warning; HTTPS keeps working.
        daemon.set_device(json!({"control":{
            "http": {"listen_port": 0, "tls": {"certificate_path": "cert.pem", "key_path": "gone.pem"}},
            "accounts": accounts(),
        }}));
        wait_until("the warning", || daemon.log().contains("gone.pem"));
        let tls = config_again(&ca, addr);
        assert_eq!(
            exchange(tls, &login_request(addr, "admin", "admin-pw")).0,
            200
        );
        // `rivulet config check` reads the files too.
        let out = daemon.cli(&["config", "check"]);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("/control/http/tls/key_path: cannot read"),
            "{stderr}"
        );
    }

    #[test]
    fn changed_certificate_files_take_effect_without_a_reload() {
        let (cert, key) = self_signed();
        let daemon = start_listening(&standard_profile(json!([])));
        fs::write(daemon.path("config/cert.pem"), &cert).unwrap();
        fs::write(daemon.path("config/key.pem"), &key).unwrap();
        daemon.set_device(json!({"control":{
            "http": {"listen_port": 0, "tls": {"certificate_path": "cert.pem", "key_path": "key.pem"}},
        }}));
        let addr = http_addr(&daemon, 0);
        let generation = daemon.generation();
        let old_ca = daemon.path("old.pem");
        fs::write(&old_ca, &cert).unwrap();
        drop(config_again(&old_ca, addr));

        // Replace both files; new connections get the new certificate
        // within a polling period, with no new generation.
        let (cert, key) = self_signed();
        let new_ca = daemon.path("new.pem");
        fs::write(&new_ca, &cert).unwrap();
        fs::write(daemon.path("config/key.pem"), &key).unwrap();
        fs::write(daemon.path("config/cert.pem"), &cert).unwrap();
        wait_until("the new certificate", || {
            daemon.log().contains("certificate reloaded")
        });
        drop(config_again(&new_ca, addr));
        assert_eq!(daemon.generation(), generation);

        // A broken file is warned about once and the certificate stays.
        fs::write(daemon.path("config/key.pem"), b"not a key").unwrap();
        wait_until("the warning", || {
            daemon.log().contains("keeping the current certificate")
        });
        drop(config_again(&new_ca, addr));
    }

    fn config_again(ca: &std::path::Path, addr: SocketAddr) -> boring::ssl::SslStream<TcpStream> {
        let mut connector = SslConnector::builder(SslMethod::tls()).unwrap();
        connector.set_ca_file(ca).unwrap();
        let mut config = connector.build().configure().unwrap();
        config.set_verify_hostname(false);
        config.param_mut().set_ip(addr.ip()).unwrap();
        config
            .connect("127.0.0.1", TcpStream::connect(addr).unwrap())
            .unwrap()
    }
}

#[test]
fn hidden_values_stay_hidden_and_are_not_written_back() {
    let (_connection, endpoint) = refusing_endpoint();
    let mut config = with_control(json!({"http": {"listen_port": 0}, "accounts": accounts()}));
    config.profile["rule_sets"] = json!([{
        "name": "r", "type": "remote", "format": "binary",
        "url": format!("http://{endpoint}/r.srs?token=s3cret"),
    }]);
    let daemon = config.start();
    let addr = http_addr(&daemon, 0);
    let get = json!({"jsonrpc":"2.0","id":1,"method":"config.get"});
    let mut phone = websocket(addr, &login(addr, "phone", "phone-pw"));
    let view = config_view(&call(&mut phone, get.clone())["result"]);
    let text = view["file"]["text"].as_str().unwrap();
    assert!(!view.to_string().contains("s3cret"), "{view}");
    assert!(text.contains("r.srs?(redacted)"), "{text}");
    // What a retained generation held is hidden the same way.
    let retained = json!({"generation": daemon.generation()});
    let past = call(
        &mut phone,
        json!({"jsonrpc":"2.0","id":40,"method":"config.get","params":retained}),
    );
    let remote = past["result"].to_string();
    assert!(remote.contains("r.srs?(redacted)") && !remote.contains("s3cret"));
    // A redacted reply must leave both the retained and live documents intact.
    for params in [retained, json!({})] {
        let local = daemon.rpc("config.get", params);
        assert!(local.to_string().contains("r.srs?token=s3cret"));
    }
    let mut admin = websocket(addr, &login(addr, "admin", "admin-pw"));
    let view = config_view(&call(&mut admin, get)["result"]);
    let text = view["file"]["text"].as_str().unwrap().to_owned();
    assert!(text.contains("token=s3cret"), "{text}");
    assert!(!text.contains("$argon2id"), "{text}");
    // A placeholder that stands for nothing in effect is refused, naming
    // the field: here the rule set was renamed.
    let renamed = text.replace(r#""name":"r""#, r#""name":"renamed""#);
    assert_ne!(renamed, text);
    let reply = call(
        &mut admin,
        json!({"jsonrpc":"2.0","id":2,"method":"config.write","params":{"config":
            renamed.replace("token=s3cret", "(redacted)")}}),
    );
    let diagnostics = &reply["error"]["data"]["diagnostics"];
    assert_eq!(diagnostics[0]["path"], "/rule_sets/0/url", "{reply}");
    // The local socket reads and writes the whole text, comments included.
    let file = fs::read_to_string(daemon.config_file()).unwrap();
    let commented = format!("// written whole\n{file}");
    let generation = daemon.generation();
    daemon.rpc(
        "config.write",
        json!({"config": commented, "base_generation": generation}),
    );
    assert_eq!(fs::read_to_string(daemon.config_file()).unwrap(), commented);
    assert_eq!(daemon.generation(), generation + 1);
}

#[test]
fn the_panel_saves_a_whole_text_read_with_hidden_values() {
    let (_connection, endpoint) = refusing_endpoint();
    let mut accounts = accounts();
    accounts.as_array_mut().unwrap().push(
        json!({"username": "editor", "password_hash": hash("editor-pw"), "level": "modify_state"}),
    );
    let mut config = with_control(json!({"http": {"listen_port": 0}, "accounts": accounts}));
    config.profile["nodes"].as_array_mut().unwrap().push(json!({
        "type": "naive", "name": "node", "server": "127.0.0.1:1001",
    }));
    config.profile["rule_sets"] = json!([{
        "name": "r", "type": "remote", "format": "binary",
        "url": format!("http://{endpoint}/r.srs?token=s3cret"),
    }]);
    let daemon = config.start();
    let before = fs::read_to_string(daemon.config_file()).unwrap();
    let addr = http_addr(&daemon, 0);
    let mut editor = websocket(addr, &login(addr, "editor", "editor-pw"));
    let view = config_view(
        &call(
            &mut editor,
            json!({"jsonrpc":"2.0","id":1,"method":"config.get"}),
        )["result"],
    );
    let text = view["file"]["text"].as_str().unwrap();
    assert!(
        text.contains("(redacted)") && !text.contains("s3cret"),
        "{text}"
    );
    // The editor changes one port and submits the whole text as it has it.
    let edited = text.replace("1001", "1002");
    let reply = call(
        &mut editor,
        json!({"jsonrpc":"2.0","id":2,"method":"config.write","params":{
            "config": edited, "base_generation": view["generation"]}}),
    );
    assert!(reply.get("error").is_none(), "{reply}");
    let after = fs::read_to_string(daemon.config_file()).unwrap();
    assert_eq!(after, before.replace("1001", "1002"));
    assert!(after.contains("token=s3cret"), "{after}");
    for account in config.device["control"]["accounts"].as_array().unwrap() {
        assert!(!after.contains(account["password_hash"].as_str().unwrap()));
    }
    let history = daemon.json(&["config", "history"]);
    let last = history.as_array().unwrap().last().unwrap();
    assert_eq!(last["actor"], "editor");
}

/// Whatever an account that may change nothing asks, no answer and no event
/// carries a credential.
#[test]
fn accounts_that_only_look_find_no_credential_anywhere() {
    // In every secret below, at its end: a part of one gives it away too.
    const SECRET: [&str; 2] = ["zq7", "7a717a717a71"];
    let clean = |what: &str, value: &Value| {
        let text = value.to_string();
        for secret in SECRET {
            let found = text.find(secret);
            let around = found.map(|at| text[at.saturating_sub(200)..at].to_owned());
            assert!(found.is_none(), "{what}: …{}{secret}", around.unwrap());
        }
    };
    let (_connection, refusing) = refusing_endpoint();
    let (host, port) = (refusing.ip(), refusing.port());
    let uuid = "11111111-2222-4333-8444-7a717a717a71";
    let mut config = with_control(json!({"http": {"listen_port": 0}, "accounts": accounts()}));
    config.device["endpoints"] = json!({"wg": {
        "address": ["10.9.0.2/32"],
        "private_key": format!("zq7{}=", "A".repeat(40)),
    }});
    let nodes = config.profile["nodes"].as_array_mut().unwrap();
    nodes.extend([
        json!({"name": "trojan", "type": "trojan", "server": refusing.to_string(),
               "password": "trojan-zq7", "tls": {"server_name": "node.test"},
               "transport": {"type": "ws", "path": "/p", "headers": {"X-Key": "header-zq7"}}}),
        json!({"name": "vless", "type": "vless", "server": refusing.to_string(), "uuid": uuid,
               "tls": {"server_name": "node.test"}}),
        json!({"name": "http", "type": "http", "server": refusing.to_string(),
               "username": "me", "password": "http-zq7"}),
    ]);
    config.profile["groups"][0]["members"] = json!(["trojan", "vless", "http", "a"]);
    config.profile["final"] = json!("proxy");
    config.profile["endpoints"] = json!([{"name": "wg", "type": "wireguard", "peers": [{
        "public_key": "UkVQTEFDRV9NRV9XSVJFR1VBUkRfUFVCTElDX0tFWV8=",
        "allowed_ips": ["10.9.0.0/24"],
    }]}]);
    config.profile["subscriptions"] = json!([
        {"name": "feed", "type": "local", "path": "nodes.txt"},
        {"name": "remote", "type": "remote", "url": format!("http://{refusing}/path-zq7?token=zq7")},
    ]);
    config.profile["rule_sets"] = json!([{"name": "r", "type": "remote", "format": "binary",
        "url": format!("http://{refusing}/r.srs?token=zq7")}]);
    config.profile["rules"] = json!([{"rule_set": ["r"], "to": "a"}]);
    let links = format!(
        "trojan://link-zq7@{refusing}?sni=node.test#one\nvless://{uuid}@{refusing}?security=tls&sni=node.test#two\n"
    );
    let mut daemon = config.spawn_with_files(&[("nodes.txt", &links)]);
    daemon.wait_ready();
    let addr = http_addr(&daemon, 0);
    let mut listener = websocket(addr, &login(addr, "phone", "phone-pw"));
    let subscribe = json!({"jsonrpc":"2.0","id":1,"method":"events.subscribe"});
    assert_eq!(call(&mut listener, subscribe)["result"], json!({}));

    // Changes, a connection that fails and the notes of a person.
    let text = fs::read_to_string(daemon.config_file()).unwrap();
    let noted = format!("// \"password\": \"noted-zq7\"\n{text}");
    daemon.rpc("config.write", json!({"config": noted}));
    daemon.rpc(
        "overlay.add",
json!({"note": "extra", "patch": json!([{"op": "upsert", "section": "nodes", "name": "extra",
            "value": {"name": "extra", "type": "trojan", "server": refusing.to_string(),
                      "password": "overlay-zq7", "tls": {"server_name": "node.test"}}}]).to_string()}),
    );
    for member in ["trojan", "vless", "http"] {
        daemon.ok(&["groups", "select", "proxy", member]);
        let mut client = TcpStream::connect(daemon.ports().mixed()).unwrap();
        client.set_read_timeout(Some(WAIT)).unwrap();
        let request = "CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n";
        client.write_all(request.as_bytes()).unwrap();
        let _ = client.read(&mut [0; 256]);
    }

    // What the text is without a way to hide it, so that this can fail.
    let whole = daemon.rpc("config.get", json!({})).to_string();
    for secret in [
        "trojan-zq7",
        "header-zq7",
        "http-zq7",
        "noted-zq7",
        "overlay-zq7",
        uuid,
    ] {
        assert!(whole.contains(secret), "{secret}");
    }

    let share = format!("trojan://{}@{host}:{port}?sni=node.test#n", "own");
    let params = |method: &str| match method {
        "config.plan" => json!({"patch": "[]", "target": "write", "file": true, "facts": "all"}),
        "config.convert" => json!({"config": "{}"}),
        "config.import" | "subscription.parse" => json!({"text": share}),
        "logs.read" => json!({"level": "debug"}),
        "route.explain" => json!({"destination": "example.test:443"}),
        "dns.query" => json!({"domain": "example.test"}),
        "diagnose.run" => json!({"destination": "example.test:443"}),
        "domain.registrable" => json!({"names": ["example.test"]}),
        "rule_set.match" => json!({"target": "example.test"}),
        "subscription.preview" => json!({"name": "feed", "process": [
            {"rename": [{"pattern": "^", "replace": "x"}]}]}),
        "insight.node" => json!({"node": "trojan"}),
        "insight.site" => json!({"site": "example.test"}),
        "outbounds.test" => json!({"outbounds": ["trojan", "vless", "http"]}),
        _ => json!({}),
    };
    for (user, password) in [("phone", "phone-pw"), ("tester", "tester-pw")] {
        let mut ws = websocket(addr, &login(addr, user, password));
        let mut answered = Vec::new();
        for method in rivulet_control::methods::NAMES {
            // It says something later; the listener above reads that.
            if *method == "events.subscribe" {
                continue;
            }
            let request = json!({"jsonrpc":"2.0","id":2,"method":method,"params":params(method)});
            let reply = call(&mut ws, request);
            clean(&format!("{user} {method}"), &reply);
            if reply.get("result").is_some() {
                answered.push(*method);
            }
        }
        for method in [
            "config.get",
            "config.plan",
            "config.facts",
            "config.schema",
            "device.get",
            "overlay.list",
            "subscription.list",
            "subscription.preview",
            "logs.read",
        ] {
            assert!(answered.contains(&method), "{method}: {answered:?}");
        }
        // A page that starts in the middle of one.
        let page = |offset: usize| json!({"jsonrpc":"2.0","id":3,"method":"config.get","params":{"offset": offset}});
        let first = call(&mut ws, page(0));
        let length = first["result"]["text"].as_str().unwrap().len();
        for offset in (1..length).step_by(5) {
            clean("a page", &call(&mut ws, page(offset)));
        }
        // The way the configuration is described stays whole.
        let schema = json!({"jsonrpc":"2.0","id":4,"method":"config.schema"});
        let local = daemon.rpc("config.schema", json!({}));
        assert_eq!(call(&mut ws, schema)["result"], local);
        // What it brings may not name files here.
        let probe = json!({"config": json!({"nodes": [{"name": "x", "type": "direct"}],
            "subscriptions": [{"name": "s", "type": "local", "path": "nodes.txt"}],
            "final": "x"}).to_string(), "facts": "all"});
        for method in ["config.plan", "route.preview"] {
            let request = json!({"jsonrpc":"2.0","id":5,"method":method,"params":probe});
            assert_eq!(call(&mut ws, request)["error"]["code"], -32007);
        }
    }
    listener
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut events = 0;
    while let Ok(message) = listener.read() {
        if let Message::Text(text) = message {
            clean("an event", &serde_json::from_str(&text).unwrap());
            events += 1;
        }
        if events > 500 {
            break;
        }
    }
    assert!(events > 0);
}

#[test]
fn a_whole_text_is_previewed_as_a_write_over_the_wire() {
    let mut config = with_control(json!({"http": {"listen_port": 0}, "accounts": accounts()}));
    config.profile["nodes"].as_array_mut().unwrap().push(json!({
        "type": "naive", "name": "node", "server": "127.0.0.1:1001",
    }));
    let daemon = config.start();
    let file = daemon.config_file();
    let before = fs::read_to_string(&file).unwrap();
    // Over HTTP, as the panel does: the text read with hidden hashes,
    // one port changed.
    let addr = http_addr(&daemon, 0);
    let mut admin = websocket(addr, &login(addr, "admin", "admin-pw"));
    let view = config_view(
        &call(
            &mut admin,
            json!({"jsonrpc":"2.0","id":1,"method":"config.get"}),
        )["result"],
    );
    let edited = view["file"]["text"]
        .as_str()
        .unwrap()
        .replace("1001", "1002");
    let plan = json!({"jsonrpc":"2.0","id":2,"method":"config.plan",
        "params":{"config": edited, "target": "write", "file": true}});
    let reply = call(&mut admin, plan.clone());
    let preview = &reply["result"];
    assert!(reply.get("error").is_none(), "{reply}");
    // The preview's file is the new text, still with the hashes hidden.
    assert_eq!(preview["file"], json!(edited), "{reply}");
    assert!(
        preview["diff"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "node" && c["change"] == "modified"),
        "{preview}"
    );
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        before,
        "nothing written"
    );
    // A renamed remote rule set cannot borrow the former one's hidden URL.
    let bad = edited.replace(r#""name":"node""#, r#""name":"revised""#);
    let mut bad: Value = serde_json::from_str(&bad).unwrap();
    bad["rule_sets"] = json!([{"name":"new","type":"remote","format":"source","url":"https://example.test/a?(redacted)"}]);
    let reply = call(
        &mut admin,
        json!({"jsonrpc":"2.0","id":3,"method":"config.plan",
        "params":{"config":bad.to_string(),"target":"write"}}),
    );
    assert_eq!(
        reply["error"]["data"]["diagnostics"][0]["path"], "/rule_sets/0/url",
        "{reply}"
    );
    // The file changed elsewhere since it was read: refused like the write.
    fs::write(&file, format!("// edited by hand\n{before}")).unwrap();
    let reply = call(&mut admin, plan);
    assert_eq!(reply["error"]["code"], -32006, "{reply}");
    // An overlay target does not take a complete text.
    let reply = call(
        &mut admin,
        json!({"jsonrpc":"2.0","id":4,"method":"config.plan",
            "params":{"config": edited, "target": "overlay"}}),
    );
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
}
