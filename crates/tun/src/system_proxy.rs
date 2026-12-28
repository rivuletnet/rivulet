//! System proxy observation and journaled changes.
#[cfg(not(any(target_os = "macos", windows)))]
mod none;

#[cfg(any(target_os = "macos", windows))]
use crate::sys::proxy as system;
#[cfg(not(any(target_os = "macos", windows)))]
use none as system;

use crate::{Error, Journal};
use std::{io, net::SocketAddr};

/// Whether the system has proxy settings Rivulet can change.
pub const SYSTEM_PROXY: bool = system::SUPPORTED;

/// Watches the global proxy, primary services and their individual proxy
/// settings until the returned subscription is dropped. The callback
/// runs on a serial dispatch queue and should only signal the observer.
#[cfg(target_os = "macos")]
pub fn watch_system_proxy(
    notify: impl Fn() + Send + Sync + 'static,
) -> Result<impl Send + Sync, Error> {
    crate::sys::StoreNotifications::proxy(notify)
}

/// Listener to which the system proxy should send traffic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProxyTarget {
    /// The listener's reachable local address.
    pub address: SocketAddr,
    /// Whether the listener also speaks SOCKS.
    pub socks: bool,
}

/// The system's setting for one proxy protocol.
#[derive(Debug, Default)]
pub struct ProxyEndpoint {
    /// Whether the protocol is enabled.
    pub enabled: bool,
    /// Configured host.
    pub host: Option<String>,
    /// Configured port.
    pub port: Option<u16>,
}

/// One primary network service, or on Windows the user the settings are of.
#[derive(Debug)]
pub struct ProxyService {
    /// Stable service ID.
    pub id: String,
    /// User-visible service name, if available.
    pub name: Option<String>,
}

/// The settings in effect, read from the OS.
#[derive(Debug, Default)]
pub struct ProxyStatus {
    /// Primary network services.
    pub services: Vec<ProxyService>,
    /// Effective HTTP settings.
    pub http: ProxyEndpoint,
    /// Effective HTTPS settings.
    pub https: ProxyEndpoint,
    /// Effective SOCKS settings.
    pub socks: ProxyEndpoint,
    /// Whether a PAC file is in use.
    pub pac_enabled: bool,
    /// Whether WPAD is in use.
    pub auto_discovery: bool,
    /// Whether the journaled settings still control the effective proxy.
    pub owned: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProxyBackup {
    pub service: String,
    /// Whole binary property lists preserve types, absence, and unknown keys
    /// on macOS; the settings as JSON on Windows.
    pub original: Option<Vec<u8>>,
    pub installed: Vec<u8>,
}

/// Reads the effective settings and checks them against this instance's journal.
/// Returns no settings on platforms that do not support observing them.
pub fn system_proxy_status(journal: Option<&Journal>) -> Result<Option<ProxyStatus>, Error> {
    system::status(journal)
}

/// Updates the proxy after an inbound moves, while the effective settings
/// still belong to this journal. Preserves external edits.
pub fn follow_proxy_target(
    journal: &Journal,
    target: Option<ProxyTarget>,
    save: impl FnOnce() -> io::Result<()>,
) -> Result<(), Error> {
    system::switch(journal, target, true, save)
}

/// Changes the system proxy (or removes this instance's changes), then
/// commits the caller's device state. A failed operation undoes its edits.
pub fn switch_system_proxy(
    journal: &Journal,
    target: Option<ProxyTarget>,
    save: impl FnOnce() -> io::Result<()>,
) -> Result<(), Error> {
    system::switch(journal, target, false, save)
}

/// On macOS the proxy settings belong to a network service: when another one
/// leads out now, sets the proxy there and puts the last one's settings back.
/// Leaves it alone if somebody changed what this instance set. Returns
/// whether it moved.
pub fn follow_proxy_service(journal: &Journal, target: ProxyTarget) -> Result<bool, Error> {
    system::follow_service(journal, target)
}

/// On Windows the proxy settings belong to a user: the one at the computer
/// this service runs on, if someone is logged in. `None` elsewhere, and for
/// a process that is a user's own.
pub fn proxy_user() -> Option<String> {
    system::user()
}

/// Calls `changed` when somebody else than `served` is the [`proxy_user`],
/// until it returns `None`. `Some(false)` asks for another call a little
/// later, unless the call was told that it is the last. Returns whether it
/// does so: elsewhere, and for a process that is a user's own, never.
pub fn follow_proxy_user(
    served: Option<String>,
    changed: impl Fn(bool) -> Option<bool> + Send + 'static,
) -> bool {
    system::follow_user(served, changed)
}
