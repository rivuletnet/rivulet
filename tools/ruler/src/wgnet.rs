//! The network of the WireGuard suite (Linux, root).
//!
//! ```text
//!  client ns c<i> (one per client slot)            peer ns
//! ┌──────────────────────────────┐ eth0 10.81.<i>.2 ┌───────────────────────────┐
//! │ client under test: a WireGuard │────────────────│ p<i> 10.81.<i>.1           │
//! │ peer of 10.82.0.1:51820, its   │                │ svc0 10.82.0.1 (UDP 51820) │
//! │ tunnel address 10.80.0.2;      │                │ wg0  10.80.0.1/24 (kernel) │
//! │ SOCKS5 inbound, or the kernel's│                │ target on 10.80.0.1        │
//! │ own interface                  │                └───────────────────────────┘
//! └──────────────────────────────┘
//! ```
//!
//! The peer is one kernel WireGuard interface for the whole run; the target
//! (in the ruler's process) listens on its tunnel address, so every byte
//! crosses WireGuard between the client and the peer. Every client slot is
//! a peer of its own (its key, the tunnel address 10.80.0.<slot + 2>): the
//! clients of a round run side by side. Keys are made fresh for every run
//! with `wg genkey`.
use crate::{
    resilience::netns::{PREFIX, sh},
    server::Upstream,
    tunnet::Space,
};
use std::{
    io::Write,
    net::{Ipv4Addr, SocketAddr},
    process::{Command, Stdio},
    sync::Arc,
};

/// The target's address: the peer's tunnel address.
pub const TARGET: Ipv4Addr = Ipv4Addr::new(10, 80, 0, 1);
/// Where the peer listens for WireGuard.
const PEER_UDP: Ipv4Addr = Ipv4Addr::new(10, 82, 0, 1);
const PEER_PORT: u16 = 51820;
/// The tunnel's network, routed to the peer.
pub const TUNNEL: &str = "10.80.0.0/24";
/// The MTU every client and the peer use: WireGuard's usual one.
pub const MTU: u32 = 1420;

/// The namespaces and the peer of one run; removed when dropped.
pub struct Net {
    pub peer: Arc<Space>,
    /// One per client slot.
    pub clients: Vec<Arc<Space>>,
    /// Per slot: its private key and tunnel address.
    identities: Vec<(String, String)>,
    peer_public: String,
    created: Vec<String>,
}

impl Drop for Net {
    fn drop(&mut self) {
        for ns in self.created.iter().rev() {
            let _ = crate::resilience::netns::delete(ns);
        }
    }
}

fn ip(ns: &str, args: &[&str]) -> Result<(), String> {
    let mut all = vec!["-n", ns];
    all.extend_from_slice(args);
    sh("ip", &all).map(drop)
}

/// A key pair from `wg genkey` and `wg pubkey`.
pub fn keypair() -> Result<(String, String), String> {
    let private = sh("wg", &["genkey"])?.trim().to_owned();
    let mut child = Command::new("wg")
        .arg("pubkey")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("wg pubkey: {e} (install wireguard-tools)"))?;
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(private.as_bytes())
        .map_err(|e| format!("wg pubkey: {e}"))?;
    let out = child
        .wait_with_output()
        .map_err(|e| format!("wg pubkey: {e}"))?;
    if !out.status.success() {
        return Err("wg pubkey failed".into());
    }
    Ok((
        private,
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
    ))
}

/// `wg set` reads keys from files only.
fn key_file(dir: &std::path::Path, name: &str, key: &str) -> Result<String, String> {
    let path = dir.join(name);
    std::fs::write(&path, key).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path.to_string_lossy().into_owned())
}

/// Linux renders RPS masks as most-significant-first 32-bit words.
fn rps_mask(cpus: &[usize]) -> String {
    let mut words = vec![0u32; cpus.iter().copied().max().unwrap_or(0) / 32 + 1];
    for &cpu in cpus {
        words[cpu / 32] |= 1 << (cpu % 32);
    }
    words
        .iter()
        .rev()
        .map(|word| format!("{word:08x}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn set_peer_rps(ns: &str, interface: &str, cpus: &[usize]) -> Result<(), String> {
    let mask = rps_mask(cpus);
    let path = format!("/sys/class/net/{interface}/queues/rx-0/rps_cpus");
    let actual = sh(
        "ip",
        &[
            "netns",
            "exec",
            ns,
            "sh",
            "-c",
            r#"printf '%s\n' "$2" > "$1" && cat "$1""#,
            "sh",
            &path,
            &mask,
        ],
    )?;
    // A kernel may omit the leading zeros of the first word.
    if actual.trim().trim_start_matches('0') != mask.trim_start_matches('0') {
        return Err(format!(
            "{ns}/{interface}: requested RPS {mask}, read {}",
            actual.trim()
        ));
    }
    Ok(())
}

impl Net {
    /// Builds the peer and one namespace per client slot. Nonempty
    /// `rps_cpus` steer the peer's veth receive queue for every slot.
    pub fn build(slots: usize, rps_cpus: &[usize]) -> Result<Self, String> {
        if !rustix::process::geteuid().is_root() {
            return Err("the WireGuard suite needs root (sudo -E)".into());
        }
        let id = std::process::id();
        let peer = format!("{PREFIX}-{id}-wg-p");
        let client = |i: usize| format!("{PREFIX}-{id}-wg-c{i}");
        let (peer_private, peer_public) = keypair()?;
        let pairs: Vec<(String, String)> =
            (0..slots).map(|_| keypair()).collect::<Result<_, _>>()?;
        let identities: Vec<(String, String)> = pairs
            .iter()
            .enumerate()
            .map(|(i, (private, _))| (private.clone(), format!("10.80.0.{}/32", i + 2)))
            .collect();
        let mut created = Vec::new();
        let names: Vec<String> = std::iter::once(peer.clone())
            .chain((0..slots).map(client))
            .collect();
        let keys = tempfile::tempdir().map_err(|e| format!("temporary directory: {e}"))?;
        let setup = (|| -> Result<(), String> {
            for ns in &names {
                sh("ip", &["netns", "add", ns])?;
                created.push(ns.clone());
                ip(ns, &["link", "set", "lo", "up"])?;
            }
            ip(&peer, &["link", "add", "svc0", "type", "dummy"])?;
            ip(
                &peer,
                &["addr", "add", &format!("{PEER_UDP}/32"), "dev", "svc0"],
            )?;
            ip(&peer, &["link", "set", "svc0", "up"])?;
            ip(&peer, &["link", "add", "wg0", "type", "wireguard"])?;
            let key = key_file(keys.path(), "peer.key", &peer_private)?;
            let port = PEER_PORT.to_string();
            let wg = |args: &[&str]| {
                let mut all = vec!["netns", "exec", peer.as_str(), "wg", "set", "wg0"];
                all.extend_from_slice(args);
                sh("ip", &all).map(drop)
            };
            wg(&["listen-port", &port, "private-key", &key])?;
            for ((_, public), (_, address)) in pairs.iter().zip(&identities) {
                wg(&["peer", public, "allowed-ips", address])?;
            }
            ip(
                &peer,
                &["addr", "add", &format!("{TARGET}/24"), "dev", "wg0"],
            )?;
            ip(
                &peer,
                &["link", "set", "wg0", "mtu", &MTU.to_string(), "up"],
            )?;
            for (i, ns) in names[1..].iter().enumerate() {
                let (outside, inside) = (format!("p{i}"), "eth0");
                ip(
                    ns,
                    &[
                        "link", "add", inside, "type", "veth", "peer", "name", &outside, "netns",
                        &peer,
                    ],
                )?;
                ip(
                    ns,
                    &["addr", "add", &format!("10.81.{i}.2/24"), "dev", inside],
                )?;
                ip(ns, &["link", "set", inside, "up"])?;
                ip(
                    ns,
                    &["route", "add", "default", "via", &format!("10.81.{i}.1")],
                )?;
                // A client that goes around the tunnel fails instead of
                // reporting the speed of the bare link.
                ip(
                    ns,
                    &["route", "add", "unreachable", TUNNEL, "metric", "9999"],
                )?;
                ip(
                    &peer,
                    &["addr", "add", &format!("10.81.{i}.1/24"), "dev", &outside],
                )?;
                ip(&peer, &["link", "set", &outside, "up"])?;
                if !rps_cpus.is_empty() {
                    set_peer_rps(&peer, &outside, rps_cpus)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = setup {
            for ns in created.iter().rev() {
                let _ = crate::resilience::netns::delete(ns);
            }
            return Err(e);
        }
        let peer_space = Arc::new(Space::open(peer)?);
        let clients = names[1..]
            .iter()
            .map(|ns| Space::open(ns.clone()).map(Arc::new))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            peer: peer_space,
            clients,
            identities,
            peer_public,
            created,
        })
    }

    /// What the client of `slot` configures: the peer's address and key,
    /// its own private key and tunnel address.
    pub fn upstream(&self, slot: usize) -> Upstream {
        let (private, address) = self.identities[slot].clone();
        Upstream {
            protocol: crate::profile::Protocol::WireGuard,
            addr: SocketAddr::from((PEER_UDP, PEER_PORT)),
            secret: private,
            ca: None,
            public_key: Some(self.peer_public.clone()),
            client_address: Some(address),
            hy2_bandwidth: None,
        }
    }
}

/// Kernel WireGuard as a client: an interface in the client's namespace,
/// set up by a shell that then waits (the process the ruler starts and
/// stops) and removes it when it ends. The kernel's work is in no process:
/// the suite reports no CPU or memory for it.
#[derive(Debug)]
pub struct KernelWireGuard {
    program: crate::adapter::Program,
}

impl KernelWireGuard {
    pub fn new() -> Result<Self, String> {
        let version = sh("wg", &["--version"])
            .map_err(|e| format!("{e} (install wireguard-tools)"))?
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
        let kernel = sh("uname", &["-r"])?.trim().to_owned();
        let mut build = std::collections::BTreeMap::new();
        build.insert(
            "source".into(),
            format!("the kernel's WireGuard (Linux {kernel})"),
        );
        Ok(Self {
            program: crate::adapter::Program {
                path: "wg".into(),
                version,
                sha256: String::new(),
                build,
            },
        })
    }
}

impl crate::adapter::Adapter for KernelWireGuard {
    fn kind(&self) -> &'static str {
        "wg-kernel"
    }
    fn program(&self) -> &crate::adapter::Program {
        &self.program
    }
    fn supports(&self, route: &crate::profile::Route, link: &crate::profile::Link) -> bool {
        *link == crate::profile::Link::WireGuard
            && route.protocol() == Some(crate::profile::Protocol::WireGuard)
    }
    fn params(&self, _routes: &[crate::profile::Route]) -> Vec<crate::adapter::Param> {
        crate::adapter::wireguard_params(("the kernel's TCP and WireGuard", "built-in"))
    }
    fn command(
        &self,
        _route: &crate::profile::Route,
        upstream: Option<&Upstream>,
        inbound: crate::adapter::Inbound,
        work: &std::path::Path,
    ) -> Result<Command, String> {
        let u = upstream
            .filter(|u| u.protocol == crate::profile::Protocol::WireGuard)
            .ok_or("kernel WireGuard runs the WireGuard route only")?;
        if !matches!(inbound, crate::adapter::Inbound::Tun(..)) {
            return Err("kernel WireGuard is an interface, as in TUN mode".into());
        }
        let key = key_file(work, "client.key", &u.secret)?;
        let script = format!(
            "set -e\n\
             ip link add wgk0 type wireguard\n\
             trap 'ip link del wgk0' EXIT\n\
             wg set wgk0 private-key '{key}' peer '{peer}' endpoint {endpoint} allowed-ips {tunnel}\n\
             ip addr add {client} dev wgk0\n\
             ip link set wgk0 mtu {mtu} up\n\
             ip route add {tunnel} dev wgk0\n\
             sleep infinity &\n\
             pid=$!\n\
             trap 'kill $pid; exit 0' TERM INT\n\
             wait\n",
            peer = u.public_key.clone().unwrap_or_default(),
            endpoint = u.addr,
            tunnel = TUNNEL,
            client = u.client_address.clone().unwrap_or_default(),
            mtu = MTU,
        );
        let mut command = Command::new("/bin/sh");
        command.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        command
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        Ok(command)
    }
    fn tun_on_tailnet(&self) -> bool {
        true
    }
    fn has_process(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::rps_mask;

    #[test]
    fn rps_masks_place_cpu_bits_in_the_linux_word_order() {
        assert_eq!(rps_mask(&[4, 5, 6, 7]), "000000f0");
        assert_eq!(rps_mask(&[0, 31, 32, 65]), "00000002,00000001,80000001");
    }
}
