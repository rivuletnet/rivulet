//! Remote rule sets with `rivulet run`: the first download (JSON and
//! `.srs`, one of them through a Naive `download_detour` to a local HTTP/2
//! CONNECT proxy), scheduled updates changing routing, `rivulet rule-sets`
//! (with item counts and `match`),
//! and a restart from the cache while the server is down. Loopback only.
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
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::{Arc, Mutex, atomic::AtomicBool, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SRS: &[u8] = include_bytes!("../../crates/route/tests/fixtures/headless.srs");

/// A loopback HTTP/1.1 server for `/listed.json` (its current body) and
/// `/unit.srs`, recording request paths; while `down`, it closes every
/// connection without answering.
struct Files {
    addr: SocketAddr,
    json: Arc<Mutex<Vec<u8>>>,
    paths: Arc<Mutex<Vec<String>>>,
    down: Arc<AtomicBool>,
}
fn files() -> Files {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let files = Files {
        addr: listener.local_addr().unwrap(),
        json: Arc::default(),
        paths: Arc::default(),
        down: Arc::default(),
    };
    let (json, paths, down) = (files.json.clone(), files.paths.clone(), files.down.clone());
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let (json, paths, down) = (json.clone(), paths.clone(), down.clone());
            thread::spawn(move || {
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                if down.load(Ordering::SeqCst) {
                    return;
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                paths.lock().unwrap().push(path.clone());
                let body = match path.as_str() {
                    "/listed.json" => json.lock().unwrap().clone(),
                    "/unit.srs" => SRS.to_vec(),
                    _ => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        );
                        return;
                    }
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            });
        }
    });
    files
}
impl Files {
    fn set(&self, domain: &str) {
        *self.json.lock().unwrap() = json!({"version": 3, "rules": [{"domain": [domain]}]})
            .to_string()
            .into_bytes();
    }
    fn requests(&self, path: &str) -> usize {
        self.paths
            .lock()
            .unwrap()
            .iter()
            .filter(|p| *p == path)
            .count()
    }
}

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}
fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text("CN", if issuer.is_none() { "Test CA" } else { "proxy" })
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
        let san = SubjectAlternativeName::new()
            .ip("127.0.0.1")
            .build(&x.x509v3_context(Some(ca), None))
            .unwrap();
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

/// A local HTTP/2 CONNECT proxy, as Naive servers are, on its own runtime;
/// returns its port, the CA to trust and the requests it saw, as
/// `METHOD authority`.
fn proxy(runtime: &tokio::runtime::Runtime) -> (u16, String, Arc<Mutex<Vec<String>>>) {
    let ca_key = key();
    let ca = cert(&ca_key, None);
    let leaf_key = key();
    let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
    let server = rivulet_tls::ServerConfig::builder(
        &leaf.to_pem().unwrap(),
        &leaf_key.private_key_to_pem_pkcs8().unwrap(),
    )
    .alpn(&[b"h2"])
    .build()
    .unwrap();
    let server = Arc::new(server);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let tunnels = seen.clone();
    runtime.spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (server, seen) = (server.clone(), tunnels.clone());
            tokio::spawn(async move {
                let Ok(tls) = server.accept(tcp).await else {
                    return;
                };
                let Ok(mut conn) = h2::server::handshake(tls).await else {
                    return;
                };
                while let Some(Ok((request, respond))) = conn.accept().await {
                    tokio::spawn(tunnel(request, respond, seen.clone()));
                }
            });
        }
    });
    (port, String::from_utf8(ca.to_pem().unwrap()).unwrap(), seen)
}

async fn tunnel(
    request: http::Request<h2::RecvStream>,
    mut respond: h2::server::SendResponse<Bytes>,
    seen: Arc<Mutex<Vec<String>>>,
) {
    let status = |code: u16| http::Response::builder().status(code).body(()).unwrap();
    let Some(authority) = request.uri().authority().map(|a| a.to_string()) else {
        let _ = respond.send_response(status(400), true);
        return;
    };
    seen.lock()
        .unwrap()
        .push(format!("{} {authority}", request.method()));
    if request.method() != http::Method::CONNECT {
        // The browser-like GET a Naive client sends on a new connection is
        // addressed to the proxy itself; answer it as a web server would.
        let _ = respond.send_response(status(200), true);
        return;
    }
    let Ok(target) = tokio::net::TcpStream::connect(&authority).await else {
        let _ = respond.send_response(status(502), true);
        return;
    };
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

fn outbound(daemon: &Daemon, destination: &str) -> String {
    daemon.json(&["why", "-v", destination])["route"]["outbound"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn local_mrs_rule_sets_select_routes() {
    let dir = listening(&json!({})).directory();
    let config_dir = dir.path().join("config");
    std::fs::create_dir(&config_dir).unwrap();
    let domains = include_bytes!("../../crates/route/testdata/mrs/domain.mrs");
    let ipcidr = include_bytes!("../../crates/route/testdata/mrs/ipcidr.mrs");
    std::fs::write(config_dir.join("domains.mrs"), domains).unwrap();
    std::fs::write(config_dir.join("ipcidr.mrs"), ipcidr).unwrap();
    let mut settings = standard_profile(json!([
        {"rule_set": "domains", "action": "reject"},
        {"rule_set": "ipcidr", "to": "b"},
    ]));
    settings["rule_sets"] = json!([
        {"name": "domains", "format": "mihomo-mrs", "path": "domains.mrs"},
        {"name": "ipcidr", "format": "mihomo-mrs", "path": "ipcidr.mrs", "behavior": "ipcidr"},
    ]);
    settings["dns"] = json!({
        "hosts": {"sub.example": ["127.0.0.1"], "x.sub.example": ["127.0.0.1"]},
        "servers": [{"type": "fakeip", "name": "fake"}],
        "final": "fake",
    });
    let mut daemon = Daemon::spawn_in(dir, &settings.to_string(), &[]);
    daemon.wait_ready();

    let echo = echo_server();
    let proxy = daemon.ports().socks();
    let mut allowed = socks5_domain(proxy, "sub.example", echo.port()).unwrap();
    roundtrip(&mut allowed, b"base domain is allowed");
    assert_eq!(
        socks5_domain(proxy, "x.sub.example", echo.port()).unwrap_err(),
        2
    );
    assert_eq!(outbound(&daemon, "192.0.2.191:443"), "b");
    assert_eq!(outbound(&daemon, "192.0.2.192:443"), "a");
    let hits = daemon.json(&["rule-sets", "match", "x.sub.example"]);
    assert_eq!(hits["matches"][0]["value"], ".sub.example");
    assert_eq!(hits["matches"][0]["field"], "domain_suffix");
}

fn by_tag(list: &Value, tag: &str) -> Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == tag)
        .unwrap_or_else(|| panic!("no rule set '{tag}' in {list}"))
        .clone()
}

#[test]
fn remote_rule_sets_download_update_and_start_from_the_cache() {
    let files = files();
    files.set("listed.example");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (proxy_port, ca, tunnels) = proxy(&runtime);
    let base = format!("http://{}", files.addr);
    let mut config = standard_profile(json!([
        {"rule_set": "listed", "to": "b"},
        {"rule_set": "unit", "to": "block"},
    ]));
    config["nodes"].as_array_mut().unwrap().push(json!({
        "type": "naive", "name": "via-proxy", "server":format!("127.0.0.1:{proxy_port}"), "tls": {"certificate": ca},
    }));
    config["rule_sets"] = json!([
        {"name": "listed", "type": "remote", "format": "source",
         "url": format!("{base}/listed.json"), "update_interval": "1s"},
        {"name": "unit", "type": "remote", "format": "binary",
         "url": format!("{base}/unit.srs"), "download_detour": "via-proxy"},
    ]);

    // First start: both are downloaded before the daemon serves.
    let daemon = start_listening(&config);
    assert_eq!(outbound(&daemon, "listed.example:443"), "b");
    assert_eq!(outbound(&daemon, "unit.example:443"), "block");
    assert_eq!(outbound(&daemon, "other.example:443"), "a");
    // One preamble GET to the proxy and one CONNECT for the .srs: no
    // CONNECT to the proxy itself.
    let requests = tunnels.lock().unwrap().clone();
    let proxy = format!("127.0.0.1:{proxy_port}");
    assert_eq!(
        requests,
        [format!("GET {proxy}"), format!("CONNECT {}", files.addr)],
        "the .srs went through the detour"
    );
    let list = daemon.json(&["rule-sets", "list"]);
    let unit = by_tag(&list, "unit");
    assert_eq!(unit["type"], "remote");
    assert_eq!(unit["download_detour"], "via-proxy");
    assert!(unit["entries"].as_u64().unwrap() > 0, "{unit}");
    assert_eq!(unit["result"], "updated");
    assert_eq!(by_tag(&list, "listed")["items"]["domain"], 1);
    assert_eq!(unit["items"]["domain_suffix"], 3, "{unit}");
    let text = daemon.ok(&["rule-sets", "list"]);
    assert!(text.starts_with("NAME "), "{text}");
    assert!(text.contains("listed  remote"), "{text}");
    assert!(text.contains("domain 1"), "{text}");
    // Which entries a name matches (rule_set.match).
    let matched = daemon.json(&["rule-sets", "match", "a.unit.example"]);
    assert_eq!(
        matched["matches"],
        json!([{"name": "unit", "entry": 0, "field": "domain_suffix",
                "value": "unit.example", "other_conditions": true}])
    );
    let text = daemon.ok(&["rule-sets", "match", "listed.example"]);
    assert!(
        text.contains("listed: entry 1: domain listed.example"),
        "{text}"
    );

    // The JSON set updates itself every second; routing follows.
    files.set("changed.example");
    wait_until("the scheduled update", || {
        outbound(&daemon, "changed.example:443") == "b"
    });
    assert_eq!(outbound(&daemon, "listed.example:443"), "a");
    assert_eq!(daemon.generation(), 1, "updates keep the generation");

    // A manual update of the .srs asks the server again.
    let before = files.requests("/unit.srs");
    let updated = daemon.json(&["rule-sets", "update", "unit"]);
    assert_eq!(updated.as_array().unwrap().len(), 1);
    assert_eq!(updated[0]["result"], "not_modified");
    assert_eq!(files.requests("/unit.srs"), before + 1);
    let unknown = daemon.cli(&["rule-sets", "update", "nope"]);
    assert!(!unknown.status.success());

    // A restart with the server down starts at once from the cache.
    let mut daemon = daemon;
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    files.down.store(true, Ordering::SeqCst);
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let began = Instant::now();
    let mut daemon = Daemon::spawn_in(dir, &config.to_string(), &[]);
    daemon.wait_ready();
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(outbound(&daemon, "changed.example:443"), "b");
    assert_eq!(outbound(&daemon, "unit.example:443"), "block");
    // The next scheduled check fails and keeps the cached copy.
    wait_until("a failed check", || {
        by_tag(&daemon.json(&["rule-sets", "list"]), "listed")["result"] == "failed"
    });
    assert_eq!(outbound(&daemon, "changed.example:443"), "b");
}

#[test]
fn check_validates_remote_fields_without_downloading() {
    let files = files();
    let mut config = standard_profile(json!([{"rule_set": "listed", "to": "b"}]));
    config["rule_sets"] = json!([
        {"name": "listed", "type": "remote", "format": "source",
         "url": format!("http://{}/listed.json", files.addr)},
    ]);
    let dir = tempfile::tempdir().unwrap();
    let check = |config: &Value| {
        let file = dir.path().join("config.json");
        std::fs::write(&file, config.to_string()).unwrap();
        std::process::Command::new(BIN)
            .args(["config", "check"])
            .arg(&file)
            .output()
            .unwrap()
    };
    let out = check(&config);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(files.requests("/listed.json"), 0);
    config["rule_sets"][0]["update_interval"] = json!("soon");
    let out = check(&config);
    assert!(!out.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("update_interval"), "{text}");
}
