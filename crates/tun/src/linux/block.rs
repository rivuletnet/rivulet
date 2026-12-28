//! The nftables table of [`Block`](crate::Block), `inet rivulet_block`.
//!
//! It belongs to a netlink socket like the one of `strict_route`
//! ([`super::nft`]), but every process that holds a duplicate of the socket
//! can change it, and it lasts until the last duplicate closes. systemd
//! keeps one for the service and closes it when the service stops, so the
//! table cannot outlive the service whatever happens to Rivulet.
use super::{
    netlink::{
        NLM_F_ACK, NLM_F_CREATE, NLM_F_REQUEST, Netlink, RouteEntry, message, parse_ack, push_attr,
    },
    nft::*,
};
use crate::{
    block::BlockRules,
    error::Error,
    interfaces::name_of,
    route_set::{Families, RouteSet},
};
use ipnet::IpNet;
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink, recv, sendto,
    socket_with, sockopt,
};
use std::{
    collections::BTreeMap,
    io,
    net::IpAddr,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

const TABLE: &str = "rivulet_block";
/// The chain with the rules; the hooks only lead here.
const RULES: &str = "rules";
const NFT_MSG_GETTABLE: u16 = 1;
const NFT_MSG_DELTABLE: u16 = 2;
const NFT_MSG_NEWSET: u16 = 9;
const NFT_MSG_NEWSETELEM: u16 = 12;
const NF_INET_FORWARD: u32 = 2;
const NFPROTO_IPV4: u8 = 2;
const NFPROTO_IPV6: u8 = 10;
const NFT_META_OIFNAME: u32 = 7;
const NFT_META_NFPROTO: u32 = 15;
const NFT_CMP_LTE: u32 = 3;
const NFT_CMP_GTE: u32 = 5;
const NFT_PAYLOAD_NETWORK_HEADER: u32 = 1;
const NFT_REJECT_ICMPX_ADMIN_PROHIBITED: u8 = 3;
const NFTA_SET_TABLE: u16 = 1;
const NFTA_SET_NAME: u16 = 2;
const NFTA_SET_FLAGS: u16 = 3;
const NFTA_SET_KEY_TYPE: u16 = 4;
const NFTA_SET_KEY_LEN: u16 = 5;
const NFTA_SET_ID: u16 = 10;
const NFT_SET_ANONYMOUS: u32 = 0x1;
const NFT_SET_CONSTANT: u32 = 0x2;
const NFT_SET_INTERVAL: u32 = 0x4;
const NFTA_SET_ELEM_LIST_TABLE: u16 = 1;
const NFTA_SET_ELEM_LIST_SET: u16 = 2;
const NFTA_SET_ELEM_LIST_ELEMENTS: u16 = 3;
const NFTA_SET_ELEM_LIST_SET_ID: u16 = 4;
const NFTA_SET_ELEM_KEY: u16 = 1;
const NFTA_SET_ELEM_FLAGS: u16 = 3;
const NFT_SET_ELEM_INTERVAL_END: u32 = 0x1;
const NFTA_LOOKUP_SET: u16 = 1;
const NFTA_LOOKUP_SREG: u16 = 2;
const NFTA_LOOKUP_SET_ID: u16 = 4;
const NFTA_LOOKUP_FLAGS: u16 = 5;
const NFT_LOOKUP_F_INV: u32 = 1;
const NFTA_IMMEDIATE_DREG: u16 = 1;
const NFTA_IMMEDIATE_DATA: u16 = 2;
const NFT_REG_VERDICT: u32 = 0;
const NFTA_DATA_VERDICT: u16 = 2;
const NFTA_VERDICT_CODE: u16 = 1;
const NFTA_VERDICT_CHAIN: u16 = 2;
const NFT_JUMP: i32 = -3;
const IPPROTO_ICMPV6: u8 = 58;
/// Every set's name; the kernel puts a number in it.
const SET: &str = "__set%d";
/// Set elements of one message, whose length has 16 bits.
const ELEMENTS: usize = 1000;
/// A list of tens of thousands of prefixes still fits in one transaction.
const SEND_BUFFER: usize = 16 << 20;

/// The addresses a local network uses: private, link-local and multicast.
const LOCAL: [&str; 9] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "224.0.0.0/4",
    "255.255.255.255/32",
    "fc00::/7",
    "fe80::/10",
    "ff00::/8",
];

/// A handle on the rules that refuse traffic while Rivulet does not run.
///
/// The rules last until [`Block::clear`] or until nobody keeps the
/// descriptor they belong to, of which systemd can keep a duplicate. They go
/// when the service stops, and nothing else has to run for that.
#[derive(Debug)]
pub struct Block {
    /// The socket that owns the table, or will once [`Block::set`] makes it.
    fd: OwnedFd,
    /// The transaction made last.
    last: Mutex<Vec<Message>>,
}

/// The rules belong to no interface.
pub(crate) fn own_interface() -> Option<u32> {
    None
}

impl Block {
    /// A new handle, without rules.
    pub fn open() -> io::Result<Self> {
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            Some(netlink::NETFILTER),
        )?;
        Ok(Self::new(fd))
    }

    /// The handle a duplicate of [`Block::as_fd`] belongs to. An error if
    /// `fd` is something else.
    pub fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        if sockopt::socket_domain(&fd)? != AddressFamily::NETLINK
            || sockopt::socket_protocol(&fd)? != Some(netlink::NETFILTER)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self::new(fd))
    }

    fn new(fd: OwnedFd) -> Self {
        Self {
            fd,
            last: Mutex::default(),
        }
    }

    /// The descriptor to duplicate for others that keep the rules.
    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Puts `rules` in place, or in place of those there, without a moment
    /// between them: in one transaction, and in none if it would be the one
    /// made last. Reads the routes and bridges of the system anew, so call it
    /// again when they change. Needs root.
    pub fn set(&self, rules: &BlockRules) -> Result<(), Error> {
        let mut last = self.last();
        let routes = Netlink::open()
            .and_then(|mut nl| {
                let mut routes = nl.routes(libc::AF_INET as u8)?;
                routes.extend(nl.routes(libc::AF_INET6 as u8)?);
                Ok(routes)
            })
            .map_err(Error::at("read the routing table"))?;
        let batch = table(
            rules,
            &routed(&routes, name_of),
            &inner_bridges(Path::new("/sys/class/net")),
        );
        if batch == *last {
            return Ok(());
        }
        self.transact(&batch).map_err(|e| match e.raw_os_error() {
            Some(libc::EOPNOTSUPP | libc::EPROTONOSUPPORT) => {
                Error::Unsupported("block_when_down without nf_tables owner tables (Linux 5.12)")
            }
            _ => Error::sys("create the nftables table", e),
        })?;
        *last = batch;
        Ok(())
    }

    /// Lifts the rules, if there are any.
    pub fn clear(&self) -> io::Result<()> {
        self.last().clear();
        let mut table = nfgenmsg(NFPROTO_INET);
        push_attr(&mut table, NFTA_TABLE_NAME, &cstr(TABLE));
        let delete = [begin(), (nft(NFT_MSG_DELTABLE), NLM_F_ACK, table), end()];
        match self.transact(&delete) {
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(()),
            other => other,
        }
    }

    /// Whether the rules are in place, also those of another handle.
    pub fn present(&self) -> io::Result<bool> {
        let mut table = nfgenmsg(NFPROTO_INET);
        push_attr(&mut table, NFTA_TABLE_NAME, &cstr(TABLE));
        match self.transact(&[(nft(NFT_MSG_GETTABLE), NLM_F_ACK, table)]) {
            Ok(()) => Ok(true),
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn last(&self) -> MutexGuard<'_, Vec<Message>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `messages` and waits until the kernel took or refused them.
    fn transact(&self, messages: &[Message]) -> io::Result<()> {
        sockopt::set_socket_timeout(
            &self.fd,
            sockopt::Timeout::Recv,
            Some(Duration::from_secs(2)),
        )?;
        let _ = sockopt::set_socket_send_buffer_size_force(&self.fd, SEND_BUFFER);
        let mut buf = vec![0u8; 8192];
        // Answers a process that used the socket before did not read.
        while recv(&self.fd, &mut buf[..], RecvFlags::DONTWAIT).is_ok() {}
        // Not the numbers of that process.
        let first = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |t| t.subsec_nanos());
        let mut sent = Vec::new();
        let mut last = first;
        for (i, (kind, flags, body)) in messages.iter().enumerate() {
            let seq = first.wrapping_add(i as u32);
            sent.extend_from_slice(&message(*kind, NLM_F_REQUEST | flags, seq, body));
            if flags & NLM_F_ACK != 0 {
                last = seq;
            }
        }
        sendto(
            &self.fd,
            &sent,
            SendFlags::empty(),
            &netlink::SocketAddrNetlink::new(0, 0),
        )?;
        loop {
            let (n, _) = recv(&self.fd, &mut buf[..], RecvFlags::empty())?;
            // A transaction that cannot be committed is refused at its
            // first message, which asks for no acknowledgement.
            for seq in (0..messages.len() as u32).map(|i| first.wrapping_add(i)) {
                match parse_ack(&buf[..n], seq) {
                    Some(Ok(())) if seq == last => return Ok(()),
                    Some(Ok(())) | None => {}
                    Some(Err(e)) => return Err(e),
                }
            }
        }
    }
}

fn nft(kind: u16) -> u16 {
    (NFNL_SUBSYS_NFTABLES << 8) | kind
}

fn begin() -> Message {
    let mut body = nfgenmsg(0);
    body[2..4].copy_from_slice(&NFNL_SUBSYS_NFTABLES.to_be_bytes());
    (NFNL_MSG_BATCH_BEGIN, 0, body)
}

fn end() -> Message {
    (NFNL_MSG_BATCH_END, 0, begin().2)
}

/// The prefixes with a route of their own, by interface: those reach their
/// interface whether or not Rivulet runs. Half of all addresses is no
/// destination but a default route in disguise.
fn routed(
    routes: &[RouteEntry],
    name: impl Fn(u32) -> Option<String>,
) -> BTreeMap<String, Vec<IpNet>> {
    let mut found: BTreeMap<String, Vec<IpNet>> = BTreeMap::new();
    for route in routes {
        let shortest = if i32::from(route.family) == libc::AF_INET {
            8
        } else {
            16
        };
        if route.dst_len < shortest || route.table == u32::from(libc::RT_TABLE_LOCAL) {
            continue;
        }
        let Some(net) = route
            .dst
            .and_then(|dst| IpNet::new(dst, route.dst_len).ok())
        else {
            continue;
        };
        let hops = route.multipath.iter().map(|(index, _, _)| *index);
        for name in route.oif.into_iter().chain(hops).filter_map(&name) {
            found.entry(name).or_default().push(net);
        }
    }
    found
}

/// Bridges that lead to nothing but containers and virtual machines here:
/// none of their ports is a network card or stacked on one.
fn inner_bridges(root: &Path) -> Vec<String> {
    let list = |dir: &Path| {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    };
    let outer = |port: &String| {
        let dir = root.join(port);
        dir.join("device").exists() || list(&dir).iter().any(|f| f.starts_with("lower_"))
    };
    let mut bridges = list(root);
    bridges.retain(|name| {
        let dir = root.join(name);
        dir.join("bridge").exists() && !list(&dir.join("brif")).iter().any(outer)
    });
    bridges
}

/// A transaction that makes the table, or replaces what it has.
fn table(
    rules: &BlockRules,
    routed: &BTreeMap<String, Vec<IpNet>>,
    inner: &[String],
) -> Vec<Message> {
    let mut t = Transaction::new();
    let lo = "lo".to_owned();
    for name in [&lo].into_iter().chain(&rules.tuns).chain(inner) {
        let mut rule = oifname(name);
        rule.push(accept());
        t.rule(rule);
    }
    t.rule(vec![
        meta(NFT_META_MARK),
        cmp(NFT_CMP_EQ, &rules.bypass_mark.to_ne_bytes()),
        accept(),
    ]);
    for protocol in [IPPROTO_UDP, IPPROTO_TCP] {
        for (interface, server) in &rules.resolvers {
            let mut rule = oifname(interface);
            rule.extend(address(*server));
            rule.extend(port(protocol, 2, 53));
            rule.push(accept());
            t.rule(rule);
        }
        let mut rule = port(protocol, 2, 53);
        rule.push(reject(protocol == IPPROTO_TCP));
        t.rule(rule);
    }
    // DHCP to a server that is not on the local network.
    for (client, server) in [(68, 67), (546, 547)] {
        let mut rule = port(IPPROTO_UDP, 0, client);
        rule.extend(port(IPPROTO_UDP, 2, server));
        rule.push(accept());
        t.rule(rule);
    }
    // Router and neighbor discovery.
    t.rule(vec![
        meta(NFT_META_L4PROTO),
        cmp(NFT_CMP_EQ, &[IPPROTO_ICMPV6]),
        payload(NFT_PAYLOAD_TRANSPORT_HEADER, 0, 1),
        cmp(NFT_CMP_GTE, &[133]),
        cmp(NFT_CMP_LTE, &[136]),
        accept(),
    ]);
    t.nets(&[], &LOCAL.map(|net| net.parse().expect("a prefix")), false);
    for (interface, nets) in routed {
        if !rules.tuns.contains(interface) {
            t.nets(&oifname(interface), nets, false);
        }
    }
    t.nets(&[], rules.captured.nets(), true);
    t.rule(vec![
        meta(NFT_META_L4PROTO),
        cmp(NFT_CMP_EQ, &[IPPROTO_TCP]),
        reject(true),
    ]);
    t.rule(vec![reject(false)]);
    t.finish()
}

/// What a rule is made of, in order.
type Exprs = Vec<Vec<u8>>;

struct Transaction {
    messages: Vec<Message>,
    sets: u32,
}

impl Transaction {
    /// Makes the table and its chains, without rules.
    fn new() -> Self {
        let create = NLM_F_CREATE | NLM_F_ACK;
        let mut table = nfgenmsg(NFPROTO_INET);
        push_attr(&mut table, NFTA_TABLE_NAME, &cstr(TABLE));
        let owner = NFT_TABLE_F_OWNER.to_be_bytes();
        push_attr(&mut table, NFTA_TABLE_FLAGS, &owner);
        // Naming only the table, it empties every chain.
        let mut flush = nfgenmsg(NFPROTO_INET);
        push_attr(&mut flush, NFTA_RULE_TABLE, &cstr(TABLE));
        let mut t = Self {
            messages: vec![
                begin(),
                (nft(NFT_MSG_NEWTABLE), create, table),
                (nft(NFT_MSG_DELRULE), NLM_F_ACK, flush),
                chain(RULES, None),
            ],
            sets: 0,
        };
        for (name, hook) in [("output", NF_INET_LOCAL_OUT), ("forward", NF_INET_FORWARD)] {
            t.messages.push(chain(name, Some(hook)));
            t.rule_in(name, vec![verdict(NFT_JUMP, Some(RULES))]);
        }
        t
    }

    fn finish(mut self) -> Vec<Message> {
        self.messages.push(end());
        self.messages
    }

    fn rule(&mut self, exprs: Exprs) {
        self.rule_in(RULES, exprs);
    }

    fn rule_in(&mut self, chain: &str, exprs: Exprs) {
        let mut list = Vec::new();
        for expr in exprs {
            push_attr(&mut list, NFTA_LIST_ELEM | NLA_F_NESTED, &expr);
        }
        let mut rule = nfgenmsg(NFPROTO_INET);
        push_attr(&mut rule, NFTA_RULE_TABLE, &cstr(TABLE));
        push_attr(&mut rule, NFTA_RULE_CHAIN, &cstr(chain));
        push_attr(&mut rule, NFTA_RULE_EXPRESSIONS | NLA_F_NESTED, &list);
        // Appends rather than putting it first.
        const NLM_F_APPEND: u16 = 0x800;
        let flags = NLM_F_CREATE | NLM_F_APPEND | NLM_F_ACK;
        self.messages.push((nft(NFT_MSG_NEWRULE), flags, rule));
    }

    /// Accepts packets that match `also` and go to one of `nets`, or with
    /// `except` those that go anywhere else.
    fn nets(&mut self, also: &[Vec<u8>], nets: &[IpNet], except: bool) {
        for (v6, proto) in [(false, NFPROTO_IPV4), (true, NFPROTO_IPV6)] {
            let ranges = ranges(nets, v6);
            let highest = if v6 { u128::MAX } else { u32::MAX.into() };
            // The set leaves nothing to match.
            let never = if except {
                ranges == [(0, highest)]
            } else {
                ranges.is_empty()
            };
            if never {
                continue;
            }
            let mut rule = also.to_vec();
            rule.extend([meta(NFT_META_NFPROTO), cmp(NFT_CMP_EQ, &[proto])]);
            if !ranges.is_empty() {
                let id = self.set(v6, highest, &ranges);
                rule.push(destination(v6));
                rule.push(lookup(id, except));
            }
            rule.push(accept());
            self.rule(rule);
        }
    }

    /// A set of address ranges for the next rule; its ID.
    fn set(&mut self, v6: bool, highest: u128, ranges: &[(u128, u128)]) -> u32 {
        self.sets += 1;
        let id = self.sets.to_be_bytes();
        // nft's numbers of `ipv4_addr` and `ipv6_addr`, for `nft list`.
        let (kind, len) = if v6 { (8u32, 16u32) } else { (7, 4) };
        let flags = NFT_SET_ANONYMOUS | NFT_SET_CONSTANT | NFT_SET_INTERVAL;
        let mut set = nfgenmsg(NFPROTO_INET);
        push_attr(&mut set, NFTA_SET_TABLE, &cstr(TABLE));
        push_attr(&mut set, NFTA_SET_NAME, &cstr(SET));
        push_attr(&mut set, NFTA_SET_FLAGS, &flags.to_be_bytes());
        push_attr(&mut set, NFTA_SET_KEY_TYPE, &kind.to_be_bytes());
        push_attr(&mut set, NFTA_SET_KEY_LEN, &len.to_be_bytes());
        push_attr(&mut set, NFTA_SET_ID, &id);
        let create = NLM_F_CREATE | NLM_F_ACK;
        self.messages.push((nft(NFT_MSG_NEWSET), create, set));
        let bounds: Vec<(u128, bool)> = ranges
            .iter()
            .flat_map(|(first, last)| {
                [
                    Some((*first, false)),
                    (*last < highest).then(|| (last + 1, true)),
                ]
            })
            .flatten()
            .collect();
        for bounds in bounds.chunks(ELEMENTS) {
            let mut elements = Vec::new();
            for (address, end) in bounds {
                let mut key = Vec::new();
                let bytes = address.to_be_bytes();
                push_attr(&mut key, NFTA_DATA_VALUE, &bytes[16 - len as usize..]);
                let mut element = Vec::new();
                push_attr(&mut element, NFTA_SET_ELEM_KEY | NLA_F_NESTED, &key);
                if *end {
                    let end = NFT_SET_ELEM_INTERVAL_END.to_be_bytes();
                    push_attr(&mut element, NFTA_SET_ELEM_FLAGS, &end);
                }
                push_attr(&mut elements, NFTA_LIST_ELEM | NLA_F_NESTED, &element);
            }
            let mut body = nfgenmsg(NFPROTO_INET);
            push_attr(&mut body, NFTA_SET_ELEM_LIST_TABLE, &cstr(TABLE));
            push_attr(&mut body, NFTA_SET_ELEM_LIST_SET, &cstr(SET));
            push_attr(&mut body, NFTA_SET_ELEM_LIST_SET_ID, &id);
            let list = NFTA_SET_ELEM_LIST_ELEMENTS | NLA_F_NESTED;
            push_attr(&mut body, list, &elements);
            self.messages.push((nft(NFT_MSG_NEWSETELEM), create, body));
        }
        self.sets
    }
}

/// The addresses of one family in `nets`, as separate ranges in order.
fn ranges(nets: &[IpNet], v6: bool) -> Vec<(u128, u128)> {
    let families = Families {
        ipv4: !v6,
        ipv6: v6,
    };
    let mut ranges: Vec<(u128, u128)> = Vec::new();
    // Without a prefix `compute` takes the whole family.
    if !nets.iter().any(|net| net.addr().is_ipv6() == v6) {
        return ranges;
    }
    let number = |address: IpAddr| match address {
        IpAddr::V4(v4) => u32::from(v4).into(),
        IpAddr::V6(v6) => u128::from(v6),
    };
    for net in RouteSet::compute(nets, &[], families).nets() {
        let (first, last) = (number(net.network()), number(net.broadcast()));
        match ranges.last_mut() {
            Some(before) if before.1 + 1 == first => before.1 = last,
            _ => ranges.push((first, last)),
        }
    }
    ranges
}

fn chain(name: &str, hook: Option<u32>) -> Message {
    let mut chain = nfgenmsg(NFPROTO_INET);
    push_attr(&mut chain, NFTA_CHAIN_TABLE, &cstr(TABLE));
    push_attr(&mut chain, NFTA_CHAIN_NAME, &cstr(name));
    if let Some(number) = hook {
        let mut hook = Vec::new();
        push_attr(&mut hook, NFTA_HOOK_HOOKNUM, &number.to_be_bytes());
        push_attr(&mut hook, NFTA_HOOK_PRIORITY, &0i32.to_be_bytes());
        push_attr(&mut chain, NFTA_CHAIN_HOOK | NLA_F_NESTED, &hook);
        push_attr(&mut chain, NFTA_CHAIN_POLICY, &NF_ACCEPT.to_be_bytes());
        push_attr(&mut chain, NFTA_CHAIN_TYPE, &cstr("filter"));
    }
    (nft(NFT_MSG_NEWCHAIN), NLM_F_CREATE | NLM_F_ACK, chain)
}

fn verdict(code: i32, chain: Option<&str>) -> Vec<u8> {
    let mut verdict = Vec::new();
    push_attr(&mut verdict, NFTA_VERDICT_CODE, &code.to_be_bytes());
    if let Some(chain) = chain {
        push_attr(&mut verdict, NFTA_VERDICT_CHAIN, &cstr(chain));
    }
    let mut data = Vec::new();
    push_attr(&mut data, NFTA_DATA_VERDICT | NLA_F_NESTED, &verdict);
    let mut d = Vec::new();
    push_attr(&mut d, NFTA_IMMEDIATE_DREG, &NFT_REG_VERDICT.to_be_bytes());
    push_attr(&mut d, NFTA_IMMEDIATE_DATA | NLA_F_NESTED, &data);
    expr("immediate", &d)
}

fn accept() -> Vec<u8> {
    verdict(NF_ACCEPT as i32, None)
}

/// The packet leaves through the interface named `name`: by name, because
/// the TUN interface has another index after a restart.
fn oifname(name: &str) -> Exprs {
    let mut padded = [0u8; libc::IFNAMSIZ];
    let len = name.len().min(libc::IFNAMSIZ - 1);
    padded[..len].copy_from_slice(&name.as_bytes()[..len]);
    vec![meta(NFT_META_OIFNAME), cmp(NFT_CMP_EQ, &padded)]
}

fn destination(v6: bool) -> Vec<u8> {
    let (offset, len) = if v6 { (24, 16) } else { (16, 4) };
    payload(NFT_PAYLOAD_NETWORK_HEADER, offset, len)
}

fn address(address: IpAddr) -> Exprs {
    let (proto, bytes) = match address {
        IpAddr::V4(v4) => (NFPROTO_IPV4, v4.octets().to_vec()),
        IpAddr::V6(v6) => (NFPROTO_IPV6, v6.octets().to_vec()),
    };
    vec![
        meta(NFT_META_NFPROTO),
        cmp(NFT_CMP_EQ, &[proto]),
        destination(address.is_ipv6()),
        cmp(NFT_CMP_EQ, &bytes),
    ]
}

/// `protocol` with `port` at `offset` in its header.
fn port(protocol: u8, offset: u32, port: u16) -> Exprs {
    vec![
        meta(NFT_META_L4PROTO),
        cmp(NFT_CMP_EQ, &[protocol]),
        payload(NFT_PAYLOAD_TRANSPORT_HEADER, offset, 2),
        cmp(NFT_CMP_EQ, &port.to_be_bytes()),
    ]
}

fn lookup(set: u32, except: bool) -> Vec<u8> {
    let mut d = Vec::new();
    push_attr(&mut d, NFTA_LOOKUP_SET, &cstr(SET));
    push_attr(&mut d, NFTA_LOOKUP_SREG, &NFT_REG_1.to_be_bytes());
    push_attr(&mut d, NFTA_LOOKUP_SET_ID, &set.to_be_bytes());
    if except {
        push_attr(&mut d, NFTA_LOOKUP_FLAGS, &NFT_LOOKUP_F_INV.to_be_bytes());
    }
    expr("lookup", &d)
}

/// Ends a connection at once instead of letting it wait for an answer.
fn reject(tcp: bool) -> Vec<u8> {
    let mut d = Vec::new();
    if tcp {
        push_attr(&mut d, NFTA_REJECT_TYPE, &NFT_REJECT_TCP_RST.to_be_bytes());
    } else {
        let kind = NFT_REJECT_ICMPX_UNREACH.to_be_bytes();
        push_attr(&mut d, NFTA_REJECT_TYPE, &kind);
        let code = [NFT_REJECT_ICMPX_ADMIN_PROHIBITED];
        push_attr(&mut d, NFTA_REJECT_ICMP_CODE, &code);
    }
    expr("reject", &d)
}

#[cfg(test)]
mod tests {
    use super::super::netlink::attrs;
    use super::*;

    fn net(text: &str) -> IpNet {
        text.parse().unwrap()
    }

    #[test]
    fn only_routes_of_their_own_stay_open() {
        let route = |dst: &str, oif, table| {
            let dst = net(dst);
            RouteEntry {
                family: if dst.addr().is_ipv6() {
                    libc::AF_INET6
                } else {
                    libc::AF_INET
                } as u8,
                dst: Some(dst.addr()),
                dst_len: dst.prefix_len(),
                oif: Some(oif),
                table,
                ..RouteEntry::default()
            }
        };
        let mut multipath = route("203.0.113.0/24", 1, 254);
        multipath.oif = None;
        multipath.multipath = vec![(2, None, 0), (3, None, 0)];
        let routes = [
            route("0.0.0.0/0", 2, 254),
            // The halves another VPN splits everything into.
            route("0.0.0.0/1", 3, 254),
            route("2000::/3", 3, 254),
            route("198.51.100.0/24", 2, 254),
            route("198.51.100.7/32", 2, 255),
            route("2001:db8::/64", 2, 254),
            multipath,
            // Its interface is gone.
            route("198.51.100.0/24", 9, 254),
        ];
        let name = |index| match index {
            2 => Some("eth0".to_owned()),
            3 => Some("wg0".to_owned()),
            _ => None,
        };
        let found = routed(&routes, name);
        let nets = |list: &[&str]| list.iter().map(|n| net(n)).collect::<Vec<_>>();
        assert_eq!(
            found,
            BTreeMap::from([
                (
                    "eth0".to_owned(),
                    nets(&["198.51.100.0/24", "2001:db8::/64", "203.0.113.0/24"])
                ),
                ("wg0".to_owned(), nets(&["203.0.113.0/24"])),
            ])
        );
    }

    #[test]
    fn bridges_with_a_network_card_lead_outside() {
        let root = tempfile::tempdir().unwrap();
        let make = |path: &str| std::fs::create_dir_all(root.path().join(path)).unwrap();
        make("eth0/device");
        make("eth1.5/lower_eth1");
        make("veth0");
        make("tap0");
        // Docker's, one with a card, one with a VLAN of a card, an empty one.
        for (bridge, ports) in [
            ("docker0", &["veth0", "tap0"][..]),
            ("br0", &["eth0", "tap0"]),
            ("br1", &["eth1.5"]),
            ("virbr0", &[]),
        ] {
            make(&format!("{bridge}/bridge"));
            make(&format!("{bridge}/brif"));
            for port in ports {
                make(&format!("{bridge}/brif/{port}"));
            }
        }
        assert_eq!(inner_bridges(root.path()), ["docker0", "virbr0"]);
    }

    #[test]
    fn ranges_merge_and_keep_to_their_family() {
        let nets = [
            net("10.0.0.0/8"),
            net("11.0.0.0/8"),
            net("192.0.2.1/32"),
            net("2001:db8::/32"),
        ];
        assert_eq!(
            ranges(&nets, false),
            [(0x0a00_0000, 0x0bff_ffff), (0xc000_0201, 0xc000_0201)]
        );
        assert_eq!(ranges(&nets, true).len(), 1);
        assert_eq!(ranges(&nets[..3], true), []);
        let whole = RouteSet::compute(&[], &[], Families::BOTH);
        assert_eq!(ranges(whole.nets(), false), [(0, u32::MAX.into())]);
        assert_eq!(ranges(whole.nets(), true), [(0, u128::MAX)]);
    }

    /// Splits a long list over messages whose attribute lengths fit.
    #[test]
    fn long_lists_are_split() {
        let nets: Vec<IpNet> = (0..3000u32)
            .map(|i| net(&format!("100.{}.{}.0/25", i / 256, i % 256)))
            .collect();
        let rules = BlockRules {
            tuns: ["tun0".to_owned()].into(),
            bypass_mark: 1,
            captured: RouteSet::from_nets(&nets),
            resolvers: Vec::new(),
        };
        let messages = table(&rules, &BTreeMap::new(), &[]);
        let mut elements = 0;
        for (kind, _, body) in &messages {
            // Every attribute is whole: they fill the message.
            let filled: usize = attrs(&body[4..]).map(|(_, d)| (d.len() + 4 + 3) & !3).sum();
            assert_eq!(filled, body.len() - 4);
            elements += usize::from(*kind == nft(NFT_MSG_NEWSETELEM));
        }
        // The local addresses of both families, and 6000 bounds.
        assert_eq!(elements, 2 + 6);
    }
}
