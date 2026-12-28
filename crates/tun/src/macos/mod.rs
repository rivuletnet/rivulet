//! macOS `utun` devices on a `PF_SYSTEM` kernel control socket.
//!
//! **Subnet routes.** An IPv4 address on the point-to-point `utun` only gets
//! a host route, so for an address with a prefix shorter than `/32` the
//! device also routes the prefix to itself, as Linux does for any
//! interface address. The route goes away with the interface.
pub(crate) mod block;
mod dns;
mod dns_watch;
mod dynamic_store;
mod link;
pub(crate) mod proxy;
mod route;
mod strict;

pub(crate) use crate::apple_utun::{Device, Queue};
pub(crate) use dns::{Dns, DnsHold, system_dns_servers};
pub(crate) use dns_watch::StoreNotifications;
pub(crate) use link::link_kind;

/// The Wi-Fi name is not readable without location permission (macOS
/// 14.4 and later), which a daemon cannot ask for; the app reports it.
pub(crate) fn wifi_name(_: u32) -> std::io::Result<Option<String>> {
    Ok(None)
}
pub(crate) use route::{
    RouteEvents, RouteSocket, default_routes, interface_routes, neighbor, route_prefixes,
};
pub(crate) use strict::Strict;

use crate::{Iface, config::TunConfig, error::Error, journal::Change, resolv_conf, utun_header};
use ipnet::IpNet;
use libc::{c_char, c_int, c_ulong, socklen_t};
use std::{
    io, mem,
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    ptr,
};

const UTUN_CONTROL_NAME: &[u8] = b"com.apple.net.utun_control";
const UTUN_OPT_MAX_PENDING_PACKETS: c_int = 16;

/// Most packets left in the control socket for the process to read before
/// the interface pauses output.
const MAX_PENDING_PACKETS: usize = 256;
/// Receive buffer sizes tried, from the largest down.
const RECV_BUFFER_TARGET: usize = 8 << 20;
const RECV_BUFFER_MINIMUM: usize = 1 << 20;
/// Default send buffer: room for a full batch of large frames.
const SEND_BUFFER_DEFAULT: usize = 4 << 20;
/// `struct ifaliasreq` with IPv4 addresses.
#[repr(C)]
struct IfAliasReq {
    name: [c_char; libc::IFNAMSIZ],
    addr: libc::sockaddr_in,
    dest: libc::sockaddr_in,
    mask: libc::sockaddr_in,
}

/// `struct in6_aliasreq`.
#[repr(C)]
struct In6AliasReq {
    name: [c_char; libc::IFNAMSIZ],
    addr: libc::sockaddr_in6,
    dest: libc::sockaddr_in6,
    prefix_mask: libc::sockaddr_in6,
    flags: c_int,
    lifetime: libc::in6_addrlifetime,
}

const _: () = assert!(mem::size_of::<IfAliasReq>() == 64);
const _: () = assert!(mem::size_of::<In6AliasReq>() == 128);
const _: () = assert!(mem::size_of::<libc::ifreq>() == 32);

const fn ioc(inout: c_ulong, group: u8, num: u8, len: usize) -> c_ulong {
    inout | (((len as c_ulong) & 0x1fff) << 16) | ((group as c_ulong) << 8) | num as c_ulong
}
const IOC_IN: c_ulong = 0x8000_0000;
const IOC_INOUT: c_ulong = 0xc000_0000;
const SIOCAIFADDR: c_ulong = ioc(IOC_IN, b'i', 26, mem::size_of::<IfAliasReq>());
const SIOCAIFADDR_IN6: c_ulong = ioc(IOC_IN, b'i', 26, mem::size_of::<In6AliasReq>());
const SIOCSIFFLAGS: c_ulong = ioc(IOC_IN, b'i', 16, mem::size_of::<libc::ifreq>());
const SIOCGIFFLAGS: c_ulong = ioc(IOC_INOUT, b'i', 17, mem::size_of::<libc::ifreq>());
const SIOCSIFMTU: c_ulong = ioc(IOC_IN, b'i', 52, mem::size_of::<libc::ifreq>());
const IN6_IFF_NODAD: c_int = 0x0020;
const ND6_INFINITE_LIFETIME: u32 = u32::MAX;

impl Device {
    pub(crate) fn open(config: &TunConfig) -> Result<Self, Error> {
        let fd = control_socket()?;
        connect(&fd, config.name.as_deref())?;
        // From here on, dropping `fd` destroys the interface.
        let recv_buffer = raise_buffer(fd.as_fd(), Direction::Recv, RECV_BUFFER_TARGET);
        let send_target = config.send_buffer.unwrap_or(SEND_BUFFER_DEFAULT);
        match config.send_buffer {
            Some(bytes) => rustix::net::sockopt::set_socket_send_buffer_size(&fd, bytes)
                .map_err(Error::at("set SO_SNDBUF"))?,
            None => {
                raise_buffer(fd.as_fd(), Direction::Send, send_target);
            }
        }
        let mtu = usize::from(config.mtu);
        // Keep the packets queued for reading within the receive buffer, which
        // the control socket counts in bytes: past it the kernel drops packets,
        // whereas reaching the pending limit pauses the interface.
        let pending =
            (recv_buffer / 4 * 3 / (mtu + utun_header::HEADER_LEN)).clamp(1, MAX_PENDING_PACKETS);
        set_int(
            fd.as_fd(),
            libc::SYSPROTO_CONTROL,
            UTUN_OPT_MAX_PENDING_PACKETS,
            pending as c_int,
        )
        .map_err(Error::at("set UTUN_OPT_MAX_PENDING_PACKETS"))?;
        rustix::io::ioctl_fionbio(&fd, true).map_err(Error::at("set O_NONBLOCK"))?;

        let device = Self::new(fd, mtu, config.headroom)?;
        configure(device.name(), config)?;
        add_subnet_routes(
            &Iface {
                index: device.index(),
                name: device.name().to_owned(),
            },
            config,
        )?;
        Ok(device)
    }

    pub(crate) fn hand_over(&self) -> io::Result<(crate::TunTicket, Vec<OwnedFd>)> {
        let ticket = crate::TunTicket {
            name: self.name().to_owned(),
            index: self.index(),
            mtu: self.mtu(),
            headroom: self.headroom(),
            vnet_hdr: false,
            offload: crate::handover::OffloadTicket::default(),
        };
        Ok((ticket, vec![self.descriptor().try_clone()?]))
    }

    pub(crate) fn adopt(ticket: &crate::TunTicket, fds: Vec<OwnedFd>) -> Result<Self, Error> {
        let invalid = |what: String| Error::Io {
            operation: "take over the TUN interface",
            source: io::Error::new(io::ErrorKind::InvalidInput, what),
        };
        let mut fds = fds.into_iter();
        let (Some(fd), None) = (fds.next(), fds.next()) else {
            return Err(invalid(
                "a utun interface has exactly one descriptor".into(),
            ));
        };
        let device = Self::new(fd, ticket.mtu, ticket.headroom)?;
        if device.name() != ticket.name {
            return Err(invalid(format!(
                "the descriptor is interface {}, not {}",
                device.name(),
                ticket.name
            )));
        }
        if device.index() != ticket.index {
            return Err(invalid(format!(
                "interface {} no longer has index {}",
                device.name(),
                ticket.index
            )));
        }
        Ok(device)
    }
}

/// Makes the interface `name`, or one the system numbers; it goes with `fd`.
fn connect(fd: &OwnedFd, name: Option<&str>) -> Result<(), Error> {
    let unit = match name {
        Some(name) => crate::config::utun_unit(name)?,
        None => 0,
    };
    let ctl_id = utun_control_id(fd.as_fd())?;
    let addr = libc::sockaddr_ctl {
        sc_len: mem::size_of::<libc::sockaddr_ctl>() as u8,
        sc_family: libc::AF_SYSTEM as u8,
        ss_sysaddr: libc::AF_SYS_CONTROL as u16,
        sc_id: ctl_id,
        sc_unit: unit,
        sc_reserved: [0; 5],
    };
    // SAFETY: `addr` is a valid `sockaddr_ctl` and the length passed is its size.
    let rc = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            ptr::from_ref(&addr).cast(),
            mem::size_of_val(&addr) as socklen_t,
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EBUSY) {
            let name = name.unwrap_or_default().into();
            return Err(Error::AlreadyExists(name));
        }
        return Err(Error::sys("connect to the utun control", err));
    }
    Ok(())
}

fn control_socket() -> Result<OwnedFd, Error> {
    // SAFETY: plain socket(2) call; the result is checked before use.
    let raw = unsafe { libc::socket(libc::PF_SYSTEM, libc::SOCK_DGRAM, libc::SYSPROTO_CONTROL) };
    if raw < 0 {
        return Err(Error::sys(
            "create a PF_SYSTEM socket",
            io::Error::last_os_error(),
        ));
    }
    // SAFETY: `raw` is a freshly created descriptor owned by nobody else.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    rustix::io::ioctl_fioclex(&fd).map_err(Error::at("set FD_CLOEXEC"))?;
    Ok(fd)
}

fn utun_control_id(fd: BorrowedFd<'_>) -> Result<u32, Error> {
    let mut info = libc::ctl_info {
        ctl_id: 0,
        ctl_name: [0; libc::MAX_KCTL_NAME],
    };
    for (dst, src) in info.ctl_name.iter_mut().zip(UTUN_CONTROL_NAME) {
        *dst = *src as c_char;
    }
    // SAFETY: CTLIOCGINFO reads and writes a `struct ctl_info`, which `info` is.
    let rc = unsafe { libc::ioctl(fd.as_raw_fd(), libc::CTLIOCGINFO, &mut info) };
    if rc != 0 {
        return Err(Error::sys(
            "look up the utun control",
            io::Error::last_os_error(),
        ));
    }
    Ok(info.ctl_id)
}

fn set_int(fd: BorrowedFd<'_>, level: c_int, name: c_int, value: c_int) -> io::Result<()> {
    // SAFETY: the option value is a `c_int` and its exact size is passed.
    let rc = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            level,
            name,
            ptr::from_ref(&value).cast(),
            mem::size_of::<c_int>() as socklen_t,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Recv,
    Send,
}

/// Sets the buffer as large as the system allows, from `target` down to
/// [`RECV_BUFFER_MINIMUM`], and returns the size in effect.
fn raise_buffer(fd: BorrowedFd<'_>, direction: Direction, target: usize) -> usize {
    use rustix::net::sockopt;
    let mut size = target;
    while size >= RECV_BUFFER_MINIMUM {
        let set = match direction {
            Direction::Recv => sockopt::set_socket_recv_buffer_size(fd, size),
            Direction::Send => sockopt::set_socket_send_buffer_size(fd, size),
        };
        if set.is_ok() {
            break;
        }
        size /= 2;
    }
    let current = match direction {
        Direction::Recv => sockopt::socket_recv_buffer_size(fd),
        Direction::Send => sockopt::socket_send_buffer_size(fd),
    };
    current.unwrap_or(RECV_BUFFER_MINIMUM / 2)
}

/// Copies an interface name into a fixed `IFNAMSIZ` array.
fn ifname(name: &str) -> [c_char; libc::IFNAMSIZ] {
    let mut out = [0 as c_char; libc::IFNAMSIZ];
    for (dst, src) in out.iter_mut().zip(name.bytes().take(libc::IFNAMSIZ - 1)) {
        *dst = src as c_char;
    }
    out
}

/// Sets the MTU and addresses and brings the interface up.
fn configure(name: &str, config: &TunConfig) -> Result<(), Error> {
    use rustix::net::{AddressFamily, SocketType, socket};
    let inet = socket(AddressFamily::INET, SocketType::DGRAM, None)
        .map_err(Error::at("create an AF_INET socket"))?;

    // SAFETY: an all-zero `ifreq` is valid; the union is then set through its
    // `ifru_mtu` member, which SIOCSIFMTU reads.
    let mut req: libc::ifreq = unsafe { mem::zeroed() };
    req.ifr_name = ifname(name);
    req.ifr_ifru.ifru_mtu = c_int::from(config.mtu);
    // SAFETY: SIOCSIFMTU takes a `struct ifreq`.
    unsafe { ioctl(inet.as_fd(), SIOCSIFMTU, &mut req) }.map_err(Error::at("set the MTU"))?;

    let mut inet6 = None;
    for net in &config.addresses {
        match net {
            IpNet::V4(v4) => {
                let mut req = IfAliasReq {
                    name: ifname(name),
                    addr: sockaddr_in(v4.addr()),
                    dest: sockaddr_in(v4.addr()),
                    mask: sockaddr_in(v4.netmask()),
                };
                // SAFETY: SIOCAIFADDR takes a `struct ifaliasreq`, which
                // `IfAliasReq` matches in layout.
                unsafe { ioctl(inet.as_fd(), SIOCAIFADDR, &mut req) }
                    .map_err(Error::at("add an IPv4 address"))?;
            }
            IpNet::V6(v6) => {
                if inet6.is_none() {
                    inet6 = Some(
                        socket(AddressFamily::INET6, SocketType::DGRAM, None)
                            .map_err(Error::at("create an AF_INET6 socket"))?,
                    );
                }
                let fd = inet6
                    .as_ref()
                    .map(AsFd::as_fd)
                    .expect("socket created above");
                // SAFETY: an all-zero `sockaddr_in6` is the unspecified address.
                let unspecified: libc::sockaddr_in6 = unsafe { mem::zeroed() };
                let mut req = In6AliasReq {
                    name: ifname(name),
                    addr: sockaddr_in6(v6.addr()),
                    dest: unspecified,
                    prefix_mask: sockaddr_in6(v6.netmask()),
                    flags: IN6_IFF_NODAD,
                    lifetime: libc::in6_addrlifetime {
                        ia6t_expire: 0,
                        ia6t_preferred: 0,
                        ia6t_vltime: ND6_INFINITE_LIFETIME,
                        ia6t_pltime: ND6_INFINITE_LIFETIME,
                    },
                };
                // SAFETY: SIOCAIFADDR_IN6 takes a `struct in6_aliasreq`, which
                // `In6AliasReq` matches in layout.
                unsafe { ioctl(fd, SIOCAIFADDR_IN6, &mut req) }
                    .map_err(Error::at("add an IPv6 address"))?;
            }
        }
    }

    // SAFETY: as above, an all-zero `ifreq` is valid.
    let mut req: libc::ifreq = unsafe { mem::zeroed() };
    req.ifr_name = ifname(name);
    // SAFETY: SIOCGIFFLAGS fills the `ifru_flags` member of a `struct ifreq`.
    unsafe { ioctl(inet.as_fd(), SIOCGIFFLAGS, &mut req) }
        .map_err(Error::at("read interface flags"))?;
    // SAFETY: SIOCGIFFLAGS just initialized `ifru_flags`.
    let flags = unsafe { req.ifr_ifru.ifru_flags };
    req.ifr_ifru.ifru_flags = flags | (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
    // SAFETY: SIOCSIFFLAGS reads the `ifru_flags` member of a `struct ifreq`.
    unsafe { ioctl(inet.as_fd(), SIOCSIFFLAGS, &mut req) }
        .map_err(Error::at("bring the interface up"))?;
    Ok(())
}

/// Routes the subnet of every IPv4 address shorter than `/32` to the
/// interface.
fn add_subnet_routes(iface: &Iface, config: &TunConfig) -> Result<(), Error> {
    let subnets: Vec<IpNet> = config
        .addresses
        .iter()
        .filter(|net| matches!(net, IpNet::V4(v4) if v4.prefix_len() < 32))
        .map(IpNet::trunc)
        .collect();
    if subnets.is_empty() {
        return Ok(());
    }
    let mut socket = RouteSocket::open().map_err(Error::at("open a routing socket"))?;
    for net in subnets {
        socket.add(iface, net)?;
    }
    Ok(())
}

/// Undoes a journaled change.
pub(crate) fn revert(change: &Change) -> io::Result<()> {
    match change {
        Change::ResolvConf { path, original } => resolv_conf::restore(path, original),
        Change::IpRule(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "policy routing rules exist only on Linux",
        )),
        Change::SystemProxy { services } => proxy::revert(services).map_err(io::Error::other),
        Change::MacStrict(state) => strict::revert(state),
        Change::ScopedDefault { v6, interface } => match crate::interface_index(interface) {
            Some(index) => delete_scoped_default(index, *v6),
            // The interface is gone, and its routes with it.
            None => Ok(()),
        },
        Change::MtuRoute {
            destination,
            interface,
        } => match crate::interface_index(interface) {
            Some(index) => delete_mtu_route(*destination, index),
            None => Ok(()),
        },
        Change::FirewallRule { .. } => Err(io::ErrorKind::Unsupported.into()),
    }
}

pub(crate) fn add_mtu_route(
    destination: std::net::IpAddr,
    index: u32,
    name: &str,
    gateway: Option<std::net::IpAddr>,
    mtu: u32,
) -> io::Result<bool> {
    RouteSocket::open()?.add_mtu_route(destination, index, name, gateway, mtu)
}

pub(crate) fn delete_mtu_route(destination: std::net::IpAddr, index: u32) -> io::Result<()> {
    RouteSocket::open()?.delete_mtu_route(destination, index)
}

pub(crate) fn add_scoped_default(
    index: u32,
    name: &str,
    gateway: Option<std::net::IpAddr>,
    v6: bool,
) -> io::Result<bool> {
    RouteSocket::open()?.add_scoped_default(index, name, gateway, v6)
}

pub(crate) fn delete_scoped_default(index: u32, v6: bool) -> io::Result<()> {
    RouteSocket::open()?.delete_scoped_default(index, v6)
}

/// Issues an `ioctl` whose argument is a pointer to `T`.
///
/// # Safety
///
/// `request` must take a pointer to a `T`.
unsafe fn ioctl<T>(fd: BorrowedFd<'_>, request: c_ulong, arg: &mut T) -> io::Result<()> {
    // SAFETY: the caller guarantees `request` expects a `*mut T`, and `arg`
    // is a valid exclusive reference for the call.
    let rc = unsafe { libc::ioctl(fd.as_raw_fd(), request, ptr::from_mut(arg)) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn sockaddr_in(addr: std::net::Ipv4Addr) -> libc::sockaddr_in {
    libc::sockaddr_in {
        sin_len: mem::size_of::<libc::sockaddr_in>() as u8,
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: 0,
        sin_addr: libc::in_addr {
            s_addr: u32::from_ne_bytes(addr.octets()),
        },
        sin_zero: [0; 8],
    }
}

fn sockaddr_in6(addr: std::net::Ipv6Addr) -> libc::sockaddr_in6 {
    libc::sockaddr_in6 {
        sin6_len: mem::size_of::<libc::sockaddr_in6>() as u8,
        sin6_family: libc::AF_INET6 as libc::sa_family_t,
        sin6_port: 0,
        sin6_flowinfo: 0,
        sin6_addr: libc::in6_addr {
            s6_addr: addr.octets(),
        },
        sin6_scope_id: 0,
    }
}
