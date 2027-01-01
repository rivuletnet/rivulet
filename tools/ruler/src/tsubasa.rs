//! The official server owns the TUN address in a disposable network namespace.
//! A TCP stream originates there, whereas packets retain the client's IP.
use crate::{
    adapter::{self, Adapter, Inbound, Param, Program},
    fetch::{self, FIXTURES},
    profile::{Link, Protocol, Route},
    server::{FixedServer, LoggedChild, Upstream},
    util,
};
use std::{
    fs,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const VERSION: &str = "314.03";
const SERVER_AMD64: &str = "231b2512a50da41e0e3c6f26368c56453a38921fe8f68f9568b92ade9218e4a0";
const SERVER_ARM64: &str = "5d8a8c819e7cb91ed290dddc67f0c2467b49c99c3f8c47595374fd7d4e92a57d";
const MEOW: &str = "443cc8c51efb";
pub const TARGET: Ipv4Addr = Ipv4Addr::new(10, 9, 0, 1);

pub fn fetch(root: &Path) -> Result<(), String> {
    let (arch, server, client, musl, meow) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "amd64",
            SERVER_AMD64,
            "2fbc73aad1d7bb85efabe25da6b4504ea4a0bff6a40b83d64b22e0862373dc87",
            "x86_64",
            "1ca55f2a1acd9869d8b3ff907a302854f42d6e3adba66ed4432dd8b2db789456",
        ),
        ("linux", "aarch64") => (
            "arm64",
            SERVER_ARM64,
            "2f2631095cfe536e4b6a94c9a385b922a6e45377116946a150a374336010f045",
            "aarch64",
            "28cb95ebf27d7b041fe49f853d9e475990efa0b307711ce195b764eabb2a0788",
        ),
        _ => return Err("Tsubasa fixtures require Linux x86_64 or arm64".into()),
    };
    for (repo, program, hash) in [
        ("tsubasa", "tsubasa-tun", server),
        ("yamabiko", "yamabiko", client),
    ] {
        let url = format!(
            "https://github.com/AFK-in-RL/{repo}/releases/download/v{VERSION}/{repo}-{VERSION}-linux-{arch}.tar.gz"
        );
        fetch::install(&root.join(FIXTURES), program, &url, hash)?;
        println!("verified {program} {VERSION} ({arch}), archive sha256 {hash}");
    }
    let url = format!(
        "https://github.com/Edward-lyz/meow-rs/releases/download/meow-0.33.3-tsubasa.{MEOW}/meow-{MEOW}-{musl}-unknown-linux-musl.tar.gz"
    );
    fetch::install(&root.join(FIXTURES), "meow", &url, meow)?;
    println!("verified meow {MEOW} ({musl}), archive sha256 {meow}");
    Ok(())
}

pub fn valid_peer(ip: IpAddr, streams: bool) -> bool {
    if streams {
        ip == TARGET
    } else {
        matches!(ip, IpAddr::V4(v) if matches!(v.octets(), [10,9,0,2..=254]))
    }
}

pub fn client_address(slot: usize) -> Result<String, String> {
    if slot > 252 {
        return Err("too many Tsubasa clients".into());
    }
    Ok(format!("10.9.0.{}/24", slot + 2))
}

pub fn supports(route: &Route, link: &Link) -> bool {
    *link == Link::Loopback
        && matches!(
            route.protocol(),
            Some(Protocol::Tsubasa | Protocol::TsubasaStreams)
        )
}

pub fn start(
    path: &Path,
    protocol: Protocol,
    cpus: &[usize],
    log: &Path,
    work: tempfile::TempDir,
    ip: Ipv4Addr,
) -> Result<FixedServer, String> {
    let addr = UdpSocket::bind((ip, 0))
        .and_then(|s| s.local_addr())
        .map_err(|e| e.to_string())?;
    let secret = "rivulet-ruler-placeholder-password";
    let mut cmd = adapter::clean_command(path);
    cmd.current_dir(work.path())
        .env("TSUBASA_PASSWORD", secret)
        .args([
            "-mode",
            "server",
            "-listen",
            &addr.to_string(),
            "-tun-addr",
            &format!("{TARGET}/24"),
            "-multi",
            "-fec",
            "-firewall=false",
        ]);
    if protocol == Protocol::TsubasaStreams {
        cmd.arg("-streams");
    }
    let mut child = LoggedChild::spawn(cmd, cpus, log)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while UdpSocket::bind((TARGET, 0)).is_err() {
        if Instant::now() >= deadline || child.0.try_wait().map_err(|e| e.to_string())?.is_some() {
            return Err(format!("Tsubasa TUN not ready; see {}", log.display()));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let upstream = Upstream {
        protocol,
        addr,
        secret: secret.into(),
        ca: None,
        public_key: None,
        client_address: None,
        hy2_bandwidth: None,
    };
    Ok(FixedServer::with_child(upstream, work, child, None))
}

#[derive(Debug)]
pub struct Client {
    kind: &'static str,
    path: PathBuf,
    program: Program,
}

impl Client {
    pub fn new(root: &Path, kind: &'static str) -> Result<Self, String> {
        let path = root.join(FIXTURES).join(kind);
        let program = Program {
            path: util::display_path(&path, root),
            version: if kind == "meow" { MEOW } else { VERSION }.into(),
            sha256: fetch::verify_installed(&path)?,
            build: Default::default(),
        };
        Ok(Self {
            kind,
            path,
            program,
        })
    }
}

impl Adapter for Client {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn program(&self) -> &Program {
        &self.program
    }
    fn supports(&self, route: &Route, link: &Link) -> bool {
        supports(route, link)
            && (self.kind != "meow" || route.protocol() == Some(Protocol::TsubasaStreams))
    }
    fn params(&self, _: &[Route]) -> Vec<Param> {
        adapter::common(
            if self.kind == "meow" {
                ("error", "configured")
            } else {
                ("default", "default")
            },
            ("unknown", "not configured"),
            ("n/a", "tunnel"),
            ("allowed CPUs", "default"),
        )
    }
    fn command(
        &self,
        route: &Route,
        upstream: Option<&Upstream>,
        inbound: Inbound,
        work: &Path,
    ) -> Result<Command, String> {
        let Inbound::Socks(listen) = inbound else {
            return Err("Tsubasa clients require SOCKS".into());
        };
        let u = adapter::upstream_of(route, upstream)?.ok_or("no Tsubasa server")?;
        let address = u
            .client_address
            .as_deref()
            .ok_or("missing client address")?;
        let server = u.addr;
        let streams = u.protocol == Protocol::TsubasaStreams;
        if self.kind == "meow" {
            let config = work.join("config.yaml");
            fs::write(
                &config,
                format!(
                    r#"mixed-port: {}
allow-lan: false
log-level: error
proxies:
  - name: out
    type: tsubasa
    server: {}
    port: {}
    password: "{}"
    carrier: udp
    prefix: plain
    fec: true
rules:
  - MATCH,out
"#,
                    listen.port(),
                    server.ip(),
                    server.port(),
                    u.secret
                ),
            )
            .map_err(|e| e.to_string())?;
            let mut cmd = adapter::clean_command(&self.path);
            cmd.current_dir(work)
                .arg("-d")
                .arg(work)
                .arg("-f")
                .arg(config);
            return Ok(cmd);
        }
        let config = work.join("yamabiko.toml");
        fs::write(
            &config,
            format!(
                r#"mode = "proxy"
socks-listen = "{listen}"
server = "{server}"
password = "{}"
tun-addr = "{address}"
paths = 1
[fec]
enabled = true
[obfs]
enabled = false
[streams]
tcp = {streams}
udp = false
"#,
                u.secret
            ),
        )
        .map_err(|e| e.to_string())?;
        let mut cmd = adapter::clean_command(&self.path);
        cmd.current_dir(work).arg("-config").arg(config);
        Ok(cmd)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod interop;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Profile, Suite};

    #[test]
    fn modes_reject_fallback_and_direct_paths() {
        let client = "10.9.0.2".parse().unwrap();
        assert!(valid_peer(client, false));
        assert!(!valid_peer(client, true));
        assert!(valid_peer(TARGET.into(), true));
        assert!(!valid_peer(TARGET.into(), false));
        for streams in [true, false] {
            assert!(!valid_peer(Ipv4Addr::LOCALHOST.into(), streams));
            assert!(!valid_peer("10.249.0.2".parse().unwrap(), streams));
        }
    }

    #[test]
    fn equivalent_tcp_loads_with_distinct_sessions() {
        let profile =
            |name| Profile::resolve("quick", Suite::parse(name).unwrap(), None, 1.0, &[]).unwrap();
        let packets = profile("tsubasa");
        let streams = profile("tsubasa-streams");
        assert_eq!(packets.scenarios.len(), streams.scenarios.len());
        assert!(!packets.scenarios.is_empty());
        for (a, b) in packets.scenarios.iter().zip(&streams.scenarios) {
            assert!(!a.workload.is_udp());
            assert_eq!(a.workload, b.workload);
            assert_ne!(a.route, b.route);
        }
        assert_ne!(client_address(0).unwrap(), client_address(1).unwrap());
        assert!(client_address(253).is_err());
    }
}
