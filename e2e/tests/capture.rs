//! Device capture over the control socket. System changes are VM-only.
mod support;

use serde_json::json;
use support::*;

#[test]
fn off_persists_without_changing_the_configuration() {
    let config = standard_profile(json!([])).to_string();
    let mut daemon = Daemon::spawn(&config, &[]);
    daemon.wait_ready();
    let status = daemon.json(&["capture", "status"]);
    assert_eq!(status["desired"], json!({"system_proxy":false,"tun":false}));
    assert_eq!(status["actual"], json!({"system_proxy":false,"tun":false}));
    assert!(status["device_name"].is_string());

    let result = daemon.cli(&[
        "capture",
        "set",
        "system-proxy",
        "on",
        "--inbound",
        "absent",
    ]);
    assert!(!result.status.success());
    let result = daemon.cli(&["capture", "set", "tun", "on", "--inbound", "mixed-in"]);
    assert!(!result.status.success());
    assert_eq!(daemon.json(&["capture", "status"]), status);
    assert!(!daemon.path("state/device.jsonc").exists());
    assert_eq!(daemon.json(&["capture", "set", "tun", "off"]), status);
    assert!(daemon.path("state/device.jsonc").exists());
    assert_eq!(
        std::fs::read_to_string(daemon.config_file()).unwrap(),
        config
    );
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use rivulet_control::{Event, Update, types::CaptureStatus};
    use rustix::process::{Pid, kill_process};
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixStream,
        process::Command,
        time::{Duration, Instant},
    };

    fn system(program: &str, args: &[&str]) -> String {
        let out = Command::new(program).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn proxies() -> String {
        system("/usr/sbin/scutil", &["--proxy"])
    }

    #[test]
    #[ignore = "changes system proxy settings; run as root only in sandbox-mac"]
    fn disabling_the_target_restores_the_system_proxy() {
        let original = proxies();
        let daemon = FixtureConfig {
            profile: standard_profile(json!([])),
            device: json!({"proxy":{"name":"local","port":0}}),
        }
        .start();
        let enabled = daemon.json(&["capture", "set", "system-proxy", "on", "--inbound", "local"]);
        assert_eq!(enabled["system_proxy"]["owned"], true);
        daemon.set_device(json!({"proxy":{"enabled":false,"name":"local","port":0}}));
        wait_until("original system proxy", || proxies() == original);
        assert!(
            !daemon
                .cli(&["capture", "set", "system-proxy", "on", "--inbound", "local"])
                .status
                .success()
        );
    }

    fn stored_proxies(id: &str) -> Vec<u8> {
        let out = Command::new("/usr/bin/plutil")
            .args([
                "-extract",
                &format!("NetworkServices.{id}.Proxies"),
                "xml1",
                "-o",
                "-",
                "/Library/Preferences/SystemConfiguration/preferences.plist",
            ])
            .output()
            .unwrap();
        // Some services start without a Proxies dictionary.
        if out.status.success() {
            out.stdout
        } else {
            Vec::new()
        }
    }

    struct RestoreHttp(String);
    impl Drop for RestoreHttp {
        fn drop(&mut self) {
            let _ = Command::new("/usr/sbin/networksetup")
                .args(["-setwebproxystate", &self.0, "on"])
                .status();
        }
    }

    type Updates = Box<dyn Iterator<Item = serde_json::Value>>;

    fn capture_events(daemon: &Daemon) -> Updates {
        let mut socket = UnixStream::connect(daemon.socket()).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        writeln!(
            socket,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "events.subscribe",
                "params": {"kinds": ["capture_changed"]},
            })
        )
        .unwrap();
        let mut updates = BufReader::new(socket)
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(&line.unwrap()).unwrap());
        assert_eq!(updates.next().unwrap()["result"], json!({}));
        Box::new(updates)
    }

    /// The next external `capture_changed` whose status passes `wanted`.
    fn external_change(
        updates: &mut Updates,
        wanted: impl Fn(&CaptureStatus) -> bool,
    ) -> CaptureStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            assert!(Instant::now() < deadline, "external capture change");
            let line = updates.next().expect("event stream closed");
            let update: Update = serde_json::from_value(line["params"].clone()).unwrap();
            if let Update::Event(notice) = update
                && let Event::CaptureChanged(change) = notice.event
                && change.external
                && wanted(&change.status)
            {
                return change.status;
            }
        }
    }

    /// Runs `args` while the device settings cannot be saved; the change
    /// must fail and leave capture as it was.
    fn failed_save(daemon: &Daemon, args: &[&str]) {
        let before = daemon.json(&["capture", "status"]);
        let temporary = daemon.path("state/device.jsonc");
        let saved = daemon.path("state/device.saved");
        if temporary.exists() {
            std::fs::rename(&temporary, &saved).unwrap();
        }
        std::fs::create_dir(&temporary).unwrap();
        let failed = daemon.cli(args);
        assert!(!failed.status.success(), "{args:?}");
        assert!(!failed.stderr.is_empty());
        std::fs::remove_dir(&temporary).unwrap();
        if saved.exists() {
            std::fs::rename(&saved, temporary).unwrap();
        }
        wait_until("capture to roll back after a failed save", || {
            daemon.json(&["capture", "status"]) == before
        });
    }

    fn switches(status: &serde_json::Value) -> (bool, bool) {
        let on = |way: &str| status["actual"][way].as_bool().unwrap();
        (on("system_proxy"), on("tun"))
    }

    fn routed(ip: &str) -> bool {
        let out = Command::new("/sbin/route")
            .args(["-n", "get", ip])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains("interface: utun")
    }

    #[test]
    #[ignore = "changes system proxy settings; run as root only in sandbox-mac"]
    fn macos_proxy_round_trip_external_change_and_crash() {
        let original = proxies();
        let mut daemon =
            listening(&standard_profile(json!([]))).supervise(&["--max-restarts", "0"]);
        daemon.wait_ready();
        let before = daemon.json(&["capture", "status"]);
        let services: Vec<_> = before["system_proxy"]["services"]
            .as_array()
            .unwrap()
            .iter()
            .map(|service| {
                let id = service["id"].as_str().unwrap();
                (id, stored_proxies(id))
            })
            .collect();
        assert!(!services.is_empty(), "{before}");
        let mut updates = capture_events(&daemon);

        // Two mixed or HTTP inbounds: the system proxy needs one named.
        let result = daemon.cli(&["capture", "set", "system-proxy", "on"]);
        assert!(!result.status.success());
        assert_eq!(proxies(), original);

        let mixed = daemon.listen_addr("mixed-in");
        let enabled = daemon.json(&[
            "capture",
            "set",
            "system-proxy",
            "on",
            "--inbound",
            "mixed-in",
        ]);
        assert_eq!(enabled["desired"]["inbound"], "mixed-in");
        assert_eq!(switches(&enabled), (true, false), "{enabled}");
        assert_eq!(enabled["system_proxy"]["owned"], true);
        for protocol in ["http", "https", "socks"] {
            assert_eq!(enabled["system_proxy"][protocol]["port"], mixed.port());
        }
        assert_eq!(daemon.json(&["capture", "status"]), enabled);
        failed_save(&daemon, &["capture", "set", "system-proxy", "off"]);

        let service = enabled["system_proxy"]["services"][0]["name"]
            .as_str()
            .unwrap();
        let restore_http = RestoreHttp(service.into());
        system(
            "/usr/sbin/networksetup",
            &["-setwebproxystate", service, "off"],
        );
        let observed = external_change(&mut updates, |status| {
            !status.system_proxy.as_ref().unwrap().http.enabled
        });
        assert!(!observed.system_proxy.unwrap().owned);
        assert_eq!(observed.actual.system_proxy, Some(false));
        assert!(
            !daemon.json(&["capture", "status"])["system_proxy"]["http"]["enabled"]
                .as_bool()
                .unwrap()
        );
        drop(restore_http);

        let disabled = daemon.json(&["capture", "set", "system-proxy", "off"]);
        assert_eq!(switches(&disabled), (false, false));
        wait_until("the original effective proxy", || proxies() == original);
        for (id, value) in &services {
            assert_eq!(stored_proxies(id), *value);
        }

        let enabled = daemon.json(&[
            "capture",
            "set",
            "system-proxy",
            "on",
            "--inbound",
            "http-in",
        ]);
        assert_eq!(switches(&enabled), (true, false), "{enabled}");
        assert_eq!(enabled["system_proxy"]["socks"]["enabled"], false);
        let pid = daemon.json(&["status"])["pid"].as_i64().unwrap() as i32;
        kill_process(Pid::from_raw(pid).unwrap(), Signal::KILL).unwrap();
        wait_until("the supervisor to restore the original proxy", || {
            !daemon.path("state/tun-journal.json").exists() && proxies() == original
        });
        for (id, value) in &services {
            assert_eq!(stored_proxies(id), *value);
        }
        assert!(daemon.log().contains("reverted system proxy settings"));
    }

    /// Every pair of switch states, each reached from another by turning
    /// one switch, with a failed save rolling back each switch.
    #[test]
    #[ignore = "changes routes and system proxy settings; run as root only in sandbox-mac"]
    fn macos_switches_turn_independently() {
        let mut fixture = listening(&standard_profile(json!([])));
        fixture.device["capture"] = json!({"tun":true});
        fixture.device["tun"] = json!({"name":"vpn","address":["172.19.0.1/30"],"auto_route":true,"system_dns":false,"route_address":["198.51.100.0/24"]});
        let original = proxies();
        let daemon = fixture.start();
        wait_until("TUN capture routes", || {
            switches(&daemon.json(&["capture", "status"])) == (false, true)
        });
        let active = daemon.json(&["capture", "status"]);
        assert_eq!(active["desired"], json!({"system_proxy":false,"tun":true}));
        assert_eq!(active["tun"]["routes_present"], json!(["198.51.100.0/24"]));

        // A failed save leaves TUN up even with a route gone.
        system("/sbin/route", &["-n", "delete", "-net", "198.51.100.0/24"]);
        failed_save(&daemon, &["capture", "set", "tun", "off"]);
        let restored = daemon.json(&["capture", "status"]);
        assert_eq!(restored["desired"]["tun"], true);
        assert_eq!(
            restored["tun"]["routes_missing"],
            json!(["198.51.100.0/24"])
        );

        // Turning the system proxy on leaves TUN as it is ...
        let both = daemon.json(&[
            "capture",
            "set",
            "system-proxy",
            "on",
            "--inbound",
            "mixed-in",
        ]);
        assert_eq!(
            both["desired"],
            json!({"system_proxy":true,"tun":true,"inbound":"mixed-in"})
        );
        assert_eq!(switches(&both), (true, false), "{both}");
        assert_eq!(both["tun"]["routes_missing"], json!(["198.51.100.0/24"]));
        // ... and repeating `tun on` puts the missing route back.
        let both = daemon.json(&["capture", "set", "tun", "on"]);
        assert_eq!(switches(&both), (true, true), "{both}");
        assert_eq!(both["tun"]["routes_missing"], json!([]));
        failed_save(&daemon, &["capture", "set", "system-proxy", "off"]);
        failed_save(&daemon, &["capture", "set", "tun", "off"]);

        let proxy = daemon.json(&["capture", "set", "tun", "off"]);
        assert_eq!(switches(&proxy), (true, false), "{proxy}");
        assert!(proxy["tun"].is_null());
        assert_eq!(proxy["system_proxy"]["owned"], true);
        failed_save(&daemon, &["capture", "set", "tun", "on"]);
        assert!(daemon.json(&["capture", "status"])["tun"].is_null());

        let both = daemon.json(&["capture", "set", "tun", "on"]);
        assert_eq!(switches(&both), (true, true), "{both}");
        let tun = daemon.json(&["capture", "set", "system-proxy", "off"]);
        assert_eq!(switches(&tun), (false, true), "{tun}");
        assert_eq!(tun["desired"], json!({"system_proxy":false,"tun":true}));
        wait_until("the original proxy with TUN alone", || {
            proxies() == original
        });
        failed_save(
            &daemon,
            &[
                "capture",
                "set",
                "system-proxy",
                "on",
                "--inbound",
                "mixed-in",
            ],
        );
        assert_eq!(proxies(), original);

        let off = daemon.json(&["capture", "set", "tun", "off"]);
        assert_eq!(switches(&off), (false, false));
        assert!(off["tun"].is_null());
        assert_eq!(daemon.json(&["capture", "status"]), off);
        assert_eq!(proxies(), original);
    }

    /// With both switches on, a request through the system proxy leaves
    /// over the physical interface: one flow, from the mixed inbound, and
    /// none re-entering TUN. A request that ignores the proxy is one TUN
    /// flow. External changes to either way are reported, and a crash
    /// restores both.
    #[test]
    #[ignore = "changes routes and system proxy settings; run as root only in sandbox-mac"]
    fn macos_both_switches_capture_each_connection_once() {
        // A literal address: the VM's resolver answers with the host's FakeIP
        // addresses, which this kernel refuses as its own.
        let ip = "1.1.1.1";
        let mut fixture = listening(&standard_profile(json!([])));
        fixture.device["capture"] = json!({"system_proxy":true,"tun":true,"inbound":"mixed-in"});
        fixture.device["tun"] = json!({"name":"vpn","address":["172.19.0.1/30"],"auto_route":true,"system_dns":false,"route_address":[format!("{ip}/32"),"198.51.100.0/24"]});
        let original = proxies();
        let mut daemon = fixture.supervise(&["--max-restarts", "0"]);
        daemon.wait_ready();
        wait_until("both ways to take effect", || {
            switches(&daemon.json(&["capture", "status"])) == (true, true)
        });
        assert!(routed(ip));
        let mixed = daemon.listen_addr("mixed-in");
        let enabled = daemon.json(&["capture", "status"]);
        assert_eq!(enabled["system_proxy"]["http"]["port"], mixed.port());

        let flows = |inbound: &str| {
            let closed = daemon.json(&["flows", "closed", "--inbound", inbound]);
            let active = daemon.json(&["flows", "list", "--inbound", inbound]);
            [closed, active]
                .iter()
                .flat_map(|page| page["flows"].as_array().unwrap().clone())
                .filter(|flow| flow["destination"] == format!("{ip}:80"))
                .count()
        };
        let get = |proxy: Option<String>| {
            let url = format!("http://{ip}/");
            let mut args = vec![
                "-s",
                "--max-time",
                "10",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
            ];
            if let Some(proxy) = &proxy {
                args.extend(["-x", proxy]);
            }
            args.push(&url);
            let out = Command::new("curl").args(&args).output().unwrap();
            let code = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.status.success() && code != "000", "{args:?}: {code}");
        };

        get(Some(format!("http://{mixed}")));
        let deadline = Instant::now() + WAIT;
        while flows("mixed-in") != 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            flows("mixed-in"),
            1,
            "{}\n{}",
            daemon.json(&["flows", "closed"]),
            daemon.log()
        );
        get(None);
        wait_until("the TUN flow", || flows("vpn") == 1);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!((flows("mixed-in"), flows("vpn")), (1, 1));

        let mut updates = capture_events(&daemon);
        let service = enabled["system_proxy"]["services"][0]["name"]
            .as_str()
            .unwrap();
        let restore_http = RestoreHttp(service.into());
        system(
            "/usr/sbin/networksetup",
            &["-setwebproxystate", service, "off"],
        );
        let observed = external_change(&mut updates, |status| {
            status.actual.system_proxy == Some(false)
        });
        assert_eq!(observed.actual.tun, Some(true));
        // Repeating the request takes the proxy back.
        let both = daemon.json(&[
            "capture",
            "set",
            "system-proxy",
            "on",
            "--inbound",
            "mixed-in",
        ]);
        assert_eq!(switches(&both), (true, true), "{both}");
        drop(restore_http);
        // Not the address just used: macOS keeps a cloned host route for it.
        system("/sbin/route", &["-n", "delete", "-net", "198.51.100.0/24"]);
        let observed = external_change(&mut updates, |status| status.actual.tun == Some(false));
        assert_eq!(observed.actual.system_proxy, Some(true));
        let both = daemon.json(&["capture", "set", "tun", "on"]);
        assert_eq!(switches(&both), (true, true), "{both}");
        assert!(routed("198.51.100.1"));

        let pid = daemon.json(&["status"])["pid"].as_i64().unwrap() as i32;
        kill_process(Pid::from_raw(pid).unwrap(), Signal::KILL).unwrap();
        wait_until("the supervisor to restore the proxy and routes", || {
            !daemon.path("state/tun-journal.json").exists() && proxies() == original && !routed(ip)
        });
        assert!(daemon.log().contains("reverted system proxy settings"));
    }
}
