//! The owner of a local socket on the systems that say which process holds one.
#[cfg(all(test, any(target_os = "macos", windows)))]
mod foreground;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::pid_path;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

use super::{Result, Socket};
use rivulet_route::ProcessIdentity;
use std::{net::SocketAddr, path::PathBuf};
pub(crate) use system::app_name;

pub(super) const SUPPORTED: bool = true;

/// The process owning a socket.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Executable {
    pid: u32,
    /// The user the process runs as, when it could be read.
    uid: Option<u32>,
    path: PathBuf,
    app: App,
}

/// The application a process belongs to, where the system has such a thing
/// beside the executable.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct App {
    bundle: Option<String>,
    /// The name the system shows for it.
    bundle_name: Option<String>,
    /// The program a service of the system does its work for.
    serves: Option<String>,
}

#[cfg(target_os = "linux")]
pub(super) fn owner(socket: Socket) -> Result<ProcessIdentity> {
    identity(system::path(socket)?)
}

pub(super) fn owners(sockets: &[Socket]) -> Vec<Result<ProcessIdentity>> {
    let paths = system::paths(sockets);
    paths.into_iter().map(|found| identity(found?)).collect()
}

fn identity(found: Executable) -> Result<ProcessIdentity> {
    let Executable {
        pid,
        uid,
        path,
        app,
    } = found;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned);
    let path = path.into_os_string().into_string().ok();
    if name.is_none() && path.is_none() {
        return Err("process_path_unavailable");
    }
    Ok(ProcessIdentity {
        name,
        path,
        pid: Some(pid),
        uid,
        package: None,
        bundle: app.bundle,
        bundle_name: app.bundle_name,
        serves: app.serves,
    })
}

/// Only attribute an unconnected socket to a locally assigned source IP.
fn local_source(ip: std::net::IpAddr) -> bool {
    ip.to_canonical().is_loopback() || rivulet_transport::is_local_address(ip)
}

/// Prefer a connected UDP socket, then one bound to the actual source IP,
/// then one bound to all interfaces. Reject ambiguous owners of equal rank.
fn socket_rank(wanted: Socket, source: SocketAddr, destination: SocketAddr) -> Option<u8> {
    if source.port() != wanted.source.port() {
        return None;
    }
    let same_ip = source.ip().to_canonical() == wanted.source.ip().to_canonical();
    if same_ip
        && destination.port() == wanted.destination.port()
        && destination.ip().to_canonical() == wanted.destination.ip().to_canonical()
    {
        return Some(2);
    }
    if wanted.protocol == 17 && destination.port() == 0 && destination.ip().is_unspecified() {
        if same_ip {
            return Some(1);
        }
        if source.ip().is_unspecified() {
            return Some(0);
        }
    }
    None
}

struct Owners<T>(Option<(u8, T, bool)>);

impl<T: Eq> Owners<T> {
    fn new() -> Self {
        Self(None)
    }

    fn add(&mut self, rank: u8, owner: T) {
        if let Some((best, first, ambiguous)) = &mut self.0
            && rank <= *best
        {
            *ambiguous |= rank == *best && owner != *first;
            return;
        }
        self.0 = Some((rank, owner, false));
    }

    fn finish(self, socket: Socket) -> Result<T> {
        match self.0 {
            Some((_, _, true)) => Err("process_owner_ambiguous"),
            Some((rank, owner, false)) if rank == 2 || local_source(socket.source.ip()) => {
                Ok(owner)
            }
            _ => Err("process_owner_not_found"),
        }
    }
}
