//! Platforms without a TUN backend: opening always fails.
use crate::{
    Iface,
    config::TunConfig,
    error::Error,
    journal::{Change, Journal},
    monitor::DefaultRoutes,
    strict_route::StrictRouteConfig,
    system_dns::DnsMechanism,
};
use ipnet::IpNet;
use rivulet_core::{
    buf::BufPool,
    packet::{OffloadCaps, Packet, Readiness},
};
use std::net::IpAddr;
use std::{io, sync::Arc, time::Duration};

/// Never constructed.
#[derive(Debug)]
pub(crate) enum Device {}

impl Device {
    pub(crate) fn open(_: &TunConfig) -> Result<Self, Error> {
        Err(Error::Unsupported("TUN"))
    }
    pub(crate) fn hand_over(&self) -> io::Result<(crate::TunTicket, Vec<std::os::fd::OwnedFd>)> {
        match *self {}
    }
    pub(crate) fn adopt(_: &crate::TunTicket, _: Vec<std::os::fd::OwnedFd>) -> Result<Self, Error> {
        Err(Error::Unsupported("TUN"))
    }
    pub(crate) fn name(&self) -> &str {
        match *self {}
    }
    pub(crate) fn index(&self) -> u32 {
        match *self {}
    }
    pub(crate) fn headroom(&self) -> usize {
        match *self {}
    }
    pub(crate) fn mtu(&self) -> usize {
        match *self {}
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        match *self {}
    }
    pub(crate) fn queue_count(&self) -> usize {
        match *self {}
    }
}

/// Never constructed.
#[derive(Debug)]
pub(crate) struct Queue {
    device: Arc<Device>,
}

impl Queue {
    pub(crate) fn new(device: Arc<Device>, _: usize, _: BufPool) -> Self {
        Self { device }
    }
    pub(crate) fn index(&self) -> usize {
        match *self.device {}
    }
    pub(crate) fn dropped(&self) -> u64 {
        match *self.device {}
    }
    pub(crate) fn send_retry_after(&self) -> Option<Duration> {
        match *self.device {}
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        match *self.device {}
    }
    pub(crate) fn mtu(&self) -> usize {
        match *self.device {}
    }
    pub(crate) fn try_recv(&mut self, _: &mut Vec<Packet>, _: usize) -> io::Result<usize> {
        match *self.device {}
    }
    pub(crate) fn try_send(&mut self, _: &mut Vec<Packet>) -> io::Result<usize> {
        match *self.device {}
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        match *self.device {}
    }
}

/// Never constructed.
#[derive(Debug)]
pub(crate) enum RouteSocket {}

impl RouteSocket {
    pub(crate) fn open() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub(crate) fn add(&mut self, _: &Iface, _: IpNet) -> Result<(), Error> {
        match *self {}
    }
    pub(crate) fn delete(&mut self, _: &Iface, _: IpNet) -> io::Result<()> {
        match *self {}
    }
}

/// Never constructed.
pub(crate) enum RouteEvents {}

impl RouteEvents {
    pub(crate) fn open() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub(crate) fn drain(&mut self) -> io::Result<()> {
        match *self {}
    }
}

impl std::os::fd::AsFd for RouteEvents {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        match *self {}
    }
}

pub(crate) fn interface_routes(_: u32, _: bool) -> io::Result<Vec<IpNet>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "TUN routes are unavailable",
    ))
}

/// Phones do not show apps their routing table.
pub(crate) fn route_prefixes(_: &[u32]) -> io::Result<Option<Vec<IpNet>>> {
    Ok(None)
}

pub(crate) fn neighbor(_: u32, _: IpAddr) -> io::Result<Option<Vec<u8>>> {
    Ok(None)
}

pub(crate) fn wifi_name(_: u32) -> io::Result<Option<String>> {
    Ok(None)
}

pub(crate) fn link_kind(_: &str) -> crate::LinkKind {
    crate::LinkKind::Other
}

pub(crate) fn default_routes(_: &[u32]) -> io::Result<DefaultRoutes> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Never constructed.
#[derive(Debug)]
pub(crate) enum Dns {}

impl Dns {
    pub(crate) fn set(_: &Iface, _: &[IpAddr], _: &Journal) -> Result<Self, Error> {
        Err(Error::Unsupported("system DNS"))
    }
    pub(crate) fn update(&mut self, _: &[IpAddr]) -> Result<(), Error> {
        match *self {}
    }
    pub(crate) fn mechanism(&self) -> DnsMechanism {
        match *self {}
    }
    pub(crate) fn revert(&mut self) -> Result<(), Error> {
        match *self {}
    }
    pub(crate) fn adopt(
        _: &Iface,
        _: &[IpAddr],
        _: &Journal,
        _: &crate::handover::DnsHeld,
    ) -> Result<Self, Error> {
        Err(Error::Unsupported("system DNS"))
    }
    pub(crate) fn ticket(&self) -> crate::handover::DnsHeld {
        match *self {}
    }
    pub(crate) fn disarm(self) -> Option<DnsHold> {
        match self {}
    }
}

/// Never constructed.
#[derive(Debug)]
pub(crate) enum DnsHold {}

/// Never constructed.
#[derive(Debug)]
pub(crate) enum Strict {}

impl Strict {
    pub(crate) fn install(_: &Iface, _: &StrictRouteConfig, _: &Journal) -> Result<Self, Error> {
        Err(Error::Unsupported("strict_route"))
    }
    pub(crate) fn update(&mut self, _: &Iface, _: &StrictRouteConfig) -> Result<(), Error> {
        match *self {}
    }
    pub(crate) fn remove(&mut self) -> Result<(), Error> {
        match *self {}
    }
    pub(crate) fn adopt(
        _: &Iface,
        _: &crate::StrictTicket,
        _: Option<std::os::fd::OwnedFd>,
        _: &Journal,
    ) -> Result<Self, Error> {
        Err(Error::Unsupported("strict_route"))
    }
    pub(crate) fn ticket(&self) -> io::Result<(crate::StrictTicket, Option<std::os::fd::OwnedFd>)> {
        match *self {}
    }
    pub(crate) fn disarm(self) {
        match self {}
    }
}

pub(crate) fn revert(change: &Change) -> io::Result<()> {
    match change {
        Change::ResolvConf { path, original } => crate::resolv_conf::restore(path, original),
        Change::IpRule(_) => Err(io::ErrorKind::Unsupported.into()),
        Change::ScopedDefault { .. }
        | Change::SystemProxy { .. }
        | Change::MacStrict(_)
        | Change::MtuRoute { .. }
        | Change::FirewallRule { .. } => Ok(()),
    }
}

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

pub(crate) fn add_scoped_default(_: u32, _: &str, _: Option<IpAddr>, _: bool) -> io::Result<bool> {
    Ok(false)
}

pub(crate) fn delete_scoped_default(_: u32, _: bool) -> io::Result<()> {
    Ok(())
}
