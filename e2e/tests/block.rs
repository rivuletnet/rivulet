//! `tun.block_when_down` under systemd: while no kernel serves the TUN
//! interface nothing may reach the network directly, and everything the
//! user does to end that must work.
//!
//! Two services run at once, one with the setting and one without, each a
//! unit in `/run` with the settings of the installed one, in a network
//! namespace of its own; the VM's own network is never touched. Their
//! uplink leads to a namespace that plays the internet: a proxy, which all
//! traffic takes while a kernel runs, and the destinations the apps ask
//! for. Whatever arrives there for one of those has leaked. The service
//! without the setting shows that each state leaks and is seen.
//!
//! ```sh
//! cargo test -p rivulet-e2e --test block \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored
//! ```
#![cfg(target_os = "linux")]
// Entering a namespace and capturing packets.
#![allow(unsafe_code)]

mod support;

use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use support::*;

const PROXY: &str = "203.0.113.1:1080";
/// What apps ask for, over both families; and what a container does.
const SITE4: &str = "203.0.113.80:80";
const SITE6: &str = "[2001:db8:80::80]:80";
const UDP4: &str = "203.0.113.80:9999";
const UDP6: &str = "[2001:db8:80::80]:9999";
const RESOLVER: &str = "203.0.113.53:53";
const CONTAINER: &str = "203.0.113.81:9999";
/// The router of the local network: a name server and something else.
const ROUTER_DNS: &str = "10.98.0.2:53";
const ROUTER: &str = "10.98.0.2:8080";

/// How the packets of one kind are called in the results.
const APPS: [&str; 7] = [
    "TCP",
    "TCP (IPv6)",
    "UDP",
    "UDP (IPv6)",
    "DNS",
    "DNS to the router",
    "container",
];

fn run(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn quietly(program: &str, args: &[&str]) {
    let _ = Command::new(program).args(args).output();
}

/// Starts `f` in the network namespace `ns`.
fn inside<T: Send + 'static>(
    ns: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> thread::JoinHandle<T> {
    let file = fs::File::open(format!("/run/netns/{ns}")).unwrap();
    thread::spawn(move || {
        rustix::thread::move_into_link_name_space(
            std::os::fd::AsFd::as_fd(&file),
            Some(rustix::thread::LinkNameSpaceType::Network),
        )
        .unwrap();
        f()
    })
}

/// What arrived from the apps' side, by kind.
type Seen = Arc<Mutex<Vec<(Instant, &'static str)>>>;

/// Records every packet that comes in on the internet's side of the uplink
/// for something only the apps ask for.
fn capture(ns: &str, stop: Arc<AtomicBool>) -> (Seen, thread::JoinHandle<()>) {
    let seen = Seen::default();
    let record = seen.clone();
    let (ready, started) = std::sync::mpsc::channel();
    let worker = inside(ns, move || {
        let every = (libc::ETH_P_ALL as u16).to_be();
        // SAFETY: creates a socket; the descriptor is checked and owned below.
        let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_DGRAM, every.into()) };
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        // SAFETY: just created, owned by nobody else.
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        let wait = libc::timeval {
            tv_sec: 0,
            tv_usec: 100_000,
        };
        // SAFETY: SO_RCVTIMEO takes a `timeval`, passed with its exact size.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                std::ptr::from_ref(&wait).cast(),
                size_of_val(&wait) as libc::socklen_t,
            )
        };
        assert_eq!(set, 0);
        // Not what the proxy passes on over the loopback interface.
        // SAFETY: a NUL-terminated name.
        let uplink = unsafe { libc::if_nametoindex(c"p0".as_ptr()) };
        ready.send(()).unwrap();
        let mut packet = [0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            // SAFETY: all zeros is a valid `sockaddr_ll`.
            let mut from: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
            let mut len = size_of_val(&from) as libc::socklen_t;
            // SAFETY: both buffers are valid for the lengths passed.
            let n = unsafe {
                libc::recvfrom(
                    socket.as_raw_fd(),
                    packet.as_mut_ptr().cast(),
                    packet.len(),
                    0,
                    std::ptr::from_mut(&mut from).cast(),
                    &mut len,
                )
            };
            if n > 0
                && from.sll_ifindex as u32 == uplink
                && from.sll_pkttype != libc::PACKET_OUTGOING
                && let Some(kind) = kind(&packet[..n as usize])
            {
                record.lock().unwrap().push((Instant::now(), kind));
            }
        }
    });
    started.recv().unwrap();
    (seen, worker)
}

fn kind(packet: &[u8]) -> Option<&'static str> {
    let (protocol, to, rest) = match packet.first()? >> 4 {
        4 => {
            let to = <[u8; 4]>::try_from(packet.get(16..20)?).unwrap();
            let header = usize::from(packet[0] & 15) * 4;
            (packet[9], IpAddr::from(Ipv4Addr::from(to)), header)
        }
        6 => {
            let to = <[u8; 16]>::try_from(packet.get(24..40)?).unwrap();
            (packet[6], IpAddr::from(Ipv6Addr::from(to)), 40)
        }
        _ => return None,
    };
    let port = u16::from_be_bytes(packet.get(rest + 2..rest + 4)?.try_into().unwrap());
    let host = |address: &str| address.parse::<SocketAddr>().unwrap().ip();
    let (tcp, udp) = (protocol == 6, protocol == 17);
    if port == 53 && (tcp || udp) {
        return Some(if to == host(ROUTER_DNS) {
            "DNS to the router"
        } else {
            "DNS"
        });
    }
    if to == host(CONTAINER) {
        return Some("container");
    }
    [
        (SITE4, tcp, "TCP"),
        (SITE6, tcp, "TCP (IPv6)"),
        (UDP4, udp, "UDP"),
        (UDP6, udp, "UDP (IPv6)"),
    ]
    .into_iter()
    .find(|(address, protocol, _)| *protocol && to == host(address))
    .map(|(_, _, kind)| kind)
}

/// One way the apps use the network, and when it worked or did not.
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

/// Repeats `attempt` in `ns` until `stop`.
fn repeat(
    ns: &str,
    stop: &Arc<AtomicBool>,
    mut attempt: impl FnMut() -> bool + Send + 'static,
) -> Tries {
    let tries = Tries::default();
    let (record, stop) = (tries.clone(), stop.clone());
    inside(ns, move || {
        while !stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            let worked = attempt();
            record.0.lock().unwrap().push((start, worked));
            thread::sleep(Duration::from_millis(20));
        }
    });
    tries
}

/// Says something over a new connection and waits for the echo.
fn echoed(to: &str) -> bool {
    let limit = Duration::from_secs(1);
    TcpStream::connect_timeout(&to.parse().unwrap(), limit)
        .and_then(|mut stream| {
            stream.set_read_timeout(Some(limit))?;
            stream.write_all(b"hello")?;
            stream.read_exact(&mut [0; 5])
        })
        .is_ok()
}

fn echo_on(address: &str) {
    let listener = TcpListener::bind(address).unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            thread::spawn(move || {
                let mut buf = [0; 256];
                while let Ok(n @ 1..) = stream.read(&mut buf) {
                    if stream.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
}

/// A service, the namespaces around it and the apps that use it.
struct Bench {
    name: &'static str,
    blocks: bool,
    service: Daemon,
    /// The proxy the kernels use, on the internet.
    _proxy: Daemon,
    seen: Seen,
    /// New connections through the kernel, and in the local network.
    site: Tries,
    router: Tries,
    stop: Arc<AtomicBool>,
    results: BTreeMap<String, BTreeMap<&'static str, usize>>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if thread::panicking() {
            eprintln!("{}", self.log());
        }
        quietly("systemctl", &["stop", self.name]);
        let _ = fs::remove_file(self.unit_file());
        quietly("systemctl", &["daemon-reload"]);
        quietly("systemctl", &["reset-failed", self.name]);
        thread::sleep(Duration::from_millis(200));
        for ns in [self.name.to_owned(), self.internet(), self.container()] {
            quietly("ip", &["netns", "delete", &ns]);
        }
    }
}

impl Bench {
    fn new(name: &'static str, blocks: bool) -> Self {
        let internet = format!("{name}-net");
        let container = format!("{name}-ct");
        // What a run that was killed left.
        quietly("systemctl", &["stop", name]);
        for ns in [name, &internet, &container] {
            quietly("ip", &["netns", "delete", ns]);
            run("ip", &["netns", "add", ns]);
        }
        for (ns, command) in [
            (name, "link set lo up"),
            (&*internet, "link set lo up"),
            (
                name,
                &*format!("link add d0 type veth peer p0 netns {internet}"),
            ),
            (name, "addr add 10.98.0.1/24 dev d0"),
            (name, "addr add fd98::1/64 dev d0 nodad"),
            (name, "link set d0 up"),
            (&*internet, "addr add 10.98.0.2/24 dev p0"),
            (&*internet, "addr add fd98::2/64 dev p0 nodad"),
            (&*internet, "link set p0 up"),
            (&*internet, "addr add 203.0.113.1/32 dev lo"),
            (&*internet, "addr add 203.0.113.53/32 dev lo"),
            (&*internet, "addr add 203.0.113.80/32 dev lo"),
            (&*internet, "addr add 203.0.113.81/32 dev lo"),
            (&*internet, "addr add 2001:db8:80::80/128 dev lo nodad"),
            (name, "route add default via 10.98.0.2"),
            (name, "-6 route add default via fd98::2"),
            // A container behind a bridge, as Docker has them.
            (name, "link add br0 type bridge"),
            (name, "addr add 172.30.0.1/24 dev br0"),
            (name, "link set br0 up"),
            (
                name,
                &*format!("link add v0 type veth peer c0 netns {container}"),
            ),
            (name, "link set v0 master br0 up"),
            (&*container, "addr add 172.30.0.2/24 dev c0"),
            (&*container, "link set c0 up"),
            (&*container, "route add default via 172.30.0.1"),
        ] {
            let args: Vec<&str> = ["-n", ns].into_iter().chain(command.split(' ')).collect();
            run("ip", &args);
        }
        run(
            "ip",
            &[
                "netns",
                "exec",
                name,
                "sysctl",
                "-qw",
                "net.ipv4.ip_forward=1",
            ],
        );

        inside(&internet, || {
            for address in ["0.0.0.0:80", "[2001:db8:80::80]:80", "0.0.0.0:53", ROUTER] {
                echo_on(address);
            }
            for address in [RESOLVER, ROUTER_DNS] {
                serve_dns(
                    UdpSocket::bind(address).unwrap(),
                    Ipv4Addr::new(192, 0, 2, 1),
                );
            }
        })
        .join()
        .unwrap();
        let proxy = FixtureConfig {
            profile: json!({"final": "direct"}),
            device: json!({"inbounds": [{"name": "in", "type": "mixed",
                "listen": "203.0.113.1", "listen_port": 1080}]}),
        };
        let device = proxy.device.to_string();
        let wrapper = ["ip", "netns", "exec", &internet].map(str::to_owned);
        let proxy = Daemon::start_wrapped(&proxy.profile, &wrapper, |dir| {
            fs::create_dir_all(dir.join("state")).unwrap();
            fs::write(dir.join("state/device.jsonc"), device).unwrap();
        });

        let service = Daemon::elsewhere(&FixtureConfig {
            profile: profile(),
            device: json!({
                "capture": {"tun": true},
                "tun": {
                    "name": "tun-in",
                    "auto_route": true,
                    "system_dns": false,
                    "block_when_down": blocks,
                },
            }),
        });
        // Others may look why there is no network.
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(service.dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let program = service.path("rivulet");
        std::os::unix::fs::symlink(BIN, &program).unwrap();
        let args = service.command();
        let args: Vec<_> = args.get_args().map(|a| a.to_str().unwrap()).collect();
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, _) = capture(&internet, stop.clone());
        let bench = Self {
            name,
            blocks,
            _proxy: proxy,
            seen,
            site: repeat(name, &stop, || echoed(SITE4)),
            router: repeat(name, &stop, || echoed(ROUTER)),
            stop: stop.clone(),
            results: BTreeMap::new(),
            service,
        };
        repeat(name, &stop, || echoed(SITE6));
        repeat(name, &stop, || {
            TcpStream::connect_timeout(&ROUTER_DNS.parse().unwrap(), Duration::from_millis(100))
                .is_ok()
        });
        // One connection that stays, made again once it broke.
        let mut held = None;
        repeat(name, &stop, move || {
            let limit = Duration::from_secs(1);
            held = held
                .take()
                .or_else(|| TcpStream::connect_timeout(&SITE4.parse().unwrap(), limit).ok())
                .filter(|mut stream: &TcpStream| stream.write_all(b"held").is_ok());
            held.is_some()
        });
        for (ns, from, to) in [
            (name, "0.0.0.0:0", UDP4),
            (name, "[::]:0", UDP6),
            (name, "0.0.0.0:0", RESOLVER),
            (name, "0.0.0.0:0", ROUTER_DNS),
            (&*container, "0.0.0.0:0", CONTAINER),
        ] {
            // The same socket all the time, and one for each packet.
            let mut kept = None;
            repeat(ns, &stop, move || {
                let kept = kept.get_or_insert_with(|| UdpSocket::bind(from).unwrap());
                let _ = kept.send_to(b"kept", to);
                let new = UdpSocket::bind(from).unwrap();
                new.connect(to).and_then(|()| new.send(b"new")).is_ok()
            });
        }
        fs::write(
            bench.unit_file(),
            format!(
                "[Service]
ExecStart={} {} supervise --config {} --shutdown-timeout 3 --check-interval 1 --hang-timeout 2 --max-restarts 2
Environment=RIVULET_FD_STORE=1
FileDescriptorStoreMax=1
NotifyAccess=main
Restart=always
RestartSec=5
KillMode=mixed
TimeoutStopSec=13
NetworkNamespacePath=/run/netns/{name}
",
                program.display(),
                args.join(" "),
                bench.service.config_file().display(),
            ),
        )
        .unwrap();
        run("systemctl", &["daemon-reload"]);
        bench
    }

    fn internet(&self) -> String {
        format!("{}-net", self.name)
    }
    fn container(&self) -> String {
        format!("{}-ct", self.name)
    }
    fn unit_file(&self) -> String {
        format!("/run/systemd/system/{}.service", self.name)
    }

    fn log(&self) -> String {
        let log = run(
            "journalctl",
            &["-u", self.name, "--no-pager", "-o", "cat", "-n", "120"],
        );
        format!("---- {}\n{log}", self.name)
    }

    /// Whether the kernel that answers says traffic goes through it.
    fn up(&self, not: Option<u64>) -> bool {
        let out = self.service.cli(&["--json", "status"]);
        let Ok(info) = serde_json::from_slice::<Value>(&out.stdout) else {
            return false;
        };
        info["pid"].as_u64() != not
            && (!self.blocks || info["block_when_down"]["state"] == "ready")
            && run("ip", &["-n", self.name, "route"]).contains("0.0.0.0/1 dev")
    }

    /// Waits for a kernel other than `not` to take the traffic.
    fn wait_up(&self, not: Option<u64>) -> u64 {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.up(not) {
            assert!(Instant::now() < deadline, "{}: no kernel", self.name);
            thread::sleep(Duration::from_millis(50));
        }
        // Until then a hung kernel is only a slow start.
        wait_until("the supervisor to see it", || {
            self.supervised()["state"] == "running"
        });
        self.service.json(&["status"])["pid"].as_u64().unwrap()
    }

    fn supervised(&self) -> Value {
        fs::read(self.service.path("state/supervisor.json"))
            .ok()
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_default()
    }

    fn supervisor(&self) -> i32 {
        run("systemctl", &["show", "-P", "MainPID", self.name])
            .trim()
            .parse()
            .unwrap()
    }

    fn refuses(&self) -> bool {
        Command::new("ip")
            .args(["netns", "exec", self.name])
            .args(["nft", "list", "table", "inet", "rivulet_block"])
            .output()
            .unwrap()
            .status
            .success()
    }

    /// Runs `during` and keeps what leaked meanwhile under `what`; the
    /// local network must work all the time.
    fn watch<T>(&mut self, what: &str, during: impl FnOnce(&Self) -> T) -> T {
        let start = Instant::now();
        let result = during(self);
        let mut leaks: BTreeMap<_, usize> = APPS.iter().map(|kind| (*kind, 0)).collect();
        for (at, kind) in &*self.seen.lock().unwrap() {
            if *at >= start {
                *leaks.get_mut(kind).unwrap() += 1;
            }
        }
        let (worked, failed) = self.router.since(start);
        eprintln!(
            "{:<8} {:<34} {:>5.1} s  leaked {:<35} router {worked} ok, {failed} failed",
            self.name,
            what,
            start.elapsed().as_secs_f32(),
            leaks
                .values()
                .map(|n| format!("{n:>5}"))
                .collect::<String>(),
        );
        assert!(worked > 0 && failed == 0, "{what}: the router was cut off");
        if self.blocks {
            assert!(leaks.values().all(|n| *n == 0), "{what}: {leaks:?}");
        }
        self.results.insert(what.into(), leaks);
        result
    }

    /// Everything goes out directly again, as without Rivulet.
    fn assert_open(&self, what: &str) {
        assert!(!self.refuses(), "{what}: the table is still there");
        assert!(!self.service.path("run/blocked.json").exists(), "{what}");
        let start = Instant::now();
        wait_until(what, || {
            let seen = self.seen.lock().unwrap();
            let kinds: BTreeSet<_> = seen
                .iter()
                .filter(|(at, _)| *at >= start)
                .map(|(_, kind)| *kind)
                .collect();
            // Capture can see the SYN before the other thread records the echo.
            kinds.len() == APPS.len() && self.site.since(start).0 > 0
        });
    }

    /// The states that end the kernel, in both services.
    fn crashes(&mut self) {
        run("systemctl", &["start", self.name]);
        let mut kernel = self.wait_up(None);
        // What was on its way before.
        thread::sleep(Duration::from_millis(300));
        if self.blocks {
            self.watch("running", |_| thread::sleep(Duration::from_secs(1)));
        }
        kernel = self.watch("kernel killed", |b| {
            signal(kernel as i32, Signal::KILL);
            b.wait_up(Some(kernel))
        });
        kernel = self.watch("kernel hung", |b| {
            signal(kernel as i32, Signal::STOP);
            b.wait_up(Some(kernel))
        });
        kernel = self.watch("supervisor killed", |b| {
            signal(b.supervisor(), Signal::KILL);
            b.wait_up(Some(kernel))
        });
        self.watch("given up", |b| {
            b.service.write_config(&json!({"final": "nowhere"}));
            signal(kernel as i32, Signal::KILL);
            wait_until("the supervisor to give up", || {
                b.supervised()["state"] == "stopped"
            });
            thread::sleep(Duration::from_secs(1));
        });
    }
}

fn signal(pid: i32, signal: Signal) {
    rustix::process::kill_process(rustix::process::Pid::from_raw(pid).unwrap(), signal).unwrap();
}

fn profile() -> Value {
    json!({
        "nodes": [{"name": "proxy", "type": "socks", "server": PROXY}],
        "dns": {
            "servers": [{"name": "dns", "type": "udp", "server": "203.0.113.53", "detour": "proxy"}],
            "final": "dns",
        },
        "final": "proxy",
    })
}

#[test]
#[ignore = "needs root and starts system services; run in the Linux test VM"]
fn nothing_leaks_while_no_kernel_runs_and_the_user_can_end_it() {
    assert!(rustix::process::geteuid().is_root(), "run as root");
    eprintln!("leaked, in order: {:?}", BTreeSet::from(APPS));
    // Without the option, to show that the capture sees a leak.
    let mut bench = thread::scope(|scope| {
        scope.spawn(|| {
            let mut bench = Bench::new("rvb-off", false);
            bench.assert_open("before");
            bench.crashes();
            for (state, leaks) in &bench.results {
                for (kind, count) in leaks {
                    assert!(*count > 0, "{state}: no {kind} seen");
                }
            }
        });
        let mut bench = Bench::new("rvb-on", true);
        bench.assert_open("before");
        bench.crashes();
        bench
    });
    told(&bench);
    ends(&mut bench);
}

/// Whoever looks learns why there is no network, and what to do.
fn told(bench: &Bench) {
    let status = bench.service.ok(&["service", "status"]);
    assert!(
        status.contains("traffic blocked") && status.contains("systemctl stop rvb-on.service"),
        "{status}"
    );
    let status: Value =
        serde_json::from_str(&bench.service.ok(&["--json", "service", "status"])).unwrap();
    assert_eq!(status["blocked"]["details"]["code"], "block.daemon_down");
    let command = bench.service.command();
    let out = Command::new("setpriv")
        .args(["--reuid", "65534", "--regid", "65534", "--clear-groups"])
        .arg(command.get_program())
        .args(command.get_args())
        .arg("status")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("traffic blocked"), "{text}");
}

/// Every way out, one after the other, and that the rest does not open it.
fn ends(bench: &mut Bench) {
    let cleanup = |bench: &Bench| {
        let command = bench.service.command();
        let mut args = vec!["netns", "exec", bench.name, BIN];
        args.extend(command.get_args().map(|a| a.to_str().unwrap()));
        args.push("cleanup");
        run("ip", &args)
    };
    // Given up: the supervisor is there, no kernel.
    let text = cleanup(bench);
    assert!(text.contains("reverted: the refusal of traffic"), "{text}");
    bench.assert_open("cleanup after giving up");

    // A new try takes the traffic again.
    bench.service.write_config(&profile());
    signal(bench.supervisor(), Signal::HUP);
    let mut kernel = bench.wait_up(None);
    thread::sleep(Duration::from_millis(300));

    let site = bench.site.clone();
    let steady = |what: &str, start: Instant| {
        thread::sleep(Duration::from_millis(500));
        let (worked, failed) = site.since(start);
        eprintln!("{what}: {worked} connections, {failed} failed");
        assert!(
            worked > 10 && failed == 0,
            "{what}: {worked} worked, {failed} failed"
        );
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
        let mut changed = profile();
        changed["rules"] = json!([{"domain": ["example.test"], "to": "block"}]);
        b.service.write_config(&changed);
        let before = b.service.generation();
        signal(kernel as i32, Signal::HUP);
        wait_until("the reload", || b.service.generation() > before);
        steady("reload", start);
    });
    kernel = bench.watch("kernel killed after the upgrade", |b| {
        signal(kernel as i32, Signal::KILL);
        b.wait_up(Some(kernel))
    });

    // Turned off, a crash lets traffic out; turned on, it does not.
    let tun = |blocks: bool| {
        json!({"tun": {"name": "tun-in", "auto_route": true, "system_dns": false,
            "block_when_down": blocks}})
    };
    bench.service.set_device(tun(false));
    wait_until("the setting to go", || !bench.refuses());
    signal(kernel as i32, Signal::KILL);
    bench.assert_open("turned off, then killed");
    kernel = {
        wait_until("another kernel", || {
            bench.service.cli(&["status"]).status.success()
        });
        bench.service.set_device(tun(true));
        bench.wait_up(None)
    };
    // Without the capture there is nothing to protect.
    bench.service.rpc("capture.set", json!({"tun": false}));
    bench.assert_open("capture off");
    bench.service.rpc("capture.set", json!({"tun": true}));
    bench.wait_up(None);
    thread::sleep(Duration::from_millis(300));

    // The program is gone: systemd cannot start it any more.
    let program = bench.service.path("rivulet");
    bench.watch("program gone", |b| {
        fs::remove_file(&program).unwrap();
        signal(b.supervisor(), Signal::KILL);
        thread::sleep(Duration::from_secs(8));
        assert!(b.refuses());
    });
    let text = cleanup(bench);
    assert!(text.contains("was stopped"), "{text}");
    bench.assert_open("cleanup without a supervisor");
    let text = cleanup(bench);
    assert!(text.contains("nothing to clean up"), "{text}");

    // A supervisor that does not answer either.
    std::os::unix::fs::symlink(BIN, &program).unwrap();
    run("systemctl", &["start", bench.name]);
    kernel = bench.wait_up(Some(kernel));
    signal(bench.supervisor(), Signal::STOP);
    signal(kernel as i32, Signal::KILL);
    wait_until("the kernel to be gone", || {
        bench.refuses() && !bench.up(None)
    });
    cleanup(bench);
    bench.assert_open("cleanup with a hung supervisor");

    run("systemctl", &["start", bench.name]);
    bench.wait_up(Some(kernel));
    run("systemctl", &["stop", bench.name]);
    bench.assert_open("stopped");
}
