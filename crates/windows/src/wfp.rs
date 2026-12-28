//! Filters on outgoing connections and on ICMP errors, through the Windows
//! Filtering Platform.
//! They belong to a dynamic session: the system removes them when the
//! process ends, however it ends.
use crate::net::{check, wide};
use std::{
    fmt, io,
    net::IpAddr,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::{
    Win32::{
        Foundation::HANDLE,
        NetworkManagement::WindowsFilteringPlatform::{
            FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_BYTE_BLOB, FWP_BYTE_BLOB_TYPE,
            FWP_CONDITION_FLAG_IS_LOOPBACK, FWP_CONDITION_VALUE0, FWP_CONDITION_VALUE0_0,
            FWP_MATCH_EQUAL, FWP_MATCH_FLAGS_ALL_SET, FWP_UINT8, FWP_UINT16, FWP_UINT32,
            FWP_UINT64, FWP_V4_ADDR_AND_MASK, FWP_V4_ADDR_MASK, FWP_V6_ADDR_AND_MASK,
            FWP_V6_ADDR_MASK, FWPM_CONDITION_ALE_APP_ID, FWPM_CONDITION_FLAGS,
            FWPM_CONDITION_IP_LOCAL_INTERFACE, FWPM_CONDITION_IP_PROTOCOL,
            FWPM_CONDITION_IP_REMOTE_ADDRESS, FWPM_CONDITION_IP_REMOTE_PORT,
            FWPM_FILTER_CONDITION0, FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT, FWPM_FILTER0,
            FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6,
            FWPM_LAYER_INBOUND_ICMP_ERROR_V4, FWPM_LAYER_INBOUND_ICMP_ERROR_V6,
            FWPM_SESSION_FLAG_DYNAMIC, FWPM_SESSION0, FWPM_SUBLAYER0, FwpmEngineClose0,
            FwpmEngineOpen0, FwpmFilterAdd0, FwpmFilterDeleteById0, FwpmFreeMemory0,
            FwpmGetAppIdFromFileName0, FwpmSubLayerAdd0, FwpmTransactionAbort0,
            FwpmTransactionBegin0, FwpmTransactionCommit0,
        },
        System::Rpc::{RPC_C_AUTHN_DEFAULT, UuidCreate},
    },
    core::GUID,
};

/// What a rule looks at.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Match {
    /// The program that connects.
    Program(PathBuf),
    /// A connection that stays in this computer.
    Loopback,
    /// The interface it leaves through, by its locally unique identifier.
    Interface(u64),
    /// The protocol: 6 for TCP, 17 for UDP.
    Protocol(u8),
    /// The port it goes to.
    RemotePort(u16),
    /// The network it goes to.
    Remote(IpAddr, u8),
}

/// Allows or blocks the connections that match everything in `of`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rule {
    /// Whether they are allowed.
    pub allow: bool,
    /// For IPv6 connections rather than IPv4.
    pub v6: bool,
    /// The conditions; none match every connection.
    pub of: Vec<Match>,
}

/// Rules in force until dropped.
pub struct Filters {
    engine: HANDLE,
    layer: GUID,
    name: Vec<u16>,
    installed: Vec<u64>,
}
// SAFETY: the engine's handle may be used from any thread, one at a time.
unsafe impl Send for Filters {}
// SAFETY: nothing uses the handle through a shared reference.
unsafe impl Sync for Filters {}

impl fmt::Debug for Filters {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Filters")
            .field("installed", &self.installed.len())
            .finish_non_exhaustive()
    }
}

/// A program's identifier, freed when dropped.
struct ProgramId(*mut FWP_BYTE_BLOB);
impl ProgramId {
    fn of(path: &Path) -> io::Result<Self> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut id = ptr::null_mut();
        // SAFETY: a NUL-terminated path and a place for the result.
        check(unsafe { FwpmGetAppIdFromFileName0(name.as_ptr(), &mut id) })?;
        Ok(Self(id))
    }
}
impl Drop for ProgramId {
    fn drop(&mut self) {
        // SAFETY: allocated by the call above, freed once.
        unsafe { FwpmFreeMemory0((&raw mut self.0).cast()) };
    }
}

/// What the conditions of one filter point at. Boxed: adding one must not
/// move the others.
#[derive(Default)]
#[allow(clippy::vec_box, reason = "conditions hold their addresses")]
struct Values {
    programs: Vec<ProgramId>,
    interfaces: Vec<Box<u64>>,
    v4: Vec<Box<FWP_V4_ADDR_AND_MASK>>,
    v6: Vec<Box<FWP_V6_ADDR_AND_MASK>>,
}

impl Values {
    fn condition(&mut self, of: &Match) -> io::Result<FWPM_FILTER_CONDITION0> {
        let (field, kind, value) = match of {
            Match::Program(path) => {
                let id = ProgramId::of(path)?;
                let blob = id.0;
                self.programs.push(id);
                (
                    FWPM_CONDITION_ALE_APP_ID,
                    FWP_BYTE_BLOB_TYPE,
                    FWP_CONDITION_VALUE0_0 { byteBlob: blob },
                )
            }
            Match::Loopback => (
                FWPM_CONDITION_FLAGS,
                FWP_UINT32,
                FWP_CONDITION_VALUE0_0 {
                    uint32: FWP_CONDITION_FLAG_IS_LOOPBACK,
                },
            ),
            Match::Interface(luid) => {
                let mut luid = Box::new(*luid);
                let value = &raw mut *luid;
                self.interfaces.push(luid);
                (
                    FWPM_CONDITION_IP_LOCAL_INTERFACE,
                    FWP_UINT64,
                    FWP_CONDITION_VALUE0_0 { uint64: value },
                )
            }
            Match::Protocol(protocol) => (
                FWPM_CONDITION_IP_PROTOCOL,
                FWP_UINT8,
                FWP_CONDITION_VALUE0_0 { uint8: *protocol },
            ),
            Match::RemotePort(port) => (
                FWPM_CONDITION_IP_REMOTE_PORT,
                FWP_UINT16,
                FWP_CONDITION_VALUE0_0 { uint16: *port },
            ),
            Match::Remote(IpAddr::V4(ip), prefix) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(*prefix)).unwrap_or(0);
                let mut network = Box::new(FWP_V4_ADDR_AND_MASK {
                    addr: u32::from(*ip),
                    mask,
                });
                let value = &raw mut *network;
                self.v4.push(network);
                (
                    FWPM_CONDITION_IP_REMOTE_ADDRESS,
                    FWP_V4_ADDR_MASK,
                    FWP_CONDITION_VALUE0_0 { v4AddrMask: value },
                )
            }
            Match::Remote(IpAddr::V6(ip), prefix) => {
                let mut network = Box::new(FWP_V6_ADDR_AND_MASK {
                    addr: ip.octets(),
                    prefixLength: *prefix,
                });
                let value = &raw mut *network;
                self.v6.push(network);
                (
                    FWPM_CONDITION_IP_REMOTE_ADDRESS,
                    FWP_V6_ADDR_MASK,
                    FWP_CONDITION_VALUE0_0 { v6AddrMask: value },
                )
            }
        };
        Ok(FWPM_FILTER_CONDITION0 {
            fieldKey: field,
            matchType: if *of == Match::Loopback {
                FWP_MATCH_FLAGS_ALL_SET
            } else {
                FWP_MATCH_EQUAL
            },
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: kind,
                Anonymous: value,
            },
        })
    }
}

impl Filters {
    /// Opens a session called `name`, with no rules yet. Needs elevation.
    pub fn new(name: &str) -> io::Result<Self> {
        let mut name = wide(name)?;
        let mut session = FWPM_SESSION0 {
            flags: FWPM_SESSION_FLAG_DYNAMIC,
            // Another program may be changing its filters.
            txnWaitTimeoutInMSec: 10_000,
            ..FWPM_SESSION0::default()
        };
        session.displayData.name = name.as_mut_ptr();
        let mut engine = ptr::null_mut();
        // SAFETY: a session with a NUL-terminated name and a place for the
        // handle; no server and no identity mean this computer and user.
        check(unsafe {
            FwpmEngineOpen0(
                ptr::null(),
                RPC_C_AUTHN_DEFAULT as u32,
                ptr::null(),
                &session,
                &mut engine,
            )
        })?;
        let mut filters = Self {
            engine,
            layer: GUID::from_u128(0),
            name,
            installed: Vec::new(),
        };
        // SAFETY: a place for the result.
        unsafe { UuidCreate(&mut filters.layer) };
        let mut layer = FWPM_SUBLAYER0 {
            subLayerKey: filters.layer,
            weight: u16::MAX,
            ..FWPM_SUBLAYER0::default()
        };
        layer.displayData.name = filters.name.as_mut_ptr();
        // SAFETY: an open engine and a complete structure.
        check(unsafe { FwpmSubLayerAdd0(engine, &layer, ptr::null_mut()) })?;
        Ok(filters)
    }

    /// Replaces the rules in one step. The first that matches a connection
    /// decides about it; connections already open are checked again.
    pub fn set(&mut self, rules: &[Rule]) -> io::Result<()> {
        // SAFETY: an open engine.
        check(unsafe { FwpmTransactionBegin0(self.engine, 0) })?;
        let replaced = self.replace(rules).and_then(|installed| {
            // SAFETY: an open engine in a transaction.
            check(unsafe { FwpmTransactionCommit0(self.engine) })?;
            Ok(installed)
        });
        match replaced {
            Ok(installed) => {
                self.installed = installed;
                Ok(())
            }
            Err(e) => {
                // SAFETY: as above; the rules before stay.
                unsafe { FwpmTransactionAbort0(self.engine) };
                Err(e)
            }
        }
    }

    /// Lets ICMP errors from `interface` reach the programs they are for,
    /// until dropped. The Windows firewall keeps all but "packet too big" to
    /// itself on IPv4, so that a program refused by an address would wait for
    /// an answer until it gives up.
    pub fn allow_icmp_errors(&mut self, interface: u64) -> io::Result<()> {
        for layer in [
            FWPM_LAYER_INBOUND_ICMP_ERROR_V4,
            FWPM_LAYER_INBOUND_ICMP_ERROR_V6,
        ] {
            // Without this flag, the firewall's own block would still count.
            let flags = FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT;
            self.add(layer, flags, true, &[Match::Interface(interface)], 1)?;
        }
        Ok(())
    }

    fn replace(&mut self, rules: &[Rule]) -> io::Result<Vec<u64>> {
        for id in &self.installed {
            // SAFETY: an open engine and a filter this value added.
            check(unsafe { FwpmFilterDeleteById0(self.engine, *id) })?;
        }
        let mut installed = Vec::new();
        for (i, rule) in rules.iter().enumerate() {
            let layer = if rule.v6 {
                FWPM_LAYER_ALE_AUTH_CONNECT_V6
            } else {
                FWPM_LAYER_ALE_AUTH_CONNECT_V4
            };
            let weight = (rules.len() - i) as u64;
            installed.push(self.add(layer, 0, rule.allow, &rule.of, weight)?);
        }
        Ok(installed)
    }

    fn add(
        &mut self,
        layer: GUID,
        flags: u32,
        allow: bool,
        of: &[Match],
        mut weight: u64,
    ) -> io::Result<u64> {
        let mut values = Values::default();
        let mut conditions = Vec::new();
        for of in of {
            conditions.push(values.condition(of)?);
        }
        let mut filter = FWPM_FILTER0 {
            flags,
            layerKey: layer,
            subLayerKey: self.layer,
            numFilterConditions: conditions.len() as u32,
            filterCondition: conditions.as_mut_ptr(),
            ..FWPM_FILTER0::default()
        };
        filter.displayData.name = self.name.as_mut_ptr();
        filter.weight.r#type = FWP_UINT64;
        filter.weight.Anonymous.uint64 = &mut weight;
        filter.action.r#type = if allow {
            FWP_ACTION_PERMIT
        } else {
            FWP_ACTION_BLOCK
        };
        let mut id = 0;
        // SAFETY: an open engine and a complete filter; everything it points
        // at lives until the call returns.
        check(unsafe { FwpmFilterAdd0(self.engine, &filter, ptr::null_mut(), &mut id) })?;
        drop(values);
        Ok(id)
    }
}
impl Drop for Filters {
    fn drop(&mut self) {
        // SAFETY: an open engine, closed once. Its filters go with it.
        unsafe { FwpmEngineClose0(self.engine) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    /// Elevated, as on the test machine: blocks this program's connections
    /// to one local port, and nothing else.
    #[test]
    fn rules_apply_in_order_and_end_with_the_session() {
        if !crate::user::is_elevated() {
            return;
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut filters = Filters::new("Rivulet test").unwrap();
        let program = Match::Program(std::env::current_exe().unwrap());
        let block = Rule {
            allow: false,
            v6: false,
            of: vec![
                program.clone(),
                Match::Protocol(6),
                Match::RemotePort(address.port()),
                Match::Remote("127.0.0.0".parse().unwrap(), 8),
            ],
        };
        filters.set(std::slice::from_ref(&block)).unwrap();
        assert!(TcpStream::connect(address).is_err());
        let allow = Rule {
            allow: true,
            v6: false,
            of: vec![program, Match::Loopback],
        };
        filters.set(&[allow.clone(), block.clone()]).unwrap();
        TcpStream::connect(address).unwrap();
        filters.set(&[block, allow]).unwrap();
        assert!(TcpStream::connect(address).is_err());
        drop(filters);
        TcpStream::connect(address).unwrap();
    }
}
