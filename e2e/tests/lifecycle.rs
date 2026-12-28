//! Startup, shutdown and the commands that work without a daemon.
mod support;
use serde_json::{Value, json};
use std::{
    net::{Ipv4Addr, TcpListener},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use support::*;

#[test]
fn sigterm_waits_for_open_flows() {
    let echo = echo_server();
    let mut daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    let mut flow = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut flow, b"before");
    daemon.signal(Signal::TERM);
    wait_until("the shutdown to begin", || {
        daemon.log().contains("waiting for open flows")
    });
    assert!(daemon.running());
    roundtrip(&mut flow, b"during shutdown");
    // The control socket is gone as soon as shutdown begins, and the proxy
    // ports refuse new clients.
    assert!(!daemon.socket().exists());
    for port in [ports.socks(), ports.http(), ports.mixed()] {
        assert!(
            std::net::TcpStream::connect(port).is_err(),
            "{port} still accepts during shutdown"
        );
    }
    roundtrip(&mut flow, b"still served");
    drop(flow);
    assert!(daemon.wait_exit(WAIT).success(), "{}", daemon.log());
    assert!(daemon.log().contains("stopped"));
}

#[test]
fn default_shutdown_closes_lingering_flows_within_two_seconds() {
    let echo = echo_server();
    let mut daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    let mut flow = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut flow, b"x");
    let started = Instant::now();
    daemon.signal(Signal::INT);
    let limit = Duration::from_secs(2);
    assert!(daemon.wait_exit(limit).success());
    let elapsed = started.elapsed();
    assert!(
        (Duration::from_millis(900)..limit).contains(&elapsed),
        "{elapsed:?}"
    );
    assert!(closed(&mut flow));
}

#[test]
fn idle_daemon_exits_at_once() {
    let mut daemon = start_listening(&standard_profile(json!([])));
    let started = Instant::now();
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(!daemon.socket().exists());
    assert!(daemon.path("state").is_dir());
}

fn failed_start(mut daemon: Daemon) -> String {
    let status = daemon.wait_exit(WAIT);
    assert!(!status.success());
    daemon.log()
}

#[test]
fn invalid_configuration_is_refused_at_startup() {
    let log = failed_start(Daemon::spawn(
        "{\n  \"nodes\": [{\"type\": \"socks\", \"name\": \"in\"}]\n}",
        &[],
    ));
    assert!(log.contains("config.jsonc:2:"), "{log}");
    assert!(log.contains("is invalid; not starting"), "{log}");
    let log = failed_start(Daemon::spawn("{ \"nodes\": [", &[]));
    assert!(log.contains("config.jsonc:1:"), "{log}");
}

#[test]
fn missing_configuration_is_reported() {
    let mut daemon = Daemon::spawn("{}", &["--config", "/nonexistent/rivulet.jsonc"]);
    assert!(!daemon.wait_exit(WAIT).success());
    assert!(
        daemon
            .log()
            .contains("cannot read /nonexistent/rivulet.jsonc"),
        "{}",
        daemon.log()
    );
}

#[test]
fn occupied_port_is_reported() {
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut config = listening(&standard_profile(json!([])));
    config.device["inbounds"][2]["listen_port"] = taken.local_addr().unwrap().port().into();
    let log = failed_start(config.spawn(&[]));
    assert!(log.contains("cannot start inbound 'http-in'"), "{log}");
    assert!(log.to_lowercase().contains("in use"), "{log}");
}

#[test]
fn second_instance_is_refused() {
    let echo = echo_server();
    let first = start_listening(&standard_profile(json!([])));
    let ports = first.ports();
    let dir = tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in(first.dir.path())
        .unwrap();
    // Same runtime directory, different everything else.
    let mut second = Command::new(BIN)
        .args(["--runtime-dir"])
        .arg(first.path("run"))
        .arg("--state-dir")
        .arg(dir.path().join("state"))
        .arg("--config-dir")
        .arg(dir.path())
        .args(["run", "--config"])
        .arg(first.config_file())
        .env_remove("RIVULET_SOCKET")
        .output()
        .unwrap();
    assert!(!second.status.success());
    let stderr = String::from_utf8(std::mem::take(&mut second.stderr)).unwrap();
    assert!(
        stderr.contains("another rivulet is already running"),
        "{stderr}"
    );
    // The first one is unaffected.
    roundtrip(&mut socks5(ports.socks(), echo).unwrap(), b"first");
    assert_eq!(first.generation(), 1);
}

#[test]
fn clients_explain_a_missing_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(BIN)
        .arg("--runtime-dir")
        .arg(dir.path())
        .arg("status")
        .env_remove("RIVULET_SOCKET")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("rivulet is not running"), "{stderr}");
}

#[test]
fn paths_follow_xdg_and_overrides() {
    let run = |envs: &[(&str, &str)]| -> Value {
        let mut command = Command::new(BIN);
        command.args(["paths", "--json"]);
        for var in [
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
            "RIVULET_CONFIG_DIR",
            "RIVULET_STATE_DIR",
            "RIVULET_CACHE_DIR",
            "RIVULET_RUNTIME_DIR",
        ] {
            command.env_remove(var);
        }
        command.envs(envs.iter().copied());
        let out = command.output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };
    if rustix::process::geteuid().is_root() {
        return; // System directories apply; covered by unit tests.
    }
    // With a directory given, not those of a kernel that runs here.
    let paths = run(&[
        ("HOME", "/home/someone"),
        ("XDG_RUNTIME_DIR", "/run/user/1234"),
        ("RIVULET_CACHE_DIR", "/xdg/cache/rivulet"),
    ]);
    assert_eq!(paths["scope"], "user");
    assert_eq!(
        paths["config_file"],
        "/home/someone/.config/rivulet/config.jsonc"
    );
    assert_eq!(paths["state_dir"], "/home/someone/.local/state/rivulet");
    assert_eq!(paths["cache_dir"], "/xdg/cache/rivulet");
    assert_eq!(paths["socket"], "/run/user/1234/rivulet/control.sock");

    let paths = run(&[
        ("HOME", "/home/someone"),
        ("TMPDIR", "/tmp/private"),
        ("RIVULET_STATE_DIR", "/override/state"),
    ]);
    assert_eq!(paths["state_dir"], "/override/state");
    // macOS gives each user a private one.
    let runtime = if cfg!(target_os = "macos") {
        "/tmp/private/rivulet".to_owned()
    } else {
        format!("/tmp/rivulet-{}", rustix::process::geteuid().as_raw())
    };
    assert_eq!(paths["runtime_dir"], runtime);
    let text = Command::new(BIN)
        .args(["--cache-dir", "/flag/cache", "paths"])
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("cache dir    /flag/cache"), "{text}");
}

/// A shell completes commands from the executable and names from the kernel.
#[test]
fn a_shell_completes_commands_and_names() {
    let daemon = start_listening(&standard_profile(json!([])));
    let socket = daemon.socket();
    let all = |runtime: &Path, words: &[&str]| {
        let out = Command::new(BIN)
            .env("COMPLETE", "fish")
            .env_remove("RIVULET_SOCKET")
            .args(["--", "rivulet", "--runtime-dir"])
            .arg(runtime)
            .args(words)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    // fish shows what follows a tab as the description.
    let complete = |runtime: &Path, words: &[&str]| {
        all(runtime, words)
            .lines()
            .map(|l| l.split('\t').next().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let runtime = socket.parent().unwrap();
    assert_eq!(complete(runtime, &["over"]), ["overlays"]);
    assert_eq!(complete(runtime, &["groups", "select", ""]), ["proxy"]);
    let state = daemon.json(&["groups", "list"]);
    let members = complete(runtime, &["groups", "select", "proxy", ""]);
    assert!(
        members.contains(&"a".into()) && members.contains(&"b".into()),
        "{members:?} of {state}"
    );
    assert_eq!(
        complete(runtime, &["groups", "select", "proxy", "b"]),
        ["b"]
    );
    assert_eq!(
        complete(runtime, &["groups", "select", "'proxy'", "b"]),
        ["b"]
    );
    assert!(complete(runtime, &["mode", ""]).contains(&"rule".into()));
    // Options only where there is nothing else, or once a dash is typed.
    assert!(!all(runtime, &["mode", ""]).contains("--actor"));
    assert!(all(runtime, &["mode", "--"]).contains("--actor"));
    assert!(all(runtime, &["status", ""]).contains("--all"));
    // Quietly no names without a kernel.
    let none = tempfile::tempdir().unwrap();
    let offered = complete(none.path(), &["groups", "select", ""]);
    assert!(offered.iter().all(|w| w.starts_with('-')), "{offered:?}");
}

/// The commands that name files speak of the kernel that answers, not of the
/// files a kernel of this user would use.
#[test]
fn paths_and_checks_follow_the_running_kernel() {
    let daemon = start_listening(&standard_profile(json!([])));
    let home = tempfile::tempdir().unwrap();
    let stale = home.path().join(".config/rivulet");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("config.jsonc"), r#"{"outbounds": []}"#).unwrap();
    let run = |runtime: &Path, args: &[&str]| {
        let mut command = Command::new(BIN);
        for (name, _) in std::env::vars().filter(|(n, _)| n.starts_with("RIVULET_")) {
            command.env_remove(name);
        }
        command
            .env("HOME", home.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CACHE_HOME")
            .arg("--runtime-dir")
            .arg(runtime)
            .args(args)
            .output()
            .unwrap()
    };
    let both = |out: &std::process::Output| {
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };
    let socket = daemon.socket();
    let runtime = socket.parent().unwrap();
    let file = daemon.config_file();

    let out = run(runtime, &["paths"]);
    let text = both(&out);
    assert!(
        text.starts_with(&format!("kernel       running, pid {}\n", daemon.pid()))
            && text.contains(&format!("config file  {}\n", file.display())),
        "{text}"
    );
    let value: Value = serde_json::from_slice(&run(runtime, &["paths", "--json"]).stdout).unwrap();
    assert_eq!(value["config_file"], file.to_str().unwrap());
    assert_eq!(value["state_dir"], daemon.path("state").to_str().unwrap());
    assert_eq!(value["kernel"]["pid"], daemon.pid());

    let out = run(runtime, &["config", "check"]);
    assert!(out.status.success(), "{}", both(&out));
    assert!(both(&out).contains(&format!("{} is valid", file.display())));
    let out = run(runtime, &["config", "plan"]);
    assert!(out.status.success(), "{}", both(&out));

    // Root's file: says so and what to do, and the kernel still plans it.
    if !rustix::process::geteuid().is_root() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| {
            std::fs::set_permissions(daemon.path("state"), PermissionsExt::from_mode(mode)).unwrap()
        };
        mode(0o000);
        let text = both(&run(runtime, &["config", "check"]));
        mode(0o700);
        assert!(
            text.contains("sudo rivulet config check") && !text.contains(".config"),
            "{text}"
        );
    }

    // Without a kernel, this user's files as before.
    let none = tempfile::tempdir().unwrap();
    let text = both(&run(none.path(), &["paths"]));
    assert!(
        text.starts_with("kernel       rivulet is not running")
            && text.contains(&format!("config file  {}", stale.display())),
        "{text}"
    );
    let text = both(&run(none.path(), &["config", "check"]));
    assert!(text.contains(stale.to_str().unwrap()), "{text}");
}

#[test]
fn examples_pass_the_local_check() {
    for entry in std::fs::read_dir(examples()).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_none_or(|ext| ext != "jsonc") {
            continue;
        }
        let state = tempfile::tempdir().unwrap();
        let device = file.with_extension("device.json");
        std::fs::copy(&device, state.path().join("device.jsonc"))
            .unwrap_or_else(|e| panic!("{}: {e}", device.display()));
        let out = Command::new(BIN)
            .arg("--state-dir")
            .arg(state.path())
            .args(["config", "check"])
            .arg(&file)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{}: {stdout}{}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.contains("is valid"), "{stdout}");
    }
    let out = Command::new(BIN)
        .args(["--json", "config", "check"])
        .arg(examples().join("selector.jsonc"))
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["valid"], true);
    assert!(report["checks"].is_array());
}

#[test]
fn check_reports_every_problem_with_its_location() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bad.jsonc");
    std::fs::write(
        &file,
        "{\n  \"nodes\": [{\"type\": \"warp\", \"name\": \"x\"}],\n  \"final\": \"y\"\n}\n",
    )
    .unwrap();
    let out = Command::new(BIN)
        .args(["config", "check"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let shown = file.display().to_string();
    assert!(stderr.contains(&format!("{shown}:2:")), "{stderr}");
    assert!(stderr.contains(&format!("{shown}:3:")), "{stderr}");
    assert!(stderr.contains("is invalid (2 problems)"), "{stderr}");
    // A missing rule-set file is caught too.
    std::fs::write(
        &file,
        r#"{"nodes": [{"type": "direct", "name": "d"}],
            "rule_sets": [{"name": "s", "format": "source", "path": "missing.json"}],
                      "rules": [{"rule_set": "s", "to": "d"}], "final": "d"}"#,
    )
    .unwrap();
    let out = Command::new(BIN)
        .args(["config", "check"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("rule set 's'"));
}

#[test]
fn logs_never_contain_credentials() {
    use std::io::{Read, Write};
    const SECRET: &str = "e2e-secret-value";
    // base64("e2e-user:e2e-secret-value")
    const BASIC: &str = "ZTJlLXVzZXI6ZTJlLXNlY3JldC12YWx1ZQ==";
    let web = http_server("authenticated");
    let users = json!([{"username": "e2e-user", "password": SECRET}]);
    let mut config = listening(&standard_profile(json!([])));
    config.device["inbounds"][2]["users"] = users.clone();
    let daemon = config.start_with(&["--log-level", "trace"]);
    let ports = daemon.ports();
    for auth in [Some(BASIC), Some("d3Jvbmc6d3Jvbmc="), None] {
        let mut s = std::net::TcpStream::connect(ports.http()).unwrap();
        s.set_read_timeout(Some(WAIT)).unwrap();
        let header = auth
            .map(|a| format!("Proxy-Authorization: Basic {a}\r\n"))
            .unwrap_or_default();
        write!(
            s,
            "GET http://{web}/ HTTP/1.1\r\nHost: {web}\r\n{header}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        s.read_to_string(&mut response).unwrap();
        let expected = if auth == Some(BASIC) { "200" } else { "407" };
        assert!(
            response.starts_with(&format!("HTTP/1.1 {expected}")),
            "{response}"
        );
    }
    // Rejected reloads and applies do not echo the configuration either.
    config.device["inbounds"][2]["users"][0]["password"] = json!(12345);
    config.device["inbounds"][2]["users"][0]["note"] = json!(SECRET);
    let invalid = daemon.write_file("bad-device.json", &config.device);
    let out = daemon.cli(&["device", "set", invalid.to_str().unwrap()]);
    assert!(!out.status.success());
    let diagnostics = String::from_utf8_lossy(&out.stderr);
    assert!(!diagnostics.contains(SECRET) && !diagnostics.contains(BASIC));
    let log = daemon.log();
    assert!(!log.contains(SECRET) && !log.contains(BASIC), "{log}");
    assert!(log.contains("flow opened"), "{log}");
    // The log kept for `rivulet logs` is the same.
    let kept = daemon.ok(&["logs", "-n", "1000"]);
    assert!(!kept.contains(SECRET) && !kept.contains(BASIC), "{kept}");
    assert!(kept.contains("flow opened"), "{kept}");
}

/// What a kernel remembers tells where its user has been.
#[cfg(unix)]
#[test]
fn other_users_read_nothing_the_kernel_remembers() {
    use std::os::unix::fs::PermissionsExt;
    fn open_files(dir: &Path, open: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let mode = entry.metadata().unwrap().permissions().mode();
            if entry.file_type().unwrap().is_dir() {
                // What is inside a closed directory is closed.
                if mode & 0o011 != 0 {
                    open_files(&entry.path(), open);
                }
            } else if mode & 0o044 != 0 {
                open.push(entry.file_name().into_string().unwrap());
            }
        }
    }
    let mut profile = standard_profile(json!([{"domain": ["blocked.test"], "to": "block"}]));
    profile["dns"] = json!({"servers": [{"type": "fakeip", "name": "f"}], "final": "f"});
    profile["subscriptions"] =
        json!([{"name": "feed", "type": "remote", "url": "http://127.0.0.1:9/feed"}]);
    let mut daemon = listening(&profile).spawn(&[]);
    daemon.wait_ready();
    let proxy = daemon.ports().socks();
    let echo = echo_server();
    roundtrip(&mut socks5(proxy, echo).unwrap(), b"seen");
    assert!(socks5_domain(proxy, "blocked.test", 443).is_err());
    daemon.rpc(
        "dns.query",
        json!({"domain": "seen.test", "origin": "hijack", "query_type": "A"}),
    );
    daemon.ok(&["config", "apply", daemon.config_file().to_str().unwrap()]);
    daemon.signal(Signal::TERM);
    daemon.wait_exit(Duration::from_secs(20));
    assert!(daemon.path("cache/fakeip.json").exists());
    assert!(daemon.path("state/timeline").exists());
    assert!(daemon.path("state/insight").exists());
    let mut open = Vec::new();
    for dir in ["state", "cache"] {
        open_files(&daemon.path(dir), &mut open);
    }
    // The test wrote this one.
    open.retain(|file| file != "device.jsonc");
    assert!(open.is_empty(), "{open:?}");
}
