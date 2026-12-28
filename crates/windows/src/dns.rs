//! The DNS servers of the machine's networks.
use crate::{
    event::{Event, Watch},
    net::{Interface, check, interfaces, wide},
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    os::windows::io::{AsHandle, AsRawHandle},
    ptr,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    REG_NOTIFY_THREAD_AGNOSTIC, RegNotifyChangeKeyValue, RegOpenKeyExW,
};

/// The DNS servers in effect: those of the interfaces that lead somewhere,
/// the preferred one first. Without a gateway anywhere, those of every
/// interface that is up.
pub fn servers() -> io::Result<Vec<SocketAddr>> {
    Ok(select(interfaces()?))
}

fn select(mut all: Vec<Interface>) -> Vec<SocketAddr> {
    all.retain(|i| i.up && !i.is_loopback());
    if all.iter().any(|i| !i.gateways.is_empty()) {
        all.retain(|i| !i.gateways.is_empty());
    }
    all.sort_by_key(|i| i.ipv4_metric.min(i.ipv6_metric));
    let mut servers = Vec::new();
    for server in all.iter().flat_map(|i| &i.dns_servers) {
        if !servers.contains(server) && !placeholder(server.ip()) {
            servers.push(*server);
        }
    }
    servers
}

/// `fec0:0:0:ffff::1` to `::3`, which Windows lists where IPv6 has no
/// server. Nothing answers there.
fn placeholder(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V6(ip) if ip.segments()[..4] == [0xfec0, 0, 0, 0xffff])
}

/// A number that changes whenever [`servers`] may have changed, once the
/// first call has started watching. `None` when that is not possible.
pub fn version() -> Option<u64> {
    static WATCHES: OnceLock<Option<(Arc<AtomicU64>, [Watch; 2])>> = OnceLock::new();
    WATCHES
        .get_or_init(|| {
            let changes = Arc::new(AtomicU64::new(0));
            let watch = |protocol| watch_settings(protocol, changes.clone()).ok();
            let watches = [watch("Tcpip")?, watch("Tcpip6")?];
            Some((changes, watches))
        })
        .as_ref()
        .map(|(changes, _)| changes.load(Ordering::Acquire))
}

/// Counts changes to the settings of `protocol`, which hold what the user
/// and the network set on each interface.
fn watch_settings(protocol: &str, changes: Arc<AtomicU64>) -> io::Result<Watch> {
    struct Key(HKEY);
    // SAFETY: a registry key may be used from any thread.
    unsafe impl Send for Key {}
    // SAFETY: as above.
    unsafe impl Sync for Key {}

    let path = wide(&format!(
        r"SYSTEM\CurrentControlSet\Services\{protocol}\Parameters\Interfaces"
    ))?;
    let mut key = ptr::null_mut();
    // SAFETY: a NUL-terminated path and a place for the key, which stays
    // open for the life of the process.
    check(unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_NOTIFY, &mut key) })?;
    let key = Key(key);
    let changed = Event::auto_reset()?;
    let object = changed.as_handle().try_clone_to_owned()?;
    let arm = move || {
        let key = &key;
        // SAFETY: an open key and an event that both live as long as this
        // closure.
        check(unsafe {
            RegNotifyChangeKeyValue(
                key.0,
                1,
                REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC,
                changed.as_handle().as_raw_handle(),
                1,
            )
        })
    };
    arm()?;
    Watch::repeated(object, move || {
        // Before counting: a change after this is a change of its own.
        let _ = arm();
        changes.fetch_add(1, Ordering::Release);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preferred_way_out_comes_first() {
        let interface = |name: &str, metric, gateway: bool, dns: &[&str]| Interface {
            name: name.into(),
            index: metric,
            kind: crate::net::TYPE_ETHERNET,
            up: true,
            addresses: Vec::new(),
            gateways: if gateway {
                vec!["192.0.2.1".parse().unwrap()]
            } else {
                Vec::new()
            },
            dns_servers: dns.iter().map(|d| d.parse().unwrap()).collect(),
            dns_suffix: String::new(),
            ipv4_metric: metric,
            ipv6_metric: metric,
        };
        let all = vec![
            interface("host-only", 5, false, &["10.0.0.1:53"]),
            interface("wifi", 50, true, &["192.0.2.3:53", "192.0.2.4:53"]),
            interface(
                "wired",
                25,
                true,
                &["192.0.2.2:53", "192.0.2.3:53", "[fec0:0:0:ffff::1]:53"],
            ),
        ];
        let texts = |all| -> Vec<String> { select(all).iter().map(|s| s.to_string()).collect() };
        assert_eq!(
            texts(all.clone()),
            ["192.0.2.2:53", "192.0.2.3:53", "192.0.2.4:53"]
        );
        assert_eq!(texts(all[..1].to_vec()), ["10.0.0.1:53"]);
    }

    #[test]
    fn changes_can_be_followed() {
        assert!(version().is_some());
        servers().unwrap();
    }
}
