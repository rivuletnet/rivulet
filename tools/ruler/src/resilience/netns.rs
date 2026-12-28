//! The emulated network of one trial, built from network namespaces.
//!
//! ```text
//!   client ns                    isp ns (router)                 node ns
//!  ┌──────────────┐ wan0  c0 ┌──────────────────────┐ n0   up ┌─────────────┐
//!  │ probe        ├──────────┤ forwarding, NAT,     ├─────────┤ Naive server│
//!  │ client under │ wan1  c1 │ fault rules (nft),   │ s0 eth0├─────────────┤
//!  │ test         ├──────────┤ DNS 10.253.0.1/.2,   ├─────────┤ site (HTTP) │
//!  └──────────────┘          │ portal 10.253.0.80   │         └─────────────┘
//!                            └──────────────────────┘            site ns
//! ```
//!
//! Every name starts with [`PREFIX`] and a random id, so trials never touch
//! namespaces of other tasks on the machine and several trials run side by
//! side. Nothing is connected to the machine's real network: the router has
//! no uplink, so no trial can reach a real site.

use std::{
    fs,
    io::Write as _,
    os::fd::AsFd as _,
    path::PathBuf,
    process::{Command, Stdio},
};

/// Prefix of every namespace the suite creates.
pub const PREFIX: &str = "rlrz";

/// Addresses of the topology.
pub mod addr {
    /// The client's first uplink.
    pub const CLIENT_WAN0: &str = "10.250.1.2";
    /// The client's address on the first uplink after `change-address`.
    pub const CLIENT_WAN0_NEW: &str = "10.250.1.3";
    /// The router on the first uplink.
    pub const GW0: &str = "10.250.1.1";
    /// The client's second uplink.
    pub const CLIENT_WAN1: &str = "10.250.2.2";
    /// The router on the second uplink.
    pub const GW1: &str = "10.250.2.1";
    /// The node.
    pub const NODE: &str = "10.251.0.2";
    /// The site.
    pub const SITE: &str = "10.252.0.2";
    /// The system DNS server at the start.
    pub const DNS_A: &str = "10.253.0.1";
    /// The system DNS server after `change-dns`.
    pub const DNS_B: &str = "10.253.0.2";
    /// The captive portal.
    pub const PORTAL: &str = "10.253.0.80";
}

/// Name service configuration of every namespace: `/etc/hosts`, then the
/// DNS servers in `/etc/resolv.conf`, nothing else.
const NSSWITCH: &str = "passwd: files\ngroup: files\nhosts: files dns\n";

/// Covers the machine's bus and name-service cache sockets, then runs the program.
const HIDE: &str = r#"for d in /run/dbus /run/nscd; do if [ -d "$d" ]; then mount -t tmpfs rlr "$d" || exit 1; fi; done; exec "$0" "$@""#;

/// Runs a command, returning its standard output or an error with its
/// standard error.
pub fn sh(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Feeds `script` to `nft -f -` inside namespace `ns`.
fn nft(ns: &str, script: &str) -> Result<(), String> {
    let mut child = Command::new("ip")
        .args(["netns", "exec", ns, "nft", "-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("nft: {e}"))?;
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(script.as_bytes())
        .map_err(|e| format!("nft: {e}"))?;
    let out = child.wait_with_output().map_err(|e| format!("nft: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "nft in {ns}: {}\n{script}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Moves the calling thread into the network namespace `ns`. Sockets it
/// creates from then on belong to that namespace.
pub fn enter(ns: &str) -> Result<(), String> {
    let file = fs::File::open(format!("/run/netns/{ns}")).map_err(|e| format!("open {ns}: {e}"))?;
    rustix::thread::move_into_link_name_space(
        file.as_fd(),
        Some(rustix::thread::LinkNameSpaceType::Network),
    )
    .map_err(|e| format!("enter {ns}: {e}"))
}

/// The four namespaces of one trial; deleted when dropped.
#[derive(Debug)]
pub struct Topology {
    /// Client namespace (probe and client under test).
    pub client: String,
    /// Router namespace (DNS, portal, fault rules).
    pub isp: String,
    /// Node namespace (the Naive server).
    pub node: String,
    /// Site namespace (the HTTP target).
    pub site: String,
    created: Vec<String>,
}

impl Drop for Topology {
    fn drop(&mut self) {
        for ns in self.created.iter().rev() {
            let _ = sh("ip", &["netns", "del", ns]);
            let _ = fs::remove_dir_all(format!("/etc/netns/{ns}"));
        }
    }
}

/// A topology id for this process: `<pid>-<n>`, so leftovers of dead runs
/// can be told apart from those of runs still going.
pub fn id(n: u32) -> String {
    format!("{}-{n}-", std::process::id())
}

/// The run (process id) that created namespace `name`, for this suite's names.
fn owner(name: &str) -> Option<u32> {
    name.strip_prefix(PREFIX)?
        .strip_prefix('-')?
        .split('-')
        .next()?
        .parse()
        .ok()
}

/// This suite's namespaces whose owner matches `owned`, plus
/// `/etc/netns` entries of such namespaces that are already gone.
pub fn owned_namespaces(owned: &dyn Fn(u32) -> bool) -> Vec<String> {
    let mut out: Vec<String> = sh("ip", &["netns", "list"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| owner(name).is_some_and(owned))
        .map(str::to_owned)
        .collect();
    if let Ok(dir) = fs::read_dir("/etc/netns") {
        for entry in dir.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && owner(name).is_some_and(owned)
                && !out.iter().any(|n| n == name)
            {
                out.push(name.to_owned());
            }
        }
    }
    out
}

/// Programs running in namespace `ns`.
pub fn pids_in(ns: &str) -> Vec<u32> {
    sh("ip", &["netns", "pids", ns])
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect()
}

/// Deletes namespace `ns` (its links, TUN devices and firewall rules go
/// with it) and its `/etc/netns` files.
pub fn delete(ns: &str) -> Result<(), String> {
    let listed = sh("ip", &["netns", "list"])
        .unwrap_or_default()
        .lines()
        .any(|l| l.split_whitespace().next() == Some(ns));
    let result = if listed {
        sh("ip", &["netns", "del", ns]).map(drop)
    } else {
        Ok(())
    };
    let dir = format!("/etc/netns/{ns}");
    if std::path::Path::new(&dir).exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("remove {dir}: {e}"))?;
    }
    result
}

/// The nftables ruleset of the router. Fault chains stay empty until a
/// fault adds rules; restoring flushes them.
fn ruleset() -> String {
    let a = addr::NODE;
    let s = addr::SITE;
    format!(
        r#"table inet rlr {{
  chain base_forward {{
    type filter hook forward priority 0; policy accept;
    ct state invalid drop
  }}
  chain base_input {{
    type filter hook input priority 0; policy accept;
    ct state invalid drop
  }}
  chain fault_forward {{ type filter hook forward priority -10; policy accept; }}
  chain fault_input {{ type filter hook input priority -10; policy accept; }}
  chain fault_output {{ type filter hook output priority -10; policy accept; }}
  chain fault_prerouting {{ type nat hook prerouting priority -110; policy accept; }}
  chain base_postrouting {{
    type nat hook postrouting priority 100; policy accept;
    ip daddr {{ {a}, {s} }} oifname {{ "n0", "s0" }} masquerade
  }}
}}
"#
    )
}

impl Topology {
    /// Builds the namespaces, links, addresses, routes and router rules.
    /// `resolv` is the client's initial `/etc/resolv.conf`.
    pub fn build(id: &str) -> Result<Self, String> {
        if crate::guard::stopping() {
            return Err("stopped by a signal".into());
        }
        let name = |suffix: &str| format!("{PREFIX}-{id}{suffix}");
        let mut topology = Self {
            client: name("c"),
            isp: name("i"),
            node: name("n"),
            site: name("s"),
            created: Vec::new(),
        };
        for ns in [
            topology.client.clone(),
            topology.isp.clone(),
            topology.node.clone(),
            topology.site.clone(),
        ] {
            sh("ip", &["netns", "add", &ns])?;
            topology.created.push(ns.clone());
            let dir = PathBuf::from(format!("/etc/netns/{ns}"));
            fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
            // `ip netns exec` bind-mounts these over /etc. Without this,
            // glibc would ask the machine's systemd-resolved (nss-resolve
            // over a Unix socket), which reaches the real network.
            fs::write(dir.join("nsswitch.conf"), NSSWITCH)
                .map_err(|e| format!("write nsswitch.conf: {e}"))?;
            sh("ip", &["-n", &ns, "link", "set", "lo", "up"])?;
        }
        let (c, i, n, s) = (
            topology.client.as_str(),
            topology.isp.as_str(),
            topology.node.as_str(),
            topology.site.as_str(),
        );
        // Created inside the namespaces (`-n`), so equal names in several
        // trials and the machine's own interfaces never collide.
        let veth = |a_ns: &str, a: &str, b_ns: &str, b: &str| {
            sh(
                "ip",
                &[
                    "-n", a_ns, "link", "add", a, "type", "veth", "peer", "name", b, "netns", b_ns,
                ],
            )
        };
        veth(c, "wan0", i, "c0")?;
        veth(c, "wan1", i, "c1")?;
        veth(n, "eth0", i, "n0")?;
        veth(s, "eth0", i, "s0")?;
        let ip = |ns: &str, args: &[&str]| {
            let mut all = vec!["-n", ns];
            all.extend_from_slice(args);
            sh("ip", &all)
        };
        let wan0 = format!("{}/24", addr::CLIENT_WAN0);
        let wan1 = format!("{}/24", addr::CLIENT_WAN1);
        for (ns, dev, cidr) in [
            (c, "wan0", wan0.as_str()),
            (c, "wan1", wan1.as_str()),
            (i, "c0", "10.250.1.1/24"),
            (i, "c1", "10.250.2.1/24"),
            (i, "n0", "10.251.0.1/24"),
            (i, "s0", "10.252.0.1/24"),
            (n, "eth0", "10.251.0.2/24"),
            (s, "eth0", "10.252.0.2/24"),
        ] {
            ip(ns, &["addr", "add", cidr, "dev", dev])?;
            ip(ns, &["link", "set", dev, "up"])?;
        }
        ip(i, &["link", "add", "svc0", "type", "dummy"])?;
        for a in [addr::DNS_A, addr::DNS_B, addr::PORTAL] {
            ip(i, &["addr", "add", &format!("{a}/32"), "dev", "svc0"])?;
        }
        ip(i, &["link", "set", "svc0", "up"])?;
        ip(
            c,
            &[
                "route",
                "add",
                "default",
                "via",
                addr::GW0,
                "dev",
                "wan0",
                "metric",
                "100",
            ],
        )?;
        ip(
            c,
            &[
                "route",
                "add",
                "default",
                "via",
                addr::GW1,
                "dev",
                "wan1",
                "metric",
                "200",
            ],
        )?;
        ip(n, &["route", "add", "default", "via", "10.251.0.1"])?;
        ip(s, &["route", "add", "default", "via", "10.252.0.1"])?;
        let sysctl = |ns: &str, kv: &str| sh("ip", &["netns", "exec", ns, "sysctl", "-qw", kv]);
        sysctl(i, "net.ipv4.ip_forward=1")?;
        nft(i, &ruleset())?;
        // Only after a ruleset that uses conntrack does the namespace have
        // its conntrack sysctls. Old connections are never picked up again
        // mid-stream, so a flushed table means silently dead connections.
        sysctl(i, "net.netfilter.nf_conntrack_tcp_loose=0")?;
        topology.set_resolv(addr::DNS_A)?;
        // The node and the site never use the router's DNS.
        for ns in [n, s] {
            fs::write(format!("/etc/netns/{ns}/resolv.conf"), "")
                .map_err(|e| format!("write resolv.conf: {e}"))?;
        }
        Ok(topology)
    }

    /// Writes the client's `/etc/resolv.conf` in place: processes started
    /// with `ip netns exec` see it bind-mounted, so the file must keep its
    /// inode (a rename would not be seen).
    pub fn set_resolv(&self, server: &str) -> Result<(), String> {
        let path = format!("/etc/netns/{}/resolv.conf", self.client);
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| format!("open {path}: {e}"))?;
        file.write_all(format!("nameserver {server}\noptions timeout:2 attempts:2\n").as_bytes())
            .map_err(|e| format!("write {path}: {e}"))
    }

    /// A command that runs `program` in namespace `ns` (arguments are
    /// appended). `ip netns exec` gives it a private mount namespace with
    /// the files of `/etc/netns/<ns>/` over `/etc` (our `nsswitch.conf`
    /// keeps glibc away from the machine's systemd-resolved); in there, the
    /// machine's D-Bus and nscd sockets are also covered with empty
    /// directories, so nothing can resolve through the machine's own
    /// network. `/run/systemd/resolve` stays visible: `/etc/resolv.conf`
    /// may be a link into it, and then the bind mount sits on the link's
    /// target. The shell replaces itself with the program, which keeps the
    /// process id.
    pub fn exec_in(&self, ns: &str, program: &str) -> Command {
        let mut command = Command::new("ip");
        command.args(["netns", "exec", ns, "sh", "-c", HIDE, program]);
        crate::guard::mark(&mut command);
        command
    }

    fn rules(&self, script: &str) -> Result<(), String> {
        nft(&self.isp, script)
    }

    /// Drops every packet on the access links (both uplinks), in all
    /// directions, including the router's own DNS and portal.
    pub fn quiet_access(&self) -> Result<(), String> {
        self.rules(
            r#"add rule inet rlr fault_forward iifname { "c0", "c1" } drop
add rule inet rlr fault_forward oifname { "c0", "c1" } drop
add rule inet rlr fault_input iifname { "c0", "c1" } drop
add rule inet rlr fault_output oifname { "c0", "c1" } drop
"#,
        )
    }

    /// Drops every packet to and from the node.
    pub fn blackhole_node(&self) -> Result<(), String> {
        let n = addr::NODE;
        self.rules(&format!(
            "add rule inet rlr fault_forward ip daddr {n} drop\nadd rule inet rlr fault_forward ip saddr {n} drop\n"
        ))
    }

    /// Silently drops queries to the first DNS server.
    pub fn silence_dns_a(&self) -> Result<(), String> {
        self.rules(&format!(
            "add rule inet rlr fault_input ip daddr {} drop\n",
            addr::DNS_A
        ))
    }

    /// Redirects new connections from the client to the portal.
    pub fn captive(&self) -> Result<(), String> {
        let p = addr::PORTAL;
        self.rules(&format!(
            r#"add rule inet rlr fault_prerouting iifname {{ "c0", "c1" }} ip daddr != 10.253.0.0/24 tcp dport 80 dnat ip to {p}:80
add rule inet rlr fault_prerouting iifname {{ "c0", "c1" }} ip daddr != 10.253.0.0/24 tcp dport 443 dnat ip to {p}:443
add rule inet rlr fault_forward iifname {{ "c0", "c1" }} ct state new drop
"#
        ))
    }

    /// Removes every fault rule.
    pub fn clear_rules(&self) -> Result<(), String> {
        self.rules(
            "flush chain inet rlr fault_forward\nflush chain inet rlr fault_input\nflush chain inet rlr fault_output\nflush chain inet rlr fault_prerouting\n",
        )
    }

    /// The router forgets every connection.
    pub fn flush_conntrack(&self) -> Result<(), String> {
        // `conntrack -F` exits 1 when the table was already empty.
        let _ = sh("ip", &["netns", "exec", &self.isp, "conntrack", "-F"]);
        Ok(())
    }

    /// The first uplink goes away: address flushed, link down.
    pub fn drop_wan0(&self) -> Result<(), String> {
        sh("ip", &["-n", &self.client, "addr", "flush", "dev", "wan0"])?;
        sh("ip", &["-n", &self.client, "link", "set", "wan0", "down"]).map(drop)
    }

    /// The first uplink gets a new address and its default route back.
    pub fn readdress_wan0(&self) -> Result<(), String> {
        let c = self.client.as_str();
        sh(
            "ip",
            &[
                "-n",
                c,
                "addr",
                "del",
                &format!("{}/24", addr::CLIENT_WAN0),
                "dev",
                "wan0",
            ],
        )?;
        sh(
            "ip",
            &[
                "-n",
                c,
                "addr",
                "add",
                &format!("{}/24", addr::CLIENT_WAN0_NEW),
                "dev",
                "wan0",
            ],
        )?;
        sh(
            "ip",
            &[
                "-n",
                c,
                "route",
                "add",
                "default",
                "via",
                addr::GW0,
                "dev",
                "wan0",
                "metric",
                "100",
            ],
        )
        .map(drop)
    }

    /// `tc netem` on both directions of the first uplink.
    pub fn netem(&self, delay_ms: u64, jitter_ms: u64, loss_pct: f64) -> Result<(), String> {
        let (delay, jitter, loss) = (
            format!("{delay_ms}ms"),
            format!("{jitter_ms}ms"),
            format!("{loss_pct}%"),
        );
        for (ns, dev) in [(&self.client, "wan0"), (&self.isp, "c0")] {
            sh(
                "ip",
                &[
                    "netns",
                    "exec",
                    ns,
                    "tc",
                    "qdisc",
                    "add",
                    "dev",
                    dev,
                    "root",
                    "netem",
                    "delay",
                    &delay,
                    &jitter,
                    "distribution",
                    "normal",
                    "loss",
                    &loss,
                    "limit",
                    "10000",
                ],
            )?;
        }
        Ok(())
    }

    /// Removes the `netem` queues.
    pub fn clear_netem(&self) -> Result<(), String> {
        for (ns, dev) in [(&self.client, "wan0"), (&self.isp, "c0")] {
            sh(
                "ip",
                &[
                    "netns", "exec", ns, "tc", "qdisc", "del", "dev", dev, "root",
                ],
            )?;
        }
        Ok(())
    }
}
