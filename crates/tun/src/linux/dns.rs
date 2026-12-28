//! System DNS on Linux: systemd-resolved's per-link settings, or a rewritten
//! `/etc/resolv.conf` through the change journal.
use crate::{
    Iface,
    error::Error,
    journal::{Change, EntryId, FileBackup, Journal},
    resolv_conf,
    system_dns::DnsMechanism,
};
use std::{
    fs, io,
    net::IpAddr,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug)]
pub(crate) struct Dns {
    state: State,
}

#[derive(Debug)]
enum State {
    Resolved {
        ifname: String,
    },
    ResolvConf {
        journal: Journal,
        id: EntryId,
        path: PathBuf,
        original: FileBackup,
        /// The contents before the rewrite, read through a symbolic link.
        previous: Option<Vec<u8>>,
    },
    Reverted {
        ifname: String,
    },
}

/// Nothing keeps a Linux setting in place but the interface or the journal.
#[derive(Debug)]
pub(crate) enum DnsHold {}

impl Dns {
    pub(crate) fn set(iface: &Iface, servers: &[IpAddr], journal: &Journal) -> Result<Self, Error> {
        let path = Path::new(resolv_conf::PATH);
        if managed_by_resolved(path) && in_initial_network_namespace() {
            match set_resolved(&iface.name, servers) {
                Ok(()) => {
                    flush_resolved();
                    return Ok(Self {
                        state: State::Resolved {
                            ifname: iface.name.clone(),
                        },
                    });
                }
                // No resolvectl: fall back to the file.
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    let _ = resolvectl(&["revert", &iface.name]);
                    return Err(command_error(&iface.name, err));
                }
            }
        }
        Self::set_file(path, servers, journal)
    }

    fn set_file(path: &Path, servers: &[IpAddr], journal: &Journal) -> Result<Self, Error> {
        if resolv_conf::is_ours(path).map_err(Error::at("read resolv.conf"))? {
            return Err(Error::Conflict(format!(
                "{} was already rewritten by Rivulet; run `rivulet cleanup` first",
                path.display()
            )));
        }
        let original = resolv_conf::backup(path).map_err(Error::at("read resolv.conf"))?;
        let previous = fs::read(path).ok();
        let id = journal.record(Change::ResolvConf {
            path: path.to_owned(),
            original: original.clone(),
        })?;
        let contents = resolv_conf::render(previous.as_deref(), servers);
        if let Err(err) = resolv_conf::write(path, &contents, 0o644) {
            let _ = journal.forget(id);
            return Err(Error::sys("write resolv.conf", err));
        }
        Ok(Self {
            state: State::ResolvConf {
                journal: journal.clone(),
                id,
                path: path.to_owned(),
                original,
                previous,
            },
        })
    }

    pub(crate) fn adopt(
        iface: &Iface,
        _servers: &[IpAddr],
        journal: &Journal,
        held: &crate::handover::DnsHeld,
    ) -> Result<Self, Error> {
        use crate::handover::DnsHeld;
        let state = match held {
            DnsHeld::Resolved { interface } if *interface == iface.name => State::Resolved {
                ifname: interface.clone(),
            },
            DnsHeld::ResolvConf {
                id,
                path,
                original,
                previous,
            } => State::ResolvConf {
                journal: journal.clone(),
                id: *id,
                path: path.clone(),
                original: original.clone(),
                previous: previous.clone(),
            },
            other => {
                return Err(Error::InvalidConfig(format!(
                    "cannot take over the system DNS setting {other:?} on interface {}",
                    iface.name
                )));
            }
        };
        Ok(Self { state })
    }

    pub(crate) fn ticket(&self) -> crate::handover::DnsHeld {
        use crate::handover::DnsHeld;
        match &self.state {
            State::Resolved { ifname } | State::Reverted { ifname } => DnsHeld::Resolved {
                interface: ifname.clone(),
            },
            State::ResolvConf {
                id,
                path,
                original,
                previous,
                ..
            } => DnsHeld::ResolvConf {
                id: *id,
                path: path.clone(),
                original: original.clone(),
                previous: previous.clone(),
            },
        }
    }

    pub(crate) fn disarm(mut self) -> Option<DnsHold> {
        let ifname = match &self.state {
            State::Resolved { ifname } | State::Reverted { ifname } => ifname.clone(),
            State::ResolvConf { .. } => String::new(),
        };
        self.state = State::Reverted { ifname };
        None
    }

    pub(crate) fn update(&mut self, servers: &[IpAddr]) -> Result<(), Error> {
        match &self.state {
            State::Resolved { ifname } => {
                resolvectl_dns(ifname, servers).map_err(|err| command_error(ifname, err))?;
                flush_resolved();
                Ok(())
            }
            State::ResolvConf { path, previous, .. } => {
                let contents = resolv_conf::render(previous.as_deref(), servers);
                resolv_conf::write(path, &contents, 0o644).map_err(Error::at("write resolv.conf"))
            }
            State::Reverted { .. } => Err(Error::InvalidConfig(
                "system DNS was already reverted".into(),
            )),
        }
    }

    pub(crate) fn mechanism(&self) -> DnsMechanism {
        match self.state {
            State::Resolved { .. } | State::Reverted { .. } => DnsMechanism::Resolved,
            State::ResolvConf { .. } => DnsMechanism::ResolvConf,
        }
    }

    pub(crate) fn revert(&mut self) -> Result<(), Error> {
        match &self.state {
            State::Reverted { .. } => return Ok(()),
            State::Resolved { ifname } => {
                // Fails only if the interface is gone, which already dropped
                // the settings.
                let _ = resolvectl(&["revert", ifname]);
                flush_resolved();
            }
            State::ResolvConf {
                journal,
                id,
                path,
                original,
                ..
            } => {
                resolv_conf::restore(path, original).map_err(Error::at("restore resolv.conf"))?;
                journal.forget(*id)?;
            }
        }
        self.state = State::Reverted {
            ifname: String::new(),
        };
        Ok(())
    }
}

impl Drop for Dns {
    fn drop(&mut self) {
        let _ = self.revert();
    }
}

/// Whether the system's names are resolved by systemd-resolved, and its links
/// are this process's.
pub fn resolved_manages_dns() -> bool {
    // Only root may look at the first process.
    let elsewhere = matches!(network_namespaces(), [Ok(here), Ok(first)] if here != first);
    !elsewhere && managed_by_resolved(Path::new(resolv_conf::PATH))
}

/// Whether systemd-resolved provides `/etc/resolv.conf`: it links to one of
/// resolved's files, or lists resolved's stub listener.
fn managed_by_resolved(path: &Path) -> bool {
    if fs::canonicalize(path).is_ok_and(|p| p.starts_with("/run/systemd/resolve/")) {
        return true;
    }
    fs::read_to_string(path).is_ok_and(|text| {
        text.lines()
            .any(|l| l.split_whitespace().eq(["nameserver", "127.0.0.53"]))
    })
}

/// resolved runs in the initial network namespace and knows only its
/// interfaces; in another namespace an interface index could even name an
/// unrelated interface there. The namespace is per thread, so the calling
/// thread's is the one that counts.
fn in_initial_network_namespace() -> bool {
    matches!(network_namespaces(), [Ok(here), Ok(first)] if here == first)
}

/// This thread's network namespace and the first process's.
fn network_namespaces() -> [io::Result<(u64, u64)>; 2] {
    ["/proc/thread-self/ns/net", "/proc/1/ns/net"]
        .map(|path| fs::metadata(path).map(|m| (m.dev(), m.ino())))
}

fn set_resolved(ifname: &str, servers: &[IpAddr]) -> io::Result<()> {
    resolvectl_dns(ifname, servers)?;
    resolvectl(&["domain", ifname, "~."])?;
    resolvectl(&["default-route", ifname, "true"])
}

fn resolvectl_dns(ifname: &str, servers: &[IpAddr]) -> io::Result<()> {
    let servers: Vec<String> = servers.iter().map(ToString::to_string).collect();
    let mut args = vec!["dns", ifname];
    args.extend(servers.iter().map(String::as_str));
    resolvectl(&args)
}

fn flush_resolved() {
    let _ = resolvectl(&["flush-caches"]);
}

fn resolvectl(args: &[&str]) -> io::Result<()> {
    let out = Command::new("resolvectl").args(args).output()?;
    if out.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "resolvectl {}: {}, {}",
        args.join(" "),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

fn command_error(ifname: &str, err: io::Error) -> Error {
    Error::Command {
        command: format!("resolvectl (link {ifname})"),
        message: err.to_string(),
    }
}
