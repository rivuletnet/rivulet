//! Platform TUN device I/O and the only place allowed to change system routing, DNS or firewall state.
//!
//! The crate has two parts. The device ([`Tun`]) creates a TUN interface,
//! assigns its addresses and MTU, brings it up, and moves IP packets in
//! batches through [`PacketQueue`]. The system operations bring traffic into
//! it and keep the system recoverable however the process exits:
//!
//! - [`AutoRoute`]: routes for a [`RouteSet`] through the interface;
//! - [`DefaultRouteMonitor`] and [`default_routes`]: the real default
//!   interface, for binding Rivulet's own sockets, and [`EgressRoutes`]:
//!   the scoped default routes macOS needs for that binding;
//! - [`SystemDns`]: the system resolver pointed into the TUN subnet;
//! - [`StrictRoute`]: blocks for traffic that would bypass the interface
//!   (Linux and macOS);
//! - [`link_kind`], [`interface_subnets`] and [`neighbor`]: read-only facts
//!   that tell one network from another;
//! - [`Journal`] and [`cleanup`]: the change journal for the few changes that
//!   do not undo themselves when the process dies.
//!
//! Wherever possible the changes are of a kind the system undoes by itself
//! when the process exits, including on `kill -9`: routes through the TUN
//! interface disappear with it, the macOS DNS setting is a configd session
//! key, and the Linux nftables table is owned by its netlink socket. Only
//! Linux policy routing rules, a rewritten `/etc/resolv.conf`, and macOS
//! scoped default routes and strict routing settings go through the journal.
//!
//! - **Linux**: `/dev/net/tun` with `IFF_TUN | IFF_NO_PI`, optionally
//!   `IFF_VNET_HDR` (checksum offload and TCP/UDP segmentation offload
//!   negotiated with `TUNSETOFFLOAD`) and `IFF_MULTI_QUEUE` (one descriptor per
//!   queue). Addresses, MTU and link state are set over rtnetlink.
//! - **macOS**: a `utun` interface on a `PF_SYSTEM` control socket, read and
//!   written with `recvmsg_x`/`sendmsg_x` or one packet at a time.
//!   It has no offload. Addresses, MTU and link state are set with `ioctl`.
//! - **Inside a platform's VPN service**: the platform opens the interface
//!   and hands it over as a descriptor (Android's bare TUN or Apple's
//!   utun), or moves its packets with calls (iOS's `NEPacketTunnelFlow`).
//!
//! The interface exists while any handle to it is alive: the [`Tun`] (and its
//! clones) and every [`TunQueue`] keep the descriptors open. When the last one
//! is dropped the kernel removes the interface. Nothing persistent is ever
//! created, so a crashed process leaves no interface behind.
//!
//! A [`Tun`] is shared by cloning (it is an [`Arc`] internally). To hand the
//! interface to a new network stack without closing it, the new stack takes
//! fresh queue handles with [`Tun::queues`] while the old stack drops its own.
//!
//! Creating a device needs root (`CAP_NET_ADMIN` on Linux); without it,
//! [`Tun::open`] fails with [`Error::PermissionDenied`].
#![allow(unsafe_code)] // FFI and raw system calls; every block carries a SAFETY comment.
#![deny(missing_docs)]

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple_utun;
mod auto_route;
mod block;
mod config;
mod device;
mod egress_routes;
mod error;
#[cfg(unix)]
mod fd;
mod firewall;
#[cfg(unix)]
mod flow;
mod handover;
#[cfg_attr(unix, path = "interfaces/unix.rs")]
#[cfg_attr(windows, path = "interfaces/windows.rs")]
mod interfaces;
mod journal;
mod link;
mod monitor;
mod mtu_routes;
mod occupied;
#[cfg(unix)]
mod resolv_conf;
#[cfg(any(windows, test))]
#[path = "windows/route_batch.rs"]
mod route_batch;
mod route_set;
mod strict_route;
mod system_dns;
mod system_proxy;
#[cfg(any(target_os = "macos", target_os = "ios", test))]
mod utun_header;
#[cfg(any(target_os = "linux", test))]
mod vnet;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod sys;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod sys;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "unsupported.rs"]
mod sys;

pub use auto_route::{AutoRoute, present_routes};
pub use block::{Block, BlockRules};
pub use config::TunConfig;
pub use egress_routes::EgressRoutes;
pub use error::Error;
pub use firewall::OpenPort;
#[cfg(unix)]
pub use flow::{FLOW_CAPACITY, PacketFeeder, PacketFlow, PacketWriter, packet_flow};
pub use handover::{DnsHold, DnsTicket, EgressTicket, RoutesTicket, StrictTicket, TunTicket};
pub use journal::{CleanupFailure, CleanupReport, Journal, cleanup};
pub use link::{LinkKind, interface_subnets, link_kind, neighbor, wifi_name};
pub use monitor::{DefaultInterface, DefaultRouteMonitor, DefaultRoutes, default_routes};
pub use mtu_routes::MtuRoutes;
pub use occupied::{occupied_prefixes, occupied_subnets};
pub use route_set::{Families, RouteDiff, RouteSet};
pub use strict_route::{StrictRoute, StrictRouteConfig};
#[cfg(target_os = "linux")]
pub use sys::resolved_manages_dns;
#[cfg(windows)]
pub use sys::{
    LeaseRequest, WindowsLease, WindowsOwner,
    proxy::{PROXY_HELPER, serve as serve_proxy_helper},
    remove_driver, set_windows_owner,
};
pub use system_dns::{DnsMechanism, SystemDns};
#[cfg(target_os = "macos")]
pub use system_dns::{DnsNotifications, system_dns_servers};
#[cfg(target_os = "macos")]
pub use system_proxy::watch_system_proxy;
pub use system_proxy::{
    ProxyEndpoint, ProxyService, ProxyStatus, ProxyTarget, SYSTEM_PROXY, follow_proxy_service,
    follow_proxy_target, follow_proxy_user, proxy_user, switch_system_proxy, system_proxy_status,
};

use device::Device;
use rivulet_core::{
    buf::BufPool,
    packet::{OffloadCaps, Packet, PacketQueue, Readiness},
};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

/// An open TUN interface.
///
/// Cloning is cheap and shares the same interface. The interface is removed
/// when the last clone and the last [`TunQueue`] taken from it are dropped.
#[derive(Clone, Debug)]
pub struct Tun {
    device: Device,
}

impl Tun {
    /// Creates and configures a TUN interface: assigns the configured
    /// addresses and MTU and brings the link up.
    ///
    /// Requires root (`CAP_NET_ADMIN` on Linux). Fails with
    /// [`Error::AlreadyExists`] when a named interface is already present,
    /// rather than attaching to it.
    pub fn open(config: &TunConfig) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            device: Device::System(Arc::new(sys::Device::open(config)?)),
        })
    }

    /// Like [`Self::open`], but can also turn off NetBIOS registration on
    /// the new Windows adapter, recording the setting for crash recovery.
    #[cfg(windows)]
    pub fn open_with_journal(config: &TunConfig, journal: &Journal) -> Result<Self, Error> {
        config.validate()?;
        Ok(Self {
            device: Device::System(Arc::new(sys::Device::open_recorded(config, Some(journal))?)),
        })
    }

    /// Whether the platform opened the interface.
    pub fn is_platform(&self) -> bool {
        !matches!(self.device, Device::System(_))
    }

    /// Interface name assigned by the kernel, for example `tun0` or `utun5`.
    pub fn name(&self) -> &str {
        self.device.name()
    }

    /// Interface index.
    pub fn index(&self) -> u32 {
        self.device.index()
    }

    /// Device MTU in bytes.
    pub fn mtu(&self) -> usize {
        self.device.mtu()
    }

    /// Offload capabilities negotiated when the device was opened; every
    /// queue reports the same.
    pub fn offload(&self) -> OffloadCaps {
        self.device.offload()
    }

    /// Bytes of headroom received packets keep ([`TunConfig::headroom`]).
    pub fn headroom(&self) -> usize {
        self.device.headroom()
    }

    /// Number of queues (descriptors) the device was opened with.
    pub fn queue_count(&self) -> usize {
        self.device.queue_count()
    }

    /// Describes the interface for another process to adopt
    /// ([`Tun::adopt`]), with duplicates of its queue descriptors in queue
    /// order. The interface stays while either process keeps one open.
    /// An interface the platform opened cannot be handed over.
    pub fn hand_over(&self) -> io::Result<(TunTicket, Vec<rivulet_core::fd::OwnedFd>)> {
        match &self.device {
            Device::System(d) => d.hand_over(),
            #[cfg(unix)]
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the platform's TUN interface cannot be handed over",
            )),
        }
    }

    /// Takes over an interface another process opened, from its
    /// [`Tun::hand_over`]. Checks that the descriptors are that interface;
    /// changes nothing.
    pub fn adopt(ticket: &TunTicket, fds: Vec<rivulet_core::fd::OwnedFd>) -> Result<Self, Error> {
        Ok(Self {
            device: Device::System(Arc::new(sys::Device::adopt(ticket, fds)?)),
        })
    }

    /// Returns a handle on queue `index`, or `None` if it does not exist.
    ///
    /// Received packets are allocated from `pool` with the headroom from
    /// [`TunConfig::headroom`]. Handles are not exclusive: taking a second
    /// handle on the same queue shares its descriptor, which is how a new stack
    /// takes over the device during a reload. Only one handle per queue should
    /// read at a time, since each packet is delivered to whichever reads first.
    pub fn queue(&self, index: usize, pool: &BufPool) -> Option<TunQueue> {
        if index >= self.queue_count() {
            return None;
        }
        self.device
            .queue(index, pool.clone())
            .map(|inner| TunQueue { inner })
    }

    /// Returns one handle per queue, in queue order. See [`Tun::queue`].
    pub fn queues(&self, pool: &BufPool) -> Vec<TunQueue> {
        (0..self.queue_count())
            .filter_map(|index| self.queue(index, pool))
            .collect()
    }
}

static UTUN_BATCH_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// Number of Apple utun interfaces that switched from batch I/O since startup.
pub fn utun_batch_fallbacks() -> u64 {
    UTUN_BATCH_FALLBACKS.load(Ordering::Relaxed)
}

/// One queue of a [`Tun`] device, implementing [`PacketQueue`].
///
/// A queue keeps the interface alive. Received packets start at the IP header
/// and keep at least [`TunConfig::headroom`] bytes of headroom.
///
/// Sending a packet whose [`Offload`](rivulet_core::packet::Offload) asks for
/// something the queue's [`OffloadCaps`] does not advertise, or whose metadata
/// is inconsistent with its bytes (for example segmentation without a
/// checksum offload), drops it as malformed.
#[derive(Debug)]
pub struct TunQueue {
    inner: device::Queue,
}

impl TunQueue {
    /// Index of this queue in its device.
    pub fn index(&self) -> usize {
        self.inner.index()
    }

    /// Packets dropped by this handle so far: received frames the device
    /// delivered malformed, and sent packets rejected as malformed.
    pub fn dropped(&self) -> u64 {
        self.inner.dropped()
    }
}

impl PacketQueue for TunQueue {
    fn offload(&self) -> OffloadCaps {
        self.inner.offload()
    }

    fn mtu(&self) -> usize {
        self.inner.mtu()
    }

    fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        self.inner.try_recv(out, max)
    }

    fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        self.inner.try_send(packets)
    }

    fn readiness(&self) -> Readiness<'_> {
        self.inner.readiness()
    }

    /// macOS paces writes (see the crate documentation of the `utun`
    /// backend), and Windows does not tell when a full ring drains; on
    /// Linux this is always `None`.
    fn send_retry_after(&self) -> Option<Duration> {
        self.inner.send_retry_after()
    }
}

/// The interface a system operation acts on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Iface {
    pub(crate) index: u32,
    pub(crate) name: String,
}

impl Iface {
    pub(crate) fn of(tun: &Tun) -> Self {
        Self {
            index: tun.index(),
            name: tun.name().to_owned(),
        }
    }
}

/// Index of the interface named `name`, if there is one.
pub fn interface_index(name: &str) -> Option<u32> {
    interfaces::index_of(name)
}

/// Name of the interface with `index`, if there is one.
pub fn interface_name(index: u32) -> Option<String> {
    interfaces::name_of(index)
}

/// The IPv4 addresses the interface named `name` has now; none if there is
/// no such interface.
pub fn interface_ipv4(name: &str) -> io::Result<Vec<Ipv4Addr>> {
    let mut addresses = Vec::new();
    interfaces::visit_prefixes(|other, prefix| {
        if let (true, ipnet::IpNet::V4(net)) = (other == name, prefix) {
            addresses.push(net.addr());
        }
    })?;
    Ok(addresses)
}

/// The IPv4 and IPv6 addresses of the interfaces named `names`, each list
/// sorted and without duplicates; empty if they cannot be read.
pub(crate) fn interface_addresses(names: &[&str]) -> (Vec<Ipv4Addr>, Vec<Ipv6Addr>) {
    let (mut v4, mut v6) = (Vec::new(), Vec::new());
    if !names.is_empty() {
        let _ = interfaces::visit_prefixes(|name, prefix| {
            if names.contains(&name) {
                match prefix {
                    ipnet::IpNet::V4(net) => v4.push(net.addr()),
                    ipnet::IpNet::V6(net) => v6.push(net.addr()),
                }
            }
        });
    }
    v4.sort();
    v4.dedup();
    v6.sort();
    v6.dedup();
    (v4, v6)
}

#[cfg(windows)]
impl Tun {
    /// Ends the exclusive Wintun session after all receive queues stopped.
    pub fn pause_session(&self) -> io::Result<()> {
        let Device::System(device) = &self.device;
        device.pause()
    }
    /// Starts or resumes the exclusive Wintun session.
    pub fn start_session(&self) -> io::Result<()> {
        let Device::System(device) = &self.device;
        device.start()
    }
    /// Leaves the adapter to its new owner's lease.
    pub fn release_adapter(&self) {
        let Device::System(device) = &self.device;
        device.release();
    }
}

#[cfg(windows)]
impl TunQueue {
    /// The old stack now reads and writes the interprocess packet channel.
    pub fn detach(&mut self) {
        let device::Queue::System(queue) = &mut self.inner;
        queue.detach();
    }
}
