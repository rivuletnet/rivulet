//! Windows backend. The TUN interface is a Wintun adapter; its routes and
//! DNS servers and the filters of `strict_route` all end with the process.
//! The system proxy, firewall rules and the adapter's NetBIOS setting can
//! outlive it and are journaled.
mod device;
pub(crate) mod owner;
pub use owner::{LeaseRequest, WindowsLease, WindowsOwner, set_windows_owner};
mod dns;
pub(crate) mod proxy;
mod route;
mod strict;
mod wintun;

pub(crate) use device::{Device, Queue};
pub(crate) use dns::{Dns, DnsHold};
pub(crate) use route::{
    RouteEvents, RouteSocket, default_routes, interface_routes, link_kind, neighbor,
    route_prefixes, wifi_name,
};
pub(crate) use strict::Strict;
pub use wintun::remove_driver;

use crate::journal::Change;
use std::{io, net::IpAddr};

pub(crate) fn revert(change: &Change) -> io::Result<()> {
    match change {
        Change::SystemProxy { services } => proxy::revert(services).map_err(io::Error::other),
        Change::WintunNetbios { interface } => device::restore_netbios(interface),
        Change::FirewallRule { name } => rivulet_windows::firewall::remove(name),
        // No other change is journaled here.
        _ => Err(io::ErrorKind::Unsupported.into()),
    }
}

/// Rivulet's sockets are bound to an interface by its index and need no
/// default route of their own (macOS).
pub(crate) fn add_scoped_default(_: u32, _: &str, _: Option<IpAddr>, _: bool) -> io::Result<bool> {
    Ok(false)
}
pub(crate) fn delete_scoped_default(_: u32, _: bool) -> io::Result<()> {
    Ok(())
}

/// Connections are not clamped through the routing table (macOS).
pub(crate) fn add_mtu_route(
    _: IpAddr,
    _: u32,
    _: &str,
    _: Option<IpAddr>,
    _: u32,
) -> io::Result<bool> {
    Ok(false)
}
pub(crate) fn delete_mtu_route(_: IpAddr, _: u32) -> io::Result<()> {
    Ok(())
}
