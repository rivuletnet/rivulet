//! `tun.block_when_down` under launchd, as `block.rs` tests it under
//! systemd: while no kernel serves the TUN interface nothing may leave the
//! Mac, and everything the user does to end that must work.
//!
//! There are no network namespaces here, so this cuts the machine it runs on
//! off from the internet, though not from its local network. Run it only in
//! the test VM. A job without the setting goes through the same states
//! first and shows that the capture on the uplink sees each leak.
#![cfg(target_os = "macos")]

mod support;

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead as _, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use support::*;

const SITE4: &str = "203.0.113.80:80";
const SITE6: &str = "[2001:db8:80::80]:80";
const UDP4: &str = "203.0.113.80:9999";
const UDP6: &str = "[2001:db8:80::80]:9999";
const RESOLVER: &str = "203.0.113.53:53";
/// The uplink's IPv6: an address, and a router that is not there.
const UPLINK6: [&str; 2] = ["2001:db8:98::1", "2001:db8:98::2"];
/// The link address of the routers that are not there. The host carries
/// whatever reaches the VM's real router with sockets of its own, so what
/// leaks must not get that far.
const NOBODY: &str = "02:00:00:00:00:02";
const LABEL: &str = "dev.rivulet.block-test";

fn output(program: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(program).args(args).output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

fn run(program: &str, args: &[&str]) -> String {
    let (ok, text) = output(program, args);
    assert!(ok, "{program} {args:?}: {text}");
    text
}

fn signal(pid: i32, signal: Signal) {
    rustix::process::kill_process(rustix::process::Pid::from_raw(pid).unwrap(), signal).unwrap();
}

/// The router of the default route.
fn gateway() -> String {
    let route = run("route", &["-n", "get", "default"]);
    let line = route.lines().find(|l| l.contains("gateway:")).unwrap();
    line.split_whitespace().last().unwrap().to_owned()
}

/// The uplink of the test, and the VM's own again once dropped.
struct Uplink {
    /// Answers pings.
    router: String,
    /// Where the default route leads.
    nobody: String,
}

impl Uplink {
    fn new() -> Self {
        let router = gateway();
        let (network, _) = router.rsplit_once('.').unwrap();
        let nobody = format!("{network}.99");
        let [address, router6] = UPLINK6;
        run("arp", &["-s", &nobody, NOBODY]);
        run("route", &["-n", "change", "default", &nobody]);
        run("ifconfig", &["en0", "inet6", address, "prefixlen", "64"]);
        let _ = output("ndp", &["-s", router6, NOBODY]);
        let _ = output("route", &["-n", "add", "-inet6", "default", router6]);
        Self { router, nobody }
    }
}

impl Drop for Uplink {
    fn drop(&mut self) {
        let [address, router6] = UPLINK6;
        let _ = output("route", &["-n", "delete", "-inet6", "default", router6]);
        let _ = output("ndp", &["-d", router6]);
        let _ = output("ifconfig", &["en0", "inet6", address, "delete"]);
        let _ = output("route", &["-n", "change", "default", &self.router]);
        let _ = output("arp", &["-d", &self.nobody]);
    }
}

/// The time and outcome of every attempt.
#[derive(Clone, Default)]
struct Tries(Arc<Mutex<Vec<(Instant, bool)>>>);

impl Tries {
    fn since(&self, start: Instant) -> (usize, usize) {
        let tries = self.0.lock().unwrap();
        let recent: Vec<_> = tries.iter().filter(|(at, _)| *at >= start).collect();
        let worked = recent.iter().filter(|(_, worked)| *worked).count();
        (worked, recent.len() - worked)
    }
}

/// Repeats `attempt` until `stop`.
fn repeat(stop: &Arc<AtomicBool>, mut attempt: impl FnMut() -> bool + Send + 'static) -> Tries {
    let tries = Tries::default();
    let (record, stop) = (tries.clone(), stop.clone());
    thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            let worked = attempt();
            record.0.lock().unwrap().push((start, worked));
            thread::sleep(Duration::from_millis(20));
        }
    });
    tries
}

fn connect(to: &str, limit_ms: u64) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&to.parse().unwrap(), Duration::from_millis(limit_ms))?;
    stream.set_read_timeout(Some(Duration::from_millis(limit_ms)))?;
    Ok(stream)
}

fn echoed(to: &str, limit_ms: u64) -> bool {
    connect(to, limit_ms)
        .and_then(|mut stream| {
            stream.write_all(b"hello")?;
            stream.read_exact(&mut [0; 5])
        })
        .is_ok()
}

/// A SOCKS proxy whose every destination echoes.
fn proxy() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let serve = |mut stream: TcpStream| -> std::io::Result<()> {
        let mut buf = [0; 512];
        stream.read_exact(&mut buf[..2])?;
        let methods = usize::from(buf[1]);
        stream.read_exact(&mut buf[..methods])?;
        stream.write_all(&[5, 0])?;
        stream.read_exact(&mut buf[..4])?;
        let rest = match buf[3] {
            1 => 6,
            4 => 18,
            _ => return Ok(()),
        };
        stream.read_exact(&mut buf[..rest])?;
        stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
        loop {
            let n = stream.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            stream.write_all(&buf[..n])?;
        }
    };
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || serve(stream));
        }
    });
    address
}

/// What left through the uplink, by kind.
struct Capture {
    tcpdump: Child,
    seen: Arc<Mutex<Vec<(Instant, &'static str)>>>,
}

const KINDS: [&str; 6] = ["DNS", "DNS to the LAN", "TCP", "TCP6", "UDP", "UDP6"];

impl Capture {
    fn start(nobody: &str) -> Self {
        let filter = format!(
            "ether proto 0x0800 and (dst net 203.0.113.0/24 or (dst host {nobody} and dst port 53)) \
             or (ip6 and dst net 2001:db8:80::/48)"
        );
        let mut tcpdump = Command::new("tcpdump")
            .args(["-i", "en0", "-n", "-l", "--immediate-mode", "-q", &filter])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut errors = BufReader::new(tcpdump.stderr.take().unwrap()).lines();
        let ready = |line: std::io::Result<String>| line.unwrap().contains("listening on");
        assert!(errors.by_ref().any(ready), "tcpdump does not run");
        thread::spawn(move || errors.map_while(Result::ok).for_each(|e| eprintln!("{e}")));
        let seen = Arc::<Mutex<Vec<_>>>::default();
        let (record, lines) = (seen.clone(), BufReader::new(tcpdump.stdout.take().unwrap()));
        let lan = format!("> {nobody}.53:");
        thread::spawn(move || {
            for line in lines.lines().map_while(Result::ok) {
                let kind = if line.contains(&lan) {
                    "DNS to the LAN"
                } else if line.contains("> 203.0.113.53.53:") {
                    "DNS"
                } else {
                    match (line.contains("IP6"), line.contains("tcp")) {
                        (false, true) => "TCP",
                        (true, true) => "TCP6",
                        (false, false) => "UDP",
                        (true, false) => "UDP6",
                    }
                };
                record.lock().unwrap().push((Instant::now(), kind));
            }
        });
        Self { tcpdump, seen }
    }

    fn since(&self, start: Instant) -> BTreeMap<&'static str, usize> {
        let mut counts: BTreeMap<_, _> = KINDS.iter().map(|kind| (*kind, 0)).collect();
        for (_, kind) in self
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(at, _)| *at >= start)
        {
            *counts.get_mut(kind).unwrap() += 1;
        }
        counts
    }
}

struct Bench {
    blocks: bool,
    /// Asks a name server of the local network.
    user: Child,
    service: Daemon,
    capture: Capture,
    router: Tries,
    site: Tries,
    stop: Arc<AtomicBool>,
    proxy: SocketAddr,
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if thread::panicking() {
            eprintln!("{}", self.log());
        }
        let _ = output("launchctl", &["bootout", &format!("system/{LABEL}")]);
        for child in [&mut self.capture.tcpdump, &mut self.user] {
            let _ = child.kill();
            let _ = child.wait();
        }
        thread::sleep(Duration::from_millis(200));
    }
}

impl Bench {
    fn new(uplink: &Uplink, blocks: bool) -> Self {
        let proxy = proxy();
        let service = Daemon::elsewhere(&FixtureConfig {
            profile: Self::profile(proxy),
            device: Self::device(blocks),
        });
        use std::os::unix::{fs::PermissionsExt as _, process::CommandExt as _};
        fs::set_permissions(service.dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        fs::copy(BIN, service.path("rivulet")).unwrap();
        let args = service.command();
        let args = args.get_args().map(|a| a.to_str().unwrap().to_owned());
        let config = service.config_file().display().to_string();
        let words: String = std::iter::once(service.path("rivulet").display().to_string())
            .chain(args)
            .chain(["supervise".into(), "--config".into(), config])
            .chain(
                "--shutdown-timeout 3 --check-interval 1 --hang-timeout 2 --max-restarts 2"
                    .split(' ')
                    .map(Into::into),
            )
            .map(|word| format!("<string>{word}</string>"))
            .collect();
        let log = service.path("log").display().to_string();
        // As `rivulet service install` writes it, but restarted sooner.
        fs::write(
            service.path("job.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array>{words}</array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>ThrottleInterval</key><integer>3</integer>
<key>ExitTimeOut</key><integer>13</integer>
<key>MachServices</key><dict><key>{LABEL}.block</key><true/></dict>
<key>EnvironmentVariables</key><dict><key>RIVULET_FD_STORE</key><string>{LABEL}.block</string></dict>
<key>StandardErrorPath</key><string>{log}</string>
</dict></plist>
"#
            ),
        )
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let capture = Capture::start(&uplink.nobody);
        let router = uplink.router.clone();
        let router = repeat(&stop, move || output("ping", &["-c1", "-t2", &router]).0);
        let site = repeat(&stop, || echoed(SITE4, 1000));
        for site in [SITE4, SITE6] {
            repeat(&stop, move || echoed(site, 100));
        }
        let mut held = None;
        repeat(&stop, move || {
            held = held
                .take()
                .or_else(|| connect(SITE4, 1000).ok())
                .filter(|mut stream: &TcpStream| stream.write_all(b"held").is_ok());
            held.is_some()
        });
        for (from, to) in [
            ("0.0.0.0:0", UDP4),
            ("[::]:0", UDP6),
            ("0.0.0.0:0", RESOLVER),
        ] {
            let mut kept = None;
            repeat(&stop, move || {
                let kept = kept.get_or_insert_with(|| UdpSocket::bind(from).unwrap());
                let _ = kept.send_to(b"kept", to);
                let new = UdpSocket::bind(from).unwrap();
                new.connect(to).and_then(|()| new.send(b"new")).is_ok()
            });
        }
        // The rule spares root, by the user of the process.
        let to = format!("/dev/udp/{}/53", uplink.nobody);
        let user = Command::new("bash")
            .args([
                "-c",
                &format!("exec 3<>{to}; while sleep 0.02; do echo kept >&3; echo new >{to}; done"),
            ])
            .uid(501)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            blocks,
            user,
            service,
            capture,
            router,
            site,
            stop,
            proxy,
        }
    }

    fn profile(proxy: SocketAddr) -> Value {
        json!({
            "nodes": [{"name": "proxy", "type": "socks", "server": proxy.to_string()}],
            "dns": {
                "servers": [{"name": "dns", "type": "udp", "server": "203.0.113.53", "detour": "proxy"}],
                "final": "dns",
            },
            "final": "proxy",
        })
    }

    fn device(blocks: bool) -> Value {
        json!({
            "capture": {"tun": true},
            "tun": {"name": "tun-in", "auto_route": true, "block_when_down": blocks},
        })
    }

    fn start(&self) {
        let job = self.service.path("job.plist");
        run("launchctl", &["bootstrap", "system", job.to_str().unwrap()]);
    }

    fn stop(&self) {
        let job = format!("system/{LABEL}");
        run("launchctl", &["bootout", &job]);
        wait_until("the job to go", || !output("launchctl", &["print", &job]).0);
    }

    fn log(&self) -> String {
        let log = fs::read_to_string(self.service.path("log")).unwrap_or_default();
        let tail: Vec<_> = log.lines().rev().take(60).collect();
        let tail: Vec<_> = tail.into_iter().rev().collect();
        format!(
            "{}\n{}\n{}",
            tail.join("\n"),
            output("netstat", &["-rn"]).1,
            output("pfctl", &["-a", "com.apple/dev.rivulet.block", "-sr"]).1
        )
    }

    fn supervised(&self) -> Value {
        fs::read(self.service.path("state/supervisor.json"))
            .ok()
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_default()
    }

    fn supervisor(&self) -> i32 {
        let job = output("launchctl", &["print", &format!("system/{LABEL}")]).1;
        let line = job.lines().find_map(|l| l.trim().strip_prefix("pid = "));
        line.unwrap().parse().unwrap()
    }

    fn up(&self, not: Option<i32>) -> Option<i32> {
        let s = self.supervised();
        let pid = s["kernel_pid"].as_i64()? as i32;
        if s["state"] != "running" || Some(pid) == not {
            return None;
        }
        let out = self.service.cli(&["--json", "status"]);
        let reply: Value = serde_json::from_slice(&out.stdout).ok()?;
        let state = &reply["block_when_down"]["state"];
        let half = if self.blocks { "0/2 " } else { "0/1 " };
        let routed = output("netstat", &["-rnf", "inet"]).1;
        (routed.lines().any(|l| l.starts_with(half)) && (!self.blocks || *state == "ready"))
            .then_some(pid)
    }

    fn wait_up(&self, not: Option<i32>) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(pid) = self.up(not) {
                return pid;
            }
            assert!(Instant::now() < deadline, "no kernel");
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Nothing is left of the rules.
    fn clean() -> bool {
        !output("ifconfig", &["utun5256"]).0
            && output("pfctl", &["-a", "com.apple/dev.rivulet.block", "-sr"])
                .1
                .lines()
                .all(|line| !line.contains("rivulet"))
    }

    fn watch<T>(&self, what: &str, during: impl FnOnce(&Self) -> T) -> T {
        let start = Instant::now();
        let result = during(self);
        // tcpdump prints a little later.
        thread::sleep(Duration::from_millis(100));
        let leaks = self.capture.since(start);
        let (worked, failed) = self.router.since(start);
        eprintln!(
            "{:<4} {what:<32} {:>5.1} s  leaked {:?}  router {worked} ok, {failed} failed",
            if self.blocks { "on" } else { "off" },
            start.elapsed().as_secs_f32(),
            leaks.values().collect::<Vec<_>>(),
        );
        assert!(worked > 0 && failed == 0, "{what}: the router was cut off");
        for (kind, count) in leaks {
            assert_eq!(count == 0, self.blocks, "{what}: {count} {kind}");
        }
        result
    }

    /// Everything goes out directly again, as without Rivulet.
    fn assert_open(&self, what: &str) {
        wait_until(what, Self::clean);
        assert!(!self.service.path("run/blocked.json").exists(), "{what}");
        self.wait_leaks(what);
    }

    /// Every kind of traffic is seen on the uplink.
    fn wait_leaks(&self, what: &str) {
        let start = Instant::now();
        loop {
            let leaks = self.capture.since(start);
            if leaks.values().all(|count| *count > 0) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{what}: {leaks:?}"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn crashes(&self) {
        self.start();
        let mut kernel = self.wait_up(None);
        thread::sleep(Duration::from_millis(500));
        if self.blocks {
            self.watch("running", |_| thread::sleep(Duration::from_secs(1)));
        }
        kernel = self.watch("kernel killed", |b| {
            signal(kernel, Signal::KILL);
            b.wait_up(Some(kernel))
        });
        kernel = self.watch("kernel hung", |b| {
            signal(kernel, Signal::STOP);
            b.wait_up(Some(kernel))
        });
        kernel = self.watch("supervisor killed", |b| {
            signal(b.supervisor(), Signal::KILL);
            b.wait_up(Some(kernel))
        });
        self.watch("given up", |b| {
            b.service.write_config(&json!({"final": "nowhere"}));
            signal(kernel, Signal::KILL);
            wait_until("the supervisor to give up", || {
                b.supervised()["state"] == "stopped"
            });
            thread::sleep(Duration::from_secs(1));
        });
    }

    fn cleanup(&self) -> String {
        self.service.ok(&["cleanup"])
    }
}

/// Every way out, one after the other, and that the rest does not open it.
fn ends(bench: &Bench) {
    let status = bench.service.ok(&["service", "status"]);
    assert!(
        status.contains("traffic blocked")
            && status.contains(&format!("launchctl bootout system/{LABEL}")),
        "{status}"
    );
    let text = bench.cleanup();
    assert!(text.contains("reverted: the refusal of traffic"), "{text}");
    bench.assert_open("cleanup after giving up");

    bench.service.write_config(&Bench::profile(bench.proxy));
    signal(bench.supervisor(), Signal::HUP);
    let mut kernel = bench.wait_up(None);
    thread::sleep(Duration::from_millis(500));

    let steady = |what: &str, start: Instant| {
        thread::sleep(Duration::from_millis(500));
        let (worked, failed) = bench.site.since(start);
        eprintln!("{what}: {worked} connections, {failed} failed");
        assert!(worked > 10 && failed == 0, "{what}");
    };
    kernel = bench.watch("upgrade", |b| {
        let start = Instant::now();
        b.service.ok(&["upgrade", "--drain-timeout", "2"]);
        let new = b.wait_up(Some(kernel));
        thread::sleep(Duration::from_secs(3));
        steady("upgrade", start);
        new
    });
    bench.watch("reload", |b| {
        let start = Instant::now();
        let mut changed = Bench::profile(b.proxy);
        changed["rules"] = json!([{"domain": ["example.test"], "to": "block"}]);
        b.service.write_config(&changed);
        let before = b.service.generation();
        signal(kernel, Signal::HUP);
        wait_until("the reload", || b.service.generation() > before);
        steady("reload", start);
    });
    kernel = bench.watch("kernel killed after the upgrade", |b| {
        signal(kernel, Signal::KILL);
        b.wait_up(Some(kernel))
    });

    // Turned off, a crash lets traffic out; turned on, it does not.
    bench
        .service
        .set_device(json!({"tun": Bench::device(false)["tun"]}));
    wait_until("the setting to go", Bench::clean);
    signal(kernel, Signal::KILL);
    bench.assert_open("turned off, then killed");
    // Without the failures so far, or the supervisor would give up.
    bench.stop();
    bench.start();
    wait_until("another kernel", || {
        bench.service.cli(&["status"]).status.success()
    });
    bench
        .service
        .set_device(json!({"tun": Bench::device(true)["tun"]}));
    bench.wait_up(None);
    thread::sleep(Duration::from_millis(300));
    kernel = bench.watch("turned on, then killed", |b| {
        let kernel = b.wait_up(None);
        signal(kernel, Signal::KILL);
        b.wait_up(Some(kernel))
    });

    // Without the capture there is nothing to protect.
    bench.service.rpc("capture.set", json!({"tun": false}));
    bench.assert_open("capture off");
    bench.service.rpc("capture.set", json!({"tun": true}));
    bench.wait_up(None);
    thread::sleep(Duration::from_millis(300));

    // The program is gone: launchd cannot start it any more.
    let program = bench.service.path("rivulet");
    bench.watch("program gone", |b| {
        fs::remove_file(&program).unwrap();
        signal(b.supervisor(), Signal::KILL);
        thread::sleep(Duration::from_secs(6));
    });
    let text = bench.cleanup();
    assert!(text.contains("was stopped"), "{text}");
    bench.assert_open("cleanup without a supervisor");
    let text = bench.cleanup();
    assert!(text.contains("nothing to clean up"), "{text}");

    // Stopped by hand while no process is left: the job goes, and what it
    // kept with it.
    fs::copy(BIN, &program).unwrap();
    bench.start();
    // Its record outlives it: the next wait must not take it for the next one.
    kernel = bench.wait_up(Some(kernel));
    signal(bench.supervisor(), Signal::KILL);
    bench.stop();
    wait_until("the interface to go", || {
        !output("ifconfig", &["utun5256"]).0
    });
    bench.wait_leaks("stopped, before cleanup");
    let text = bench.cleanup();
    assert!(text.contains("reverted"), "{text}");
    bench.assert_open("stopped without a process");

    // A supervisor that does not answer either.
    bench.start();
    kernel = bench.wait_up(Some(kernel));
    signal(bench.supervisor(), Signal::STOP);
    signal(kernel, Signal::KILL);
    thread::sleep(Duration::from_millis(300));
    bench.cleanup();
    bench.assert_open("cleanup with a hung supervisor");

    bench.start();
    bench.wait_up(Some(kernel));
    bench.stop();
    bench.assert_open("stopped");
}

#[test]
#[ignore = "needs root and cuts the machine off; run in the macOS test VM"]
fn nothing_leaks_while_no_kernel_runs_and_the_user_can_end_it() {
    assert!(rustix::process::geteuid().is_root(), "run as root");
    assert_eq!(
        run("sysctl", &["-n", "kern.hv_vmm_present"]).trim(),
        "1",
        "only in a virtual machine"
    );
    // Whatever happens here, the network comes back.
    let _ = output("launchctl", &["bootout", &format!("system/{LABEL}")]);
    let mut guard = Command::new("sh")
        .args([
            "-c",
            &format!("sleep 300; launchctl bootout system/{LABEL}"),
        ])
        .spawn()
        .unwrap();
    let uplink = Uplink::new();
    let result = std::panic::catch_unwind(|| {
        eprintln!("leaked, in order: {KINDS:?}");
        {
            let bench = Bench::new(&uplink, false);
            bench.assert_open("before");
            bench.crashes();
        }
        let bench = Bench::new(&uplink, true);
        bench.assert_open("before");
        bench.crashes();
        ends(&bench);
    });
    let nobody = gateway();
    drop(uplink);
    let _ = guard.kill();
    let _ = guard.wait();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert!(nobody.ends_with(".99"), "the default route led to {nobody}");
}
