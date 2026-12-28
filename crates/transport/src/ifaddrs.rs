//! The machine's interface addresses, from `getifaddrs`, or
//! `GetAdaptersAddresses` on Windows.
#![allow(unsafe_code)]

#[cfg(unix)]
use std::{
    ffi::CStr,
    net::{Ipv4Addr, Ipv6Addr},
};
use std::{io, net::IpAddr};

/// One address of one interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InterfaceAddress {
    pub(crate) interface: String,
    pub(crate) ip: IpAddr,
    pub(crate) up: bool,
    pub(crate) loopback: bool,
    /// It leads to one peer rather than to a network.
    pub(crate) tunnel: bool,
}

/// Whether an interface is a network within this machine: a virtual one, as
/// of containers, that no real one is a part of. In a container the one that
/// leads out is virtual too.
#[cfg(target_os = "linux")]
pub(crate) fn within(interface: &str) -> bool {
    fn real(interface: &str, deep: u8) -> bool {
        let dir = std::path::Path::new("/sys/class/net").join(interface);
        // A bridge or a VLAN names the interfaces below it.
        let below = || {
            let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
            entries
                .filter_map(|e| Some(e.file_name().to_str()?.strip_prefix("lower_")?.to_owned()))
                .any(|lower| deep > 0 && real(&lower, deep - 1))
        };
        dir.join("device").exists() || below()
    }
    let leads_out = || {
        let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
        routes.lines().any(|route| {
            let mut fields = route.split_whitespace();
            fields.next() == Some(interface) && fields.next() == Some("00000000")
        })
    };
    std::path::Path::new("/sys/class/net")
        .join(interface)
        .exists()
        && !real(interface, 4)
        && !leads_out()
}
#[cfg(not(target_os = "linux"))]
pub(crate) fn within(_: &str) -> bool {
    false
}

/// Every IPv4 and IPv6 address of every interface.
#[cfg(windows)]
pub(crate) fn interface_addresses() -> io::Result<Vec<InterfaceAddress>> {
    let mut all = Vec::new();
    for interface in rivulet_windows::net::interfaces()? {
        all.extend(interface.addresses.iter().map(|&(ip, _)| InterfaceAddress {
            interface: interface.name.clone(),
            ip,
            up: interface.up,
            loopback: interface.is_loopback(),
            tunnel: interface.is_tunnel(),
        }));
    }
    Ok(all)
}

/// Every IPv4 and IPv6 address of every interface.
#[cfg(unix)]
pub(crate) fn interface_addresses() -> io::Result<Vec<InterfaceAddress>> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `head` is a valid place for the list head; the list is freed
    // below with `freeifaddrs`, once.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = Vec::new();
    let mut cursor = head;
    while !cursor.is_null() {
        // SAFETY: `cursor` is a non-null node of the list `getifaddrs`
        // returned, which lives until `freeifaddrs`.
        let entry = unsafe { &*cursor };
        cursor = entry.ifa_next;
        if entry.ifa_addr.is_null() || entry.ifa_name.is_null() {
            continue;
        }
        // SAFETY: `ifa_addr` is non-null and points at a socket address.
        let family = i32::from(unsafe { (*entry.ifa_addr).sa_family });
        let ip = match family {
            libc::AF_INET => {
                // SAFETY: an address of family AF_INET is a `sockaddr_in`.
                let sin = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in>() };
                IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
            }
            libc::AF_INET6 => {
                // SAFETY: an address of family AF_INET6 is a `sockaddr_in6`.
                let sin6 = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in6>() };
                IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr))
            }
            _ => continue,
        };
        // SAFETY: `ifa_name` is a NUL-terminated string owned by the list.
        let interface = unsafe { CStr::from_ptr(entry.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let flags = entry.ifa_flags;
        out.push(InterfaceAddress {
            interface,
            ip,
            up: flags & libc::IFF_UP as libc::c_uint != 0,
            loopback: flags & libc::IFF_LOOPBACK as libc::c_uint != 0,
            tunnel: flags & libc::IFF_POINTOPOINT as libc::c_uint != 0,
        });
    }
    // SAFETY: `head` came from `getifaddrs` and is freed exactly once.
    unsafe { libc::freeifaddrs(head) };
    Ok(out)
}

/// Whether a peer elsewhere on the same network could use `ip` to reach
/// this machine: not loopback, link-local, multicast or unspecified.
pub(crate) fn reachable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_loopback() || v4.is_link_local() || v4.is_multicast() || v4.is_unspecified())
        }
        IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6.is_unspecified())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_loopback() {
        let all = interface_addresses().unwrap();
        assert!(
            all.iter().any(|a| a.loopback && a.ip.is_loopback() && a.up),
            "{all:?}"
        );
        assert!(!reachable("127.0.0.1".parse().unwrap()));
        assert!(!reachable("fe80::1".parse().unwrap()));
        assert!(reachable("192.168.1.2".parse().unwrap()));
        assert!(reachable("2001:db8::1".parse().unwrap()));
    }
}
