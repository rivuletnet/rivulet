//! Swift's concurrency calls the library on threads of 512 KiB, Android on
//! ones hardly larger; an unoptimized build needs several times that to read
//! a provider's configuration. An overflow ends the process, so every test
//! here passes by coming to its end.
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

/// What a call of the app's has.
const APP_STACK: usize = 512 << 10;

/// One engine runs in a process, and the offline answers wait for none to.
static ONE: Mutex<()> = Mutex::new(());

fn on_app_thread(f: impl FnOnce() + Send + 'static) {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    std::thread::Builder::new()
        .stack_size(APP_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

/// A Clash configuration as large as a big provider's.
fn clash(nodes: usize, rules: usize) -> String {
    let mut text = String::from("mixed-port: 7890\nmode: rule\nproxies:\n");
    for i in 0..nodes {
        let kind = match i % 3 {
            0 => "type: ss, cipher: aes-128-gcm, password: secret, udp: true",
            1 => {
                "type: trojan, password: secret, sni: node.example.net, ws-opts: {path: /a, headers: {Host: node.example.net}}, network: ws"
            }
            _ => "type: hysteria2, password: secret, sni: node.example.net",
        };
        writeln!(
            text,
            "  - {{name: node {i}, server: n{i}.example.net, port: 443, {kind}}}"
        )
        .unwrap();
    }
    let all: Vec<_> = (0..nodes).map(|i| format!("node {i}")).collect();
    let all = all.join(", ");
    text += "proxy-groups:\n";
    writeln!(
        text,
        "  - {{name: pick, type: select, proxies: [auto, {all}]}}"
    )
    .unwrap();
    writeln!(text, "  - {{name: auto, type: url-test, url: 'http://www.example.com/', interval: 300, proxies: [{all}]}}").unwrap();
    text += "rules:\n";
    for i in 0..rules {
        writeln!(text, "  - DOMAIN-SUFFIX,site{i}.example.com,pick").unwrap();
    }
    text + "  - MATCH,pick\n"
}

/// Serves a larger configuration with every answer, so that an update changes it.
fn provider() -> String {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sub", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for (i, stream) in server.incoming().enumerate() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let body = clash(300 + i, 1000 + i);
            let head = "HTTP/1.1 200 OK\r\nProfile-Title: airport\r\nConnection: close\r\n";
            let length = body.len();
            let _ = write!(stream, "{head}Content-Length: {length}\r\n\r\n{body}");
        }
    });
    url
}

fn ask(dir: &Path, method: &str, params: &Value) -> Value {
    let path = |name: &str| dir.join(name).display().to_string();
    let answer = rivulet_embed::offline_request(
        path("config.jsonc"),
        path("state"),
        path("cache"),
        method.into(),
        params.to_string(),
    );
    let mut answer: Value = serde_json::from_str(&answer).unwrap();
    assert!(answer["error"].is_null(), "{method}: {answer}");
    answer["result"].take()
}

#[test]
fn a_configuration_is_previewed() {
    on_app_thread(|| {
        let input = json!({"text": clash(300, 1000)}).to_string();
        rivulet_embed::config_import(input.clone()).unwrap();
        rivulet_embed::first_profile(input).unwrap();
        rivulet_embed::first_profile(json!({"url": provider()}).to_string()).unwrap();
    });
}

#[test]
fn a_subscription_is_added_updated_and_taken_over() {
    on_app_thread(|| {
        let phone = tempfile::tempdir().unwrap();
        let dir = phone.path();
        std::fs::write(dir.join("config.jsonc"), r#"{"final": "direct"}"#).unwrap();
        let made = ask(
            dir,
            "profile.create",
            &json!({"url": provider(), "select": true}),
        );
        let name = made["name"].as_str().unwrap();
        let before = ask(dir, "config.history", &json!({}));
        ask(dir, "managed.update", &json!({"profile": name}));
        let after = ask(dir, "config.history", &json!({}));
        assert!(
            after.as_array().unwrap().len() > before.as_array().unwrap().len(),
            "{after}"
        );
        for method in [
            "profile.list",
            "config.get",
            "managed.status",
            "subscription.list",
            "device.get",
        ] {
            ask(dir, method, &json!({}));
        }
        ask(dir, "config.takeover", &json!({"profile": name}));
        let copy = json!({"name": "copy", "from": name});
        ask(dir, "profile.create", &copy);
    });
}

#[test]
fn the_interface_is_planned_and_the_kernel_starts() {
    on_app_thread(|| {
        let phone = tempfile::tempdir().unwrap();
        let path = |name: &str| phone.path().join(name).display().to_string();
        let first =
            rivulet_embed::first_profile(json!({"text": clash(300, 1000)}).to_string()).unwrap();
        let first: Value = serde_json::from_str(&first).unwrap();
        std::fs::create_dir(phone.path().join("state")).unwrap();
        let (config, state) = (path("config.jsonc"), path("state"));
        rivulet_embed::create_selected_profile(
            config.clone(),
            "airport".into(),
            first["config_text"].as_str().unwrap().into(),
        )
        .unwrap();
        rivulet_embed::selected_config(config.clone()).unwrap();
        rivulet_embed::profile_names(config.clone()).unwrap();
        rivulet_embed::tun_plan(config.clone(), state.clone()).unwrap();
        rivulet_embed::check_network_dns(config.clone(), state.clone(), false, false, false)
            .unwrap();
        let options = rivulet_embed::StartOptions {
            config_path: config,
            state_dir: state,
            cache_dir: path("cache"),
            runtime_dir: path("r"),
            tun_fd: None,
            tun_fd_has_utun_header: false,
            packet_writer: None,
            network: None,
            bind_sockets: false,
            announcer: None,
            local_network: None,
            device_name: None,
        };
        rivulet_embed::start(options, Arc::new(NoPlatform)).unwrap();
        rivulet_embed::memory_pressure();
        let logs = |params: &Value| {
            let answer = rivulet_embed::offline_request(
                path("config.jsonc"),
                path("state"),
                path("cache"),
                "logs.read".into(),
                params.to_string(),
            );
            let answer: Value = serde_json::from_str(&answer).unwrap();
            answer["result"]["entries"].as_array().unwrap().clone()
        };
        rivulet_embed::stop();
        // What the run said is there to read after it.
        let all = logs(&json!({}));
        assert_eq!(all[0]["event"]["data"]["kind"], "started", "{all:?}");
        assert_eq!(all.last().unwrap()["event"]["data"]["kind"], "stopped");
        assert_eq!(logs(&json!({"limit": 1})), all[all.len() - 1..]);
        let last = all.last().unwrap()["seq"].clone();
        assert_eq!(logs(&json!({"before_seq": last})), all[..all.len() - 1]);
    });
}

struct NoPlatform;
impl rivulet_embed::Platform for NoPlatform {
    fn protect(&self, _: i32) -> bool {
        true
    }
    fn network_dns(&self) -> Option<Arc<dyn rivulet_embed::NetworkDns>> {
        None
    }
    fn find_package(&self, _: u8, _: String, _: u16, _: String, _: u16) -> Option<String> {
        None
    }
}

#[test]
fn cancelling_a_first_download_releases_the_vpn_and_allows_an_immediate_restart() {
    use rivulet_embed::{NetworkSnapshot, StartOptions, Startup};
    use std::{
        os::{fd::IntoRawFd, unix::net::UnixDatagram},
        time::{Duration, Instant},
    };
    on_app_thread(|| {
        let phone = tempfile::tempdir().unwrap();
        let path = |name: &str| phone.path().join(name).display().to_string();
        std::fs::create_dir(path("state")).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/rules.json", listener.local_addr().unwrap());
        let config = json!({
            "final":"direct",
            "rule_sets":[{"name":"listed","type":"remote","format":"source","url":url}],
            "rules":[{"rule_set":"listed","to":"direct"}]
        });
        std::fs::write(path("config.jsonc"), config.to_string()).unwrap();
        std::fs::write(path("state/device.jsonc"), r#"{"capture":{},"tun":{"name":"tun-in","address":["172.19.0.1/30"],"auto_route":true}}"#).unwrap();
        let options = || {
            let (tun, peer) = UnixDatagram::pair().unwrap();
            let options = StartOptions {
                config_path: path("config.jsonc"),
                state_dir: path("state"),
                cache_dir: path("cache"),
                runtime_dir: path("run"),
                tun_fd: Some(tun.into_raw_fd()),
                tun_fd_has_utun_header: false,
                network: Some(NetworkSnapshot {
                    interface: Some("lo".into()),
                    ipv4_route: true,
                    addresses: vec!["127.0.0.1/8".into()],
                    ..Default::default()
                }),
                packet_writer: None,
                local_network: None,
                announcer: None,
                bind_sockets: false,
                device_name: None,
            };
            (options, peer)
        };
        let (first, peer) = options();
        let attempt = Startup::new();
        let start = attempt.clone();
        let job = std::thread::spawn(move || start.start(first, Arc::new(NoPlatform)));
        // Hold the first response open. A normal startup would wait 30 s.
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut request = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            assert!(Instant::now() < deadline && !job.is_finished());
            std::thread::sleep(Duration::from_millis(5));
        };
        request.set_nonblocking(false).unwrap();
        request
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert!(request.read(&mut [0; 1024]).unwrap() > 0);
        let stop = Instant::now();
        attempt.cancel();
        assert!(job.join().unwrap().is_err());
        assert!(peer.send(&[0]).is_err());
        assert!(stop.elapsed() < Duration::from_secs(1));
        std::fs::write(path("config.jsonc"), r#"{"final":"direct"}"#).unwrap();
        let (second, peer) = options();
        Startup::new().start(second, Arc::new(NoPlatform)).unwrap();
        attempt.cancel();
        assert!(rivulet_embed::prepare_stop().is_some());
        assert!(peer.send(&[0]).is_err());
        rivulet_embed::stop();
    });
}
