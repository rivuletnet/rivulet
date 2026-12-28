//! Routes on macOS: `PF_ROUTE` socket messages and `NET_RT_DUMP` sysctls.
//!
//! A message is a `struct rt_msghdr` followed by the socket addresses named
//! in `rtm_addrs`, in `RTAX_*` order, each padded to a multiple of 4 bytes
//! (an empty one takes 4).
use crate::{
    Iface,
    error::Error,
    interfaces::name_of,
    monitor::{DefaultInterface, DefaultRoutes},
};
use ipnet::IpNet;
use libc::c_int;
use std::{
    fmt, io, mem,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    ptr,
    time::Duration,
};

const RTM_VERSION: u8 = 5;
const RTM_ADD: u8 = 1;
const RTM_DELETE: u8 = 2;
const RTM_GET: u8 = 4;
const RTF_UP: i32 = 0x1;
const RTF_GATEWAY: i32 = 0x2;
const RTF_HOST: i32 = 0x4;
const RTF_REJECT: i32 = 0x8;
const RTF_STATIC: i32 = 0x800;
const RTF_IFSCOPE: i32 = 0x100_0000;
/// Protocol-specific flag the kernel stores and never sets itself; marks
/// Rivulet's scoped defaults and reject routes.
const RTF_PROTO1: i32 = 0x8000;
const RTA_DST: i32 = 0x1;
const RTA_GATEWAY: i32 = 0x2;
const RTA_NETMASK: i32 = 0x4;
const RTAX_DST: usize = 0;
const RTAX_GATEWAY: usize = 1;
const RTAX_NETMASK: usize = 2;
const RTAX_MAX: usize = 8;
/// `sizeof(struct rt_msghdr)`.
const HEADER: usize = 92;
/// Offsets in `rt_msghdr` of `rtm_inits` and `rtm_rmx.rmx_mtu`.
const RTM_INITS: usize = 32;
const RMX_MTU: usize = 40;
/// `rtm_inits` flag: the message sets `rmx_mtu`.
const RTV_MTU: u32 = 0x1;
const SOCKADDR_DL_LEN: usize = 20;

const _: () = assert!(mem::size_of::<libc::rt_msghdr>() == HEADER);
const _: () = assert!(mem::size_of::<libc::sockaddr_dl>() == SOCKADDR_DL_LEN);

/// Opens a routing socket for all address families.
fn route_socket() -> io::Result<OwnedFd> {
    use rustix::net::{AddressFamily, SocketType, socket};
    let fd = socket(AddressFamily::ROUTE, SocketType::RAW, None)?;
    rustix::io::ioctl_fioclex(&fd)?;
    Ok(fd)
}

/// Adds, looks up and deletes routes.
pub(crate) struct RouteSocket {
    fd: OwnedFd,
    pid: i32,
    seq: i32,
}

impl fmt::Debug for RouteSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RouteSocket")
    }
}

impl RouteSocket {
    pub(crate) fn open() -> io::Result<Self> {
        let fd = route_socket()?;
        // Replies come back on the same socket; never wait forever for one.
        rustix::net::sockopt::set_socket_timeout(
            &fd,
            rustix::net::sockopt::Timeout::Recv,
            Some(Duration::from_secs(2)),
        )?;
        Ok(Self {
            fd,
            pid: rustix::process::getpid().as_raw_nonzero().get(),
            seq: 0,
        })
    }

    /// Routes `net` through `iface`. A route that already goes through
    /// `iface` counts as added; one through another interface is a
    /// conflict.
    pub(crate) fn add(&mut self, iface: &Iface, net: IpNet) -> Result<(), Error> {
        let msg = self.message(RTM_ADD, RTF_UP | RTF_STATIC, net, Some(iface));
        match self.write(&msg) {
            Ok(()) => Ok(()),
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => {
                match self.get(net).map_err(Error::at("look up a route"))? {
                    Some(index) if index == iface.index => Ok(()),
                    other => Err(Error::Conflict(format!(
                        "a route to {net} already exists through {}",
                        other
                            .and_then(name_of)
                            .unwrap_or_else(|| "another interface".into())
                    ))),
                }
            }
            Err(err) => Err(Error::sys("add a route", err)),
        }
    }

    /// Deletes the route to `net` if it goes through `iface`.
    pub(crate) fn delete(&mut self, iface: &Iface, net: IpNet) -> io::Result<()> {
        if self.get(net)? != Some(iface.index) {
            return Ok(());
        }
        let msg = self.message(RTM_DELETE, 0, net, None);
        match self.write(&msg) {
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            other => other,
        }
    }

    /// Refuses `net`, with a route on `iface`. The interface of the route
    /// that is there already instead, if there is one.
    pub(crate) fn add_reject(&mut self, iface: &Iface, net: IpNet) -> io::Result<Option<u32>> {
        let msg = self.message(RTM_ADD, RTF_UP | RTF_STATIC | RTF_REJECT, net, Some(iface));
        match self.write(&msg) {
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => self.get(net),
            other => other.map(|()| None),
        }
    }

    /// Deletes the route to `net` through `iface` unless it refuses.
    pub(crate) fn delete_plain(&mut self, iface: &Iface, net: IpNet) -> io::Result<()> {
        match self.get_exact(net)? {
            Some(reply) if reply.index == iface.index && reply.flags & RTF_REJECT == 0 => {
                self.delete(iface, net)
            }
            _ => Ok(()),
        }
    }

    /// The interface of the unscoped route for exactly `net`, if any.
    fn get(&mut self, net: IpNet) -> io::Result<Option<u32>> {
        Ok(self.get_exact(net)?.map(|reply| reply.index))
    }

    fn get_exact(&mut self, net: IpNet) -> io::Result<Option<Reply>> {
        let msg = self.message(RTM_GET, 0, net, None);
        let Some(reply) = self.ask(msg)? else {
            return Ok(None);
        };
        // The lookup is exact when a netmask is given; check anyway.
        let exact = reply.dst == Some(net.network()) && reply.prefix == Some(net.prefix_len());
        Ok(exact.then_some(reply))
    }

    pub(super) fn has_unscoped_route(&mut self, net: IpNet) -> io::Result<bool> {
        Ok(self
            .get_exact(net)?
            .is_some_and(|reply| reply.flags & RTF_IFSCOPE == 0))
    }

    pub(super) fn delete_reject(&mut self, loopback: &Iface, net: IpNet) -> io::Result<()> {
        let flags = RTF_GATEWAY | RTF_REJECT | RTF_PROTO1;
        if !self.get_exact(net)?.is_some_and(|reply| {
            reply.index == loopback.index && reply.flags & (flags | RTF_IFSCOPE) == flags
        }) {
            return Ok(());
        }
        let msg = self.message(RTM_DELETE, 0, net, None);
        match self.write(&msg) {
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            other => other,
        }
    }

    /// Sends a request and waits for the kernel's reply to it; `None` when
    /// the kernel found nothing.
    fn ask(&mut self, msg: Vec<u8>) -> io::Result<Option<Reply>> {
        // The socket also receives every routing message on the system,
        // including the echoes of our own writes. Drop what queued up so the
        // reply is not lost to a full receive buffer.
        let mut buf = vec![0u8; 2048];
        while rustix::net::recv(&self.fd, &mut buf[..], rustix::net::RecvFlags::DONTWAIT)
            .is_ok_and(|(n, _)| n > 0)
        {}
        let seq = self.seq;
        match self.write(&msg) {
            Ok(()) => {}
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => return Ok(None),
            Err(err) => return Err(err),
        }
        loop {
            let n = match rustix::io::read(&self.fd, &mut buf[..]) {
                Ok(n) => n,
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::AGAIN) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "no reply to a route lookup",
                    ));
                }
                Err(err) => return Err(err.into()),
            };
            let Some(reply) = Message::parse(&buf[..n]) else {
                continue;
            };
            if reply.kind != RTM_GET || reply.pid != self.pid || reply.seq != seq {
                continue;
            }
            if reply.errno != 0 {
                return Ok(None);
            }
            let dst = reply.addrs[RTAX_DST].and_then(ip_of);
            let prefix = dst.and_then(|d| prefix_of(reply.addrs[RTAX_NETMASK], &d, reply.flags));
            return Ok(Some(Reply {
                flags: reply.flags,
                index: u32::from(reply.index),
                dst,
                prefix,
            }));
        }
    }

    /// Adds Rivulet's interface-scoped default route through `gateway` (or
    /// the link itself) on interface `index`. Returns `false` if a scoped
    /// default route for the interface already exists.
    ///
    /// For IPv6 it is two halves. The kernel itself adds the whole one once
    /// another interface leads out, only then and only if nothing is in its
    /// place: with ours there it would be missing after ours is gone.
    pub(crate) fn add_scoped_default(
        &mut self,
        index: u32,
        name: &str,
        gateway: Option<IpAddr>,
        v6: bool,
    ) -> io::Result<bool> {
        let mut added = false;
        for &net in halves(v6) {
            added |= self.add_scoped(index, name, gateway, net)?;
        }
        Ok(added)
    }

    fn add_scoped(
        &mut self,
        index: u32,
        name: &str,
        gateway: Option<IpAddr>,
        net: IpNet,
    ) -> io::Result<bool> {
        let mut flags = RTF_UP | RTF_STATIC | RTF_IFSCOPE | RTF_PROTO1;
        let gateway = match gateway {
            Some(ip) => {
                flags |= RTF_GATEWAY;
                sockaddr_ip(embed_scope(ip, index))
            }
            None => sockaddr_dl(&Iface {
                index,
                name: name.to_owned(),
            }),
        };
        self.seq = self.seq.wrapping_add(1);
        let msg = build_raw(RTM_ADD, flags, self.seq, index, net, Some(&gateway));
        match self.write(&msg) {
            Ok(()) => Ok(true),
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Deletes the scoped default route of interface `index` if it is
    /// Rivulet's (carries `RTF_PROTO1`).
    pub(crate) fn delete_scoped_default(&mut self, index: u32, v6: bool) -> io::Result<()> {
        // Up to 0.5 the IPv6 one was whole.
        self.delete_scoped(index, unspecified(v6))?;
        for &net in halves(v6) {
            self.delete_scoped(index, net)?;
        }
        Ok(())
    }

    fn delete_scoped(&mut self, index: u32, net: IpNet) -> io::Result<()> {
        self.seq = self.seq.wrapping_add(1);
        let msg = build_raw(RTM_GET, RTF_IFSCOPE, self.seq, index, net, None);
        let ours = self.ask(msg)?.is_some_and(|r| {
            r.index == index
                && r.dst == Some(net.network())
                && r.prefix == Some(net.prefix_len())
                && r.flags & RTF_IFSCOPE != 0
                && r.flags & RTF_PROTO1 != 0
        });
        if !ours {
            return Ok(());
        }
        self.seq = self.seq.wrapping_add(1);
        let msg = build_raw(RTM_DELETE, RTF_IFSCOPE, self.seq, index, net, None);
        match self.write(&msg) {
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            other => other,
        }
    }

    /// Adds a host route to `destination` scoped to interface `index`,
    /// through `gateway` or on the link, with an MTU of `mtu` and
    /// Rivulet's marker. `Ok(false)` if a route to the host exists already.
    pub(crate) fn add_mtu_route(
        &mut self,
        destination: IpAddr,
        index: u32,
        name: &str,
        gateway: Option<IpAddr>,
        mtu: u32,
    ) -> io::Result<bool> {
        let mut flags = RTF_UP | RTF_STATIC | RTF_HOST | RTF_IFSCOPE | RTF_PROTO1;
        let gateway = match gateway {
            Some(ip) => {
                flags |= RTF_GATEWAY;
                sockaddr_ip(embed_scope(ip, index))
            }
            None => sockaddr_dl(&Iface {
                index,
                name: name.to_owned(),
            }),
        };
        self.seq = self.seq.wrapping_add(1);
        let mut msg = build_raw(
            RTM_ADD,
            flags,
            self.seq,
            index,
            IpNet::from(destination),
            Some(&gateway),
        );
        msg[RTM_INITS..RTM_INITS + 4].copy_from_slice(&RTV_MTU.to_ne_bytes());
        msg[RMX_MTU..RMX_MTU + 4].copy_from_slice(&mtu.to_ne_bytes());
        match self.write(&msg) {
            Ok(()) => Ok(true),
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Deletes the host route to `destination` scoped to interface `index`
    /// if it is Rivulet's (carries `RTF_PROTO1`).
    pub(crate) fn delete_mtu_route(&mut self, destination: IpAddr, index: u32) -> io::Result<()> {
        let host = IpNet::from(destination);
        self.seq = self.seq.wrapping_add(1);
        let msg = build_raw(RTM_GET, RTF_HOST | RTF_IFSCOPE, self.seq, index, host, None);
        let ours = self.ask(msg)?.is_some_and(|r| {
            r.index == index
                && r.dst == Some(destination)
                && r.flags & (RTF_HOST | RTF_IFSCOPE | RTF_PROTO1)
                    == RTF_HOST | RTF_IFSCOPE | RTF_PROTO1
        });
        if !ours {
            return Ok(());
        }
        self.seq = self.seq.wrapping_add(1);
        let msg = build_raw(
            RTM_DELETE,
            RTF_HOST | RTF_IFSCOPE,
            self.seq,
            index,
            host,
            None,
        );
        match self.write(&msg) {
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            other => other,
        }
    }

    fn message(&mut self, kind: u8, flags: i32, net: IpNet, gateway: Option<&Iface>) -> Vec<u8> {
        self.seq = self.seq.wrapping_add(1);
        build(kind, flags, self.seq, net, gateway)
    }

    fn write(&self, msg: &[u8]) -> io::Result<()> {
        loop {
            match rustix::io::write(&self.fd, msg) {
                Ok(_) => return Ok(()),
                Err(rustix::io::Errno::INTR) => {}
                Err(err) => return Err(err.into()),
            }
        }
    }
}

/// Builds a routing message for `net`, with the interface's link address
/// as the gateway when one is given.
fn build(kind: u8, flags: i32, seq: i32, net: IpNet, gateway: Option<&Iface>) -> Vec<u8> {
    let index = gateway.map_or(0, |i| i.index);
    let gateway = gateway.map(sockaddr_dl);
    build_raw(kind, flags, seq, index, net, gateway.as_deref())
}

/// Builds a routing message for `net` with an optional gateway socket
/// address and interface index.
fn build_raw(
    kind: u8,
    flags: i32,
    seq: i32,
    index: u32,
    net: IpNet,
    gateway: Option<&[u8]>,
) -> Vec<u8> {
    let mut addrs = RTA_DST;
    let mut body = Vec::with_capacity(80);
    push_sockaddr(&mut body, &sockaddr_ip(net.network()));
    if let Some(gateway) = gateway {
        addrs |= RTA_GATEWAY;
        push_sockaddr(&mut body, gateway);
    }
    // A host route has no netmask, as `route(8)` sends it: with one, a
    // scoped lookup of the host does not find it.
    if flags & RTF_HOST == 0 {
        addrs |= RTA_NETMASK;
        push_sockaddr(&mut body, &sockaddr_ip(net.netmask()));
    }
    let mut msg = vec![0u8; HEADER];
    let len = u16::try_from(HEADER + body.len()).expect("small message");
    msg[0..2].copy_from_slice(&len.to_ne_bytes());
    msg[2] = RTM_VERSION;
    msg[3] = kind;
    let index = u16::try_from(index).unwrap_or(0);
    msg[4..6].copy_from_slice(&index.to_ne_bytes());
    msg[8..12].copy_from_slice(&flags.to_ne_bytes());
    msg[12..16].copy_from_slice(&addrs.to_ne_bytes());
    msg[20..24].copy_from_slice(&seq.to_ne_bytes());
    msg.extend_from_slice(&body);
    msg
}

/// The default route's destination: everything of one family.
fn unspecified(v6: bool) -> IpNet {
    if v6 {
        IpNet::V6(ipnet::Ipv6Net::new(Ipv6Addr::UNSPECIFIED, 0).expect("valid"))
    } else {
        IpNet::V4(ipnet::Ipv4Net::new(Ipv4Addr::UNSPECIFIED, 0).expect("valid"))
    }
}

/// What Rivulet's scoped default route is made of.
fn halves(v6: bool) -> &'static [IpNet] {
    const fn v6_half(first: u16) -> IpNet {
        IpNet::V6(ipnet::Ipv6Net::new_assert(
            Ipv6Addr::new(first, 0, 0, 0, 0, 0, 0, 0),
            1,
        ))
    }
    const V4: &[IpNet] = &[IpNet::V4(ipnet::Ipv4Net::new_assert(
        Ipv4Addr::UNSPECIFIED,
        0,
    ))];
    const V6: &[IpNet] = &[v6_half(0), v6_half(0x8000)];
    if v6 { V6 } else { V4 }
}

/// The kernel expects a link-local IPv6 address with its interface index
/// embedded in the second 16-bit word.
fn embed_scope(ip: IpAddr, index: u32) -> IpAddr {
    match ip {
        IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80 => {
            let mut segments = v6.segments();
            segments[1] = u16::try_from(index).unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from(segments))
        }
        other => other,
    }
}

/// What a route lookup returned.
struct Reply {
    flags: i32,
    index: u32,
    dst: Option<IpAddr>,
    prefix: Option<u8>,
}

fn push_sockaddr(out: &mut Vec<u8>, sa: &[u8]) {
    out.extend_from_slice(sa);
    out.resize(out.len() + padded(sa.len()) - sa.len(), 0);
}

/// Space a socket address of length `len` takes in a routing message.
fn padded(len: usize) -> usize {
    if len == 0 { 4 } else { (len + 3) & !3 }
}

fn sockaddr_ip(addr: IpAddr) -> Vec<u8> {
    match addr {
        IpAddr::V4(a) => {
            let mut sa = vec![16, libc::AF_INET as u8, 0, 0];
            sa.extend_from_slice(&a.octets());
            sa.extend_from_slice(&[0; 8]);
            sa
        }
        IpAddr::V6(a) => {
            let mut sa = vec![28, libc::AF_INET6 as u8, 0, 0, 0, 0, 0, 0];
            sa.extend_from_slice(&a.octets());
            sa.extend_from_slice(&[0; 4]);
            sa
        }
    }
}

/// The interface's link-layer address: its index and name.
fn sockaddr_dl(iface: &Iface) -> Vec<u8> {
    let name = iface.name.as_bytes();
    let name = if name.len() <= 12 { name } else { &[] };
    let mut sa = vec![0u8; SOCKADDR_DL_LEN];
    sa[0] = SOCKADDR_DL_LEN as u8;
    sa[1] = libc::AF_LINK as u8;
    sa[2..4].copy_from_slice(&u16::try_from(iface.index).unwrap_or(0).to_ne_bytes());
    sa[5] = name.len() as u8;
    sa[8..8 + name.len()].copy_from_slice(name);
    sa
}

/// A parsed routing message.
#[derive(Debug, Default)]
struct Message<'a> {
    kind: u8,
    index: u16,
    flags: i32,
    pid: i32,
    seq: i32,
    errno: i32,
    addrs: [Option<&'a [u8]>; RTAX_MAX],
}

impl<'a> Message<'a> {
    /// Parses the message at the start of `buf`.
    fn parse(buf: &'a [u8]) -> Option<Self> {
        let i32_at = |at: usize| i32::from_ne_bytes(buf[at..at + 4].try_into().unwrap());
        if buf.len() < HEADER {
            return None;
        }
        let len = usize::from(u16::from_ne_bytes([buf[0], buf[1]]));
        if buf[2] != RTM_VERSION || len < HEADER || len > buf.len() {
            return None;
        }
        let mut msg = Message {
            kind: buf[3],
            index: u16::from_ne_bytes([buf[4], buf[5]]),
            flags: i32_at(8),
            pid: i32_at(16),
            seq: i32_at(20),
            errno: i32_at(24),
            ..Message::default()
        };
        let present = i32_at(12);
        let mut at = HEADER;
        for (i, slot) in msg.addrs.iter_mut().enumerate() {
            if present & (1 << i) == 0 {
                continue;
            }
            let sa_len = usize::from(*buf.get(at)?);
            let end = at.checked_add(sa_len)?;
            if end > len {
                return None;
            }
            *slot = Some(&buf[at..end]);
            at += padded(sa_len);
        }
        Some(msg)
    }
}

/// Iterates over the messages in a dump.
fn messages(mut buf: &[u8]) -> impl Iterator<Item = Message<'_>> {
    std::iter::from_fn(move || {
        loop {
            if buf.len() < 4 {
                return None;
            }
            let len = usize::from(u16::from_ne_bytes([buf[0], buf[1]]));
            if len == 0 || len > buf.len() {
                return None;
            }
            let (this, rest) = buf.split_at(len);
            buf = rest;
            if let Some(msg) = Message::parse(this) {
                return Some(msg);
            }
        }
    })
}

/// The address in an `AF_INET` or `AF_INET6` socket address.
fn ip_of(sa: &[u8]) -> Option<IpAddr> {
    match i32::from(*sa.get(1)?) {
        libc::AF_INET if sa.len() >= 8 => {
            Some(Ipv4Addr::from(<[u8; 4]>::try_from(&sa[4..8]).ok()?).into())
        }
        libc::AF_INET6 if sa.len() >= 24 => {
            let mut octets = <[u8; 16]>::try_from(&sa[8..24]).ok()?;
            // The kernel embeds the scope of a link-local address in it.
            if octets[0] == 0xfe && octets[1] & 0xc0 == 0x80 {
                octets[2] = 0;
                octets[3] = 0;
            }
            Some(Ipv6Addr::from(octets).into())
        }
        _ => None,
    }
}

/// Prefix length of a netmask for destination `dst`. The kernel trims
/// trailing zero bytes from netmasks and may leave the family unset, so the
/// mask is read by position. No netmask means a host route if `RTF_HOST` is
/// set and a default route otherwise.
fn prefix_of(mask: Option<&[u8]>, dst: &IpAddr, flags: i32) -> Option<u8> {
    let (offset, width) = match dst {
        IpAddr::V4(_) => (4, 4),
        IpAddr::V6(_) => (8, 16),
    };
    let Some(mask) = mask else {
        return Some(if flags & RTF_HOST != 0 {
            width as u8 * 8
        } else {
            0
        });
    };
    let bytes = mask.get(offset..).unwrap_or(&[]);
    let mut prefix = 0u8;
    let mut ended = false;
    for i in 0..width {
        let byte = bytes.get(i).copied().unwrap_or(0);
        if ended && byte != 0 {
            return None;
        }
        let ones = byte.leading_ones() as u8;
        if byte != (0xffu8.checked_shl(8 - u32::from(ones)).unwrap_or(0)) {
            return None;
        }
        prefix += ones;
        ended = ones < 8;
    }
    Some(prefix)
}

/// The routing table of `family`, as one `NET_RT_DUMP` sysctl.
fn dump(family: c_int) -> io::Result<Vec<u8>> {
    dump_where(family, libc::NET_RT_DUMP, 0)
}

/// The routes of `family` selected by sysctl operation `op` and its `arg`.
fn dump_where(family: c_int, op: c_int, arg: c_int) -> io::Result<Vec<u8>> {
    let mut mib = [libc::CTL_NET, libc::PF_ROUTE, 0, family, op, arg];
    for _ in 0..8 {
        let mut len = 0usize;
        // SAFETY: a null buffer asks only for the size, written to `len`.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                ptr::null_mut(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        // Room for routes added between the two calls.
        let mut buf = vec![0u8; len + len / 4 + 1024];
        let mut len = buf.len();
        // SAFETY: `buf` has room for `len` bytes and `mib` holds
        // `mib.len()` names; no new value is written.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buf.as_mut_ptr().cast(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        if rc == 0 {
            buf.truncate(len);
            return Ok(buf);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ENOMEM) {
            return Err(err);
        }
    }
    Err(io::Error::other("the routing table kept growing"))
}

/// The unscoped default route in a dump, ignoring `exclude`.
fn find_default(buf: &[u8], family: c_int, exclude: &[u32]) -> Option<(u32, Option<IpAddr>)> {
    messages(buf).find_map(|msg| {
        let dst = msg.addrs[RTAX_DST].and_then(ip_of)?;
        let family_matches = match dst {
            IpAddr::V4(_) => family == libc::AF_INET,
            IpAddr::V6(_) => family == libc::AF_INET6,
        };
        let index = u32::from(msg.index);
        let default = family_matches
            && dst.is_unspecified()
            && msg.flags & RTF_UP != 0
            && msg.flags & (RTF_IFSCOPE | RTF_HOST) == 0
            && prefix_of(msg.addrs[RTAX_NETMASK], &dst, msg.flags) == Some(0)
            && !exclude.contains(&index);
        if !default {
            return None;
        }
        let gateway = if msg.flags & RTF_GATEWAY != 0 {
            msg.addrs[RTAX_GATEWAY].and_then(ip_of)
        } else {
            None
        };
        Some((index, gateway))
    })
}

pub(crate) fn route_prefixes(exclude: &[u32]) -> io::Result<Option<Vec<IpNet>>> {
    let mut nets = Vec::new();
    for family in [libc::AF_INET, libc::AF_INET6] {
        nets.extend(occupied_from_dump(&dump(family)?, exclude));
    }
    Ok(Some(nets))
}

fn occupied_from_dump(buf: &[u8], exclude: &[u32]) -> Vec<IpNet> {
    let ours = RTF_IFSCOPE | RTF_PROTO1;
    messages(buf)
        .filter(|msg| msg.flags & ours != ours)
        .filter_map(|msg| {
            // Local host routes may be attached to lo0 even for a utun
            // address. getifaddrs supplies their owning interface and subnet.
            if msg.flags & RTF_UP == 0
                || msg.flags & libc::RTF_LOCAL != 0
                || exclude.contains(&u32::from(msg.index))
            {
                return None;
            }
            let dst = ip_of(msg.addrs[RTAX_DST]?)?;
            let bits = prefix_of(msg.addrs[RTAX_NETMASK], &dst, msg.flags)?;
            if bits == 0 {
                return None;
            }
            IpNet::new(dst, bits).ok()
        })
        .collect()
}

pub(crate) fn interface_routes(index: u32, v6: bool) -> io::Result<Vec<IpNet>> {
    routes_with(index, v6, RTF_UP)
}

/// What [`RouteSocket::add_reject`] refuses with interface `index`.
pub(crate) fn reject_routes(index: u32, v6: bool) -> io::Result<Vec<IpNet>> {
    routes_with(index, v6, RTF_UP | RTF_REJECT)
}

/// The unscoped routes of interface `index` with every flag in `flags`.
fn routes_with(index: u32, v6: bool, flags: i32) -> io::Result<Vec<IpNet>> {
    let family = if v6 { libc::AF_INET6 } else { libc::AF_INET };
    let buf = dump(family)?;
    Ok(messages(&buf)
        .filter(|msg| u32::from(msg.index) == index && msg.flags & (flags | RTF_IFSCOPE) == flags)
        .filter_map(|msg| {
            let dst = msg.addrs[RTAX_DST].and_then(ip_of)?;
            let prefix = prefix_of(msg.addrs[RTAX_NETMASK], &dst, msg.flags)?;
            IpNet::new(dst, prefix).ok()
        })
        .collect())
}

/// The link-layer address the neighbor table (ARP, or NDP for IPv6) holds
/// for `address` on interface `index`. Reads the table only: nothing is
/// sent to resolve a missing entry.
pub(crate) fn neighbor(index: u32, address: IpAddr) -> io::Result<Option<Vec<u8>>> {
    let family = match address {
        IpAddr::V4(_) => libc::AF_INET,
        IpAddr::V6(_) => libc::AF_INET6,
    };
    let buf = dump_where(family, libc::NET_RT_FLAGS, libc::RTF_LLINFO)?;
    Ok(neighbor_in(&buf, index, address))
}

fn neighbor_in(buf: &[u8], index: u32, address: IpAddr) -> Option<Vec<u8>> {
    messages(buf).find_map(|msg| {
        let dst = msg.addrs[RTAX_DST].and_then(ip_of)?;
        let link = msg.addrs[RTAX_GATEWAY]?;
        if dst != address || i32::from(*link.get(1)?) != libc::AF_LINK {
            return None;
        }
        // struct sockaddr_dl: length, family, index, type, name length,
        // address length, selector length, then the name and the address.
        let link_index = u16::from_ne_bytes([*link.get(2)?, *link.get(3)?]);
        let interface = if msg.index != 0 {
            msg.index
        } else {
            link_index
        };
        if u32::from(interface) != index {
            return None;
        }
        let (name, length) = (usize::from(*link.get(5)?), usize::from(*link.get(6)?));
        let bytes = link.get(8 + name..8 + name + length)?;
        (!bytes.is_empty() && bytes.iter().any(|b| *b != 0)).then(|| bytes.to_vec())
    })
}

pub(crate) fn default_routes(exclude: &[u32]) -> io::Result<DefaultRoutes> {
    let pick = |family| -> io::Result<Option<DefaultInterface>> {
        let buf = dump(family)?;
        Ok(
            find_default(&buf, family, exclude).map(|(index, gateway)| DefaultInterface {
                index,
                name: name_of(index).unwrap_or_default(),
                gateway,
            }),
        )
    };
    Ok(DefaultRoutes {
        ipv4: pick(libc::AF_INET)?,
        ipv6: pick(libc::AF_INET6)?,
        ..DefaultRoutes::default()
    })
}

/// A routing socket read only for its change notifications.
pub(crate) struct RouteEvents {
    fd: OwnedFd,
}

impl RouteEvents {
    pub(crate) fn open() -> io::Result<Self> {
        let fd = route_socket()?;
        rustix::io::ioctl_fionbio(&fd, true)?;
        Ok(Self { fd })
    }

    /// Reads every pending message. An overflow (`ENOBUFS`) is not an
    /// error: the caller re-reads the routes after this anyway.
    pub(crate) fn drain(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 4096];
        loop {
            match rustix::io::read(&self.fd, &mut buf[..]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(_) => {}
                Err(rustix::io::Errno::AGAIN) => return Ok(()),
                Err(rustix::io::Errno::NOBUFS | rustix::io::Errno::INTR) => {}
                Err(err) => return Err(err.into()),
            }
        }
    }
}

impl AsFd for RouteEvents {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl fmt::Debug for RouteEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RouteEvents")
            .field("fd", &self.fd.as_raw_fd())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface() -> Iface {
        Iface {
            index: 9,
            name: "utun4".into(),
        }
    }

    #[test]
    fn occupied_dump_skips_the_default_and_only_our_own_interface() {
        let vpn = iface();
        let other = Iface {
            index: 3,
            name: "en0".into(),
        };
        let mut dump = Vec::new();
        for (prefix, interface) in [
            ("0.0.0.0/0", &other),
            ("172.19.0.0/30", &vpn),
            ("10.0.0.0/8", &other),
            ("fd00::/8", &other),
        ] {
            dump.extend(build(
                RTM_ADD,
                RTF_UP,
                1,
                prefix.parse().unwrap(),
                Some(interface),
            ));
        }
        assert_eq!(
            occupied_from_dump(&dump, &[9]),
            vec![
                "10.0.0.0/8".parse::<IpNet>().unwrap(),
                "fd00::/8".parse().unwrap()
            ]
        );
    }

    #[test]
    fn add_message_layout() {
        let net: IpNet = "128.0.0.0/1".parse().unwrap();
        let msg = build(RTM_ADD, RTF_UP | RTF_STATIC, 3, net, Some(&iface()));
        assert_eq!(msg.len(), HEADER + 16 + 20 + 16);
        assert_eq!(usize::from(u16::from_ne_bytes([msg[0], msg[1]])), msg.len());
        let parsed = Message::parse(&msg).unwrap();
        assert_eq!(parsed.kind, RTM_ADD);
        assert_eq!(parsed.index, 9);
        assert_eq!(parsed.seq, 3);
        assert_eq!(parsed.flags, RTF_UP | RTF_STATIC);
        assert_eq!(
            parsed.addrs[RTAX_DST].and_then(ip_of),
            Some("128.0.0.0".parse().unwrap())
        );
        let gateway = parsed.addrs[RTAX_GATEWAY].unwrap();
        assert_eq!(gateway[1], libc::AF_LINK as u8);
        assert_eq!(u16::from_ne_bytes([gateway[2], gateway[3]]), 9);
        assert_eq!(&gateway[8..13], b"utun4");
        let dst = "128.0.0.0".parse().unwrap();
        assert_eq!(prefix_of(parsed.addrs[RTAX_NETMASK], &dst, 0), Some(1));

        let v6 = build(RTM_DELETE, 0, 4, "8000::/1".parse().unwrap(), None);
        assert_eq!(v6.len(), HEADER + 28 + 28);
        let parsed = Message::parse(&v6).unwrap();
        assert!(parsed.addrs[RTAX_GATEWAY].is_none());
        let dst = "8000::".parse().unwrap();
        assert_eq!(prefix_of(parsed.addrs[RTAX_NETMASK], &dst, 0), Some(1));
    }

    #[test]
    fn trimmed_netmasks() {
        let v4: IpAddr = "10.0.0.0".parse().unwrap();
        // 255.255.0.0 trimmed to 6 bytes, family unset.
        assert_eq!(prefix_of(Some(&[6, 0, 0, 0, 255, 255]), &v4, 0), Some(16));
        assert_eq!(prefix_of(Some(&[]), &v4, 0), Some(0));
        assert_eq!(prefix_of(None, &v4, 0), Some(0));
        assert_eq!(prefix_of(None, &v4, RTF_HOST), Some(32));
        assert_eq!(prefix_of(Some(&[8, 0, 0, 0, 255, 0, 255, 0]), &v4, 0), None);
        assert_eq!(prefix_of(Some(&[5, 0, 0, 0, 0xf0]), &v4, 0), Some(4));
    }

    /// A dump entry as the kernel writes it.
    fn entry(flags: i32, index: u16, dst: &str, gateway: Option<&str>, mask: &[u8]) -> Vec<u8> {
        let mut addrs = RTA_DST | RTA_NETMASK;
        let mut body = Vec::new();
        push_sockaddr(&mut body, &sockaddr_ip(dst.parse().unwrap()));
        if let Some(gw) = gateway {
            addrs |= RTA_GATEWAY;
            push_sockaddr(&mut body, &sockaddr_ip(gw.parse().unwrap()));
        }
        push_sockaddr(&mut body, mask);
        let mut msg = vec![0u8; HEADER];
        msg[0..2].copy_from_slice(&((HEADER + body.len()) as u16).to_ne_bytes());
        msg[2] = RTM_VERSION;
        msg[3] = RTM_GET;
        msg[4..6].copy_from_slice(&index.to_ne_bytes());
        msg[8..12].copy_from_slice(&flags.to_ne_bytes());
        msg[12..16].copy_from_slice(&addrs.to_ne_bytes());
        msg.extend_from_slice(&body);
        msg
    }

    #[test]
    fn neighbors_in_a_dump() {
        // An ARP entry: a host route whose gateway is the link-layer address.
        let arp = |index: u16, dst: [u8; 4], mac: &[u8]| {
            let mut sa_dl = vec![0, libc::AF_LINK as u8];
            sa_dl.extend_from_slice(&index.to_ne_bytes());
            sa_dl.extend_from_slice(&[6, 3, mac.len() as u8, 0]);
            sa_dl.extend_from_slice(b"en0");
            sa_dl.extend_from_slice(mac);
            sa_dl.resize(SOCKADDR_DL_LEN.max(sa_dl.len()), 0);
            sa_dl[0] = sa_dl.len() as u8;
            let mut body = Vec::new();
            push_sockaddr(&mut body, &sockaddr_ip(IpAddr::from(dst)));
            push_sockaddr(&mut body, &sa_dl);
            let mut msg = vec![0u8; HEADER];
            msg[0..2].copy_from_slice(&((HEADER + body.len()) as u16).to_ne_bytes());
            msg[2] = RTM_VERSION;
            msg[3] = RTM_GET;
            msg[4..6].copy_from_slice(&index.to_ne_bytes());
            let flags = RTF_UP | RTF_HOST | libc::RTF_LLINFO;
            msg[8..12].copy_from_slice(&flags.to_ne_bytes());
            msg[12..16].copy_from_slice(&(RTA_DST | RTA_GATEWAY).to_ne_bytes());
            msg.extend_from_slice(&body);
            msg
        };
        let mac = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
        let mut buf = arp(4, [192, 168, 1, 7], &[0x02, 0, 0, 0, 0, 7]);
        buf.extend(arp(4, [192, 168, 1, 1], &mac));
        buf.extend(arp(9, [10, 0, 0, 1], &[0x02, 0, 0, 0, 0, 9]));
        // Not resolved yet: no address.
        buf.extend(arp(4, [192, 168, 1, 2], &[]));
        let gateway: IpAddr = "192.168.1.1".parse().unwrap();
        assert_eq!(neighbor_in(&buf, 4, gateway), Some(mac.to_vec()));
        assert_eq!(neighbor_in(&buf, 9, gateway), None, "another interface");
        assert_eq!(neighbor_in(&buf, 4, "192.168.1.2".parse().unwrap()), None);
        assert_eq!(neighbor_in(&buf, 4, "192.168.1.3".parse().unwrap()), None);
    }

    /// Reads the host's ARP table, only reading it, and compares the entry
    /// of the default gateway with what `arp -n` says to this process: an
    /// unsigned test program may not see the table at all (Local Network
    /// privacy), and then neither does `arp` run from it.
    #[test]
    fn reads_the_gateways_neighbor_entry() {
        let routes = default_routes(&[]).unwrap();
        let Some((index, Some(gateway))) = routes.ipv4.as_ref().map(|i| (i.index, i.gateway))
        else {
            return;
        };
        let found = neighbor(index, gateway).unwrap();
        let output = std::process::Command::new("/usr/sbin/arp")
            .args(["-n", &gateway.to_string()])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        // "? (192.168.1.1) at 2:aa:bb:cc:dd:ee on en0 ifscope [ethernet]"
        let listed = text.split_whitespace().skip_while(|w| *w != "at").nth(1);
        match (listed, &found) {
            (Some(text), Some(mac)) if text.contains(':') => {
                let parsed: Vec<u8> = text
                    .split(':')
                    .map(|b| u8::from_str_radix(b, 16).unwrap())
                    .collect();
                assert_eq!(&parsed, mac, "{text}");
            }
            (Some(text), found) if text.contains(':') => panic!("arp lists {text}, read {found:?}"),
            (_, found) => assert_eq!(*found, None, "{text}"),
        }
    }

    #[test]
    fn default_route_in_a_dump() {
        let up_gw = RTF_UP | RTF_GATEWAY | RTF_STATIC;
        let mut dump = Vec::new();
        // A scoped default through en1, which must be skipped.
        dump.extend(entry(
            up_gw | RTF_IFSCOPE,
            5,
            "0.0.0.0",
            Some("192.0.2.254"),
            &[],
        ));
        // Half of the address space through a utun.
        dump.extend(entry(
            RTF_UP | RTF_STATIC,
            9,
            "0.0.0.0",
            None,
            &[5, 0, 0, 0, 0x80],
        ));
        // The primary default through en0.
        dump.extend(entry(up_gw, 4, "0.0.0.0", Some("192.0.2.1"), &[]));
        assert_eq!(
            find_default(&dump, libc::AF_INET, &[]),
            Some((4, Some("192.0.2.1".parse().unwrap())))
        );
        assert_eq!(find_default(&dump, libc::AF_INET, &[4]), None);
        assert_eq!(find_default(&dump, libc::AF_INET6, &[]), None);

        let v6 = entry(up_gw, 4, "::", Some("fe80:4::1"), &[]);
        assert_eq!(
            find_default(&v6, libc::AF_INET6, &[]),
            Some((4, Some("fe80::1".parse().unwrap())))
        );
    }
}
