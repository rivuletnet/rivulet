//! System DNS on macOS: a temporary SCDynamicStore key, through direct
//! CoreFoundation and SystemConfiguration calls.
//!
//! `SCDynamicStoreAddTemporaryValue` creates a *session* key: configd removes
//! it when the session's connection closes, which happens when the process
//! exits however it exits. Later `SCDynamicStoreSetValue` calls from the same
//! session keep it a session key. The key
//! `State:/Network/Service/<UUID>/DNS` with an empty supplemental match
//! domain makes configd publish its servers as the first, default resolver.
//!
//! An upgrade cannot pass the session on, and another session cannot take
//! the key over: adding it again fails with "key already defined", and a
//! plain `SCDynamicStoreSetValue` from another session overwrites it but
//! turns it into an ordinary key that outlives both processes (tried on
//! macOS 27). So there are two service IDs: the new process adds its key
//! under the one the old process does not use, configd lists two default
//! resolvers with the same servers while both run, and the old key goes
//! when the old process lets go of it.
mod wake;
use super::dynamic_store::{dictionary, primary_services};
use crate::{Iface, error::Error, interface_index, journal::Journal, system_dns::DnsMechanism};
use core_foundation::{
    array::CFArray,
    base::{CFType, TCFType},
    string::CFString,
};
use std::{
    ffi::{CStr, c_char, c_void},
    fmt, io,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    process::{Command, Stdio},
    ptr,
};

pub(crate) fn system_dns_servers(own: &[IpAddr]) -> Result<Vec<SocketAddr>, Error> {
    let servers = read_servers("State:/Network/Global/DNS", own, None)?;
    if !servers.is_empty() {
        return Ok(servers);
    }
    // configd publishes the effective global resolver to both this key and
    // resolv.conf. A supplemental default resolver can shadow the network's
    // addresses in both, but leaves the primary services' DNS keys intact.
    for (id, interface) in primary_services("read the primary network services for DNS")? {
        // An explicit per-service setting takes precedence over DHCP.
        for domain in ["Setup", "State"] {
            let key = format!("{domain}:/Network/Service/{id}/DNS");
            let servers = read_servers(&key, own, interface.as_deref())?;
            if !servers.is_empty() {
                return Ok(servers);
            }
        }
    }
    Ok(Vec::new())
}

fn read_servers(
    key: &str,
    own: &[IpAddr],
    interface: Option<&str>,
) -> Result<Vec<SocketAddr>, Error> {
    let Some(config) = dictionary(key, "read the system DNS servers")? else {
        return Ok(Vec::new());
    };
    let Some(addresses) = config
        .find(CFString::new("ServerAddresses"))
        .and_then(|value| value.downcast::<CFArray>())
    else {
        return Ok(Vec::new());
    };
    Ok(addresses
        .iter()
        .filter_map(|item| {
            // SAFETY: the array owns this CF object for the length of the borrow.
            let value = unsafe { CFType::wrap_under_get_rule(*item) };
            let address = value.downcast_into::<CFString>()?.to_string();
            let (ip, zone) = address
                .split_once('%')
                .map_or((address.as_str(), None), |(ip, zone)| (ip, Some(zone)));
            let ip = ip.parse::<IpAddr>().ok()?;
            if own.contains(&ip) || ip.is_unspecified() || ip.is_multicast() {
                return None;
            }
            if let IpAddr::V6(ip) = ip {
                let zone = zone.or_else(|| {
                    if ip.is_unicast_link_local() {
                        interface
                    } else {
                        None
                    }
                });
                let scope = match zone {
                    Some(zone) => zone.parse().ok().or_else(|| interface_index(zone))?,
                    None => 0,
                };
                return Some(SocketAddrV6::new(ip, 53, 0, scope).into());
            }
            Some(SocketAddr::new(ip, 53))
        })
        .collect())
}

/// Rivulet's network service IDs. Fixed, so a second instance finds the key
/// taken instead of adding a second default resolver. A start uses the
/// first; an upgrade switches to the one the old process does not use.
const SERVICE_IDS: [&str; 2] = [
    "82EBE82F-74D3-4074-B5D2-728A635F0475",
    "82EBE82F-74D3-4074-B5D2-728A635F0476",
];

type CFTypeRef = *const c_void;
type CFIndex = isize;
type Boolean = u8;

/// An opaque CoreFoundation callbacks structure, only ever used by address.
#[repr(C)]
struct Callbacks {
    _opaque: [u8; 0],
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_SC_STATUS_ACCESS_ERROR: i32 = 1003;
const K_SC_STATUS_KEY_EXISTS: i32 = 1005;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: Callbacks;
    static kCFTypeDictionaryKeyCallBacks: Callbacks;
    static kCFTypeDictionaryValueCallBacks: Callbacks;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        external: Boolean,
    ) -> CFTypeRef;
    fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        callbacks: *const Callbacks,
    ) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const Callbacks,
        value_callbacks: *const Callbacks,
    ) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "SystemConfiguration", kind = "framework")]
unsafe extern "C" {
    fn SCDynamicStoreCreate(
        alloc: CFTypeRef,
        name: CFTypeRef,
        callout: *const c_void,
        context: *mut c_void,
    ) -> CFTypeRef;
    fn SCDynamicStoreAddTemporaryValue(
        store: CFTypeRef,
        key: CFTypeRef,
        value: CFTypeRef,
    ) -> Boolean;
    fn SCDynamicStoreSetValue(store: CFTypeRef, key: CFTypeRef, value: CFTypeRef) -> Boolean;
    fn SCError() -> i32;
    fn SCErrorString(status: i32) -> *const c_char;
}

/// An owned CoreFoundation object, released on drop.
struct Cf(CFTypeRef);

impl Cf {
    fn new(obj: CFTypeRef, what: &'static str) -> Result<Self, Error> {
        if obj.is_null() {
            Err(Error::Io {
                operation: what,
                source: io::Error::other("CoreFoundation returned NULL"),
            })
        } else {
            Ok(Self(obj))
        }
    }

    fn string(s: &str) -> Result<Self, Error> {
        // SAFETY: the bytes are valid UTF-8 for the length given and are
        // copied (not external).
        let obj = unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                s.as_ptr(),
                s.len() as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        };
        Self::new(obj, "create a CFString")
    }

    fn array(items: &[Cf]) -> Result<Self, Error> {
        let values: Vec<CFTypeRef> = items.iter().map(|c| c.0).collect();
        // SAFETY: `values` holds `values.len()` valid CF objects, which the
        // array retains through the standard type callbacks.
        let obj = unsafe {
            CFArrayCreate(
                ptr::null(),
                values.as_ptr(),
                values.len() as CFIndex,
                &raw const kCFTypeArrayCallBacks,
            )
        };
        Self::new(obj, "create a CFArray")
    }

    fn dictionary(entries: &[(Cf, Cf)]) -> Result<Self, Error> {
        let keys: Vec<CFTypeRef> = entries.iter().map(|(k, _)| k.0).collect();
        let values: Vec<CFTypeRef> = entries.iter().map(|(_, v)| v.0).collect();
        // SAFETY: `keys` and `values` each hold `entries.len()` valid CF
        // objects, retained through the standard type callbacks.
        let obj = unsafe {
            CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                entries.len() as CFIndex,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        };
        Self::new(obj, "create a CFDictionary")
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a non-null object this value owns one
        // reference to.
        unsafe { CFRelease(self.0) };
    }
}

/// The DNS setting held by a dynamic store session.
pub(crate) struct Dns {
    session: Session,
}

/// A dynamic store session and the key it set. Dropping it removes the
/// key (and closing the session would anyway).
struct Session {
    store: Option<Cf>,
    key: Cf,
    slot: u8,
    expected: Cf,
}

// SAFETY: the store and key are only used through `&mut self`, so never from
// two threads at once, and CoreFoundation reference counting is thread-safe.
// A store without a run loop source makes plain synchronous calls to configd.
unsafe impl Send for Session {}

impl fmt::Debug for Dns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dns")
            .field("key", &key_name(self.session.slot))
            .field("active", &self.session.store.is_some())
            .finish()
    }
}

/// A disarmed setting: the old process's session, kept until dropped.
pub(crate) struct DnsHold {
    #[allow(dead_code)] // Held for its drop.
    session: Session,
}

impl fmt::Debug for DnsHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DnsHold")
            .field("key", &key_name(self.session.slot))
            .finish()
    }
}

fn key_name(slot: u8) -> String {
    format!(
        "State:/Network/Service/{}/DNS",
        SERVICE_IDS[usize::from(slot) % SERVICE_IDS.len()]
    )
}

fn dns_value(servers: &[IpAddr]) -> Result<Cf, Error> {
    let addresses = servers
        .iter()
        .map(|a| Cf::string(&a.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    Cf::dictionary(&[
        (Cf::string("ServerAddresses")?, Cf::array(&addresses)?),
        // An empty match domain: the default resolver.
        (
            Cf::string("SupplementalMatchDomains")?,
            Cf::array(&[Cf::string("")?])?,
        ),
    ])
}

/// The error of the last SystemConfiguration call.
fn sc_error(operation: &'static str, slot: u8) -> Error {
    // SAFETY: plain call returning the thread's last status.
    let status = unsafe { SCError() };
    // SAFETY: `SCErrorString` returns a static NUL-terminated string.
    let text = unsafe {
        let s = SCErrorString(status);
        if s.is_null() {
            format!("status {status}")
        } else {
            CStr::from_ptr(s).to_string_lossy().into_owned()
        }
    };
    match status {
        K_SC_STATUS_KEY_EXISTS => Error::Conflict(format!(
            "{} is already set by another process (another Rivulet instance?)",
            key_name(slot)
        )),
        K_SC_STATUS_ACCESS_ERROR => Error::sys(
            operation,
            io::Error::new(io::ErrorKind::PermissionDenied, text),
        ),
        _ => Error::Io {
            operation,
            source: io::Error::other(format!("{text} ({status})")),
        },
    }
}

impl Session {
    /// Adds the session key under service ID `slot`.
    fn open(servers: &[IpAddr], slot: u8) -> Result<Self, Error> {
        let name = Cf::string("rivulet")?;
        // SAFETY: `name` is a valid CFString; no callout or context.
        let store =
            unsafe { SCDynamicStoreCreate(ptr::null(), name.0, ptr::null(), ptr::null_mut()) };
        if store.is_null() {
            return Err(sc_error("open the dynamic store", slot));
        }
        let store = Cf(store);
        let key = Cf::string(&key_name(slot))?;
        let value = dns_value(servers)?;
        // SAFETY: all three are valid CF objects.
        if unsafe { SCDynamicStoreAddTemporaryValue(store.0, key.0, value.0) } == 0 {
            return Err(sc_error("set the system DNS", slot));
        }
        Ok(Self {
            store: Some(store),
            key,
            slot,
            expected: value,
        })
    }

    fn owns_value(&self) -> Result<Option<bool>, Error> {
        let actual = dictionary(&key_name(self.slot), "verify the DNS service key")?;
        // SAFETY: expected is the retained dictionary this session published.
        let expected = unsafe { CFType::wrap_under_get_rule(self.expected.0) };
        Ok(actual.map(|value| value.as_CFType() == expected))
    }

    fn revert(&mut self) {
        // Closing the session deletes only its temporary key. Explicitly
        // removing by name would also delete a third party's replacement.
        if self.store.take().is_some() {
            flush_cache();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.revert();
    }
}

impl Dns {
    pub(crate) fn set(
        _iface: &Iface,
        servers: &[IpAddr],
        _journal: &Journal,
    ) -> Result<Self, Error> {
        let session = Session::open(servers, 0)?;
        flush_cache();
        Ok(Self { session })
    }

    /// Adds a key under the service ID the old process does not use. The
    /// servers are the same, so the system cache stays valid.
    pub(crate) fn adopt(
        _iface: &Iface,
        servers: &[IpAddr],
        _journal: &Journal,
        held: &crate::handover::DnsHeld,
    ) -> Result<Self, Error> {
        let crate::handover::DnsHeld::SessionKey { slot } = held else {
            return Err(Error::InvalidConfig(format!(
                "cannot take over the system DNS setting {held:?} on macOS"
            )));
        };
        let session = Session::open(servers, (slot + 1) % SERVICE_IDS.len() as u8)?;
        Ok(Self { session })
    }

    pub(crate) fn ticket(&self) -> crate::handover::DnsHeld {
        crate::handover::DnsHeld::SessionKey {
            slot: self.session.slot,
        }
    }

    pub(crate) fn disarm(self) -> Option<DnsHold> {
        Some(DnsHold {
            session: self.session,
        })
    }

    pub(crate) fn update(&mut self, servers: &[IpAddr]) -> Result<(), Error> {
        let Some(store) = &self.session.store else {
            return Err(Error::InvalidConfig(
                "system DNS was already reverted".into(),
            ));
        };
        if self.session.owns_value()? != Some(true) {
            return Err(Error::Conflict(
                "system DNS key is missing or belongs to another publisher".into(),
            ));
        }
        let value = dns_value(servers)?;
        // SAFETY: all three are valid CF objects.
        if unsafe { SCDynamicStoreSetValue(store.0, self.session.key.0, value.0) } == 0 {
            return Err(sc_error("update the system DNS", self.session.slot));
        }
        self.session.expected = value;
        flush_cache();
        Ok(())
    }

    pub(crate) fn mechanism(&self) -> DnsMechanism {
        DnsMechanism::DynamicStoreSessionKey
    }

    pub(crate) fn revert(&mut self) -> Result<(), Error> {
        self.session.revert();
        Ok(())
    }
}

/// Clears the system resolver caches. Best effort: a stale cache entry
/// expires by itself.
fn flush_cache() {
    for (program, args) in [
        ("/usr/bin/dscacheutil", &["-flushcache"][..]),
        ("/usr/bin/killall", &["-HUP", "mDNSResponder"][..]),
    ] {
        let _ = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}
