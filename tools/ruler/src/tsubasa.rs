//! The official server owns the TUN address in a disposable network namespace.
//! A TCP stream originates there, whereas packets retain the client's IP.
use crate::{
    adapter::{self, Adapter, Inbound, Param, Program},
    fetch::{self, FIXTURES},
    profile::{Link, Protocol, Route},
    server::{FixedServer, LoggedChild, Upstream},
    util,
};
use serde::Deserialize;
use std::{
    fs,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
    time::{Duration, Instant},
};

const MEOW: &str = "443cc8c51efb";
pub const TARGET: Ipv4Addr = Ipv4Addr::new(10, 9, 0, 1);

// GitHub release archive SHA-256s. Some versions have only a verified server.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Digests {
    amd64: String,
    arm64: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    version: String,
    server: Digests,
    yamabiko: Option<Digests>,
}

static RELEASES: LazyLock<Vec<Release>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../tsubasa-releases.json")).expect("Tsubasa releases")
});

impl Release {
    fn dir(&self, root: &Path) -> PathBuf {
        root.join(FIXTURES).join("tsubasa").join(&self.version)
    }

    fn install_server(&self, dir: &Path) -> Result<PathBuf, String> {
        self.server
            .install(dir, &self.version, "tsubasa", "tsubasa-tun")
    }
}

impl Digests {
    fn install(
        &self,
        dir: &Path,
        version: &str,
        repo: &str,
        program: &str,
    ) -> Result<PathBuf, String> {
        let (arch, hash) = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => ("amd64", &self.amd64),
            ("linux", "aarch64") => ("arm64", &self.arm64),
            _ => return Err("Tsubasa fixtures require Linux x86_64 or arm64".into()),
        };
        let url = format!(
            "https://github.com/AFK-in-RL/{repo}/releases/download/v{version}/{repo}-{version}-linux-{arch}.tar.gz"
        );
        let path = fetch::install(dir, program, &url, hash)?;
        println!("verified {program} {version} ({arch}), archive sha256 {hash}");
        Ok(path)
    }
}

fn select<'a>(
    releases: &'a [Release],
    requested: Option<&str>,
) -> Result<(&'a Release, &'a Digests), String> {
    let release = match requested {
        Some(version) => releases
            .iter()
            .find(|r| r.version == version)
            .ok_or_else(|| format!("unknown RIVULET_TSUBASA_VERSION {version:?}"))?,
        None => releases
            .iter()
            .rfind(|r| r.yamabiko.is_some())
            .ok_or("no verified Tsubasa and yamabiko pair")?,
    };
    let client = release.yamabiko.as_ref().ok_or_else(|| {
        format!(
            "Tsubasa {} has no verified yamabiko client",
            release.version
        )
    })?;
    Ok((release, client))
}

fn benchmark() -> Result<(&'static Release, &'static Digests), String> {
    let requested = match std::env::var("RIVULET_TSUBASA_VERSION") {
        Ok(v) => Some(v),
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => return Err("RIVULET_TSUBASA_VERSION must be valid UTF-8".into()),
    };
    select(&RELEASES, requested.as_deref())
}

pub fn benchmark_version() -> Result<&'static str, String> {
    Ok(&benchmark()?.0.version)
}

pub fn server_path(root: &Path) -> Result<PathBuf, String> {
    Ok(benchmark()?.0.dir(root).join("tsubasa-tun"))
}

pub fn fetch_server(root: &Path) -> Result<(), String> {
    let release = benchmark()?.0;
    release.install_server(&release.dir(root))?;
    Ok(())
}

pub fn fetch(root: &Path) -> Result<(), String> {
    let (release, client) = benchmark()?;
    let dir = release.dir(root);
    release.install_server(&dir)?;
    client.install(&dir, &release.version, "yamabiko", "yamabiko")?;

    let musl = std::env::consts::ARCH;
    let meow = match musl {
        "x86_64" => "1ca55f2a1acd9869d8b3ff907a302854f42d6e3adba66ed4432dd8b2db789456",
        "aarch64" => "28cb95ebf27d7b041fe49f853d9e475990efa0b307711ce195b764eabb2a0788",
        _ => unreachable!("checked by install_server"),
    };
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
        let (dir, version) = if kind == "meow" {
            (root.join(FIXTURES), MEOW)
        } else {
            let (release, _) = benchmark()?;
            (release.dir(root), release.version.as_str())
        };
        let path = dir.join(kind);
        let program = Program {
            path: util::display_path(&path, root),
            version: version.into(),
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
    fn releases_have_ordered_versions_and_linux_digests() {
        let mut previous = None;
        for release in RELEASES.iter() {
            let (major, minor) = release.version.split_once('.').unwrap();
            let version = (major.parse::<u32>().unwrap(), minor.parse::<u32>().unwrap());
            assert!(
                previous < Some(version),
                "unordered release {}",
                release.version
            );
            previous = Some(version);
            for hashes in std::iter::once(&release.server).chain(&release.yamabiko) {
                for hash in [&hashes.amd64, &hashes.arm64] {
                    assert_eq!(hash.len(), 64);
                    assert!(hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
                }
            }
        }
    }

    #[test]
    fn benchmarks_follow_verified_pairs_only() {
        let older = select(&RELEASES, Some("314.03")).unwrap().0;
        let newer = select(&RELEASES, Some("314.72")).unwrap().0;
        assert_ne!(older.dir(Path::new(".")), newer.dir(Path::new(".")));
        let mut latest = None;
        for (i, release) in RELEASES.iter().enumerate() {
            if release.yamabiko.is_some() {
                latest = Some(&release.version);
            } else {
                assert!(
                    select(&RELEASES, Some(&release.version))
                        .unwrap_err()
                        .contains("yamabiko")
                );
            }
            assert_eq!(
                select(&RELEASES[..=i], None).ok().map(|(r, _)| &r.version),
                latest
            );
        }
        for unknown in ["", "latest", "../314.03"] {
            assert!(
                select(&RELEASES, Some(unknown))
                    .unwrap_err()
                    .contains("unknown")
            );
        }
    }

    #[test]
    fn benchmarks_verify_the_selected_server_and_client() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let version = benchmark_version().unwrap();
        let dir = root.join(FIXTURES).join("tsubasa").join(version);
        fs::create_dir_all(&dir).unwrap();
        let install = |dir: &Path, name: &str| {
            fs::write(dir.join(name), name).unwrap();
            fs::write(
                dir.join(format!("{name}.sha256")),
                util::sha256(name.as_bytes()),
            )
            .unwrap();
        };
        for name in ["tsubasa-tun", "yamabiko", "meow"] {
            install(&root.join(FIXTURES), name);
        }
        assert_eq!(Client::new(root, "meow").unwrap().program.version, MEOW);
        assert!(Client::new(root, "yamabiko").is_err());
        assert!(crate::server::program(root, Protocol::Tsubasa).is_err());
        install(&dir, "tsubasa-tun");
        install(&dir, "yamabiko");
        let client = Client::new(root, "yamabiko").unwrap();
        assert_eq!(client.program.version, version);
        assert_eq!(client.path, dir.join("yamabiko"));
        for protocol in [Protocol::Tsubasa, Protocol::TsubasaStreams] {
            let (path, _) = crate::server::program(root, protocol).unwrap();
            assert_eq!(path, dir.join("tsubasa-tun"));
        }
        fs::write(dir.join("tsubasa-tun"), "changed").unwrap();
        fs::write(dir.join("yamabiko"), "changed").unwrap();
        assert!(crate::server::program(root, Protocol::TsubasaStreams).is_err());
        assert!(Client::new(root, "yamabiko").is_err());
    }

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
