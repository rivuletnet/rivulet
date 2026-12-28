//! Interface names, indices and addresses, from the C library.
use std::net::{Ipv4Addr, Ipv6Addr};

/// Index of the interface named `name`, if there is one.
pub(crate) fn index_of(name: &str) -> Option<u32> {
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: `name` is a valid NUL-terminated string.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    (index != 0).then_some(index)
}

/// Calls `visit` with every address of every interface, its prefix length
/// included.
pub(crate) fn visit_prefixes(mut visit: impl FnMut(&str, ipnet::IpNet)) -> std::io::Result<()> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `list` is a valid out pointer; on success it holds a list
    // that is freed below with `freeifaddrs`.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut entry = list;
    while !entry.is_null() {
        // SAFETY: `entry` is a node of the list `getifaddrs` returned,
        // which stays valid until `freeifaddrs`.
        let ifa = unsafe { &*entry };
        entry = ifa.ifa_next;
        if ifa.ifa_name.is_null() || ifa.ifa_addr.is_null() {
            continue;
        }
        // SAFETY: `ifa_name` is a NUL-terminated string owned by the list.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) };
        let Ok(name) = name.to_str() else {
            continue;
        };
        // SAFETY: `ifa_addr` points to a socket address of at least the
        // size its family implies.
        match i32::from(unsafe { (*ifa.ifa_addr).sa_family }) {
            libc::AF_INET => {
                // SAFETY: the family says this is a `sockaddr_in`.
                let sin = unsafe { &*ifa.ifa_addr.cast::<libc::sockaddr_in>() };
                // SAFETY: the optional mask has the address's family and lifetime.
                let mask = unsafe { ifa.ifa_netmask.cast::<libc::sockaddr_in>().as_ref() };
                let bits =
                    mask.map_or(32, |m| u32::from_be(m.sin_addr.s_addr).leading_ones() as u8);
                let addr = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                visit(name, ipnet::Ipv4Net::new(addr, bits).unwrap().into());
            }
            libc::AF_INET6 => {
                // SAFETY: the family says this is a `sockaddr_in6`.
                let sin6 = unsafe { &*ifa.ifa_addr.cast::<libc::sockaddr_in6>() };
                // SAFETY: the optional mask has the address's family and lifetime.
                let mask = unsafe { ifa.ifa_netmask.cast::<libc::sockaddr_in6>().as_ref() };
                let bits = mask.map_or(128, |m| {
                    u128::from_be_bytes(m.sin6_addr.s6_addr).leading_ones() as u8
                });
                let addr = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                visit(name, ipnet::Ipv6Net::new(addr, bits).unwrap().into());
            }
            _ => {}
        }
    }
    // SAFETY: `list` came from `getifaddrs` and is freed once.
    unsafe { libc::freeifaddrs(list) };
    Ok(())
}

/// Name of the interface with `index`, if there is one.
pub(crate) fn name_of(index: u32) -> Option<String> {
    let mut buf = [0 as libc::c_char; libc::IF_NAMESIZE];
    // SAFETY: `buf` has the `IF_NAMESIZE` bytes `if_indextoname` may write.
    let name = unsafe { libc::if_indextoname(index, buf.as_mut_ptr()) };
    if name.is_null() {
        return None;
    }
    // SAFETY: on success `buf` holds a NUL-terminated name.
    let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
    name.to_str().ok().map(str::to_owned)
}
