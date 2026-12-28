//! Read-only facts about the network an interface is on: its kind, its
//! subnets, and the link-layer address of a neighbor such as the gateway.
//! Nothing here changes the system or sends packets.
use crate::sys;
use std::{io, net::IpAddr};

/// The kind of a network interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkKind {
    /// Wi-Fi.
    Wifi,
    /// Ethernet, and bridges, bonds or VLANs built on it.
    Wired,
    /// Cellular data.
    Cellular,
    /// Anything else, or an interface the system does not describe.
    Other,
}

/// The kind of the interface named `name`: SystemConfiguration's interface
/// type on macOS, `/sys/class/net` on Linux, the interface type on Windows,
/// `Other` elsewhere.
pub fn link_kind(name: &str) -> LinkKind {
    sys::link_kind(name)
}

/// The link-layer address (usually a MAC address) the neighbor table holds
/// for `address` on interface `index`: ARP for IPv4, NDP for IPv6. `None`
/// when the table has no complete entry for it; the table is only read,
/// nothing is sent to resolve the address. Always `None` where the
/// platform does not expose the table.
pub fn neighbor(index: u32, address: IpAddr) -> io::Result<Option<Vec<u8>>> {
    sys::neighbor(index, address)
}

/// The Wi-Fi name (SSID) the interface `index` is associated with, for
/// display: nl80211 on Linux, which needs no privileges. `None` when it is
/// not associated or not Wi-Fi, and always where the platform does not let
/// a daemon read it (macOS without location permission, elsewhere).
pub fn wifi_name(index: u32) -> io::Result<Option<String>> {
    sys::wifi_name(index)
}

/// The subnets of the interface named `name`: each of its addresses with
/// the host bits cleared, sorted and without duplicates.
pub fn interface_subnets(name: &str) -> Vec<ipnet::IpNet> {
    let mut nets = Vec::new();
    let _ = crate::interfaces::visit_prefixes(|interface, net| {
        if interface == name {
            nets.push(net.trunc());
        }
    });
    nets.sort_unstable();
    nets.dedup();
    nets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_subnets() {
        #[cfg(windows)]
        let name = &crate::interfaces::name_of(1).unwrap();
        #[cfg(unix)]
        let name = if cfg!(target_os = "linux") {
            "lo"
        } else {
            "lo0"
        };
        let nets = interface_subnets(name);
        assert!(nets.contains(&"127.0.0.0/8".parse().unwrap()), "{nets:?}");
        assert!(interface_subnets("no-such-interface0").is_empty());
        assert_eq!(link_kind(name), LinkKind::Other);
        assert_eq!(link_kind("no-such-interface0"), LinkKind::Other);
    }

    /// The kinds of the host's hardware ports, as `networksetup` lists them.
    #[cfg(target_os = "macos")]
    #[test]
    fn hardware_port_kinds() {
        let output = std::process::Command::new("/usr/sbin/networksetup")
            .arg("-listallhardwareports")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let mut port = "";
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("Hardware Port: ") {
                port = name;
            } else if let Some(device) = line.strip_prefix("Device: ") {
                let expected = match port {
                    "Wi-Fi" => LinkKind::Wifi,
                    p if p.contains("Ethernet") => LinkKind::Wired,
                    _ => continue,
                };
                assert_eq!(link_kind(device), expected, "{port} ({device})");
            }
        }
    }
}
