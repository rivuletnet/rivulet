//! The official Tailscale client as a program under test (Tailscale suite).
//!
//! `tailscaled` runs in TUN mode in the client's namespace (Linux, with the
//! offloads it turns on by itself: UDP GSO/GRO, TSO on the TUN), so the
//! driver connects straight to the peer's tailnet address there and the
//! kernel's TCP carries it into `tailscale0`. It joins the tailnet with
//! `tailscale up`, run from the same shell that then becomes `tailscaled`
//! (`exec`), so the process the ruler watches is `tailscaled` itself.
//!
//! Headscale, `tailscaled` and `tailscale` come from the conformance
//! fixtures (`cargo run -p rivulet-conformance -- fetch`), which pin and
//! verify them.

use crate::{
    adapter::{Adapter, Inbound, Param, Program, node_name},
    profile::{Link, Protocol, Route},
    server::Upstream,
    util::{display_path, output, sha256_file},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// The programs the suite needs.
#[derive(Clone, Debug)]
pub struct Programs {
    pub headscale: PathBuf,
    pub tailscaled: PathBuf,
    pub tailscale: PathBuf,
}

impl Programs {
    /// The conformance fixtures of the workspace at `root` (or
    /// `RIVULET_TS_FIXTURES`).
    pub fn find(root: &Path) -> Result<Self, String> {
        let dir = std::env::var_os("RIVULET_TS_FIXTURES")
            .map_or_else(|| root.join("target/conformance/fixtures"), PathBuf::from);
        let programs = Self {
            headscale: dir.join("headscale"),
            tailscaled: dir.join("tailscaled"),
            tailscale: dir.join("tailscale"),
        };
        for path in [
            &programs.headscale,
            &programs.tailscaled,
            &programs.tailscale,
        ] {
            if !path.is_file() {
                return Err(format!(
                    "{} not found: run `cargo run -p rivulet-conformance -- fetch` first",
                    path.display()
                ));
            }
        }
        Ok(programs)
    }

    /// Name, path and SHA-256 of each, for the fingerprint.
    pub fn identities(&self) -> Result<Vec<(&'static str, PathBuf, String)>, String> {
        [
            ("headscale", &self.headscale),
            ("tailscaled", &self.tailscaled),
            ("tailscale", &self.tailscale),
        ]
        .into_iter()
        .map(|(name, path)| {
            sha256_file(path)
                .map(|sha| (name, path.clone(), sha))
                .map_err(|e| format!("hash {}: {e}", path.display()))
        })
        .collect()
    }
}

/// The official client.
#[derive(Debug)]
pub struct Tailscaled {
    programs: Programs,
    program: Program,
}

impl Tailscaled {
    pub fn new(root: &Path) -> Result<Self, String> {
        let programs = Programs::find(root)?;
        let path = &programs.tailscaled;
        let version = output(path.to_str().unwrap_or_default(), &["--version"])
            .and_then(|v| v.lines().next().map(str::to_owned))
            .ok_or_else(|| format!("{} --version failed", path.display()))?;
        let mut build = BTreeMap::new();
        build.insert(
            "source".into(),
            "official release, pinned by rivulet-conformance".into(),
        );
        let program = Program {
            path: display_path(path, root),
            version,
            sha256: sha256_file(path).map_err(|e| format!("hash {}: {e}", path.display()))?,
            build,
        };
        Ok(Self { programs, program })
    }
}

fn param(name: &str, requested: &str, effective: &str, source: &str, aligned: bool) -> Param {
    Param {
        name: name.into(),
        requested: requested.into(),
        effective: effective.into(),
        source: source.into(),
        aligned,
    }
}

impl Adapter for Tailscaled {
    fn kind(&self) -> &'static str {
        "tailscaled"
    }
    fn program(&self) -> &Program {
        &self.program
    }
    fn supports(&self, route: &Route, link: &Link) -> bool {
        *link == Link::Tailnet && route.protocol().is_some_and(Protocol::is_tailnet)
    }
    fn params(&self, _routes: &[Route]) -> Vec<Param> {
        vec![
            param(
                "log_level",
                crate::adapter::LOG_LEVEL,
                "its own (--no-logs-no-support)",
                "built-in",
                true,
            ),
            param(
                "worker_threads",
                "allowed CPUs",
                "allowed CPUs",
                "default",
                true,
            ),
            param(
                "environment",
                "cleared (PATH only)",
                "cleared (PATH, SSL_CERT_FILE)",
                "configured",
                true,
            ),
            param(
                "tailnet_node",
                "fresh, ephemeral",
                "fresh, ephemeral",
                "configured",
                true,
            ),
            param("tailnet_direct", "on", "on", "default", true),
            param(
                "tailnet_stack",
                "each program's own",
                "TUN mode: the kernel's TCP, wireguard-go with UDP GSO/GRO and TUN offloads",
                "default",
                true,
            ),
        ]
    }
    fn command(
        &self,
        route: &Route,
        upstream: Option<&Upstream>,
        inbound: Inbound,
        work: &Path,
    ) -> Result<Command, String> {
        let u = upstream
            .filter(|u| Some(u.protocol) == route.protocol() && u.protocol.is_tailnet())
            .ok_or("tailscaled runs tailnet routes only")?;
        if !matches!(inbound, Inbound::Tun(..)) {
            return Err("tailscaled runs in TUN mode".into());
        }
        std::fs::write(work.join("ca.pem"), u.ca.clone().unwrap_or_default())
            .map_err(|e| format!("write the CA: {e}"))?;
        let socket = work.join("tailscaled.sock");
        let quote = |p: &Path| format!("'{}'", p.display());
        // `tailscale up` retries until tailscaled listens; then the shell
        // becomes tailscaled, so the watched process is tailscaled.
        let script = format!(
            "(i=0; until {ts} --socket={sock} up --login-server=https://{server} --auth-key={key} --hostname={host} --accept-dns=false --timeout=60s; do i=$((i+1)); [ $i -gt 100 ] && exit 1; sleep 0.1; done) >/dev/null 2>&1 &\nexec {tsd} --tun=ts0 --statedir={state} --socket={sock} --port=0 --no-logs-no-support\n",
            ts = quote(&self.programs.tailscale),
            tsd = quote(&self.programs.tailscaled),
            sock = quote(&socket),
            state = quote(&work.join("state")),
            server = u.addr.ip(),
            key = u.secret,
            host = node_name("tailscaled", work),
        );
        let mut command = Command::new("/bin/sh");
        command.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        command
            .env("SSL_CERT_FILE", work.join("ca.pem"))
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        Ok(command)
    }
    fn tun_on_tailnet(&self) -> bool {
        true
    }
}
