//! System operation tests: routes, the default route monitor, system DNS,
//! `strict_route`, the change journal, and recovery after `kill -9`.
//!
//! They need root and change the system's network settings, so they are
//! ignored by default. **Never run them on a machine in daily use**; run them
//! in the test VMs:
//!
//! ```sh
//! cargo test -p rivulet-tun --test system \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored --test-threads=1
//! ```
//!
//! On Linux every test except the systemd-resolved one runs in a thread with
//! its own network and mount namespaces and a private tmpfs on `/etc`, so it
//! touches neither the VM's network nor its `/etc/resolv.conf`. On macOS
//! there is no such isolation: routes that cover the whole address space
//! and the system DNS are changed for a few seconds.
#![cfg(any(target_os = "linux", target_os = "macos"))]
// Linux namespace setup needs `unshare`; see `isolated`.
#![allow(unsafe_code)]

mod common;

use common::*;
use rivulet_tun::{
    AutoRoute, DefaultRouteMonitor, DnsMechanism, Error, Families, Journal, RouteSet, SystemDns,
    Tun, TunConfig, cleanup,
};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    net::{IpAddr, UdpSocket},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const SECOND: Duration = Duration::from_secs(1);

/// Waits for a monitor callback whose routes pass the predicate.
type WaitFor<'a> = &'a dyn Fn(&dyn Fn(&rivulet_tun::DefaultRoutes) -> bool);
/// Set in the helper child: which setup to make before waiting to be killed.
const HELPER_ENV: &str = "RIVULET_TUN_SYSTEM_HELPER";
/// Set in the helper child: the state directory for its journal.
const STATE_ENV: &str = "RIVULET_TUN_SYSTEM_STATE";

fn config(addresses: &[&str]) -> TunConfig {
    let mut config = TunConfig::default();
    config.addresses = nets(addresses);
    config
}

fn nets(list: &[&str]) -> Vec<ipnet::IpNet> {
    list.iter().map(|s| s.parse().unwrap()).collect()
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// Runs a command and returns its standard output; panics if it fails.
fn run(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Runs a command, ignoring how it ends.
fn try_run(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Polls `check` for up to five seconds.
fn eventually(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + 5 * SECOND;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Starts the helper test in a child process and waits until it reports
/// `READY`, returning the `KEY=VALUE` lines it printed before.
fn spawn_helper(mode: &str, state: &Path) -> (Helper, HashMap<String, String>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "helper", "--nocapture"])
        .env(HELPER_ENV, mode)
        .env(STATE_ENV, state)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut values = HashMap::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        if line == "READY" {
            return (Helper(Some(child)), values);
        }
        if let Some((k, v)) = line.split_once('=') {
            values.insert(k.to_owned(), v.to_owned());
        }
    }
    let status = child.wait();
    panic!("helper {mode} exited before it was ready: {status:?}");
}

/// Whether an interface exists in this thread's network namespace (unlike
/// `/sys/class/net`, which shows the namespace sysfs was mounted in).
fn exists(name: &str) -> bool {
    let name = std::ffi::CString::new(name).unwrap();
    // SAFETY: `name` is a valid NUL-terminated string.
    unsafe { libc::if_nametoindex(name.as_ptr()) != 0 }
}

/// The helper child; killed when dropped, so a failed test does not leave
/// it holding system settings.
struct Helper(Option<Child>);

impl Drop for Helper {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Kills the helper with SIGKILL, so no destructor runs.
fn kill_9(mut helper: Helper) {
    let mut child = helper.0.take().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
}

/// Runs in a child process: sets up what `HELPER_ENV` names, prints
/// `NAME=<interface>` and `READY`, then waits to be killed.
#[test]
#[ignore = "helper for the kill -9 tests"]
fn helper() {
    let Ok(mode) = std::env::var(HELPER_ENV) else {
        return;
    };
    let state = std::env::var_os(STATE_ENV).expect("state directory");
    let (journal, report) = Journal::open(Path::new(&state)).unwrap();
    assert!(report.is_clean());
    let (name, held) = platform::helper_setup(&mode, &journal);
    println!("NAME={name}");
    println!("READY");
    std::thread::sleep(Duration::from_secs(60));
    drop(held);
}

#[test]
#[ignore = "needs root; run in the test VMs"]
fn auto_route_follows_the_route_set() {
    platform::isolated(|| {
        let tun = Tun::open(&config(&["10.220.0.1/24", "fd00:220::1/64"])).unwrap();
        let name = tun.name().to_owned();
        let first = RouteSet::from_nets(&nets(&["198.51.100.0/24", "2001:db8:220::/48"]));
        let mut routes = AutoRoute::install(&tun, &first).unwrap();
        assert_eq!(routes.routes(), first.nets());
        let table = platform::routes_via(&name);
        for net in first.nets() {
            assert!(
                table.contains(net),
                "{net} missing from {table:?}\n{}",
                platform::route_dump()
            );
        }

        // Traffic to the range now enters the device.
        let mut queue = tun.queue(0, &pool()).unwrap();
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        socket.send_to(b"routed", "198.51.100.7:9999").unwrap();
        let got = recv_until(&mut queue, SECOND, |p| {
            parse(p.buf.as_slice()).is_some_and(|ip| ip.proto == 17 && ip.dst_port() == 9999)
        })
        .expect("a routed packet");
        assert_eq!(parse(got.buf.as_slice()).unwrap().udp_payload(), b"routed");

        // An update changes only the difference.
        let second = RouteSet::from_nets(&nets(&["198.51.100.0/25", "203.0.113.0/24"]));
        routes.update(&second).unwrap();
        assert_eq!(routes.routes(), second.nets());
        let table = platform::routes_via(&name);
        assert_eq!(table.len(), 2, "{table:?}");
        for net in second.nets() {
            assert!(table.contains(net), "{net} missing from {table:?}");
        }

        // A route removed from outside comes back when asked, though an
        // update would leave it gone.
        let removed: ipnet::IpNet = "203.0.113.0/24".parse().unwrap();
        #[cfg(target_os = "macos")]
        let status = std::process::Command::new("/sbin/route")
            .args(["-n", "delete", "-net", "203.0.113.0/24"])
            .status()
            .unwrap();
        #[cfg(target_os = "linux")]
        let status = std::process::Command::new("ip")
            .args(["route", "del", "203.0.113.0/24", "dev", &name])
            .status()
            .unwrap();
        assert!(status.success());
        routes.update(&second).unwrap();
        assert!(!platform::routes_via(&name).contains(&removed));
        routes.reinstate().unwrap();
        assert!(platform::routes_via(&name).contains(&removed));

        // A second owner of the same routes through the same interface is
        // fine; another interface is a conflict.
        let other = Tun::open(&config(&["10.221.0.1/24"])).unwrap();
        let err = AutoRoute::install(&other, &second).unwrap_err();
        assert!(matches!(err, Error::Conflict(_)), "{err}");
        assert!(platform::routes_via(other.name()).is_empty());

        drop(routes);
        assert!(platform::routes_via(&name).is_empty());
    });
}

#[test]
#[ignore = "needs root; run in the test VMs"]
fn default_routes_ignore_the_tun() {
    platform::isolated(|| {
        let _uplink = platform::uplink();
        let before = rivulet_tun::default_routes(&[]).unwrap();
        let uplink = before.ipv4.clone().expect("a default IPv4 route");
        let addresses = ["172.19.0.1/30", "fdfe:dcba:9876::1/126"];
        let tun = Tun::open(&config(&addresses)).unwrap();
        let all = RouteSet::compute(&[], &[], Families::of(&nets(&addresses)));
        let routes = AutoRoute::install(&tun, &all).unwrap();
        assert_eq!(platform::routes_via(tun.name()).len(), 4);
        let during = rivulet_tun::default_routes(&[]).unwrap();
        assert_eq!(during.ipv4.as_ref(), Some(&uplink));
        assert_eq!(rivulet_tun::default_routes(&[tun.index()]).unwrap(), during);
        assert_ne!(during.interface().unwrap().index, tun.index());
        drop(routes);
    });
}

#[test]
#[ignore = "needs root; run in the test VMs"]
fn monitor_follows_default_route_changes() {
    platform::isolated(|| {
        let uplink = platform::uplink();
        let (tx, rx) = mpsc::channel();
        let monitor = DefaultRouteMonitor::spawn(Vec::new(), move |routes| {
            let _ = tx.send(routes.clone());
        })
        .unwrap();
        let initial = monitor.current();
        let index = initial.ipv4.as_ref().expect("a default IPv4 route").index;
        let wait_for = |want: &dyn Fn(&rivulet_tun::DefaultRoutes) -> bool| {
            let deadline = Instant::now() + 5 * SECOND;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(left) {
                    Ok(routes) if want(&routes) => return routes,
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            panic!("no matching change; now {:?}", monitor.current());
        };

        uplink.remove_default();
        wait_for(&|r| r.ipv4.is_none());
        uplink.restore_default();
        let back = wait_for(&|r| r.ipv4.is_some());
        assert_eq!(back.ipv4.unwrap().index, index);
        uplink.extra_change(&|want| {
            wait_for(want);
        });
        drop(monitor);
    });
}

#[test]
#[ignore = "needs root; run in the test VMs"]
fn system_dns_sets_updates_and_reverts() {
    platform::isolated(|| {
        let state = tempfile::tempdir().unwrap();
        let (journal, _) = Journal::open(state.path()).unwrap();
        let tun = Tun::open(&config(&["10.222.0.1/24"])).unwrap();
        let mut dns = SystemDns::set(&tun, &[ip("10.222.0.2")], &journal).unwrap();
        assert_eq!(dns.mechanism(), platform::FILE_OR_SESSION);
        assert!(eventually(
            || platform::dns_servers().contains(&ip("10.222.0.2"))
        ));
        dns.update(&[ip("10.222.0.3")]).unwrap();
        assert!(eventually(|| {
            let servers = platform::dns_servers();
            servers.contains(&ip("10.222.0.3")) && !servers.contains(&ip("10.222.0.2"))
        }));
        dns.revert().unwrap();
        assert!(eventually(
            || !platform::dns_servers().contains(&ip("10.222.0.3"))
        ));
        platform::check_dns_restored();
        assert!(!journal.path().exists());
    });
}

#[test]
#[ignore = "needs root; run in the test VMs"]
fn kill_9_restores_the_system() {
    platform::isolated(|| {
        let state = tempfile::tempdir().unwrap();
        let (child, values) = spawn_helper("everything", state.path());
        let name = values["NAME"].clone();
        platform::check_applied(&name, state.path());
        // A running instance still holds its journaled changes.
        if state.path().join("tun-journal.json").exists() {
            assert!(matches!(cleanup(state.path()), Err(Error::JournalInUse(_))));
        }
        kill_9(child);
        assert!(eventually(|| !exists(&name)), "{name} left behind");
        platform::check_after_kill(&name, state.path());
        // Idempotent.
        assert!(cleanup(state.path()).unwrap().reverted.is_empty());
    });
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn strict_route_rejects_and_restores() {
    platform::strict_route();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs root and the internet; run in the macOS test VM"]
fn mtu_routes_lower_the_mss_and_are_reverted() {
    platform::mtu_routes();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs root and an IPv6 uplink; run in the macOS test VM"]
fn the_systems_own_ipv6_default_fits_beside_ours() {
    platform::own_ipv6_default();
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use rivulet_tun::{DefaultInterface, EgressRoutes, MtuRoutes, StrictRoute, StrictRouteConfig};
    use std::os::{fd::AsRawFd, unix::process::CommandExt};

    /// No namespaces on macOS: runs `f` directly.
    pub fn isolated<T>(f: impl FnOnce() -> T) -> T {
        f()
    }

    pub const FILE_OR_SESSION: DnsMechanism = DnsMechanism::DynamicStoreSessionKey;
    const DNS_KEY: &str = "State:/Network/Service/82EBE82F-74D3-4074-B5D2-728A635F0475/DNS";
    const ANCHOR: &str = "com.apple/dev.rivulet.strict-route";

    fn pf_snapshot() -> Vec<String> {
        let text = run("/sbin/pfctl", &["-s", "info"]);
        let status = text
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        let refs = run("/sbin/pfctl", &["-s", "References"])
            .lines()
            .map(|line| {
                line.split_whitespace()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n");
        vec![
            status,
            refs,
            run("/sbin/pfctl", &["-sr"]),
            run("/sbin/pfctl", &["-a", ANCHOR, "-sr"]),
            run("/sbin/pfctl", &["-a", ANCHOR, "-s", "Tables"]),
        ]
    }

    /// The routes, without what the system caches by itself as it sends: neighbors, which it
    /// clones from the routes, and broadcast addresses.
    fn route_snapshot() -> Vec<Vec<String>> {
        route_dump()
            .lines()
            .map(|line| line.split_whitespace().take(4).map(str::to_owned).collect())
            .filter(|cols: &Vec<String>| {
                !cols.get(2).is_some_and(|flags| flags.contains(['b', 'W']))
            })
            .collect()
    }

    pub fn strict_route() {
        const EXTERNAL: &str = "198.51.100.77:9";
        let initial = (route_snapshot(), pf_snapshot(), run("scutil", &["--dns"]));
        let state = tempfile::tempdir().unwrap();
        let (journal, _) = Journal::open(state.path()).unwrap();
        let addrs = ["fdfe:dcba:9876::1/126"];
        let tun = Tun::open(&config(&addrs)).unwrap();
        let default_routes = rivulet_tun::default_routes(&[tun.index()]).unwrap();
        let ipv4 = default_routes.ipv4.as_ref().expect("an IPv4 uplink");
        let resolver = format!("@{}", ipv4.gateway.unwrap());
        let query = |as_root: bool| {
            let mut command = Command::new("/usr/bin/dig");
            if !as_root {
                command.uid(65534).gid(65534);
            }
            command
                .args(["+time=1", "+tries=1", &resolver, "example.com"])
                .output()
                .unwrap()
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:53").unwrap();
        let unprivileged_tcp = || {
            Command::new("/usr/bin/nc")
                .uid(65534)
                .gid(65534)
                .args(["-z", "-w", "1", "127.0.0.1", "53"])
                .output()
                .unwrap()
        };
        assert!(query(false).status.success());
        assert!(unprivileged_tcp().status.success());

        let mut scoped = EgressRoutes::new(&journal);
        scoped.sync(&default_routes).unwrap();
        use rustix::net::{AddressFamily, SocketType, socket};
        let bound = socket(AddressFamily::INET, SocketType::DGRAM, None).unwrap();
        let index = ipv4.index;
        // SAFETY: IP_BOUND_IF takes the index of a live interface as a u32.
        let rc = unsafe {
            libc::setsockopt(
                bound.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_BOUND_IF,
                (&raw const index).cast(),
                std::mem::size_of::<u32>() as libc::socklen_t,
            )
        };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        let bound = UdpSocket::from(bound);
        let config = StrictRouteConfig::new(Families::of(&nets(&addrs)));
        let mut strict = StrictRoute::install(&tun, &config, &journal).unwrap();
        assert!(!unprivileged_tcp().status.success());
        assert!(!query(false).status.success());
        assert!(query(true).status.success());
        assert!(std::net::TcpStream::connect("127.0.0.1:53").is_ok());
        drop(listener);
        assert_eq!(bound.send_to(b"scoped", EXTERNAL).unwrap(), 6);
        let unbound =
            UdpSocket::from(socket(AddressFamily::INET, SocketType::DGRAM, None).unwrap());
        let error = unbound.send_to(b"reject", EXTERNAL).unwrap_err();
        assert!(
            matches!(
                error.raw_os_error(),
                Some(libc::ENETUNREACH | libc::EHOSTUNREACH)
            ),
            "{error}\n{}",
            run("/sbin/route", &["-n", "get", "198.51.100.77"])
        );
        let active = pf_snapshot();
        let dual_stack = StrictRouteConfig::new(Families::of(&nets(&[
            "fdfe:dcba:9876::1/126",
            "172.19.0.1/30",
        ])));
        strict.update(&tun, &dual_stack).unwrap();
        assert_eq!(unbound.send_to(b"allowed", EXTERNAL).unwrap(), 7);
        assert_eq!(pf_snapshot(), active);
        strict.update(&tun, &config).unwrap();
        assert!(unbound.send_to(b"reject again", EXTERNAL).is_err());
        strict.remove().unwrap();
        drop(bound);
        drop(unbound);
        scoped.clear().unwrap();
        drop(tun);
        assert_eq!(
            initial,
            (route_snapshot(), pf_snapshot(), run("scutil", &["--dns"]))
        );
        assert!(!journal.path().exists());
    }

    /// An IPv6 default route where the VM's network has none, until this is dropped.
    struct Ipv6Default(Option<String>);

    impl Ipv6Default {
        fn ensure() -> Self {
            let routes = rivulet_tun::default_routes(&[]).unwrap();
            if routes.ipv6.is_some() {
                return Self(None);
            }
            let gateway = format!("fe80::5256%{}", primary().name);
            run("/sbin/route", &["-n", "add", "-inet6", "default", &gateway]);
            Self(Some(gateway))
        }
    }

    impl Drop for Ipv6Default {
        fn drop(&mut self) {
            if let Some(gateway) = &self.0 {
                let args = ["-n", "delete", "-inet6", "default", gateway];
                let _ = Command::new("/sbin/route").args(args).status();
            }
        }
    }

    /// The kernel gives an interface a scoped IPv6 default route when
    /// another one becomes the primary: not if one of ours is in its place,
    /// and it does not try again when ours is gone.
    pub fn own_ipv6_default() {
        let state = tempfile::tempdir().unwrap();
        let (journal, _) = Journal::open(state.path()).unwrap();
        let _ipv6 = Ipv6Default::ensure();
        let mut routes = rivulet_tun::default_routes(&[]).unwrap();
        let uplink = routes.ipv6.clone().expect("an IPv6 uplink");
        routes.ipv4 = None;
        let before = route_snapshot();
        let mut scoped = EgressRoutes::new(&journal);
        scoped.sync(&routes).unwrap();
        assert_ne!(route_snapshot(), before);
        let gateway = format!("{}%{}", uplink.gateway.unwrap(), uplink.name);
        let own = [
            "-n",
            "add",
            "-inet6",
            "-ifscope",
            &uplink.name,
            "default",
            &gateway,
        ];
        let added = run("/sbin/route", &own);
        assert!(!added.contains("File exists"), "{added}");
        let with_own = route_snapshot();
        scoped.clear().unwrap();
        let left = route_snapshot();
        run(
            "/sbin/route",
            &[
                "-n",
                "delete",
                "-inet6",
                "-ifscope",
                &uplink.name,
                "default",
            ],
        );
        assert_ne!(left, with_own, "ours went");
        assert_ne!(left, before, "the system's stayed");
        assert_eq!(route_snapshot(), before);
    }

    /// A server on the internet that answers TCP; the MSS a connection to
    /// it settles on is ours or less.
    const MTU_PEER: std::net::SocketAddr = std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::new(1, 1, 1, 1),
        80,
    ));

    fn primary() -> DefaultInterface {
        rivulet_tun::default_routes(&[])
            .unwrap()
            .ipv4
            .expect("an IPv4 uplink")
    }

    /// The MSS of a connection to [`MTU_PEER`], bound to `interface` (by
    /// index, as Rivulet's sockets are) or not.
    fn mss(interface: Option<u32>) -> u32 {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        socket
            .bind_device_by_index_v4(interface.and_then(std::num::NonZeroU32::new))
            .unwrap();
        socket
            .connect_timeout(&MTU_PEER.into(), 5 * SECOND)
            .unwrap();
        socket.tcp_mss().unwrap()
    }

    /// Whether a host route to [`MTU_PEER`] is listed.
    fn mtu_route_listed() -> bool {
        let peer = MTU_PEER.ip().to_string();
        run("netstat", &["-rn", "-f", "inet"])
            .lines()
            .any(|line| line.split_whitespace().next() == Some(peer.as_str()))
    }

    /// A host route with an MTU of 1280, scoped to the uplink, lowers the
    /// MSS of connections to the destination, bound to the uplink or not;
    /// removing it, and reverting the journal after `kill -9`, restore it.
    pub fn mtu_routes() {
        let uplink = primary();
        let full = mss(Some(uplink.index));
        assert!(full > 1240, "{full}");
        assert!(!mtu_route_listed());
        let state = tempfile::tempdir().unwrap();
        let (journal, _) = Journal::open(state.path()).unwrap();
        let mut routes = MtuRoutes::new(&journal);
        assert!(routes.add(MTU_PEER.ip(), &uplink).unwrap());
        assert!(mtu_route_listed(), "{}", route_dump());
        let shown = run(
            "/sbin/route",
            &[
                "-n",
                "get",
                "-ifscope",
                &uplink.name,
                &MTU_PEER.ip().to_string(),
            ],
        );
        assert!(shown.contains("1280"), "{shown}");
        for interface in [Some(uplink.index), None] {
            let clamped = mss(interface);
            assert!(clamped <= 1240, "{interface:?}: {clamped}\n{shown}");
        }
        // Again: kept, not added twice.
        assert!(routes.add(MTU_PEER.ip(), &uplink).unwrap());
        assert_eq!(routes.len(), 1);
        routes.clear().unwrap();
        assert!(!mtu_route_listed(), "{}", route_dump());
        assert_eq!(mss(Some(uplink.index)), full);
        assert!(!journal.path().exists());
        drop((routes, journal));

        let (child, values) = spawn_helper("mtu_route", state.path());
        assert_eq!(values["NAME"], uplink.name);
        assert!(mtu_route_listed());
        assert!(matches!(cleanup(state.path()), Err(Error::JournalInUse(_))));
        kill_9(child);
        // Nothing removes it but the journal.
        assert!(mtu_route_listed());
        let report = cleanup(state.path()).unwrap();
        assert!(report.is_clean(), "{report:?}");
        assert!(
            report
                .reverted
                .iter()
                .any(|change| change.contains("MTU 1280")),
            "{report:?}"
        );
        assert!(!mtu_route_listed(), "{}", route_dump());
        assert!(cleanup(state.path()).unwrap().reverted.is_empty());
    }

    /// The prefixes `netstat -rn` lists through `name`.
    pub fn routes_via(name: &str) -> Vec<ipnet::IpNet> {
        let mut out = Vec::new();
        for family in ["inet", "inet6"] {
            for line in run("netstat", &["-rn", "-f", family]).lines() {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() < 4 || !cols.contains(&name) {
                    continue;
                }
                let host = cols[2].contains('H');
                if let Some(net) = parse_destination(cols[0], family == "inet", host) {
                    out.push(net);
                }
            }
        }
        // Leave out the interface's own subnet and link-local routes: the
        // tests' addresses are all in these private ranges, and the routes
        // they install are not.
        let private = nets(&[
            "10.0.0.0/8",
            "172.16.0.0/12",
            "fc00::/7",
            "fe80::/10",
            "ff00::/8",
        ]);
        out.retain(|n| !private.iter().any(|p| p.contains(n)));
        out
    }

    pub fn route_dump() -> String {
        run("netstat", &["-rn"])
    }

    /// `netstat` abbreviates IPv4 destinations (`0/1`, `128.0/1`) and leaves
    /// out a mask equal to the classful one (`198.51.100` is a /24).
    fn parse_destination(text: &str, v4: bool, host: bool) -> Option<ipnet::IpNet> {
        let (addr, len) = match text.split_once('/') {
            Some((addr, len)) => (addr, len.parse::<u8>().ok()?),
            None if text == "default" => return None,
            None if host => (text, if v4 { 32 } else { 128 }),
            None if v4 => (text, 8 * text.split('.').count() as u8),
            None => return None,
        };
        if v4 {
            let mut octets: Vec<&str> = addr.split('.').collect();
            while octets.len() < 4 {
                octets.push("0");
            }
            format!("{}/{len}", octets.join(".")).parse().ok()
        } else {
            let addr = addr.split('%').next()?;
            format!("{addr}/{len}").parse().ok()
        }
    }

    /// The servers of the first resolver in `scutil --dns`.
    pub fn dns_servers() -> Vec<IpAddr> {
        let text = run("scutil", &["--dns"]);
        let first = text
            .split("resolver #2")
            .next()
            .unwrap_or_default()
            .to_owned();
        first
            .lines()
            .filter_map(|l| l.trim().strip_prefix("nameserver["))
            .filter_map(|l| {
                l.split(':')
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join(":")
                    .trim()
                    .parse()
                    .ok()
            })
            .collect()
    }

    fn key_exists() -> bool {
        let mut child = Command::new("scutil")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        writeln!(child.stdin.take().unwrap(), "show {DNS_KEY}").unwrap();
        let out = child.wait_with_output().unwrap();
        !String::from_utf8_lossy(&out.stdout).contains("No such key")
    }

    pub fn check_dns_restored() {
        assert!(eventually(|| !key_exists()), "{DNS_KEY} left behind");
    }

    /// The physical uplink of the VM.
    pub struct Uplink {
        gateway: IpAddr,
    }

    pub fn uplink() -> Uplink {
        let routes = rivulet_tun::default_routes(&[]).unwrap();
        let gateway = routes
            .ipv4
            .and_then(|r| r.gateway)
            .expect("a default IPv4 route with a gateway");
        Uplink { gateway }
    }

    impl Uplink {
        pub fn remove_default(&self) {
            run("route", &["-n", "delete", "default"]);
        }

        pub fn restore_default(&self) {
            // configd may have put it back already.
            let _ = try_run(
                "route",
                &["-n", "add", "default", &self.gateway.to_string()],
            );
        }

        /// No further change to make on macOS.
        pub fn extra_change(&self, _wait: WaitFor<'_>) {}
    }

    impl Drop for Uplink {
        fn drop(&mut self) {
            // Never leave the VM without a default route.
            if rivulet_tun::default_routes(&[])
                .map(|r| r.ipv4.is_none())
                .unwrap_or(true)
            {
                self.restore_default();
            }
        }
    }

    pub fn helper_setup(mode: &str, journal: &Journal) -> (String, Box<dyn std::any::Any>) {
        if mode == "mtu_route" {
            let uplink = primary();
            let mut routes = MtuRoutes::new(journal);
            assert!(routes.add(MTU_PEER.ip(), &uplink).unwrap());
            return (uplink.name, Box::new(routes));
        }
        assert_eq!(mode, "everything");
        let addresses = ["172.19.0.1/30", "fdfe:dcba:9876::1/126"];
        let tun = Tun::open(&config(&addresses)).unwrap();
        let all = RouteSet::compute(&[], &[], Families::of(&nets(&addresses)));
        let routes = AutoRoute::install(&tun, &all).unwrap();
        let mut dns = SystemDns::set(&tun, &[ip("172.19.0.3")], journal).unwrap();
        // The key must stay a session key after an update.
        dns.update(&[ip("172.19.0.2")]).unwrap();
        let strict = StrictRoute::install(
            &tun,
            &StrictRouteConfig::new(Families::of(&nets(&addresses))),
            journal,
        )
        .unwrap();
        (tun.name().to_owned(), Box::new((tun, routes, dns, strict)))
    }

    pub fn check_applied(name: &str, _state: &Path) {
        let routes = routes_via(name);
        for net in ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"] {
            assert!(routes.contains(&net.parse().unwrap()), "{net}: {routes:?}");
        }
        assert!(
            eventually(|| dns_servers() == [ip("172.19.0.2")]),
            "{:?}",
            dns_servers()
        );
        assert!(key_exists());
    }

    pub fn check_after_kill(name: &str, state: &Path) {
        assert!(routes_via(name).is_empty());
        let full = run("netstat", &["-rn"]);
        assert!(!full.contains(name), "{full}");
        check_dns_restored();
        assert!(eventually(|| !dns_servers().contains(&ip("172.19.0.2"))));
        let report = cleanup(state).unwrap();
        assert!(report.is_clean(), "{report:?}");
        assert!(
            report
                .reverted
                .iter()
                .any(|change| change.contains("strict_route"))
        );
        assert!(run("/sbin/pfctl", &["-a", ANCHOR, "-sr"]).trim().is_empty());
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use rivulet_tun::{Block, BlockRules, StrictRoute, StrictRouteConfig};
    use std::{fs, os::fd::AsRawFd};

    pub const FILE_OR_SESSION: DnsMechanism = DnsMechanism::ResolvConf;
    const ORIGINAL_RESOLV: &str = "nameserver 192.0.2.53\nsearch example.test\n";

    /// Runs `f` on a new thread with its own network and mount namespaces,
    /// private mount propagation and a tmpfs on `/etc`, so nothing it does
    /// reaches the VM's network or files. Child processes inherit all of it.
    pub fn isolated<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::spawn(move || {
            use rustix::{
                mount::{MountFlags, MountPropagationFlags, mount, mount_change},
                thread::{UnshareFlags, unshare_unsafe},
            };
            // SAFETY: the namespaces and the private filesystem attributes
            // apply only to this thread, which exists to run this test and
            // shares nothing that depends on them with other threads.
            unsafe { unshare_unsafe(UnshareFlags::NEWNET | UnshareFlags::NEWNS) }.expect("unshare");
            mount_change(
                "/",
                MountPropagationFlags::PRIVATE | MountPropagationFlags::REC,
            )
            .expect("private mounts");
            mount("tmpfs", "/etc", "tmpfs", MountFlags::empty(), None).expect("tmpfs on /etc");
            fs::write("/etc/resolv.conf", ORIGINAL_RESOLV).unwrap();
            run("ip", &["link", "set", "lo", "up"]);
            f()
        })
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
    }

    /// The main-table prefixes `ip route` lists through `name`.
    pub fn routes_via(name: &str) -> Vec<ipnet::IpNet> {
        let mut out = Vec::new();
        if !exists(name) {
            return out;
        }
        for family in ["-4", "-6"] {
            for line in run(
                "ip",
                &[family, "route", "show", "table", "main", "dev", name],
            )
            .lines()
            {
                let Some(first) = line.split_whitespace().next() else {
                    continue;
                };
                if !line.contains("proto 114") {
                    continue;
                }
                if let Ok(net) = first.parse() {
                    out.push(net);
                }
            }
        }
        out
    }

    pub fn route_dump() -> String {
        run("ip", &["route"]) + &run("ip", &["-6", "route"])
    }

    pub fn dns_servers() -> Vec<IpAddr> {
        fs::read_to_string("/etc/resolv.conf")
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.strip_prefix("nameserver "))
            .filter_map(|s| s.trim().parse().ok())
            .collect()
    }

    pub fn check_dns_restored() {
        assert_eq!(
            fs::read_to_string("/etc/resolv.conf").unwrap(),
            ORIGINAL_RESOLV
        );
    }

    /// A dummy uplink with a default route, inside the test's namespace.
    pub struct Uplink;

    pub fn uplink() -> Uplink {
        run("ip", &["link", "add", "up0", "type", "dummy"]);
        run("ip", &["link", "set", "up0", "up"]);
        run("ip", &["addr", "add", "192.0.2.2/24", "dev", "up0"]);
        Uplink.restore_default();
        Uplink
    }

    impl Uplink {
        pub fn remove_default(&self) {
            run("ip", &["link", "set", "up0", "down"]);
        }

        pub fn restore_default(&self) {
            run("ip", &["link", "set", "up0", "up"]);
            // IPv6 addresses go away while the link is down.
            let _ = try_run(
                "ip",
                &["-6", "addr", "add", "2001:db8::2/64", "dev", "up0", "nodad"],
            );
            let _ = try_run(
                "ip",
                &[
                    "route",
                    "add",
                    "default",
                    "via",
                    "192.0.2.1",
                    "dev",
                    "up0",
                    "metric",
                    "200",
                ],
            );
            let _ = try_run(
                "ip",
                &[
                    "-6",
                    "route",
                    "add",
                    "default",
                    "via",
                    "2001:db8::1",
                    "dev",
                    "up0",
                    "metric",
                    "200",
                ],
            );
        }

        /// A second uplink with a better metric takes over.
        pub fn extra_change(&self, wait: WaitFor<'_>) {
            run("ip", &["link", "add", "up1", "type", "dummy"]);
            run("ip", &["link", "set", "up1", "up"]);
            run("ip", &["addr", "add", "198.51.100.2/24", "dev", "up1"]);
            run(
                "ip",
                &[
                    "route",
                    "add",
                    "default",
                    "via",
                    "198.51.100.1",
                    "dev",
                    "up1",
                    "metric",
                    "100",
                ],
            );
            wait(&|r| {
                r.ipv4
                    .as_ref()
                    .is_some_and(|i| i.name == "up1" && i.gateway == Some(ip("198.51.100.1")))
                    && r.ipv6.as_ref().is_some_and(|i| i.name == "up0")
            });
        }
    }

    pub fn helper_setup(mode: &str, journal: &Journal) -> (String, Box<dyn std::any::Any>) {
        if mode == "resolved" {
            let held = resolved_setup(journal);
            return (held.0.name().to_owned(), Box::new(held));
        }
        assert_eq!(mode, "everything");
        // IPv4 only, so strict_route blocks IPv6.
        let addresses = ["172.19.0.1/30"];
        let tun = Tun::open(&config(&addresses)).unwrap();
        let families = Families::of(&nets(&addresses));
        let routes = AutoRoute::install(&tun, &RouteSet::compute(&[], &[], families)).unwrap();
        let mut strict = StrictRouteConfig::new(families);
        strict.bypass_mark = Some(0x5256);
        let strict = StrictRoute::install(&tun, &strict, journal).unwrap();
        let dns = SystemDns::set(&tun, &[ip("172.19.0.2")], journal).unwrap();
        assert_eq!(dns.mechanism(), DnsMechanism::ResolvConf);
        (tun.name().to_owned(), Box::new((tun, routes, strict, dns)))
    }

    fn rule_present() -> bool {
        run("ip", &["-6", "rule", "show"])
            .lines()
            .any(|l| l.starts_with("9000:") && l.contains("unreachable") && l.contains("proto 114"))
    }

    fn table_present() -> bool {
        try_run("nft", &["list", "table", "inet", "rivulet"])
    }

    pub fn check_applied(name: &str, state: &Path) {
        let routes = routes_via(name);
        assert_eq!(routes, nets(&["0.0.0.0/1", "128.0.0.0/1"]), "{routes:?}");
        assert!(rule_present(), "{}", run("ip", &["-6", "rule", "show"]));
        assert!(!run("ip", &["-4", "rule", "show"]).contains("9000:"));
        assert!(table_present());
        assert_eq!(dns_servers(), [ip("172.19.0.2")]);
        assert!(
            fs::read_to_string("/etc/resolv.conf")
                .unwrap()
                .contains("search example.test")
        );
        assert!(state.join("tun-journal.json").exists());
    }

    pub fn check_after_kill(name: &str, state: &Path) {
        // Undone by the kernel with the interface and the netlink socket.
        assert!(routes_via(name).is_empty());
        assert!(
            eventually(|| !table_present()),
            "the nftables table outlived its owner"
        );
        // Journaled leftovers are still there until the cleanup.
        assert!(rule_present());
        assert_eq!(dns_servers(), [ip("172.19.0.2")]);
        let report = cleanup(state).unwrap();
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.reverted.len(), 2, "{report:?}");
        assert!(!rule_present());
        check_dns_restored();
        assert!(!state.join("tun-journal.json").exists());
    }

    #[test]
    #[ignore = "needs root; run in the Linux test VM"]
    fn strict_route_blocks_dns_and_the_missing_family() {
        isolated(|| {
            let uplink = uplink();
            let state = tempfile::tempdir().unwrap();
            let (journal, _) = Journal::open(state.path()).unwrap();
            let tun = Tun::open(&config(&["172.19.0.1/30"])).unwrap();
            let mut strict = StrictRouteConfig::new(Families {
                ipv4: true,
                ipv6: false,
            });
            strict.bypass_mark = Some(0x5256);
            let blocks = StrictRoute::install(&tun, &strict, &journal).unwrap();
            assert!(rule_present());
            assert!(table_present());
            assert!(journal.path().exists());

            // DNS through the uplink is rejected at once: a packet dropped
            // in the output hook fails the send with EPERM, and the ICMP
            // error refuses the socket if the send got through first...
            let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
            socket.set_read_timeout(Some(SECOND)).unwrap();
            socket.connect("192.0.2.53:53").unwrap();
            let refused = socket
                .send(b"query")
                .and_then(|_| socket.recv(&mut [0; 16]));
            let err = refused.expect_err("rejected");
            assert!(
                matches!(
                    err.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ConnectionRefused
                ),
                "{err}"
            );
            let tcp =
                std::net::TcpStream::connect_timeout(&"192.0.2.53:53".parse().unwrap(), SECOND);
            let err = tcp.expect_err("rejected");
            assert_ne!(err.kind(), std::io::ErrorKind::TimedOut, "{err}");
            // ...while DNS into the TUN interface goes through,
            let inside = UdpSocket::bind("0.0.0.0:0").unwrap();
            inside
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            inside.connect("172.19.0.2:53").unwrap();
            inside.send(b"query").unwrap();
            let err = inside.recv(&mut [0; 16]).expect_err("nobody answers");
            assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock, "{err}");
            // so does DNS that stays on the machine, as systemd-resolved's
            // stub gets it,
            let stub = UdpSocket::bind("127.0.0.53:53").unwrap();
            let app = UdpSocket::bind("0.0.0.0:0").unwrap();
            app.connect("127.0.0.53:53").unwrap();
            app.send(b"query").unwrap();
            stub.set_read_timeout(Some(SECOND)).unwrap();
            assert_eq!(stub.recv(&mut [0; 16]).unwrap(), 5);
            let stub = std::net::TcpListener::bind("127.0.0.53:53").unwrap();
            std::net::TcpStream::connect_timeout(&stub.local_addr().unwrap(), SECOND).unwrap();
            // and so does DNS with the bypass mark.
            let marked = UdpSocket::bind("0.0.0.0:0").unwrap();
            let mark: libc::c_int = 0x5256;
            // SAFETY: SO_MARK takes an `int`, passed with its exact size.
            let rc = unsafe {
                libc::setsockopt(
                    marked.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_MARK,
                    std::ptr::from_ref(&mark).cast(),
                    std::mem::size_of_val(&mark) as libc::socklen_t,
                )
            };
            assert_eq!(rc, 0, "SO_MARK: {}", std::io::Error::last_os_error());
            marked
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            marked.connect("192.0.2.53:53").unwrap();
            marked.send(b"query").unwrap();
            let err = marked.recv(&mut [0; 16]).expect_err("nobody answers");
            assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock, "{err}");
            // IPv6 is unreachable even with the uplink's IPv6 default route.
            let v6 = UdpSocket::bind("[::]:0").unwrap();
            let err = v6
                .connect("[2001:db8:1::53]:443")
                .and_then(|_| v6.send(b"x").map(drop));
            let err = err.expect_err("unreachable");
            assert_eq!(err.raw_os_error(), Some(libc::ENETUNREACH), "{err}");

            blocks.remove().unwrap();
            assert!(!rule_present());
            assert!(!table_present());
            assert!(!journal.path().exists());
            let _ = uplink;
        });
    }

    /// Whether the output hook refuses a UDP packet to `to`; a refused send
    /// fails or is answered with an ICMP error, and nobody else answers.
    fn refuses(to: &str, mark: u32) -> bool {
        let socket = socket2::Socket::new(
            socket2::Domain::for_address(to.parse().unwrap()),
            socket2::Type::DGRAM,
            None,
        )
        .unwrap();
        socket.set_mark(mark).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let to: std::net::SocketAddr = to.parse().unwrap();
        socket.connect(&to.into()).unwrap();
        let socket = UdpSocket::from(socket);
        let err = socket
            .send(b"x")
            .and_then(|_| socket.recv(&mut [0; 16]))
            .expect_err("nobody answers");
        use std::io::ErrorKind::*;
        match err.kind() {
            WouldBlock => false,
            PermissionDenied | ConnectionRefused | HostUnreachable => true,
            _ => panic!("{to}: {err}"),
        }
    }

    #[test]
    #[ignore = "needs root; run in the Linux test VM"]
    fn a_block_refuses_all_but_the_local_network_until_its_last_holder_goes() {
        isolated(|| {
            let _uplink = uplink();
            run("ip", &["link", "add", "tun9", "type", "dummy"]);
            run("ip", &["link", "set", "tun9", "up"]);
            run("ip", &["route", "add", "198.18.0.0/15", "dev", "tun9"]);
            let block = Block::open().unwrap();
            assert!(!block.present().unwrap());
            block.clear().unwrap();
            let everything = RouteSet::from_nets(&nets(&["0.0.0.0/0", "::/0"]));
            let mut rules = BlockRules {
                tuns: ["tun9".to_owned()].into(),
                bypass_mark: 0x5256,
                captured: everything.clone(),
                resolvers: vec![("up0".into(), ip("192.0.2.54"))],
            };
            let through = |to: &str| {
                assert!(!refuses(to, 0), "{to} refused");
            };
            let refused = |to: &str| {
                assert!(refuses(to, 0), "{to} let through");
                assert!(!refuses(to, 0x5256), "{to} refused with the mark");
            };
            through("203.0.113.1:443");
            block.set(&rules).unwrap();
            assert!(block.present().unwrap());
            for to in [
                "203.0.113.1:443",
                "[2001:db8:1::1]:443",
                "203.0.113.1:53",
                // Name servers on the local network give names away too.
                "192.0.2.53:53",
                "10.1.2.3:53",
                "[fd00::53]:53",
            ] {
                refused(to);
            }
            for to in [
                "192.0.2.7:443",
                "[2001:db8::7]:443",
                "10.1.2.3:443",
                "[fd00::7]:443",
                "224.0.0.251:5353",
                "198.18.0.1:53",
                "192.0.2.54:53",
            ] {
                through(to);
            }
            let connect = |to: &str| {
                std::net::TcpStream::connect_timeout(&to.parse().unwrap(), SECOND)
                    .expect_err("nobody answers")
                    .kind()
            };
            // At once, not after a timeout.
            assert_ne!(connect("203.0.113.1:443"), std::io::ErrorKind::TimedOut);
            assert_ne!(connect("192.0.2.53:53"), std::io::ErrorKind::TimedOut);
            assert_eq!(connect("192.0.2.7:443"), std::io::ErrorKind::TimedOut);

            // A route of its own opens a prefix, once the rules are set again.
            run("ip", &["route", "add", "203.0.113.0/24", "dev", "up0"]);
            refused("203.0.113.1:443");
            block.set(&rules).unwrap();
            through("203.0.113.1:443");
            refused("203.0.113.1:53");
            run("ip", &["route", "del", "203.0.113.0/24", "dev", "up0"]);

            // Only what the interface captures; a long list fits.
            let many: Vec<ipnet::IpNet> = (0..40_000u32)
                .map(|i| {
                    let first = u32::from(std::net::Ipv4Addr::new(64, 0, 0, 0)) + i * 512;
                    ipnet::Ipv4Net::new(first.into(), 24).unwrap().into()
                })
                .collect();
            rules.captured = RouteSet::from_nets(&many);
            block.set(&rules).unwrap();
            refused("64.0.0.1:443");
            refused("64.0.2.1:443");
            through("64.0.1.1:443");
            through("203.0.113.1:443");
            through("[2001:db8:1::1]:443");
            rules.captured = everything;
            block.set(&rules).unwrap();

            // Nobody else can change them, but everybody with the descriptor.
            let other = Block::open().unwrap();
            assert!(other.present().unwrap());
            other.set(&rules).unwrap_err();
            other.clear().unwrap_err();
            let kept = block.as_fd().try_clone_to_owned().unwrap();
            drop(block);
            refused("203.0.113.1:443");
            let kept = Block::from_fd(kept).unwrap();
            kept.clear().unwrap();
            assert!(!other.present().unwrap());
            through("203.0.113.1:443");
            kept.set(&rules).unwrap();
            refused("203.0.113.1:443");
            drop(kept);
            assert!(eventually(|| !other.present().unwrap()));
            through("203.0.113.1:443");
            let not_one = UdpSocket::bind("127.0.0.1:0").unwrap();
            Block::from_fd(not_one.into()).unwrap_err();
        });
    }

    #[test]
    #[ignore = "needs root; run in the Linux test VM"]
    fn resolv_conf_symlink_is_restored() {
        isolated(|| {
            fs::remove_file("/etc/resolv.conf").unwrap();
            fs::write("/etc/real.conf", ORIGINAL_RESOLV).unwrap();
            std::os::unix::fs::symlink("real.conf", "/etc/resolv.conf").unwrap();
            let state = tempfile::tempdir().unwrap();
            let (journal, _) = Journal::open(state.path()).unwrap();
            let tun = Tun::open(&config(&["10.223.0.1/24"])).unwrap();
            let dns = SystemDns::set(&tun, &[ip("10.223.0.2")], &journal).unwrap();
            assert!(fs::symlink_metadata("/etc/resolv.conf").unwrap().is_file());
            assert_eq!(
                fs::read_to_string("/etc/real.conf").unwrap(),
                ORIGINAL_RESOLV
            );
            assert_eq!(dns_servers(), [ip("10.223.0.2")]);
            drop(dns);
            assert_eq!(
                fs::read_link("/etc/resolv.conf").unwrap(),
                Path::new("real.conf")
            );
            assert!(!journal.path().exists());
        });
    }

    /// systemd-resolved runs in the VM's own network namespace, so this test
    /// is not isolated: it creates a TUN interface there and points the VM's
    /// DNS at it for a moment. Skipped when resolved does not manage
    /// `/etc/resolv.conf`.
    #[test]
    #[ignore = "needs root; run in the Linux test VM"]
    fn resolved_link_dns_goes_with_the_interface() {
        let managed = fs::canonicalize("/etc/resolv.conf")
            .is_ok_and(|p| p.starts_with("/run/systemd/resolve/"));
        if !managed || !try_run("resolvectl", &["status"]) {
            eprintln!("systemd-resolved does not manage /etc/resolv.conf; skipped");
            return;
        }
        let state = tempfile::tempdir().unwrap();
        let (child, values) = spawn_helper("resolved", state.path());
        let name = values["NAME"].clone();
        let status = run("resolvectl", &["dns", &name]);
        assert!(status.contains("172.29.0.2"), "{status}");
        let domain = run("resolvectl", &["domain", &name]);
        assert!(domain.contains("~."), "{domain}");
        kill_9(child);
        assert!(eventually(|| !exists(&name)));
        assert!(
            eventually(|| !run("resolvectl", &["status"]).contains("172.29.0.2")),
            "resolved kept the link's DNS"
        );
        assert!(cleanup(state.path()).unwrap().reverted.is_empty());
    }

    /// Helper mode for `resolved_link_dns_goes_with_the_interface`.
    pub fn resolved_setup(journal: &Journal) -> (Tun, SystemDns) {
        let tun = Tun::open(&config(&["172.29.0.1/30"])).unwrap();
        let dns = SystemDns::set(&tun, &[ip("172.29.0.2")], journal).unwrap();
        assert_eq!(dns.mechanism(), DnsMechanism::Resolved);
        (tun, dns)
    }
}
