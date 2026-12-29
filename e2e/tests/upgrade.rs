//! `rivulet upgrade`: a new process takes over the ports, the control
//! socket and the state while the old one finishes its connections; a new
//! process that cannot start, or speaks another handover version, leaves
//! the old one as it was; under `rivulet supervise` the supervisor goes on
//! watching the new kernel. Loopback only; the TUN interface and the
//! system network are covered as root in `tun.rs`.
mod support;
use rustix::process::{Pid, kill_process, test_kill_process};
use serde_json::{Value, json};
use std::{
    net::{SocketAddr, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use support::*;

const SLOW: Duration = Duration::from_secs(30);

fn alive(pid: u32) -> bool {
    test_kill_process(Pid::from_raw(pid as i32).unwrap()).is_ok()
}

/// Stops a process the harness did not start (the new kernel, whose parent
/// was the old one) when the test ends, by its process ID.
struct Stop(u32);
impl Drop for Stop {
    fn drop(&mut self) {
        if let Some(pid) = Pid::from_raw(self.0 as i32) {
            let _ = kill_process(pid, Signal::TERM);
            let deadline = Instant::now() + Duration::from_secs(5);
            while alive(self.0) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            let _ = kill_process(pid, Signal::KILL);
        }
    }
}

fn pid_of(daemon: &Daemon) -> u32 {
    daemon.json(&["status"])["pid"].as_u64().unwrap() as u32
}

/// Opens a connection through the mixed inbound every 20 ms until stopped,
/// counting the ones that fail and the longest time between two that
/// worked.
struct Prober {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicU64>,
    ok: Arc<AtomicU64>,
    gap_ms: Arc<AtomicU64>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Prober {
    fn start(proxy: SocketAddr, echo: SocketAddr) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicU64::new(0));
        let ok = Arc::new(AtomicU64::new(0));
        let gap_ms = Arc::new(AtomicU64::new(0));
        let (s, f, o, g) = (stop.clone(), failed.clone(), ok.clone(), gap_ms.clone());
        let thread = thread::spawn(move || {
            let mut last = Instant::now();
            while !s.load(Ordering::SeqCst) {
                let worked = socks5(proxy, echo).is_ok_and(|mut stream| {
                    stream.set_read_timeout(Some(WAIT)).unwrap();
                    roundtrip(&mut stream, b"ping");
                    true
                });
                if worked {
                    o.fetch_add(1, Ordering::SeqCst);
                    g.fetch_max(last.elapsed().as_millis() as u64, Ordering::SeqCst);
                    last = Instant::now();
                } else {
                    f.fetch_add(1, Ordering::SeqCst);
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            stop,
            failed,
            ok,
            gap_ms,
            thread: Some(thread),
        }
    }
    /// Stops and returns (worked, failed, longest gap in ms).
    fn finish(mut self) -> (u64, u64, u64) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap();
        (
            self.ok.load(Ordering::SeqCst),
            self.failed.load(Ordering::SeqCst),
            self.gap_ms.load(Ordering::SeqCst),
        )
    }
}

fn long_connection(daemon: &Daemon, echo: SocketAddr) -> TcpStream {
    let mut stream = socks5(daemon.ports().mixed(), echo).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    roundtrip(&mut stream, b"before");
    stream
}

#[test]
fn the_new_process_takes_over_ports_state_and_the_control_socket() {
    let echo = echo_server();
    let mut daemon = start_listening(&standard_profile(json!([])));
    let old = daemon.pid();
    let ports = daemon.ports();
    daemon.ok(&["groups", "select", "proxy", "b"]);
    daemon.ok(&["mode", "global"]);
    daemon.ok(&[
        "overlays",
        "add",
        "--inline",
        r#"[{"op": "set", "section": "final", "value": "b"}]"#,
    ]);
    let generation = daemon.generation();
    let mut long = long_connection(&daemon, echo);
    let before = daemon.json(&["rules", "list"])["final"].clone();
    assert!(before["hits"].as_u64().unwrap() > 0, "{before}");
    let probe = Prober::start(ports.mixed(), echo);
    thread::sleep(Duration::from_millis(200));

    let result = daemon.json(&["upgrade", "--drain-timeout", "30"]);
    let new = result["new_pid"].as_u64().unwrap() as u32;
    let _stop = Stop(new);
    assert_eq!(result["old_pid"].as_u64().unwrap() as u32, old, "{result}");
    assert_ne!(new, old);
    assert!(result["draining_flows"].as_u64().unwrap() >= 1, "{result}");

    thread::sleep(Duration::from_millis(300));
    let (worked, failed, gap) = probe.finish();
    assert_eq!(
        failed,
        0,
        "connections failed during the upgrade:\n{}",
        daemon.log()
    );
    assert!(worked > 10, "{worked}");
    assert!(gap < 1000, "new connections stopped for {gap} ms");

    // How often the rules matched goes on, all through the upgrade.
    let after = daemon.json(&["rules", "list"])["final"].clone();
    assert_eq!(after["since_ms"], before["since_ms"], "{after}");
    let hits = before["hits"].as_u64().unwrap() + worked;
    assert!(after["hits"].as_u64().unwrap() >= hits, "{after} {hits}");

    // The new process answers on the same socket, with the same state.
    let status = daemon.json(&["status"]);
    assert_eq!(status["pid"].as_u64().unwrap() as u32, new, "{status}");
    assert_eq!(
        status["previous"]["pid"].as_u64().unwrap() as u32,
        old,
        "{status}"
    );
    assert_eq!(status["generation"].as_u64().unwrap(), generation);
    assert_eq!(daemon.ports().mixed, ports.mixed);
    let state = daemon.json(&["groups", "list"]);
    assert_eq!(state["mode"], "global", "{state}");
    assert_eq!(state["selectors"]["proxy"], "b", "{state}");
    assert_eq!(
        daemon.json(&["overlays", "list"]).as_array().unwrap().len(),
        1
    );

    // Another handover cannot strand the stream of reports still coming
    // from the previous process.
    let nested = daemon.cli(&["upgrade", "--json"]);
    assert!(!nested.status.success());
    let reply: Value = serde_json::from_slice(&nested.stderr).unwrap();
    assert_eq!(
        reply["error"]["reason_code"], "service.upgrade_busy",
        "{reply}"
    );

    // The old connection still works, in the old process; it ends when
    // the connection does.
    roundtrip(&mut long, b"after");
    assert!(daemon.running());
    drop(long);
    let status = daemon.wait_exit(SLOW);
    assert!(status.success(), "{status}:\n{}", daemon.log());
    // It left the socket to the new process.
    assert!(daemon.socket().exists());
    wait_until("the new process to forget the old one", || {
        daemon.json(&["status"]).get("previous").is_none()
    });
    let closed = daemon.json(&["flows", "closed"]);
    assert_eq!(
        closed["flows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|flow| { flow["uploaded_bytes"] == 11 && flow["downloaded_bytes"] == 11 })
            .count(),
        1,
        "{closed}"
    );
    let mut after = socks5(ports.mixed(), echo).unwrap();
    roundtrip(&mut after, b"later");
    assert!(daemon.log().contains("handed over: every flow finished"));
}

#[test]
fn a_pick_missing_at_the_upgrade_comes_back_with_its_member() {
    let mut daemon = start_listening(&standard_profile(json!([])));
    let picked = |daemon: &Daemon| daemon.json(&["groups", "list"])["selectors"]["proxy"].clone();
    daemon.ok(&["groups", "select", "proxy", "b"]);
    let overlay = daemon.json(&[
        "overlays",
        "add",
        "--inline",
        r#"[{"op": "upsert", "section": "groups", "name": "proxy", "value": {"name": "proxy", "members": ["a"]}}]"#,
    ]);
    assert!(
        picked(&daemon).is_null(),
        "the only remaining member goes direct"
    );
    let result = daemon.json(&["upgrade"]);
    let _stop = Stop(result["new_pid"].as_u64().unwrap() as u32);
    assert!(daemon.wait_exit(SLOW).success());
    assert!(
        picked(&daemon).is_null(),
        "the only remaining member goes direct"
    );
    daemon.ok(&["overlays", "rm", &overlay["id"].to_string()]);
    assert_eq!(picked(&daemon), "b");
}

#[test]
fn handover_converts_each_profile_and_keeps_the_original_off_the_wire() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let mut daemon = Daemon::start(&json!({"final":"direct"}));
    let profiles = daemon.path("config/profiles");
    fs::create_dir_all(&profiles).unwrap();
    let original = r#"// private source comment
{
  "route": {"final":"block"},
  "control": {"unix_users":["private-owner"]},
  "endpoints":[{"type":"tailscale","tag":"mesh",/* keep private-device-key on this device */ "auth_key":"private-device-key"}]
}"#;
    fs::write(daemon.config_file(), r#"{"route":{"final":"direct"}}"#).unwrap();
    fs::write(profiles.join("travel.jsonc"), original).unwrap();
    let result = daemon.json(&["upgrade", "--drain-timeout", "1"]);
    let _stop = Stop(result["new_pid"].as_u64().unwrap() as u32);
    // The old process replies to the upgrade before it stops serving the
    // shared socket. Only the new process has the converted profiles.
    assert!(daemon.wait_exit(SLOW).success(), "{}", daemon.log());
    let history = daemon.rpc("config.history", json!({}));
    let entries: Vec<_> = history
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["source"] == "conversion")
        .collect();
    assert_eq!(entries.len(), 2, "{history}");
    assert_ne!(entries[0]["generation"], entries[1]["generation"]);
    let migrated = fs::read_to_string(profiles.join("travel.jsonc")).unwrap();
    assert!(migrated.starts_with("// private source comment\n"));
    assert!(migrated.contains(r#""name":"mesh""#));
    assert!(!migrated.contains("private-device-key"));
    let preview = daemon.rpc("config.convert", json!({"config":original}));
    assert_eq!(preview["config_text"], migrated);
    assert_eq!(
        preview["device"]["endpoints"]["mesh"]["auth_key"],
        "private-device-key"
    );
    let travel = entries.iter().find(|e| e["profile"] == "travel").unwrap();
    let converted = daemon.rpc("config.get", json!({"generation": travel["generation"]}));
    assert!(!converted.to_string().contains("private-"));
    assert_eq!(
        config_view(&converted)["config"],
        json!({"final":"block","endpoints":[{"type":"tailscale","name":"mesh"}]})
    );
    assert!(entries.iter().any(|e| e["profile"] == "默认"));
    assert!(!history.to_string().contains("private-"));
    assert!(!history.to_string().contains("private source"));
    let saved = daemon.path("state/config-history.json");
    assert_eq!(
        fs::metadata(&saved).unwrap().permissions().mode() & 0o077,
        0
    );
    let saved: Value = serde_json::from_slice(&fs::read(saved).unwrap()).unwrap();
    assert!(saved.as_array().unwrap().iter().any(|entry| {
        entry["conversion_report"]["items"]
            .as_array()
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item["kind"] == "device_comment"
                        && item["reason"] == "/* keep private-device-key on this device */"
                })
            })
    }));
    assert!(
        saved
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["original"] == original)
    );
}

#[test]
fn flows_still_open_at_the_drain_timeout_are_closed() {
    let echo = echo_server();
    let mut daemon = start_listening(&standard_profile(json!([])));
    let mut long = long_connection(&daemon, echo);
    let result = daemon.json(&["upgrade", "--drain-timeout", "1"]);
    let _stop = Stop(result["new_pid"].as_u64().unwrap() as u32);
    let status = daemon.wait_exit(SLOW);
    assert!(status.success(), "{status}");
    assert!(closed(&mut long), "the old connection was not closed");
    assert!(daemon.log().contains("drain timeout"), "{}", daemon.log());
    assert!(daemon.cli(&["status"]).status.success());
    wait_until("the cancelled flow to reach the new process", || {
        daemon.json(&["flows", "closed"])["flows"][0]["uploaded_bytes"] == 6
    });
}

#[test]
fn an_invalid_configuration_leaves_the_old_process_running() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let old = pid_of(&daemon);
    let mut long = long_connection(&daemon, echo);
    // The new process reads the file and cannot start.
    std::fs::write(daemon.config_file(), "{ not json").unwrap();
    let out = daemon.cli(&["upgrade"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("could not start"), "{stderr}");
    assert!(stderr.contains("invalid"), "{stderr}");
    assert_eq!(pid_of(&daemon), old);
    roundtrip(&mut long, b"still");
    let mut fresh = socks5(daemon.ports().mixed(), echo).unwrap();
    roundtrip(&mut fresh, b"fresh");
    // Changes are possible again.
    daemon.ok(&["groups", "select", "proxy", "b"]);
}

#[test]
fn another_handover_version_is_refused() {
    let echo = echo_server();
    let daemon = listening(&standard_profile(json!([])))
        .start_env(&[("RIVULET_TEST_HANDOVER_VERSION", "999")]);
    let old = pid_of(&daemon);
    let out = daemon.cli(&["upgrade"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("handover version 999"), "{stderr}");
    assert!(stderr.contains("restart instead"), "{stderr}");
    let version: Value = serde_json::from_str(&daemon.ok(&["version", "--json"])).unwrap();
    let running = daemon.json(&["status"]);
    assert!(version["handover_version"].is_u64(), "{version}");
    assert_eq!(running["handover_version"], version["handover_version"]);
    assert_eq!(running["build"], version["build"]);

    let out = daemon.cli(&["upgrade", "--json"]);
    assert!(!out.status.success());
    let reply: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(reply["error"]["code"], -32603, "{reply}");
    assert_eq!(
        reply["error"]["reason_code"], "service.handover_incompatible",
        "{reply}"
    );
    assert_eq!(
        reply["error"]["params"],
        json!({
            "running": running["build"],
            "new": version["build"],
            "running_handover_version": running["handover_version"],
            "new_handover_version": 999,
        }),
        "{reply}"
    );
    assert_eq!(pid_of(&daemon), old);
    let mut fresh = socks5(daemon.ports().mixed(), echo).unwrap();
    roundtrip(&mut fresh, b"fresh");
}

#[test]
fn an_explicit_executable_must_not_be_writable_by_others() {
    let daemon = start_listening(&standard_profile(json!([])));
    let path = daemon.path("rivulet-copy");
    std::fs::copy(BIN, &path).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
    let out = daemon.cli(&["upgrade", "--binary", path.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Run as root, macOS's copy keeps the builder as owner: refused first
    // for that.
    assert!(
        stderr.contains("can be changed by other users")
            || stderr.contains("belongs to another user"),
        "{stderr}"
    );
}

fn supervisor_status(daemon: &Daemon) -> Value {
    std::fs::read(daemon.path("state/supervisor.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

fn wait_kernel(daemon: &Daemon, what: &str, mut check: impl FnMut(u32) -> bool) -> u32 {
    let deadline = Instant::now() + SLOW;
    loop {
        let s = supervisor_status(daemon);
        if s["state"] == "running"
            && let Some(pid) = s["kernel_pid"].as_u64()
            && check(pid as u32)
            && daemon.cli(&["status"]).status.success()
        {
            return pid as u32;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {s}\n{}",
            daemon.log()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_supervised_kernel_is_upgraded_and_still_watched() {
    let echo = echo_server();
    let mut daemon = listening(&standard_profile(json!([]))).supervise(&[
        "--check-interval",
        "1",
        "--hang-timeout",
        "2",
    ]);
    let supervisor = daemon.pid();
    let first = wait_kernel(&daemon, "the kernel", |_| true);
    let mut long = long_connection(&daemon, echo);
    let probe = Prober::start(daemon.ports().mixed(), echo);
    let result = daemon.json(&["upgrade"]);
    let second = result["new_pid"].as_u64().unwrap() as u32;
    let (_, failed, _) = probe.finish();
    assert_eq!(failed, 0, "{}", daemon.log());
    // The supervisor replaced itself with the new executable, keeping its
    // process ID, and watches the new kernel.
    assert_eq!(
        wait_kernel(&daemon, "the new kernel", |p| p == second),
        second
    );
    assert!(daemon.running());
    assert_eq!(
        supervisor_status(&daemon)["pid"].as_u64().unwrap() as u32,
        supervisor
    );
    // Committed publishes the new PID before exec. Only the replacement
    // supervisor can confirm it has begun adopting this particular kernel.
    let adopted = format!("took over after an upgrade; watching kernel {second}");
    wait_until("the replacement supervisor to adopt the kernel", || {
        daemon.log().contains(&adopted)
    });
    roundtrip(&mut long, b"after");
    drop(long);
    wait_until("the old kernel to finish", || !alive(first));
    // The watchdog still works: a killed kernel is started again.
    kill_process(Pid::from_raw(second as i32).unwrap(), Signal::KILL).unwrap();
    let third = wait_kernel(&daemon, "a restarted kernel", |p| p != second);
    assert_ne!(third, first);
    let mut fresh = socks5(daemon.ports().mixed(), echo).unwrap();
    roundtrip(&mut fresh, b"fresh");
    assert_eq!(daemon.pid(), supervisor);
}

#[test]
fn the_control_http_port_is_handed_over() {
    use std::io::{Read, Write};
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut with_http = listening(&standard_profile(json!([])));
    with_http.device["control"] = json!({"http": {"listen": "127.0.0.1", "listen_port": port}});
    let mut daemon = with_http.start();
    let get = || -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        write!(
            stream,
            "GET /api/session HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    };
    assert!(get().starts_with("HTTP/1.1 "));
    let result = daemon.json(&["upgrade"]);
    let _stop = Stop(result["new_pid"].as_u64().unwrap() as u32);
    // The old process has nothing to finish: it exits, and the port stays.
    let status = daemon.wait_exit(SLOW);
    assert!(status.success(), "{status}");
    assert!(get().starts_with("HTTP/1.1 "));
}
