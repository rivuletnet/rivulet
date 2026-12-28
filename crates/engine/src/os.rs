//! What each system calls the machine and the user it trusts, and the
//! addresses it knows a name by.
use std::{
    io,
    net::{SocketAddr, ToSocketAddrs},
};

/// The addresses the system knows a name by. It may take half a minute over
/// one nobody has and cannot be told to stop, so it has a thread of its own: a
/// runtime that ends waits for its blocking tasks, as it must for those that
/// write files.
pub(crate) async fn addresses(name: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let (tell, told) = tokio::sync::oneshot::channel();
    let name = name.to_owned();
    std::thread::Builder::new()
        .name("name-lookup".into())
        .spawn(move || {
            let found = (name.as_str(), port).to_socket_addrs();
            let _ = tell.send(found.map(Iterator::collect));
        })?;
    told.await
        .unwrap_or_else(|_| Err(io::Error::other("the lookup stopped")))
}

/// The machine's name; empty when it has none.
#[cfg(unix)]
pub(crate) fn host_name() -> String {
    rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned()
}
/// The machine's name; empty when it has none.
#[cfg(windows)]
pub(crate) fn host_name() -> String {
    rivulet_windows::system::host_name().unwrap_or_default()
}

/// Whether this process can change the system: it runs as root.
#[cfg(unix)]
pub(crate) fn privileged() -> bool {
    rustix::process::geteuid().is_root()
}
/// Whether this process may write files its user could not, so that a
/// directory someone else controls could point its writes anywhere.
#[cfg(unix)]
pub(crate) fn writes_for_others() -> bool {
    privileged()
}
/// As on Unix: it is the system's. An elevated process works for the user who
/// started it.
#[cfg(windows)]
pub(crate) fn writes_for_others() -> bool {
    rivulet_windows::user::current().is_ok_and(|user| user == rivulet_windows::user::SYSTEM)
}
/// Whether this process can change the system: it runs elevated, or as a
/// service.
#[cfg(windows)]
pub(crate) fn privileged() -> bool {
    rivulet_windows::user::is_elevated()
}
