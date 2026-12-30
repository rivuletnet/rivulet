//! Changes to one interface: its addresses, routes, metric, MTU and DNS
//! servers. An orphaned adapter can keep its NetBIOS setting after a crash.
use crate::{
    net::{check, wide},
    routes::{family, set_address},
};
use std::{io, net::IpAddr};
use windows_sys::Win32::{
    Foundation::{ERROR_NOT_FOUND, ERROR_OBJECT_ALREADY_EXISTS},
    NetworkManagement::{
        IpHelper::{
            ConvertInterfaceIndexToLuid, ConvertInterfaceLuidToGuid, ConvertInterfaceLuidToIndex,
            CreateIpForwardEntry2, CreateUnicastIpAddressEntry, DNS_INTERFACE_SETTINGS,
            DNS_INTERFACE_SETTINGS_VERSION1, DNS_SETTING_IPV6, DNS_SETTING_NAMESERVER,
            DNS_SETTING_REGISTRATION_ENABLED, DeleteIpForwardEntry2, GetIpInterfaceEntry,
            InitializeIpForwardEntry, InitializeIpInterfaceEntry, InitializeUnicastIpAddressEntry,
            MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_UNICASTIPADDRESS_ROW,
            SetInterfaceDnsSettings, SetIpInterfaceEntry,
        },
        Ndis::NET_LUID_LH,
    },
    Networking::WinSock::{IpDadStatePreferred, RouterDiscoveryDisabled},
};

/// The interface's locally unique identifier.
pub fn luid(index: u32) -> io::Result<u64> {
    let mut luid = NET_LUID_LH::default();
    // SAFETY: a place for the result.
    check(unsafe { ConvertInterfaceIndexToLuid(index, &mut luid) })?;
    // SAFETY: every bit pattern is a valid value.
    Ok(unsafe { luid.Value })
}

/// The index of the interface with this identifier.
pub fn index(luid: u64) -> io::Result<u32> {
    let mut index = 0;
    // SAFETY: an identifier and a place for the result.
    check(unsafe { ConvertInterfaceLuidToIndex(&NET_LUID_LH { Value: luid }, &mut index) })?;
    Ok(index)
}

/// Sets the MTU, makes the interface the preferred one among equal routes,
/// and expects no routers or duplicate addresses on it. Fails with
/// `NotFound` while the interface has no IPv4 or IPv6 side (yet).
pub fn configure(index: u32, v6: bool, mtu: u32) -> io::Result<()> {
    let mut row = MIB_IPINTERFACE_ROW::default();
    // SAFETY: a writable structure.
    unsafe { InitializeIpInterfaceEntry(&mut row) };
    row.Family = family(v6);
    row.InterfaceIndex = index;
    // SAFETY: a structure with its key set.
    check(unsafe { GetIpInterfaceEntry(&mut row) }).map_err(|e| {
        if e.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
            io::ErrorKind::NotFound.into()
        } else {
            e
        }
    })?;
    row.UseAutomaticMetric = false;
    row.Metric = 0;
    row.NlMtu = mtu;
    row.DadTransmits = 0;
    row.RouterDiscoveryBehavior = RouterDiscoveryDisabled;
    if !v6 {
        // What reading returns is refused when writing.
        row.SitePrefixLength = 0;
    }
    // SAFETY: the structure just read, with some fields changed.
    check(unsafe { SetIpInterfaceEntry(&mut row) })
}

/// Whether the media and this address are usable again after a Wintun
/// session change. A disconnected adapter can retain a deprecated address.
pub fn preferred(index: u32, ip: IpAddr) -> bool {
    use windows_sys::Win32::NetworkManagement::IpHelper::GetUnicastIpAddressEntry;
    let mut row = MIB_UNICASTIPADDRESS_ROW::default();
    // SAFETY: a writable structure.
    unsafe { InitializeUnicastIpAddressEntry(&mut row) };
    row.InterfaceIndex = index;
    set_address(&mut row.Address, ip);
    // SAFETY: row identifies a unicast address on the given interface.
    check(unsafe { GetUnicastIpAddressEntry(&mut row) }).is_ok()
        && row.DadState == IpDadStatePreferred
        && crate::routes::interface_metric(index, ip.is_ipv6()).is_some()
}

/// Assigns an address, usable at once, and with it the route to its subnet.
pub fn add_address(index: u32, ip: IpAddr, prefix: u8) -> io::Result<()> {
    let mut row = MIB_UNICASTIPADDRESS_ROW::default();
    // SAFETY: a writable structure.
    unsafe { InitializeUnicastIpAddressEntry(&mut row) };
    row.InterfaceIndex = index;
    set_address(&mut row.Address, ip);
    row.OnLinkPrefixLength = prefix;
    row.DadState = IpDadStatePreferred;
    // SAFETY: a complete structure.
    check(unsafe { CreateUnicastIpAddressEntry(&row) })
}

fn route(index: u32, destination: IpAddr, prefix: u8) -> MIB_IPFORWARD_ROW2 {
    let mut row = MIB_IPFORWARD_ROW2::default();
    // SAFETY: a writable structure.
    unsafe { InitializeIpForwardEntry(&mut row) };
    row.InterfaceIndex = index;
    set_address(&mut row.DestinationPrefix.Prefix, destination);
    row.DestinationPrefix.PrefixLength = prefix;
    // On the link: there is no next hop.
    row.NextHop.si_family = family(destination.is_ipv6());
    row.Metric = 0;
    row
}

/// Sends `destination` into the interface. Returns false if already present.
pub fn add_route(index: u32, destination: IpAddr, prefix: u8) -> io::Result<bool> {
    // SAFETY: a complete structure.
    match unsafe { CreateIpForwardEntry2(&route(index, destination, prefix)) } {
        ERROR_OBJECT_ALREADY_EXISTS => Ok(false),
        code => check(code).map(|()| true),
    }
}

/// Undoes [`add_route`]. One that is gone already counts.
pub fn delete_route(index: u32, destination: IpAddr, prefix: u8) -> io::Result<()> {
    // SAFETY: a complete structure.
    match unsafe { DeleteIpForwardEntry2(&route(index, destination, prefix)) } {
        ERROR_NOT_FOUND => Ok(()),
        code => check(code),
    }
}

/// Sets the DNS servers for both families; an empty list removes them. The
/// computer's name is not registered with them.
pub fn set_dns_servers(index: u32, servers: &[IpAddr]) -> io::Result<()> {
    let luid = NET_LUID_LH {
        Value: luid(index)?,
    };
    let mut guid = windows_sys::core::GUID::from_u128(0);
    // SAFETY: an identifier and a place for the result.
    check(unsafe { ConvertInterfaceLuidToGuid(&luid, &mut guid) })?;
    for v6 in [false, true] {
        let list: Vec<String> = servers
            .iter()
            .filter(|ip| ip.is_ipv6() == v6)
            .map(IpAddr::to_string)
            .collect();
        let mut list = wide(&list.join(","))?;
        let settings = DNS_INTERFACE_SETTINGS {
            Version: DNS_INTERFACE_SETTINGS_VERSION1,
            Flags: u64::from(
                DNS_SETTING_NAMESERVER
                    | DNS_SETTING_REGISTRATION_ENABLED
                    | if v6 { DNS_SETTING_IPV6 } else { 0 },
            ),
            NameServer: list.as_mut_ptr(),
            RegistrationEnabled: 0,
            ..DNS_INTERFACE_SETTINGS::default()
        };
        // SAFETY: settings of the version stated, whose string lives through
        // the call.
        check(unsafe { SetInterfaceDnsSettings(guid, &settings) })?;
    }
    Ok(())
}

/// NetBIOS over TCP/IP on a single adapter. Never creates a registry key.
#[derive(Debug)]
pub struct NetbiosOptions(windows_sys::Win32::System::Registry::HKEY);

impl Drop for NetbiosOptions {
    fn drop(&mut self) {
        // SAFETY: this value owns the open key.
        unsafe { windows_sys::Win32::System::Registry::RegCloseKey(self.0) };
    }
}

impl NetbiosOptions {
    /// Opens settings only if the requested GUID identifies this adapter.
    pub fn for_adapter(id: u128, luid: u64) -> io::Result<Self> {
        use windows_sys::Win32::NetworkManagement::IpHelper::ConvertInterfaceGuidToLuid;
        let mut current = NET_LUID_LH::default();
        // SAFETY: a GUID and a place for the result.
        check(unsafe {
            ConvertInterfaceGuidToLuid(&windows_sys::core::GUID::from_u128(id), &mut current)
        })?;
        // SAFETY: every bit pattern is a valid value.
        if unsafe { current.Value } != luid {
            return Err(io::ErrorKind::NotFound.into());
        }
        Self::open(id)
    }

    /// Opens the adapter's existing settings, addressed by its network GUID.
    pub fn open(id: u128) -> io::Result<Self> {
        use windows_sys::Win32::System::Registry::{
            HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, RegOpenKeyExW,
        };
        let mut path: Vec<u16> =
            r"SYSTEM\CurrentControlSet\Services\NetBT\Parameters\Interfaces\Tcpip_"
                .encode_utf16()
                .collect();
        let mut text = [0; 39];
        let guid = windows_sys::core::GUID::from_u128(id);
        // SAFETY: space for a GUID with braces and a terminating NUL.
        let len = unsafe {
            windows_sys::Win32::System::Com::StringFromGUID2(&guid, text.as_mut_ptr(), 39)
        };
        if len != 39 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        path.extend(text);
        let mut key = std::ptr::null_mut();
        // SAFETY: a NUL-terminated path and a place for the result.
        check(unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut key,
            )
        })?;
        Ok(Self(key))
    }

    /// The default follows DHCP. Leave explicit settings alone.
    pub fn is_default(&self) -> io::Result<bool> {
        Ok(self.read()? == 0)
    }

    fn read(&self) -> io::Result<u32> {
        use windows_sys::Win32::System::Registry::{RRF_RT_REG_DWORD, RegGetValueW};
        let mut value = 0_u32;
        let mut size = 4;
        // SAFETY: an open key, a NUL-terminated name and four writable bytes.
        check(unsafe {
            RegGetValueW(
                self.0,
                std::ptr::null(),
                windows_sys::w!("NetbiosOptions"),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&raw mut value).cast(),
                &mut size,
            )
        })?;
        Ok(value)
    }

    /// Changes the default to disabled, or restores only a disabled value.
    pub fn set_disabled(&self, disabled: bool) -> io::Result<bool> {
        use windows_sys::Win32::System::Registry::{REG_DWORD, RegSetValueExW};
        let (from, to) = if disabled { (0, 2_u32) } else { (2, 0) };
        if self.read()? != from {
            return Ok(false);
        }
        // SAFETY: an open key, a NUL-terminated name and four readable bytes.
        check(unsafe {
            RegSetValueExW(
                self.0,
                windows_sys::w!("NetbiosOptions"),
                0,
                REG_DWORD,
                to.to_le_bytes().as_ptr(),
                4,
            )
        })?;
        Ok(true)
    }
}
