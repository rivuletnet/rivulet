//! Minimal rtnetlink client: link MTU and state, interface addresses, routes,
//! policy routing rules, neighbor entries, and route change notifications.
use crate::journal::{RIVULET_PROTOCOL, RuleAction, RuleSpec};
use ipnet::IpNet;
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, bind, netlink, recv, sendto,
    socket_with,
};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

pub(super) const NLMSG_HEADER: usize = 16;
pub(super) const NLM_F_REQUEST: u16 = 0x1;
pub(super) const NLM_F_ACK: u16 = 0x4;
pub(super) const NLM_F_DUMP: u16 = 0x300;
const NLM_F_REPLACE: u16 = 0x100;
pub(super) const NLM_F_EXCL: u16 = 0x200;
pub(super) const NLM_F_CREATE: u16 = 0x400;
pub(super) const NLMSG_ERROR: u16 = 2;
pub(super) const NLMSG_DONE: u16 = 3;
const RTM_NEWLINK: u16 = 16;
const RTM_NEWADDR: u16 = 20;
const RTM_NEWROUTE: u16 = 24;
const RTM_DELROUTE: u16 = 25;
const RTM_GETROUTE: u16 = 26;
const RTM_NEWRULE: u16 = 32;
const RTM_NEWNEIGH: u16 = 28;
const RTM_GETNEIGH: u16 = 30;
const NDA_DST: u16 = 1;
const NDA_LLADDR: u16 = 2;
/// Neighbor states without a usable link-layer address.
const NUD_INCOMPLETE: u16 = 0x01;
const NUD_FAILED: u16 = 0x20;
const RTM_DELRULE: u16 = 33;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PRIORITY: u16 = 6;
const RTA_MULTIPATH: u16 = 9;
const RTA_TABLE: u16 = 15;
const RTN_UNICAST: u8 = 1;
const RTN_LOCAL: u8 = 2;
const RT_TABLE_MAIN: u8 = 254;
const RT_SCOPE_UNIVERSE: u8 = 0;
const RT_SCOPE_LINK: u8 = 253;
const RT_SCOPE_NOWHERE: u8 = 255;
const RTNH_F_DEAD: u8 = 1;
const RTNH_F_LINKDOWN: u8 = 16;
const FRA_PRIORITY: u16 = 6;
const FRA_FWMARK: u16 = 10;
const FRA_FWMASK: u16 = 16;
const FRA_PROTOCOL: u16 = 21;
const FR_ACT_UNREACHABLE: u8 = 7;
const FIB_RULE_INVERT: u32 = 0x2;
const IFLA_MTU: u16 = 4;
const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_FLAGS: u16 = 8;
const IFA_F_NODAD: u32 = 0x02;
const IFF_UP: u32 = 0x1;
const RTMGRP_LINK: u32 = 0x1;
const RTMGRP_IPV4_IFADDR: u32 = 0x10;
const RTMGRP_IPV4_ROUTE: u32 = 0x40;
const RTMGRP_IPV6_IFADDR: u32 = 0x100;
const RTMGRP_IPV6_ROUTE: u32 = 0x400;
/// Attribute type bits that are flags (`NLA_F_NESTED`, `NLA_F_NET_BYTEORDER`).
const NLA_TYPE_MASK: u16 = 0x3fff;

/// An `AF_NETLINK`/`NETLINK_ROUTE` socket used for blocking request/ack
/// exchanges.
pub(super) struct Netlink {
    fd: OwnedFd,
    seq: u32,
}

/// A route as reported by a dump.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RouteEntry {
    pub(super) family: u8,
    pub(super) dst_len: u8,
    pub(super) table: u32,
    pub(super) kind: u8,
    pub(super) flags: u32,
    pub(super) dst: Option<IpAddr>,
    pub(super) oif: Option<u32>,
    pub(super) gateway: Option<IpAddr>,
    pub(super) priority: u32,
    /// Next hops of a multipath route: interface, gateway, `RTNH_F_*` flags.
    pub(super) multipath: Vec<(u32, Option<IpAddr>, u8)>,
}

impl Netlink {
    pub(super) fn open() -> io::Result<Self> {
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            None, // NETLINK_ROUTE
        )?;
        Ok(Self { fd, seq: 0 })
    }

    /// Sets the MTU of interface `index`.
    pub(super) fn set_mtu(&mut self, index: u32, mtu: u32) -> io::Result<()> {
        let mut body = ifinfomsg(index, 0, 0);
        push_attr(&mut body, IFLA_MTU, &mtu.to_ne_bytes());
        self.request(RTM_NEWLINK, 0, &body)
    }

    /// Brings interface `index` up.
    pub(super) fn set_up(&mut self, index: u32) -> io::Result<()> {
        self.request(RTM_NEWLINK, 0, &ifinfomsg(index, IFF_UP, IFF_UP))
    }

    /// Adds `net` to interface `index`. IPv6 addresses skip duplicate address
    /// detection, which would otherwise keep them tentative for a while.
    pub(super) fn add_address(&mut self, index: u32, net: IpNet) -> io::Result<()> {
        let (family, addr, flags) = match net {
            IpNet::V4(v4) => (libc::AF_INET as u8, v4.addr().octets().to_vec(), 0),
            IpNet::V6(v6) => (
                libc::AF_INET6 as u8,
                v6.addr().octets().to_vec(),
                IFA_F_NODAD,
            ),
        };
        let mut body = Vec::with_capacity(64);
        body.push(family);
        body.push(net.prefix_len());
        body.push(flags as u8);
        body.push(0); // RT_SCOPE_UNIVERSE
        body.extend_from_slice(&index.to_ne_bytes());
        push_attr(&mut body, IFA_LOCAL, &addr);
        push_attr(&mut body, IFA_ADDRESS, &addr);
        push_attr(&mut body, IFA_FLAGS, &flags.to_ne_bytes());
        self.request(RTM_NEWADDR, NLM_F_CREATE | NLM_F_REPLACE, &body)
    }

    /// Whether the kernel delivers traffic for `addr` locally, which for an
    /// IPv6 address happens only after its local route is installed, some
    /// time after the address is added.
    pub(super) fn is_local(&mut self, addr: Ipv6Addr) -> io::Result<bool> {
        let mut body = rtmsg(libc::AF_INET6 as u8, 128, 0, 0, 0, 0);
        push_attr(&mut body, RTA_DST, &addr.octets());
        let seq = self.send(RTM_GETROUTE, 0, &body)?;
        let mut buf = vec![0u8; 8192];
        loop {
            let (n, _) = recv(&self.fd, &mut buf[..], RecvFlags::empty())?;
            if let Some(result) = parse_route_type(&buf[..n], seq) {
                return Ok(result? == RTN_LOCAL);
            }
        }
    }

    /// Adds a main-table route for `net` out of interface `index`, marked
    /// with Rivulet's protocol number. Fails with `EEXIST` if the main table
    /// already has a route for the prefix with the same metric.
    pub(super) fn add_route(&mut self, index: u32, net: IpNet) -> io::Result<()> {
        let body = route_body(index, net, false);
        self.request(RTM_NEWROUTE, NLM_F_CREATE | NLM_F_EXCL, &body)
    }

    /// Deletes the route [`Netlink::add_route`] added. Matching on the
    /// interface and protocol leaves anyone else's route for the prefix
    /// alone. A missing route is not an error.
    pub(super) fn delete_route(&mut self, index: u32, net: IpNet) -> io::Result<()> {
        let body = route_body(index, net, true);
        ignore_missing(self.request(RTM_DELROUTE, 0, &body))
    }

    /// Every route of `family` (`AF_INET` or `AF_INET6`) in every table.
    pub(super) fn routes(&mut self, family: u8) -> io::Result<Vec<RouteEntry>> {
        let body = rtmsg(family, 0, 0, 0, 0, 0);
        let mut routes = Vec::new();
        self.dump(RTM_GETROUTE, &body, |kind, payload| {
            if kind == RTM_NEWROUTE
                && let Some(route) = parse_route(payload)
            {
                routes.push(route);
            }
        })?;
        Ok(routes)
    }

    /// The neighbor entries of `family` (`AF_INET` or `AF_INET6`) that have
    /// a link-layer address.
    pub(super) fn neighbors(&mut self, family: u8) -> io::Result<Vec<Neighbor>> {
        // struct ndmsg: family, padding, interface, state, flags, type.
        let mut body = vec![0u8; 12];
        body[0] = family;
        let mut neighbors = Vec::new();
        self.dump(RTM_GETNEIGH, &body, |kind, payload| {
            if kind == RTM_NEWNEIGH
                && let Some(neighbor) = parse_neighbor(payload)
            {
                neighbors.push(neighbor);
            }
        })?;
        Ok(neighbors)
    }

    /// Adds a policy routing rule marked with Rivulet's protocol number.
    /// An identical rule (which carries the same mark) counts as added.
    pub(super) fn add_rule(&mut self, rule: &RuleSpec) -> io::Result<()> {
        match self.request(RTM_NEWRULE, NLM_F_CREATE | NLM_F_EXCL, &rule_body(rule)) {
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => Ok(()),
            other => other,
        }
    }

    /// Deletes a rule [`Netlink::add_rule`] added. The kernel matches on the
    /// protocol too, so only Rivulet's rule goes. A missing rule is not an
    /// error.
    pub(super) fn delete_rule(&mut self, rule: &RuleSpec) -> io::Result<()> {
        ignore_missing(self.request(RTM_DELRULE, 0, &rule_body(rule)))
    }

    fn send(&mut self, kind: u16, flags: u16, body: &[u8]) -> io::Result<u32> {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let msg = message(kind, NLM_F_REQUEST | flags, seq, body);
        sendto(
            &self.fd,
            &msg,
            SendFlags::empty(),
            &netlink::SocketAddrNetlink::new(0, 0),
        )?;
        Ok(seq)
    }

    fn request(&mut self, kind: u16, flags: u16, body: &[u8]) -> io::Result<()> {
        let seq = self.send(kind, NLM_F_ACK | flags, body)?;
        let mut buf = vec![0u8; 8192];
        loop {
            let (n, _) = recv(&self.fd, &mut buf[..], RecvFlags::empty())?;
            if let Some(result) = parse_ack(&buf[..n], seq) {
                return result;
            }
        }
    }

    /// Sends a dump request and passes every reply message to `each` as its
    /// type and payload, until the dump ends.
    fn dump(&mut self, kind: u16, body: &[u8], mut each: impl FnMut(u16, &[u8])) -> io::Result<()> {
        let seq = self.send(kind, NLM_F_DUMP, body)?;
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            let (n, _) = recv(&self.fd, &mut buf[..], RecvFlags::empty())?;
            let mut rest = &buf[..n];
            while rest.len() >= NLMSG_HEADER {
                let len = u32_at(rest, 0) as usize;
                if len < NLMSG_HEADER || len > rest.len() {
                    return Err(malformed());
                }
                let msg_kind = u16::from_ne_bytes([rest[4], rest[5]]);
                if u32_at(rest, 8) == seq {
                    match msg_kind {
                        NLMSG_DONE => return Ok(()),
                        NLMSG_ERROR if len >= NLMSG_HEADER + 4 => {
                            let code = i32::from_ne_bytes(rest[16..20].try_into().unwrap());
                            if code != 0 {
                                return Err(io::Error::from_raw_os_error(-code));
                            }
                        }
                        _ => each(msg_kind, &rest[NLMSG_HEADER..len]),
                    }
                }
                rest = &rest[align4(len).min(rest.len())..];
            }
        }
    }
}

/// A `NETLINK_ROUTE` socket subscribed to link, address and route changes.
pub(crate) struct RouteEvents {
    fd: OwnedFd,
}

impl RouteEvents {
    pub(crate) fn open() -> io::Result<Self> {
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        let groups = RTMGRP_LINK
            | RTMGRP_IPV4_IFADDR
            | RTMGRP_IPV4_ROUTE
            | RTMGRP_IPV6_IFADDR
            | RTMGRP_IPV6_ROUTE;
        bind(&fd, &netlink::SocketAddrNetlink::new(0, groups))?;
        Ok(Self { fd })
    }

    /// Reads every pending notification. An overflow (`ENOBUFS`) is not an
    /// error: the caller re-reads the routes after this anyway.
    pub(crate) fn drain(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 8192];
        loop {
            match recv(&self.fd, &mut buf[..], RecvFlags::DONTWAIT) {
                Ok(_) => {}
                Err(rustix::io::Errno::WOULDBLOCK) => return Ok(()),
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

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(err) if matches!(err.raw_os_error(), Some(libc::ESRCH | libc::ENOENT)) => Ok(()),
        other => other,
    }
}

pub(super) fn message(kind: u16, flags: u16, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(NLMSG_HEADER + body.len());
    let len = u32::try_from(NLMSG_HEADER + body.len()).expect("small message");
    msg.extend_from_slice(&len.to_ne_bytes());
    msg.extend_from_slice(&kind.to_ne_bytes());
    msg.extend_from_slice(&flags.to_ne_bytes());
    msg.extend_from_slice(&seq.to_ne_bytes());
    msg.extend_from_slice(&0u32.to_ne_bytes());
    msg.extend_from_slice(body);
    msg
}

fn ifinfomsg(index: u32, flags: u32, change: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(32);
    body.push(0); // AF_UNSPEC
    body.push(0);
    body.extend_from_slice(&0u16.to_ne_bytes()); // ifi_type
    body.extend_from_slice(&(index as i32).to_ne_bytes());
    body.extend_from_slice(&flags.to_ne_bytes());
    body.extend_from_slice(&change.to_ne_bytes());
    body
}

/// `struct rtmsg`: family, dst_len, src_len, tos, table, protocol, scope,
/// type, flags.
fn rtmsg(family: u8, dst_len: u8, table: u8, protocol: u8, scope: u8, kind: u8) -> Vec<u8> {
    let mut body = vec![family, dst_len, 0, 0, table, protocol, scope, kind];
    body.extend_from_slice(&0u32.to_ne_bytes());
    body
}

fn family_of(net: &IpNet) -> u8 {
    match net {
        IpNet::V4(_) => libc::AF_INET as u8,
        IpNet::V6(_) => libc::AF_INET6 as u8,
    }
}

fn route_body(index: u32, net: IpNet, delete: bool) -> Vec<u8> {
    let scope = match (delete, net) {
        // On deletion, "nowhere" matches any scope.
        (true, _) => RT_SCOPE_NOWHERE,
        (false, IpNet::V4(_)) => RT_SCOPE_LINK,
        (false, IpNet::V6(_)) => RT_SCOPE_UNIVERSE,
    };
    let mut body = rtmsg(
        family_of(&net),
        net.prefix_len(),
        RT_TABLE_MAIN,
        RIVULET_PROTOCOL,
        scope,
        RTN_UNICAST,
    );
    match net.network() {
        IpAddr::V4(a) => push_attr(&mut body, RTA_DST, &a.octets()),
        IpAddr::V6(a) => push_attr(&mut body, RTA_DST, &a.octets()),
    }
    push_attr(&mut body, RTA_OIF, &index.to_ne_bytes());
    body
}

fn rule_body(rule: &RuleSpec) -> Vec<u8> {
    let family = if rule.family == 6 {
        libc::AF_INET6 as u8
    } else {
        libc::AF_INET as u8
    };
    let action = match rule.action {
        RuleAction::Unreachable => FR_ACT_UNREACHABLE,
    };
    let flags = if rule.unless_mark.is_some() {
        FIB_RULE_INVERT
    } else {
        0
    };
    // struct fib_rule_hdr: family, dst_len, src_len, tos, table, res1, res2,
    // action, flags.
    let mut body = vec![family, 0, 0, 0, 0, 0, 0, action];
    body.extend_from_slice(&flags.to_ne_bytes());
    push_attr(&mut body, FRA_PRIORITY, &rule.priority.to_ne_bytes());
    if let Some(mark) = rule.unless_mark {
        push_attr(&mut body, FRA_FWMARK, &mark.to_ne_bytes());
        push_attr(&mut body, FRA_FWMASK, &u32::MAX.to_ne_bytes());
    }
    push_attr(&mut body, FRA_PROTOCOL, &[RIVULET_PROTOCOL]);
    body
}

pub(super) fn align4(n: usize) -> usize {
    (n + 3) & !3
}

pub(super) fn push_attr(body: &mut Vec<u8>, kind: u16, data: &[u8]) {
    let len = u16::try_from(4 + data.len()).expect("small attribute");
    body.extend_from_slice(&len.to_ne_bytes());
    body.extend_from_slice(&kind.to_ne_bytes());
    body.extend_from_slice(data);
    body.resize(align4(body.len()), 0);
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
}

fn malformed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed netlink message")
}

/// Iterates over the attributes in `buf` as (type, payload).
pub(super) fn attrs(mut buf: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        if buf.len() < 4 {
            return None;
        }
        let len = usize::from(u16::from_ne_bytes([buf[0], buf[1]]));
        if len < 4 || len > buf.len() {
            return None;
        }
        let kind = u16::from_ne_bytes([buf[2], buf[3]]) & NLA_TYPE_MASK;
        let data = &buf[4..len];
        buf = &buf[align4(len).min(buf.len())..];
        Some((kind, data))
    })
}

fn ip_from(family: u8, data: &[u8]) -> Option<IpAddr> {
    match (i32::from(family), data.len()) {
        (libc::AF_INET, 4) => Some(Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?).into()),
        (libc::AF_INET6, 16) => Some(Ipv6Addr::from(<[u8; 16]>::try_from(data).ok()?).into()),
        _ => None,
    }
}

/// Parses the payload of an `RTM_NEWROUTE` message.
fn parse_route(payload: &[u8]) -> Option<RouteEntry> {
    if payload.len() < 12 {
        return None;
    }
    let family = payload[0];
    let mut route = RouteEntry {
        family,
        dst_len: payload[1],
        table: u32::from(payload[4]),
        kind: payload[7],
        flags: u32_at(payload, 8),
        ..RouteEntry::default()
    };
    for (kind, data) in attrs(&payload[12..]) {
        match kind {
            RTA_DST => route.dst = ip_from(family, data),
            RTA_OIF if data.len() == 4 => route.oif = Some(u32_at(data, 0)),
            RTA_GATEWAY => route.gateway = ip_from(family, data),
            RTA_PRIORITY if data.len() == 4 => route.priority = u32_at(data, 0),
            RTA_TABLE if data.len() == 4 => route.table = u32_at(data, 0),
            RTA_MULTIPATH => {
                let mut rest = data;
                // struct rtnexthop: len, flags, hops, ifindex, then attributes.
                while rest.len() >= 8 {
                    let len = usize::from(u16::from_ne_bytes([rest[0], rest[1]]));
                    if len < 8 || len > rest.len() {
                        break;
                    }
                    let flags = rest[2];
                    let index = u32_at(rest, 4);
                    let gateway = attrs(&rest[8..len])
                        .find(|(k, _)| *k == RTA_GATEWAY)
                        .and_then(|(_, d)| ip_from(family, d));
                    route.multipath.push((index, gateway, flags));
                    rest = &rest[align4(len).min(rest.len())..];
                }
            }
            _ => {}
        }
    }
    Some(route)
}

/// A neighbor entry with its link-layer address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Neighbor {
    pub(super) index: u32,
    pub(super) address: IpAddr,
    pub(super) link: Vec<u8>,
}

/// Parses the payload of an `RTM_NEWNEIGH` message; entries without a
/// usable link-layer address are skipped.
fn parse_neighbor(payload: &[u8]) -> Option<Neighbor> {
    if payload.len() < 12 {
        return None;
    }
    let family = payload[0];
    let index = u32_at(payload, 4);
    let state = u16::from_ne_bytes([payload[8], payload[9]]);
    if state & (NUD_INCOMPLETE | NUD_FAILED) != 0 {
        return None;
    }
    let (mut address, mut link) = (None, None);
    for (kind, data) in attrs(&payload[12..]) {
        match kind {
            NDA_DST => address = ip_from(family, data),
            NDA_LLADDR if !data.is_empty() && data.iter().any(|b| *b != 0) => {
                link = Some(data.to_vec());
            }
            _ => {}
        }
    }
    Some(Neighbor {
        index,
        address: address?,
        link: link?,
    })
}

/// The default route of the main table with the lowest metric, ignoring
/// routes through `exclude` and dead or link-down next hops. Returns the
/// interface and gateway.
pub(super) fn select_default(
    routes: &[RouteEntry],
    exclude: &[u32],
) -> Option<(u32, Option<IpAddr>)> {
    let usable = |index: u32, flags: u8| {
        !exclude.contains(&index) && flags & (RTNH_F_DEAD | RTNH_F_LINKDOWN) == 0
    };
    routes
        .iter()
        .filter(|r| r.dst_len == 0 && r.table == u32::from(RT_TABLE_MAIN) && r.kind == RTN_UNICAST)
        .filter_map(|r| {
            let hop = match r.oif {
                Some(index) => usable(index, r.flags as u8).then_some((index, r.gateway)),
                None => r
                    .multipath
                    .iter()
                    .find(|(index, _, flags)| usable(*index, *flags))
                    .map(|(index, gateway, _)| (*index, *gateway)),
            }?;
            Some((r.priority, hop))
        })
        .min_by_key(|(priority, _)| *priority)
        .map(|(_, hop)| hop)
}

/// Looks for the acknowledgement of request `seq` among the messages in `buf`.
/// Returns `None` if the datagram does not contain it.
pub(super) fn parse_ack(mut buf: &[u8], seq: u32) -> Option<io::Result<()>> {
    while buf.len() >= NLMSG_HEADER {
        let len = u32_at(buf, 0) as usize;
        if len < NLMSG_HEADER || len > buf.len() {
            return Some(Err(malformed()));
        }
        let kind = u16::from_ne_bytes([buf[4], buf[5]]);
        let msg_seq = u32_at(buf, 8);
        if msg_seq == seq {
            match kind {
                NLMSG_ERROR if len >= NLMSG_HEADER + 4 => {
                    let code = i32::from_ne_bytes(buf[16..20].try_into().unwrap());
                    return Some(if code == 0 {
                        Ok(())
                    } else {
                        Err(io::Error::from_raw_os_error(-code))
                    });
                }
                NLMSG_DONE => return Some(Ok(())),
                _ => {}
            }
        }
        buf = &buf[align4(len).min(buf.len())..];
    }
    None
}

/// Finds the reply to route lookup `seq` in `buf` and returns its route
/// type. Returns `None` if the datagram does not contain it.
fn parse_route_type(mut buf: &[u8], seq: u32) -> Option<io::Result<u8>> {
    while buf.len() >= NLMSG_HEADER {
        let len = u32_at(buf, 0) as usize;
        if len < NLMSG_HEADER || len > buf.len() {
            return Some(Err(malformed()));
        }
        let kind = u16::from_ne_bytes([buf[4], buf[5]]);
        if u32_at(buf, 8) == seq {
            match kind {
                RTM_NEWROUTE if len >= NLMSG_HEADER + 12 => return Some(Ok(buf[NLMSG_HEADER + 7])),
                NLMSG_ERROR if len >= NLMSG_HEADER + 4 => {
                    let code = i32::from_ne_bytes(buf[16..20].try_into().unwrap());
                    return Some(Err(io::Error::from_raw_os_error(-code)));
                }
                _ => {}
            }
        }
        buf = &buf[align4(len).min(buf.len())..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: u16, seq: u32, payload: &[u8]) -> Vec<u8> {
        super::message(kind, 0, seq, payload)
    }

    #[test]
    fn attributes_are_padded() {
        let mut body = Vec::new();
        push_attr(&mut body, 1, &[1, 2, 3, 4, 5]);
        assert_eq!(body.len(), 12);
        assert_eq!(u16::from_ne_bytes([body[0], body[1]]), 9);
        push_attr(&mut body, 2, &[9; 4]);
        assert_eq!(body.len(), 20);
        let parsed: Vec<_> = attrs(&body).collect();
        assert_eq!(parsed, [(1, &[1, 2, 3, 4, 5][..]), (2, &[9; 4][..])]);
    }

    #[test]
    fn route_lookup_replies() {
        let route = rtmsg(libc::AF_INET6 as u8, 128, 254, 2, 0, RTN_LOCAL);
        let reply = message(RTM_NEWROUTE, 5, &route);
        assert_eq!(parse_route_type(&reply, 5).unwrap().unwrap(), RTN_LOCAL);
        assert!(parse_route_type(&reply, 6).is_none());
        let mut unreachable = (-libc::ENETUNREACH).to_ne_bytes().to_vec();
        unreachable.extend_from_slice(&[0; 16]);
        assert!(
            parse_route_type(&message(NLMSG_ERROR, 5, &unreachable), 5)
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn acks_and_errors() {
        let ok = message(NLMSG_ERROR, 7, &[0; 20]);
        assert!(matches!(parse_ack(&ok, 7), Some(Ok(()))));
        assert!(parse_ack(&ok, 8).is_none());
        let mut eperm = (-libc::EPERM).to_ne_bytes().to_vec();
        eperm.extend_from_slice(&[0; 16]);
        let err = parse_ack(&message(NLMSG_ERROR, 3, &eperm), 3)
            .unwrap()
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        // A message for another request before ours.
        let mut two = message(RTM_NEWADDR, 2, &[0; 8]);
        two.extend_from_slice(&ok);
        assert!(matches!(parse_ack(&two, 7), Some(Ok(()))));
        // A length past the datagram.
        let mut bad = ok.clone();
        bad[0] = 200;
        assert!(matches!(parse_ack(&bad, 7), Some(Err(_))));
    }

    #[test]
    fn route_messages_round_trip() {
        let net: IpNet = "128.0.0.0/1".parse().unwrap();
        let body = route_body(7, net, false);
        let route = parse_route(&body).unwrap();
        assert_eq!(route.family, libc::AF_INET as u8);
        assert_eq!(route.dst_len, 1);
        assert_eq!(route.dst, Some("128.0.0.0".parse().unwrap()));
        assert_eq!(route.oif, Some(7));
        assert_eq!(route.table, 254);
        assert_eq!(body[5], RIVULET_PROTOCOL);
        assert_eq!(body[6], RT_SCOPE_LINK);
        assert_eq!(route_body(7, net, true)[6], RT_SCOPE_NOWHERE);
        let v6 = route_body(7, "8000::/1".parse().unwrap(), false);
        assert_eq!(v6[6], RT_SCOPE_UNIVERSE);
    }

    #[test]
    fn neighbor_messages() {
        let entry = |state: u16, lladdr: &[u8]| {
            let mut payload = vec![libc::AF_INET as u8, 0, 0, 0];
            payload.extend_from_slice(&3u32.to_ne_bytes());
            payload.extend_from_slice(&state.to_ne_bytes());
            payload.extend_from_slice(&[0, 1]);
            push_attr(&mut payload, NDA_DST, &[192, 168, 1, 1]);
            if !lladdr.is_empty() {
                push_attr(&mut payload, NDA_LLADDR, lladdr);
            }
            payload
        };
        let mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
        // Reachable and stale entries both know the gateway's address.
        for state in [0x02, 0x04] {
            assert_eq!(
                parse_neighbor(&entry(state, &mac)),
                Some(Neighbor {
                    index: 3,
                    address: "192.168.1.1".parse().unwrap(),
                    link: mac.to_vec(),
                })
            );
        }
        assert_eq!(parse_neighbor(&entry(NUD_INCOMPLETE, &mac)), None);
        assert_eq!(parse_neighbor(&entry(NUD_FAILED, &mac)), None);
        assert_eq!(parse_neighbor(&entry(0x02, &[])), None);
        assert_eq!(parse_neighbor(&entry(0x02, &[0; 6])), None);
        assert_eq!(parse_neighbor(&[0; 4]), None);
    }

    #[test]
    fn rule_messages() {
        let rule = RuleSpec {
            family: 6,
            priority: 9000,
            action: RuleAction::Unreachable,
            unless_mark: Some(0x52),
        };
        let body = rule_body(&rule);
        assert_eq!(body[0], libc::AF_INET6 as u8);
        assert_eq!(body[7], FR_ACT_UNREACHABLE);
        assert_eq!(u32_at(&body, 8), FIB_RULE_INVERT);
        let parsed: Vec<_> = attrs(&body[12..]).collect();
        assert_eq!(parsed[0], (FRA_PRIORITY, &9000u32.to_ne_bytes()[..]));
        assert_eq!(parsed[1], (FRA_FWMARK, &0x52u32.to_ne_bytes()[..]));
        assert_eq!(parsed[2], (FRA_FWMASK, &u32::MAX.to_ne_bytes()[..]));
        assert_eq!(parsed[3], (FRA_PROTOCOL, &[RIVULET_PROTOCOL][..]));
        let plain = rule_body(&RuleSpec {
            unless_mark: None,
            family: 4,
            ..rule
        });
        assert_eq!(u32_at(&plain, 8), 0);
        assert_eq!(attrs(&plain[12..]).count(), 2);
    }

    fn default_route(oif: u32, priority: u32, gateway: &str) -> RouteEntry {
        RouteEntry {
            family: libc::AF_INET as u8,
            table: 254,
            kind: RTN_UNICAST,
            oif: Some(oif),
            gateway: Some(gateway.parse().unwrap()),
            priority,
            ..RouteEntry::default()
        }
    }

    #[test]
    fn default_route_selection() {
        let mut routes = vec![
            default_route(2, 200, "192.0.2.1"),
            default_route(3, 100, "198.51.100.1"),
            // Not a default route.
            RouteEntry {
                dst_len: 1,
                ..default_route(9, 0, "203.0.113.1")
            },
            // Another table.
            RouteEntry {
                table: 100,
                ..default_route(8, 0, "203.0.113.1")
            },
        ];
        assert_eq!(
            select_default(&routes, &[]),
            Some((3, Some("198.51.100.1".parse().unwrap())))
        );
        assert_eq!(select_default(&routes, &[3]).unwrap().0, 2);
        routes[1].flags = u32::from(RTNH_F_LINKDOWN);
        assert_eq!(select_default(&routes, &[]).unwrap().0, 2);
        assert_eq!(select_default(&routes, &[2]), None);
        let multipath = RouteEntry {
            oif: None,
            gateway: None,
            multipath: vec![
                (4, None, RTNH_F_DEAD),
                (5, Some("192.0.2.9".parse().unwrap()), 0),
            ],
            ..default_route(0, 50, "192.0.2.1")
        };
        assert_eq!(
            select_default(&[multipath], &[]),
            Some((5, Some("192.0.2.9".parse().unwrap())))
        );
    }

    #[test]
    fn parses_multipath_routes() {
        let mut body = rtmsg(libc::AF_INET as u8, 0, 254, 3, 0, RTN_UNICAST);
        let mut hops = Vec::new();
        for (index, gw) in [(4u32, [192, 0, 2, 1]), (5, [192, 0, 2, 2])] {
            let mut attrs = Vec::new();
            push_attr(&mut attrs, RTA_GATEWAY, &gw);
            let len = 8 + attrs.len() as u16;
            hops.extend_from_slice(&len.to_ne_bytes());
            hops.push(0);
            hops.push(0);
            hops.extend_from_slice(&index.to_ne_bytes());
            hops.extend_from_slice(&attrs);
        }
        push_attr(&mut body, RTA_MULTIPATH, &hops);
        push_attr(&mut body, RTA_PRIORITY, &10u32.to_ne_bytes());
        let route = parse_route(&body).unwrap();
        assert_eq!(route.priority, 10);
        assert_eq!(route.multipath.len(), 2);
        assert_eq!(
            route.multipath[1],
            (5, Some("192.0.2.2".parse().unwrap()), 0)
        );
    }
}
