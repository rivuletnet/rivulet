//! Network interfaces: their names, indices, addresses and settings.
//!
//! An interface's name here is its alias, the one the system's settings show
//! and the user can change ("Ethernet", "Wi-Fi", "以太网").
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS},
    NetworkManagement::{
        IpHelper::{
            ConvertInterfaceAliasToLuid, ConvertInterfaceIndexToLuid, ConvertInterfaceLuidToAlias,
            ConvertInterfaceLuidToIndex, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
            GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetIpInterfaceEntry,
            IP_ADAPTER_ADDRESSES_LH, MIB_IPINTERFACE_ROW,
        },
        Ndis::{IfOperStatusUp, NET_LUID_LH},
    },
    Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
    },
};

/// `IF_TYPE_ETHERNET_CSMACD`.
pub const TYPE_ETHERNET: u32 = 6;
/// `IF_TYPE_PPP`.
pub const TYPE_PPP: u32 = 23;
/// `IF_TYPE_PROP_VIRTUAL`, as WireGuard's and other VPNs' adapters.
pub const TYPE_VIRTUAL: u32 = 53;
/// `IF_TYPE_TUNNEL`.
pub const TYPE_TUNNEL: u32 = 131;
/// `IF_TYPE_SOFTWARE_LOOPBACK`.
pub const TYPE_LOOPBACK: u32 = 24;
/// `IF_TYPE_IEEE80211`.
pub const TYPE_WIFI: u32 = 71;
/// `IF_TYPE_WWANPP`, GSM-based mobile broadband.
pub const TYPE_WWANPP: u32 = 243;
/// `IF_TYPE_WWANPP2`, CDMA-based mobile broadband.
pub const TYPE_WWANPP2: u32 = 244;

/// A network interface.
#[derive(Clone, Debug)]
pub struct Interface {
    /// Its alias.
    pub name: String,
    /// Its index. IPv4 and IPv6 use the same one.
    pub index: u32,
    /// Its `IfType`, for example [`TYPE_WIFI`].
    pub kind: u32,
    /// Whether it is operational.
    pub up: bool,
    /// Its addresses, with the length of the prefix on the link.
    pub addresses: Vec<(IpAddr, u8)>,
    /// Its default gateways.
    pub gateways: Vec<IpAddr>,
    /// The DNS servers set on it, by hand or by the network.
    pub dns_servers: Vec<SocketAddr>,
    /// Its connection-specific DNS suffix, empty if there is none.
    pub dns_suffix: String,
    /// Its metric for IPv4 routes.
    pub ipv4_metric: u32,
    /// Its metric for IPv6 routes.
    pub ipv6_metric: u32,
}

impl Interface {
    /// Whether it is the loopback interface.
    pub fn is_loopback(&self) -> bool {
        self.kind == TYPE_LOOPBACK
    }

    /// Whether it leads into a tunnel: dial-up, or a virtual adapter as VPNs
    /// make them.
    pub fn is_tunnel(&self) -> bool {
        matches!(self.kind, TYPE_PPP | TYPE_VIRTUAL | TYPE_TUNNEL)
    }
}

/// Turns a Win32 error code into a result.
pub fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// Every network interface.
pub fn interfaces() -> io::Result<Vec<Interface>> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_INCLUDE_GATEWAYS;
    // `u64` elements keep the buffer aligned for the structures.
    let mut buffer: Vec<u64> = vec![0; 2048];
    loop {
        let mut size = (buffer.len() * 8) as u32;
        // SAFETY: the buffer has `size` writable bytes, aligned to 8.
        let code = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                ptr::null(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        match code {
            ERROR_SUCCESS => break,
            ERROR_NO_DATA => return Ok(Vec::new()),
            // Interfaces may appear between the calls, so leave some room.
            ERROR_BUFFER_OVERFLOW => buffer = vec![0; (size as usize).div_ceil(8) + 512],
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
    let mut all = Vec::new();
    let mut next: *const IP_ADAPTER_ADDRESSES_LH = buffer.as_ptr().cast();
    // SAFETY: on success the buffer holds a list of adapters, linked by
    // `Next` and ended by null, which lives as long as the buffer. So do the
    // lists and strings each adapter points at.
    while let Some(adapter) = unsafe { next.as_ref() } {
        next = adapter.Next;
        // SAFETY: the union's structure is always initialized.
        let v4_index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
        let mut interface = Interface {
            // SAFETY: a NUL-terminated string in the buffer.
            name: unsafe { wide_string(adapter.FriendlyName) },
            // One of them is 0 when its protocol is disabled.
            index: if v4_index != 0 {
                v4_index
            } else {
                adapter.Ipv6IfIndex
            },
            kind: adapter.IfType,
            up: adapter.OperStatus == IfOperStatusUp,
            addresses: Vec::new(),
            gateways: Vec::new(),
            dns_servers: Vec::new(),
            // SAFETY: a NUL-terminated string in the buffer.
            dns_suffix: unsafe { wide_string(adapter.DnsSuffix) },
            ipv4_metric: adapter.Ipv4Metric,
            ipv6_metric: adapter.Ipv6Metric,
        };
        let mut unicast = adapter.FirstUnicastAddress;
        // SAFETY: see the loop above.
        while let Some(entry) = unsafe { unicast.as_ref() } {
            unicast = entry.Next;
            // SAFETY: a socket address in the buffer.
            if let Some(address) = unsafe { socket_address(&entry.Address) } {
                interface
                    .addresses
                    .push((address.ip(), entry.OnLinkPrefixLength));
            }
        }
        let mut gateway = adapter.FirstGatewayAddress;
        // SAFETY: see the loop above.
        while let Some(entry) = unsafe { gateway.as_ref() } {
            gateway = entry.Next;
            // SAFETY: a socket address in the buffer.
            let address = unsafe { socket_address(&entry.Address) };
            interface.gateways.extend(address.map(|a| a.ip()));
        }
        let mut dns = adapter.FirstDnsServerAddress;
        // SAFETY: see the loop above.
        while let Some(entry) = unsafe { dns.as_ref() } {
            dns = entry.Next;
            // SAFETY: a socket address in the buffer.
            let address = unsafe { socket_address(&entry.Address) };
            interface.dns_servers.extend(address.map(|mut a| {
                a.set_port(53);
                a
            }));
        }
        all.push(interface);
    }
    Ok(all)
}

/// Reads a NUL-terminated UTF-16 string; empty for a null pointer.
///
/// # Safety
///
/// `text` is null or points at a NUL-terminated string.
pub(crate) unsafe fn wide_string(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: every unit up to the NUL is readable.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the `len` units before the NUL are readable.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) })
}

/// Encodes a string for the system, with its NUL.
pub(crate) fn wide(text: &str) -> io::Result<Vec<u16>> {
    if text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the name contains a NUL",
        ));
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

/// Reads an IPv4 or IPv6 socket address.
///
/// # Safety
///
/// `address` points at a socket address of the length it states.
unsafe fn socket_address(address: &SOCKET_ADDRESS) -> Option<SocketAddr> {
    let len = address.iSockaddrLength as usize;
    if address.lpSockaddr.is_null() || len < size_of::<u16>() {
        return None;
    }
    // SAFETY: a socket address starts with its family.
    match unsafe { (*address.lpSockaddr).sa_family } {
        AF_INET if len >= size_of::<SOCKADDR_IN>() => {
            // SAFETY: the family and length say that this is a `SOCKADDR_IN`.
            let v4 = unsafe { address.lpSockaddr.cast::<SOCKADDR_IN>().read_unaligned() };
            // SAFETY: every bit pattern is a valid address.
            let ip = Ipv4Addr::from(u32::from_be(unsafe { v4.sin_addr.S_un.S_addr }));
            Some((ip, u16::from_be(v4.sin_port)).into())
        }
        AF_INET6 if len >= size_of::<SOCKADDR_IN6>() => {
            // SAFETY: the family and length say that this is a `SOCKADDR_IN6`.
            let v6 = unsafe { address.lpSockaddr.cast::<SOCKADDR_IN6>().read_unaligned() };
            // SAFETY: every bit pattern is a valid address.
            let ip = Ipv6Addr::from(unsafe { v6.sin6_addr.u.Byte });
            // SAFETY: every bit pattern is a valid scope.
            let scope = unsafe { v6.Anonymous.sin6_scope_id };
            Some(SocketAddrV6::new(ip, u16::from_be(v6.sin6_port), 0, scope).into())
        }
        _ => None,
    }
}

/// The index of the interface called `name`, if there is one now: the system
/// also remembers the names of adapters that went away, and takes the
/// beginning of a name for the whole when nothing has just that name.
pub fn index_of(name: &str) -> Option<u32> {
    let (wanted, name) = (name, wide(name).ok()?);
    let mut luid = NET_LUID_LH::default();
    let mut index = 0;
    // SAFETY: a NUL-terminated name and a place for the result.
    check(unsafe { ConvertInterfaceAliasToLuid(name.as_ptr(), &mut luid) }).ok()?;
    // SAFETY: a valid identifier and a place for the result.
    check(unsafe { ConvertInterfaceLuidToIndex(&luid, &mut index) }).ok()?;
    let present = [AF_INET, AF_INET6].into_iter().any(|family| {
        let mut row = MIB_IPINTERFACE_ROW {
            Family: family,
            InterfaceLuid: luid,
            ..Default::default()
        };
        // SAFETY: a row that names the interface and the family, writable
        // for the rest.
        check(unsafe { GetIpInterfaceEntry(&mut row) }).is_ok()
    });
    let called = alias(&luid)?;
    (present && called.to_lowercase() == wanted.to_lowercase()).then_some(index)
}

/// The name of the interface with `index`, if there is one.
pub fn name_of(index: u32) -> Option<String> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: a place for the result.
    check(unsafe { ConvertInterfaceIndexToLuid(index, &mut luid) }).ok()?;
    alias(&luid)
}

fn alias(luid: &NET_LUID_LH) -> Option<String> {
    // `IF_MAX_STRING_SIZE` and the NUL.
    let mut name = [0u16; 257];
    // SAFETY: a valid identifier, and a buffer of the stated length.
    check(unsafe { ConvertInterfaceLuidToAlias(luid, name.as_mut_ptr(), name.len()) }).ok()?;
    // SAFETY: on success the buffer holds a NUL-terminated string.
    Some(unsafe { wide_string(name.as_ptr()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_listed_and_named() {
        let all = interfaces().unwrap();
        let loopback = all.iter().find(|i| i.is_loopback()).expect("a loopback");
        assert!(loopback.up);
        assert!(
            loopback
                .addresses
                .contains(&(Ipv4Addr::LOCALHOST.into(), 8)),
            "{loopback:?}"
        );
        assert_eq!(index_of(&loopback.name), Some(loopback.index));
        assert_eq!(name_of(loopback.index), Some(loopback.name.clone()));
        assert_eq!(index_of("no such interface"), None);
        // The system would take these for the loopback.
        let (short, _) = loopback.name.split_at(loopback.name.len() - 1);
        assert_eq!(index_of(short), None, "{short}");
        let shouted = loopback.name.to_uppercase();
        assert_eq!(index_of(&shouted), Some(loopback.index));
        assert_eq!(index_of("nul\0inside"), None);
        assert_eq!(name_of(u32::MAX), None);
    }
}
