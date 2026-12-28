//! The kind of an interface, from the SystemConfiguration framework.
use crate::LinkKind;
use core_foundation::{
    array::CFArray,
    base::{CFType, TCFType},
    string::CFString,
};
use system_configuration_sys::network_configuration::{
    SCNetworkInterfaceCopyAll, SCNetworkInterfaceGetBSDName, SCNetworkInterfaceGetInterfaceType,
    SCNetworkInterfaceRef, kSCNetworkInterfaceTypeEthernet, kSCNetworkInterfaceTypeIEEE80211,
    kSCNetworkInterfaceTypeWWAN,
};

/// What SystemConfiguration calls the interface named `name`; `Other` for
/// interfaces it does not list, such as another VPN's `utun`.
pub(crate) fn link_kind(name: &str) -> LinkKind {
    // SAFETY: the Copy function returns an owned array, or null.
    let all = unsafe { SCNetworkInterfaceCopyAll() };
    if all.is_null() {
        return LinkKind::Other;
    }
    // SAFETY: an owned CFArray from the Copy function.
    let all: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(all) };
    for item in all.iter() {
        let interface = item.as_CFTypeRef() as SCNetworkInterfaceRef;
        // SAFETY: the array holds SCNetworkInterface objects; the Get
        // functions return strings the interface owns, or null.
        let (bsd, kind) = unsafe {
            (
                SCNetworkInterfaceGetBSDName(interface),
                SCNetworkInterfaceGetInterfaceType(interface),
            )
        };
        if bsd.is_null() || kind.is_null() {
            continue;
        }
        // SAFETY: non-null strings owned by the interface, retained here.
        let (bsd, kind) = unsafe {
            (
                CFString::wrap_under_get_rule(bsd),
                CFString::wrap_under_get_rule(kind),
            )
        };
        if bsd != name {
            continue;
        }
        // SAFETY: framework constants, valid for the life of the process.
        let (wifi, cellular, ethernet) = unsafe {
            (
                CFString::wrap_under_get_rule(kSCNetworkInterfaceTypeIEEE80211),
                CFString::wrap_under_get_rule(kSCNetworkInterfaceTypeWWAN),
                CFString::wrap_under_get_rule(kSCNetworkInterfaceTypeEthernet),
            )
        };
        return if kind == wifi {
            LinkKind::Wifi
        } else if kind == cellular {
            LinkKind::Cellular
        } else if kind == ethernet
            || ["Bond", "VLAN", "Bridge"].contains(&kind.to_string().as_str())
        {
            LinkKind::Wired
        } else {
            LinkKind::Other
        };
    }
    LinkKind::Other
}
