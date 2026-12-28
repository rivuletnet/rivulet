//! The routing table, neighbors, and notifications when the network
//! changes.
use crate::net::check;
use std::{
    ffi::c_void,
    fmt, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr, slice,
};
use windows_sys::Win32::{
    Foundation::{ERROR_NOT_FOUND, HANDLE},
    NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, FreeMibTable, GetIpForwardTable2, GetIpInterfaceEntry,
        GetIpNetEntry2, InitializeIpInterfaceEntry, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW,
        MIB_IPNET_ROW2, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW, NotifyIpInterfaceChange,
        NotifyRouteChange2, NotifyUnicastIpAddressChange,
    },
    Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, NlnsIncomplete, NlnsProbe, NlnsUnreachable, SOCKADDR_INET,
    },
};

/// A route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Route {
    /// Where it leads.
    pub destination: IpAddr,
    /// The length of its prefix.
    pub prefix: u8,
    /// The interface it goes through.
    pub index: u32,
    /// The next hop, unless the destination is on the link.
    pub gateway: Option<IpAddr>,
    /// The route's own metric, to which the interface's is added.
    pub metric: u32,
}

/// Reads an address without its port.
///
/// # Safety
///
/// The family is set and matches the address.
unsafe fn address(from: &SOCKADDR_INET) -> Option<IpAddr> {
    // SAFETY: every variant starts with the family.
    match unsafe { from.si_family } {
        AF_INET => {
            // SAFETY: the family says so.
            let ip = unsafe { from.Ipv4.sin_addr.S_un.S_addr };
            Some(Ipv4Addr::from(u32::from_be(ip)).into())
        }
        AF_INET6 => {
            // SAFETY: the family says so.
            Some(Ipv6Addr::from(unsafe { from.Ipv6.sin6_addr.u.Byte }).into())
        }
        _ => None,
    }
}

pub(crate) fn set_address(to: &mut SOCKADDR_INET, ip: IpAddr) {
    match ip {
        IpAddr::V4(ip) => {
            to.Ipv4.sin_family = AF_INET;
            to.Ipv4.sin_addr.S_un.S_addr = u32::from(ip).to_be();
        }
        IpAddr::V6(ip) => {
            to.Ipv6.sin6_family = AF_INET6;
            to.Ipv6.sin6_addr.u.Byte = ip.octets();
        }
    }
}

pub(crate) fn family(v6: bool) -> u16 {
    if v6 { AF_INET6 } else { AF_INET }
}

/// The IPv4 or IPv6 routing table.
pub fn routes(v6: bool) -> io::Result<Vec<Route>> {
    let mut table = ptr::null_mut();
    // SAFETY: a place for the table, freed below.
    check(unsafe { GetIpForwardTable2(family(v6), &mut table) })?;
    // SAFETY: on success a table with `NumEntries` rows.
    let rows =
        unsafe { slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) };
    let found = rows
        .iter()
        .filter_map(|row| {
            Some(Route {
                // SAFETY: the table's addresses have a family.
                destination: unsafe { address(&row.DestinationPrefix.Prefix) }?,
                prefix: row.DestinationPrefix.PrefixLength,
                index: row.InterfaceIndex,
                // SAFETY: as above.
                gateway: unsafe { address(&row.NextHop) }.filter(|ip| !ip.is_unspecified()),
                metric: row.Metric,
            })
        })
        .collect();
    // SAFETY: allocated by the call above, and not used after this.
    unsafe { FreeMibTable(table.cast()) };
    Ok(found)
}

/// The metric of an interface for one protocol, if it is connected.
pub fn interface_metric(index: u32, v6: bool) -> Option<u32> {
    // SAFETY: the call initializes the whole structure.
    let mut row: MIB_IPINTERFACE_ROW = unsafe { std::mem::zeroed() };
    // SAFETY: a writable structure.
    unsafe { InitializeIpInterfaceEntry(&mut row) };
    row.Family = family(v6);
    row.InterfaceIndex = index;
    // SAFETY: a structure with its key set.
    check(unsafe { GetIpInterfaceEntry(&mut row) }).ok()?;
    row.Connected.then_some(row.Metric)
}

/// The link-layer address the neighbor table holds for `ip` on interface
/// `index`. Nothing is sent to find it.
pub fn neighbor(index: u32, ip: IpAddr) -> io::Result<Option<Vec<u8>>> {
    // SAFETY: zeros are valid for the structure.
    let mut row: MIB_IPNET_ROW2 = unsafe { std::mem::zeroed() };
    row.InterfaceIndex = index;
    set_address(&mut row.Address, ip);
    // SAFETY: a structure with its key set.
    match unsafe { GetIpNetEntry2(&mut row) } {
        ERROR_NOT_FOUND => return Ok(None),
        code => check(code)?,
    }
    let known = ![NlnsUnreachable, NlnsIncomplete, NlnsProbe].contains(&row.State);
    let length = (row.PhysicalAddressLength as usize).min(row.PhysicalAddress.len());
    Ok((known && length > 0).then(|| row.PhysicalAddress[..length].to_vec()))
}

/// Calls back when a route, an address or an interface's settings change,
/// until dropped. The callback runs on a thread of the system's pool and
/// must not block.
pub struct NetworkWatch {
    handles: Vec<HANDLE>,
    /// Kept for the notifications, which hold the inner box's address.
    _callback: Box<Box<Callback>>,
}
type Callback = dyn Fn() + Send + Sync;
// SAFETY: notifications may be cancelled from any thread, and the callback
// is `Send` and `Sync`.
unsafe impl Send for NetworkWatch {}
// SAFETY: as above; nothing changes through a shared reference.
unsafe impl Sync for NetworkWatch {}

impl fmt::Debug for NetworkWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkWatch").finish_non_exhaustive()
    }
}

/// # Safety
///
/// `context` is a `Box<Callback>` that outlives the notification.
unsafe fn call(context: *const c_void) {
    // SAFETY: by contract.
    let callback = unsafe { &*context.cast::<Box<Callback>>() };
    callback();
}
unsafe extern "system" fn on_route(
    context: *const c_void,
    _: *const MIB_IPFORWARD_ROW2,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: `NetworkWatch::new` passes its callback.
    unsafe { call(context) }
}
unsafe extern "system" fn on_interface(
    context: *const c_void,
    _: *const MIB_IPINTERFACE_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: `NetworkWatch::new` passes its callback.
    unsafe { call(context) }
}
unsafe extern "system" fn on_address(
    context: *const c_void,
    _: *const MIB_UNICASTIPADDRESS_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: `NetworkWatch::new` passes its callback.
    unsafe { call(context) }
}

impl NetworkWatch {
    /// Starts watching.
    pub fn new(callback: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let callback: Box<Box<Callback>> = Box::new(Box::new(callback));
        let context = (&raw const *callback).cast::<c_void>();
        let mut watch = Self {
            handles: Vec::new(),
            _callback: callback,
        };
        for kind in 0..3 {
            let mut handle = ptr::null_mut();
            // SAFETY: the callback lives until the drop, which cancels the
            // notification first; a place for the handle.
            check(unsafe {
                match kind {
                    0 => NotifyRouteChange2(AF_UNSPEC, Some(on_route), context, false, &mut handle),
                    1 => NotifyIpInterfaceChange(
                        AF_UNSPEC,
                        Some(on_interface),
                        context,
                        false,
                        &mut handle,
                    ),
                    _ => NotifyUnicastIpAddressChange(
                        AF_UNSPEC,
                        Some(on_address),
                        context,
                        false,
                        &mut handle,
                    ),
                }
            })?;
            watch.handles.push(handle);
        }
        Ok(watch)
    }
}
impl Drop for NetworkWatch {
    /// Waits for a callback that is running.
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            // SAFETY: a notification this value registered, cancelled once.
            unsafe { CancelMibChangeNotify2(handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loopback_routes_are_listed() {
        let local = routes(false).unwrap();
        let loopback = local
            .iter()
            .find(|r| r.destination == Ipv4Addr::new(127, 0, 0, 0) && r.prefix == 8)
            .expect("a loopback route");
        assert_eq!(loopback.gateway, None);
        assert!(interface_metric(loopback.index, false).is_some());
        assert_eq!(interface_metric(u32::MAX, false), None);
        assert!(!routes(true).unwrap().is_empty());
        let nobody = Ipv4Addr::new(192, 0, 2, 77).into();
        assert_eq!(neighbor(loopback.index, nobody).unwrap(), None);
        drop(NetworkWatch::new(|| {}).unwrap());
    }
}
