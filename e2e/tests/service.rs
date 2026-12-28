//! `rivulet service` as root, with the real service manager (launchd or
//! systemd) and a TUN inbound: the supervisor restores the network and
//! restarts a hung (`SIGSTOP`) or killed (`kill -9`) kernel, and
//! `uninstall --purge` leaves nothing behind. Only for the test VMs.
//!
//! On Linux the service runs in a network namespace of its own (a systemd
//! drop-in sets `NetworkNamespacePath`), so the VM's own network is never
//! touched; there `strict_route` makes the journaled change (an
//! `unreachable` rule for IPv6). On macOS the TUN routes the VM's traffic
//! and the journaled change is the scoped default route.
mod support;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use support::*;

/// Longer than a check interval plus the hang timeout plus a restart.
const SLOW: Duration = Duration::from_secs(60);

fn output(program: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(program).args(args).output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn rivulet(args: &[&str]) -> (bool, String) {
    let mut command = Command::new(BIN);
    for var in [
        "RIVULET_SOCKET",
        "RIVULET_CONFIG_DIR",
        "RIVULET_STATE_DIR",
        "RIVULET_CACHE_DIR",
        "RIVULET_RUNTIME_DIR",
    ] {
        command.env_remove(var);
    }
    let out = command.args(args).output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn status(state_dir: &Path) -> Value {
    std::fs::read(state_dir.join("supervisor.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

fn kernel(s: &Value) -> Option<i32> {
    s["kernel_pid"].as_i64().map(|p| p as i32)
}

fn wait_for(state_dir: &Path, what: &str, mut condition: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + SLOW;
    loop {
        let s = status(state_dir);
        if condition(&s) {
            return s;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {s}\n{}",
            platform::log()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn running(s: &Value) -> bool {
    s["state"] == "running" && kernel(s).is_some()
}

fn signal(pid: i32, signal: Signal) {
    rustix::process::kill_process(rustix::process::Pid::from_raw(pid).unwrap(), signal).unwrap();
}

#[test]
fn install_without_root_reports_permission_denied_as_json() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let (success, output) = rivulet(&["service", "install", "--json"]);
    assert!(!success);
    let reply: Value = serde_json::from_str(&output).expect(&output);
    assert_eq!(reply["error"]["reason_code"], "service.permission_denied");
    assert_eq!(reply["error"]["params"], json!({}));
}

#[test]
#[ignore = "needs root and installs a system service; run in the test VMs"]
fn service_supervises_and_uninstalls_cleanly() {
    assert!(rustix::process::geteuid().is_root(), "run as root");
    let dir = tempfile::Builder::new()
        .prefix("rvsvc")
        .tempdir_in("/tmp")
        .unwrap();
    let config = dir.path().join("config.jsonc");
    let (profile, device) = platform::config();
    std::fs::write(&config, profile.to_string()).unwrap();
    let config = config.to_str().unwrap().to_owned();
    // Nothing left from an earlier run.
    let _ = rivulet(&["service", "uninstall", "--purge"]);
    platform::prepare();
    let result = std::panic::catch_unwind(|| checks(&config, &device));
    let (removed, text) = rivulet(&["service", "uninstall", "--purge"]);
    platform::finish();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert!(removed, "{text}");
    // Nothing remains: the service, its files, its directories, the
    // network changes.
    platform::assert_gone();
    for path in platform::leftovers() {
        assert!(!path.exists(), "{} remains", path.display());
    }
}

fn checks(config: &str, device: &Value) {
    let state = platform::state_dir();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("device.jsonc"), device.to_string()).unwrap();
    platform::plant_old_service();
    let (ok, text) = rivulet(&["service", "install", "--config", config]);
    assert!(ok, "{text}");
    platform::assert_old_service_replaced(&text);
    let first = wait_for(&state, "the kernel to run", running);
    platform::wait_applied();
    let (ok, text) = rivulet(&["service", "status"]);
    assert!(ok && text.contains("supervisor: running"), "{text}");

    // Hung: killed, the network restored, started again.
    let pid = kernel(&first).unwrap();
    let stopped = Instant::now();
    signal(pid, Signal::STOP);
    let second = wait_for(&state, "a new kernel after the hang", |s| {
        running(s) && kernel(s) != Some(pid)
    });
    let took = stopped.elapsed();
    assert!(took < Duration::from_secs(35), "{took:?}");
    let reason = second["last_failure"]["reason"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(reason.contains("hung"), "{reason}");
    platform::wait_applied();
    assert_eq!(platform::log().matches("supervisor: reverted").count(), 1);

    // Killed: the same.
    let pid = kernel(&second).unwrap();
    signal(pid, Signal::KILL);
    let third = wait_for(&state, "a new kernel after kill -9", |s| {
        running(s) && kernel(s) != Some(pid)
    });
    assert!(
        third["last_failure"]["reason"]
            .as_str()
            .unwrap()
            .contains("SIGKILL")
    );
    platform::wait_applied();
    assert_eq!(platform::log().matches("supervisor: reverted").count(), 2);
    let (ok, text) = rivulet(&["service", "status"]);
    assert!(ok && text.contains("2 restarts"), "{text}");
    eprintln!("hang noticed and recovered in {took:?}");

    // Installed again with the same settings: the running service is
    // upgraded in place. The supervisor keeps its process (it replaced
    // itself with the copied program), the kernel is new, and nothing in
    // the network was undone.
    let supervisor = third["pid"].as_i64().unwrap();
    let before = kernel(&third);
    let (ok, text) = rivulet(&["service", "install", "--config", config]);
    assert!(ok && text.contains("upgraded"), "{text}");
    let fourth = wait_for(&state, "the upgraded kernel", |s| {
        running(s) && kernel(s) != before
    });
    assert_eq!(fourth["pid"].as_i64().unwrap(), supervisor, "{fourth}");
    platform::wait_applied();
    let log = platform::log();
    assert_eq!(log.matches("supervisor: reverted").count(), 2, "{log}");
    assert!(log.contains("took over after an upgrade"), "{log}");
    assert!(Path::new("/usr/local/libexec/rivulet/rivulet").exists());
    // The new kernel is watched. The old one may still be finishing its
    // connections (on macOS the VM's own traffic goes through the TUN): it
    // is stopped too before the network is restored.
    let old = before.unwrap();
    let pid = kernel(&fourth).unwrap();
    signal(pid, Signal::KILL);
    wait_for(&state, "a kernel after killing the upgraded one", |s| {
        running(s) && kernel(s) != Some(pid)
    });
    assert!(
        rustix::process::test_kill_process(rustix::process::Pid::from_raw(old).unwrap()).is_err(),
        "the old kernel {old} outlived the restart"
    );
    platform::wait_applied();
    assert_eq!(platform::log().matches("supervisor: reverted").count(), 3);
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    /// The two keys: a process that took over uses the other one.
    const DNS_KEYS: [&str; 2] = [
        "State:/Network/Service/82EBE82F-74D3-4074-B5D2-728A635F0475/DNS",
        "State:/Network/Service/82EBE82F-74D3-4074-B5D2-728A635F0476/DNS",
    ];

    pub fn config() -> (Value, Value) {
        (
            json!({"final":"direct","dns":{"servers":[{"name":"sys","type":"system"}],"final":"sys"}}),
            json!({"capture":{"tun":true},"tun":{"name":"tun-in",
                "address": ["172.19.0.1/30"],
                "auto_route": true,
                "block_when_down": true,
            }}),
        )
    }
    pub fn state_dir() -> PathBuf {
        "/usr/local/var/lib/rivulet".into()
    }
    pub fn prepare() {}
    pub fn finish() {}
    pub fn log() -> String {
        std::fs::read_to_string("/usr/local/var/log/rivulet/rivulet.log").unwrap_or_default()
    }
    const OLD_PLIST: &str = "/Library/LaunchDaemons/rivulet.plist";
    /// A service as earlier builds installed it, under the label `rivulet`.
    pub fn plant_old_service() {
        std::fs::write(
            OLD_PLIST,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>rivulet</string>
	<key>ProgramArguments</key>
	<array>
		<string>/bin/sleep</string>
		<string>3600</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
"#,
        )
        .unwrap();
        let (ok, text) = output("launchctl", &["bootstrap", "system", OLD_PLIST]);
        assert!(ok, "{text}");
        let (ok, text) = rivulet(&["service", "status"]);
        assert!(ok && text.contains("old label rivulet"), "{text}");
    }
    pub fn assert_old_service_replaced(install: &str) {
        assert!(
            install.contains(&format!("replaced {OLD_PLIST}")),
            "{install}"
        );
        assert!(!Path::new(OLD_PLIST).exists());
        let (loaded, _) = output("launchctl", &["print", "system/rivulet"]);
        assert!(!loaded, "launchd still knows the old service");
    }
    fn key_exists() -> bool {
        DNS_KEYS.iter().any(|key| {
            use std::io::Write;
            let mut child = Command::new("scutil")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            writeln!(child.stdin.take().unwrap(), "show {key}").unwrap();
            let out = child.wait_with_output().unwrap();
            !String::from_utf8_lossy(&out.stdout).contains("No such key")
        })
    }
    fn routes() -> String {
        output("netstat", &["-rn", "-f", "inet"]).1
    }
    fn scoped() -> bool {
        routes()
            .lines()
            .any(|l| l.starts_with("default") && l.contains("1cI"))
    }
    /// `tun.block_when_down` works in the job as it is installed.
    fn refuses() -> bool {
        routes()
            .lines()
            .any(|l| l.starts_with("0/1 ") && l.contains("utun5256"))
    }
    /// The TUN routes, those behind them that refuse, the system DNS and the
    /// scoped default route are in place, and traffic flows through the new
    /// kernel.
    pub fn wait_applied() {
        wait_until("the network changes", || {
            routes().lines().any(|l| l.starts_with("0/2 ")) && refuses() && key_exists() && scoped()
        });
        let (ok, text) = output(
            "curl",
            &[
                "-sS",
                "-o",
                "/dev/null",
                "-m",
                "10",
                "-w",
                "%{http_code}",
                "http://example.com/",
            ],
        );
        assert!(ok && text.trim() == "200", "{text}");
    }
    pub fn assert_gone() {
        assert!(
            !routes().lines().any(|l| l.starts_with("0/1 ")),
            "{}",
            routes()
        );
        assert!(!output("ifconfig", &["utun5256"]).0);
        let (_, rules) = output("pfctl", &["-a", "com.apple/dev.rivulet.block", "-sr"]);
        assert!(!rules.contains("rivulet"), "{rules}");
        assert!(!key_exists());
        assert!(!scoped(), "{}", routes());
        let (loaded, _) = output("launchctl", &["print", "system/dev.rivulet.service"]);
        assert!(!loaded, "launchd still knows the service");
    }
    pub fn leftovers() -> Vec<PathBuf> {
        [
            "/Library/LaunchDaemons/dev.rivulet.service.plist",
            "/Library/LaunchDaemons/rivulet.plist",
            "/usr/local/libexec/rivulet",
            "/usr/local/var/log/rivulet",
            "/usr/local/var/lib/rivulet",
            "/usr/local/var/cache/rivulet",
            "/var/run/rivulet",
        ]
        .map(PathBuf::from)
        .to_vec()
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;

    const NETNS: &str = "rivulet-svc";
    /// When this run started: the journal keeps earlier runs.
    static SINCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    const DROP_IN: &str = "/etc/systemd/system/rivulet.service.d";

    fn run(program: &str, args: &[&str]) {
        let (ok, text) = output(program, args);
        assert!(ok, "{program} {args:?}: {text}");
    }
    fn ip(args: &[&str]) -> String {
        let mut all = vec!["-n", NETNS];
        all.extend_from_slice(args);
        output("ip", &all).1
    }

    pub fn config() -> (Value, Value) {
        (
            json!({"final":"direct"}),
            json!({"capture":{"tun":true},"tun":{"name":"tun-in",
                "interface_name": "rvsvc0",
                "address": ["172.19.0.1/30"],
                "auto_route": true,
                "system_dns": false,
                "strict_route": true,
                "block_when_down": true,
            }}),
        )
    }
    pub fn state_dir() -> PathBuf {
        "/var/lib/rivulet".into()
    }
    /// A network namespace with a default route, and a drop-in that runs
    /// the service in it.
    pub fn prepare() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        SINCE.set(format!("@{now}")).unwrap();
        let _ = output("ip", &["netns", "delete", NETNS]);
        run("ip", &["netns", "add", NETNS]);
        for args in [
            &["link", "set", "lo", "up"][..],
            &["link", "add", "d0", "type", "dummy"],
            &["addr", "add", "10.98.0.1/24", "dev", "d0"],
            &["link", "set", "d0", "up"],
            &["route", "add", "default", "via", "10.98.0.2"],
        ] {
            let mut all = vec!["-n", NETNS];
            all.extend_from_slice(args);
            run("ip", &all);
        }
        std::fs::create_dir_all(DROP_IN).unwrap();
        std::fs::write(
            format!("{DROP_IN}/test-netns.conf"),
            format!("[Service]\nNetworkNamespacePath=/run/netns/{NETNS}\n"),
        )
        .unwrap();
    }
    /// systemd's unit kept its name: nothing to migrate.
    pub fn plant_old_service() {}
    pub fn assert_old_service_replaced(_install: &str) {}
    pub fn finish() {
        let _ = std::fs::remove_dir_all(DROP_IN);
        let _ = output("systemctl", &["daemon-reload"]);
        assert_gone_in_netns();
        let _ = output("ip", &["netns", "delete", NETNS]);
    }
    pub fn log() -> String {
        let since = SINCE.get().map_or("today", String::as_str);
        output(
            "journalctl",
            &["-u", "rivulet", "--no-pager", "-o", "cat", "--since", since],
        )
        .1
    }
    fn unreachable() -> bool {
        ip(&["-6", "rule"]).contains("unreachable")
    }
    pub fn wait_applied() {
        wait_until("the network changes", || {
            ip(&["link"]).contains("rvsvc0") && unreachable() && refuses()
        });
    }
    /// `tun.block_when_down` works in the unit as it is installed.
    fn refuses() -> bool {
        let table = ["nft", "list", "table", "inet", "rivulet_block"];
        let mut all = vec!["netns", "exec", NETNS];
        all.extend_from_slice(&table);
        output("ip", &all).0
    }
    fn assert_gone_in_netns() {
        assert!(!ip(&["link"]).contains("rvsvc0"), "{}", ip(&["link"]));
        assert!(!unreachable(), "{}", ip(&["-6", "rule"]));
        assert!(!refuses());
    }
    pub fn assert_gone() {
        let (_, text) = output(
            "systemctl",
            &["show", "rivulet.service", "--property=LoadState"],
        );
        assert_eq!(text.trim(), "LoadState=not-found");
    }
    pub fn leftovers() -> Vec<PathBuf> {
        [
            "/etc/systemd/system/rivulet.service",
            "/etc/systemd/system/multi-user.target.wants/rivulet.service",
            "/usr/local/libexec/rivulet",
            "/var/lib/rivulet",
            "/var/cache/rivulet",
            "/run/rivulet",
        ]
        .map(PathBuf::from)
        .to_vec()
    }
}
