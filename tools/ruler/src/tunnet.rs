//! The network of the TUN suite (Linux, root).
//!
//! ```text
//!   client ns (one per client process)          server ns
//!  ┌──────────────────────────────┐ eth0  c<i> ┌───────────────────────┐
//!  │ driver sockets ─> rlrtun0 ─> │────────────│ target  10.248.0.2    │
//!  │ client under test (TUN,      │   veth     │ Naive server 10.248.0.3│
//!  │ auto_route) ─> eth0          │            └───────────────────────┘
//!  └──────────────────────────────┘
//! ```
//!
//! Every client process (each slot and route) gets a namespace of its own,
//! so several TUN interfaces with `auto_route` never meet. The driver and
//! the target stay in the ruler's process: a socket belongs to the network
//! namespace its thread was in when it was created, so [`Space::run`] moves
//! the calling thread into a namespace just for the `socket()` call. The
//! names follow the reliability suite's (`rlrz-<pid>-…`), so
//! `rivulet-ruler cleanup` removes what a dead run left behind.

use crate::resilience::netns::{PREFIX, sh};
use std::{
    fs, io,
    net::{Ipv4Addr, SocketAddr},
    os::fd::AsFd as _,
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

/// The target's address in the server namespace.
pub const TARGET: Ipv4Addr = Ipv4Addr::new(10, 248, 0, 2);
/// The Naive server's address in the server namespace.
pub const NODE: Ipv4Addr = Ipv4Addr::new(10, 248, 0, 3);
use crate::adapter::{NAIVE_PASSWORD, NAIVE_USER, TUN_NAME as TUN};

/// One network namespace, open for moving threads into it.
#[derive(Debug)]
pub struct Space {
    /// Its name under `/run/netns`.
    pub name: String,
    file: fs::File,
}

impl Space {
    pub(crate) fn open(name: String) -> Result<Self, String> {
        let file = fs::File::open(format!("/run/netns/{name}"))
            .map_err(|e| format!("open namespace {name}: {e}"))?;
        Ok(Self { name, file })
    }

    /// Runs `f` with the calling thread in this namespace, then moves it
    /// back. Sockets `f` creates belong to this namespace.
    pub fn run<T>(&self, f: impl FnOnce() -> T) -> io::Result<T> {
        use rustix::thread::{LinkNameSpaceType, move_into_link_name_space};
        let home = fs::File::open("/proc/thread-self/ns/net")?;
        move_into_link_name_space(self.file.as_fd(), Some(LinkNameSpaceType::Network))?;
        let out = f();
        // Failing to return would leave a runtime thread in the wrong
        // namespace: every later socket of it would be wrong.
        move_into_link_name_space(home.as_fd(), Some(LinkNameSpaceType::Network))
            .expect("return to the ruler's own network namespace");
        Ok(out)
    }

    /// `command` run inside this namespace (`ip netns exec`, which replaces
    /// itself with the program, so the process id is the program's), with
    /// the same arguments and environment.
    pub fn command(&self, command: &Command) -> Command {
        let mut wrapped = Command::new("ip");
        wrapped
            .env_clear()
            .args(["netns", "exec", &self.name])
            .arg(command.get_program())
            .args(command.get_args())
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        for (key, value) in command.get_envs() {
            if let Some(value) = value {
                wrapped.env(key, value);
            }
        }
        if let Some(dir) = command.get_current_dir() {
            wrapped.current_dir(dir);
        }
        wrapped
    }

    /// Whether the route to the target leads into the TUN interface yet.
    pub fn routes_into_tun(&self) -> Result<(), String> {
        let route = sh(
            "ip",
            &["-n", &self.name, "route", "get", &TARGET.to_string()],
        )?;
        if route.contains(&format!("dev {TUN}")) {
            Ok(())
        } else {
            Err(format!("the route to the target does not use {TUN} yet"))
        }
    }
}

/// The namespaces of one run; deleted when dropped.
#[derive(Debug)]
pub struct Net {
    /// The target and the fixed servers.
    pub server: Arc<Space>,
    /// One per client process, in the order asked for.
    pub clients: Vec<Arc<Space>>,
    created: Vec<String>,
}

impl Drop for Net {
    fn drop(&mut self) {
        for ns in self.created.iter().rev() {
            let _ = crate::resilience::netns::delete(ns);
        }
    }
}

/// Namespaces created so far; deleted when dropped unless handed over.
struct Created(Vec<String>);

impl Drop for Created {
    fn drop(&mut self) {
        for ns in self.0.iter().rev() {
            let _ = crate::resilience::netns::delete(ns);
        }
    }
}

impl Net {
    /// Builds the server namespace and `clients` client namespaces.
    pub fn build(clients: usize) -> Result<Self, String> {
        if !rustix::process::geteuid().is_root() {
            return Err("network namespaces need root (sudo -E)".into());
        }
        if clients > 256 {
            return Err("too many client network namespaces".into());
        }
        let id = std::process::id();
        let server = format!("{PREFIX}-{id}-t-s");
        let client = |i: usize| format!("{PREFIX}-{id}-t-c{i}");
        let mut created = Created(Vec::new());
        for ns in std::iter::once(server.clone()).chain((0..clients).map(client)) {
            sh("ip", &["netns", "add", &ns])?;
            created.0.push(ns.clone());
            sh("ip", &["-n", &ns, "link", "set", "lo", "up"])?;
        }
        let ip = |ns: &str, args: &[&str]| {
            let mut all = vec!["-n", ns];
            all.extend_from_slice(args);
            sh("ip", &all).map(drop)
        };
        ip(&server, &["link", "add", "svc0", "type", "dummy"])?;
        for a in [TARGET, NODE] {
            ip(&server, &["addr", "add", &format!("{a}/32"), "dev", "svc0"])?;
        }
        ip(&server, &["link", "set", "svc0", "up"])?;
        for i in 0..clients {
            let c = client(i);
            let peer = format!("c{i}");
            // Created inside the namespaces, so names never collide with
            // the machine's or another run's.
            sh(
                "ip",
                &[
                    "-n", &c, "link", "add", "eth0", "type", "veth", "peer", "name", &peer,
                    "netns", &server,
                ],
            )?;
            ip(
                &c,
                &["addr", "add", &format!("10.249.{i}.2/24"), "dev", "eth0"],
            )?;
            ip(&c, &["link", "set", "eth0", "up"])?;
            ip(
                &server,
                &["addr", "add", &format!("10.249.{i}.1/24"), "dev", &peer],
            )?;
            ip(&server, &["link", "set", &peer, "up"])?;
            ip(
                &c,
                &["route", "add", "default", "via", &format!("10.249.{i}.1")],
            )?;
        }
        let net = Self {
            server: Arc::new(Space::open(server)?),
            clients: (0..clients)
                .map(|i| Space::open(client(i)).map(Arc::new))
                .collect::<Result<_, _>>()?,
            created: std::mem::take(&mut created.0),
        };
        Ok(net)
    }
}

/// sing-box's naive inbound on [`NODE`]`:443` in the server namespace,
/// with a test certificate (`ca` is its CA in PEM), pinned to `cpus`.
pub fn start_naive(
    sing_box: &Path,
    space: &Space,
    work: &Path,
    cpus: &[usize],
    log: &Path,
) -> Result<(Child, String), String> {
    let ca = crate::server::test_certificate(work)?;
    let config = serde_json::json!({
        "log": { "level": "error", "timestamp": false },
        "inbounds": [{
            "type": "naive", "tag": "naive-in",
            "listen": NODE.to_string(), "listen_port": 443,
            "users": [{ "username": NAIVE_USER, "password": NAIVE_PASSWORD }],
            "tls": {
                "enabled": true, "server_name": crate::server::ANYTLS_NAME,
                "certificate_path": work.join("leaf.pem"),
                "key_path": work.join("leaf.key"),
            }
        }],
        "outbounds": [{ "type": "direct", "tag": "direct" }]
    });
    let file = work.join("naive-server.json");
    fs::write(&file, serde_json::to_vec_pretty(&config).expect("JSON"))
        .map_err(|e| format!("write {}: {e}", file.display()))?;
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("open {}: {e}", log.display()))?;
    let mut inner = Command::new(sing_box);
    inner
        .arg("run")
        .arg("-c")
        .arg(&file)
        .arg("-D")
        .arg(work)
        .arg("--disable-color");
    let mut command = space.command(&inner);
    command.stderr(Stdio::from(log_file));
    let mut child = crate::pin::spawn(&mut command, cpus)
        .map_err(|e| format!("start the Naive server: {e}"))?;
    let addr = SocketAddr::from((NODE, 443));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let up = space
            .run(|| std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)))
            .map_err(|e| format!("enter {}: {e}", space.name))?
            .is_ok();
        if up {
            return Ok((child, ca));
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "the Naive server exited during start-up: {status} (log: {})",
                log.display()
            ));
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return Err("the Naive server did not start listening".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
