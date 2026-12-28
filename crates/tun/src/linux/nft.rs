//! An nftables table owned by its netlink socket, built with raw
//! `NETLINK_NETFILTER` messages.
//!
//! A table created with `NFT_TABLE_F_OWNER` (Linux 5.12) belongs to the
//! netlink socket that created it: the kernel deletes it when that socket
//! closes, which includes the process being killed. Only the owner can
//! change it.
//!
//! The table is `inet rivulet` with one `output` filter chain that rejects
//! DNS (TCP and UDP port 53) leaving through any interface but the TUN
//! interface, except packets carrying the bypass mark and those that stay on
//! the machine: many programs ask systemd-resolved's stub at 127.0.0.53, and
//! what it asks itself is checked again.
use super::netlink::{
    NLM_F_ACK, NLM_F_CREATE, NLM_F_EXCL, NLM_F_REQUEST, message, parse_ack, push_attr,
};
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink, recv, sendto,
    socket_with,
};
use std::{fmt, io, os::fd::OwnedFd};

/// Index of the loopback interface, the same in every network namespace
/// (`LOOPBACK_IFINDEX`).
const LOOPBACK: u32 = 1;

/// Name of the table.
pub(super) const TABLE: &str = "rivulet";

pub(super) const NFNL_SUBSYS_NFTABLES: u16 = 10;
pub(super) const NFNL_MSG_BATCH_BEGIN: u16 = 0x10;
pub(super) const NFNL_MSG_BATCH_END: u16 = 0x11;
pub(super) const NFT_MSG_NEWTABLE: u16 = 0;
pub(super) const NFT_MSG_NEWCHAIN: u16 = 3;
pub(super) const NFT_MSG_NEWRULE: u16 = 6;
pub(super) const NFT_MSG_DELRULE: u16 = 8;
pub(super) const NFPROTO_INET: u8 = 1;
pub(super) const NFTA_TABLE_NAME: u16 = 1;
pub(super) const NFTA_TABLE_FLAGS: u16 = 2;
pub(super) const NFT_TABLE_F_OWNER: u32 = 0x2;
pub(super) const NFTA_CHAIN_TABLE: u16 = 1;
pub(super) const NFTA_CHAIN_NAME: u16 = 3;
pub(super) const NFTA_CHAIN_HOOK: u16 = 4;
pub(super) const NFTA_CHAIN_POLICY: u16 = 5;
pub(super) const NFTA_CHAIN_TYPE: u16 = 7;
pub(super) const NFTA_HOOK_HOOKNUM: u16 = 1;
pub(super) const NFTA_HOOK_PRIORITY: u16 = 2;
pub(super) const NF_INET_LOCAL_OUT: u32 = 3;
pub(super) const NF_ACCEPT: u32 = 1;
pub(super) const NFTA_RULE_TABLE: u16 = 1;
pub(super) const NFTA_RULE_CHAIN: u16 = 2;
pub(super) const NFTA_RULE_EXPRESSIONS: u16 = 4;
pub(super) const NFTA_LIST_ELEM: u16 = 1;
const NFTA_EXPR_NAME: u16 = 1;
const NFTA_EXPR_DATA: u16 = 2;
const NFTA_META_DREG: u16 = 1;
const NFTA_META_KEY: u16 = 2;
pub(super) const NFT_META_MARK: u32 = 3;
const NFT_META_OIF: u32 = 5;
pub(super) const NFT_META_L4PROTO: u32 = 16;
const NFTA_CMP_SREG: u16 = 1;
const NFTA_CMP_OP: u16 = 2;
const NFTA_CMP_DATA: u16 = 3;
pub(super) const NFTA_DATA_VALUE: u16 = 1;
pub(super) const NFT_CMP_EQ: u32 = 0;
const NFT_CMP_NEQ: u32 = 1;
const NFTA_PAYLOAD_DREG: u16 = 1;
const NFTA_PAYLOAD_BASE: u16 = 2;
const NFTA_PAYLOAD_OFFSET: u16 = 3;
const NFTA_PAYLOAD_LEN: u16 = 4;
pub(super) const NFT_PAYLOAD_TRANSPORT_HEADER: u32 = 2;
pub(super) const NFTA_REJECT_TYPE: u16 = 1;
pub(super) const NFTA_REJECT_ICMP_CODE: u16 = 2;
pub(super) const NFT_REJECT_TCP_RST: u32 = 1;
pub(super) const NFT_REJECT_ICMPX_UNREACH: u32 = 2;
const NFT_REJECT_ICMPX_PORT_UNREACH: u8 = 1;
pub(super) const NFT_REG_1: u32 = 1;
pub(super) const NLA_F_NESTED: u16 = 0x8000;
pub(super) const IPPROTO_TCP: u8 = 6;
pub(super) const IPPROTO_UDP: u8 = 17;

/// The table, alive as long as this value.
pub(super) struct OwnedTable {
    /// Closing it deletes the table.
    fd: OwnedFd,
}

impl fmt::Debug for OwnedTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedTable").field("table", &TABLE).finish()
    }
}

impl OwnedTable {
    /// Creates the table that rejects DNS not leaving through interface
    /// `tun`, except packets marked `bypass`.
    pub(super) fn create(tun: u32, bypass: Option<u32>) -> io::Result<Self> {
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            Some(netlink::NETFILTER),
        )?;
        // A kernel that never answers must not hang the caller.
        rustix::net::sockopt::set_socket_timeout(
            &fd,
            rustix::net::sockopt::Timeout::Recv,
            Some(std::time::Duration::from_secs(5)),
        )?;
        send(&fd, &batch(tun, bypass, false))?;
        Ok(Self { fd })
    }

    /// The table owned by `fd`, a socket another process created it with.
    pub(super) fn from_fd(fd: OwnedFd) -> Self {
        Self { fd }
    }

    /// A duplicate of the owning socket: the table lives while either is open.
    pub(super) fn duplicate(&self) -> io::Result<OwnedFd> {
        self.fd.try_clone()
    }

    /// Replaces the chain's rules in one transaction, so there is no moment
    /// without them.
    pub(super) fn replace(&mut self, tun: u32, bypass: Option<u32>) -> io::Result<()> {
        send(&self.fd, &batch(tun, bypass, true))
    }
}

/// Sends a transaction and waits for the acknowledgement of every message
/// that asked for one.
fn send(fd: &OwnedFd, batch: &[Message]) -> io::Result<()> {
    let mut msg = Vec::new();
    let mut acked = Vec::new();
    for (seq, (kind, flags, body)) in batch.iter().enumerate() {
        let seq = seq as u32 + 1;
        msg.extend_from_slice(&message(*kind, NLM_F_REQUEST | flags, seq, body));
        if flags & NLM_F_ACK != 0 {
            acked.push(seq);
        }
    }
    sendto(
        fd,
        &msg,
        SendFlags::empty(),
        &netlink::SocketAddrNetlink::new(0, 0),
    )?;
    let mut buf = vec![0u8; 8192];
    for seq in acked {
        loop {
            let (n, _) = recv(fd, &mut buf[..], RecvFlags::empty())?;
            if let Some(result) = parse_ack(&buf[..n], seq) {
                result?;
                break;
            }
        }
    }
    Ok(())
}

pub(crate) type Message = (u16, u16, Vec<u8>);

/// The messages of the transaction, as (type, flags, body): creating the
/// table, chain and rules, or with `replace`, flushing the chain and adding
/// the rules again.
fn batch(tun: u32, bypass: Option<u32>, replace: bool) -> Vec<Message> {
    let nft = |kind: u16| (NFNL_SUBSYS_NFTABLES << 8) | kind;
    let create = NLM_F_CREATE | NLM_F_EXCL | NLM_F_ACK;

    let mut begin = nfgenmsg(0);
    begin[2..4].copy_from_slice(&NFNL_SUBSYS_NFTABLES.to_be_bytes());
    let mut table = nfgenmsg(NFPROTO_INET);
    push_attr(&mut table, NFTA_TABLE_NAME, &cstr(TABLE));
    push_attr(
        &mut table,
        NFTA_TABLE_FLAGS,
        &NFT_TABLE_F_OWNER.to_be_bytes(),
    );

    let mut chain = nfgenmsg(NFPROTO_INET);
    push_attr(&mut chain, NFTA_CHAIN_TABLE, &cstr(TABLE));
    push_attr(&mut chain, NFTA_CHAIN_NAME, &cstr("output"));
    let mut hook = Vec::new();
    push_attr(
        &mut hook,
        NFTA_HOOK_HOOKNUM,
        &NF_INET_LOCAL_OUT.to_be_bytes(),
    );
    push_attr(&mut hook, NFTA_HOOK_PRIORITY, &0i32.to_be_bytes());
    push_attr(&mut chain, NFTA_CHAIN_HOOK | NLA_F_NESTED, &hook);
    push_attr(&mut chain, NFTA_CHAIN_POLICY, &NF_ACCEPT.to_be_bytes());
    push_attr(&mut chain, NFTA_CHAIN_TYPE, &cstr("filter"));

    let mut out = vec![(NFNL_MSG_BATCH_BEGIN, 0, begin)];
    if replace {
        // A rule deletion naming only the chain flushes it.
        let mut flush = nfgenmsg(NFPROTO_INET);
        push_attr(&mut flush, NFTA_RULE_TABLE, &cstr(TABLE));
        push_attr(&mut flush, NFTA_RULE_CHAIN, &cstr("output"));
        out.push((nft(NFT_MSG_DELRULE), NLM_F_ACK, flush));
    } else {
        out.push((nft(NFT_MSG_NEWTABLE), create, table));
        out.push((nft(NFT_MSG_NEWCHAIN), create, chain));
    }
    for proto in [IPPROTO_UDP, IPPROTO_TCP] {
        let mut exprs = vec![
            // meta oif != tun
            meta(NFT_META_OIF),
            cmp(NFT_CMP_NEQ, &tun.to_ne_bytes()),
            // meta oif != lo
            cmp(NFT_CMP_NEQ, &LOOPBACK.to_ne_bytes()),
            // meta l4proto == proto
            meta(NFT_META_L4PROTO),
            cmp(NFT_CMP_EQ, &[proto]),
            // th dport == 53
            payload(NFT_PAYLOAD_TRANSPORT_HEADER, 2, 2),
            cmp(NFT_CMP_EQ, &53u16.to_be_bytes()),
        ];
        if let Some(mark) = bypass {
            // meta mark != bypass
            exprs.push(meta(NFT_META_MARK));
            exprs.push(cmp(NFT_CMP_NEQ, &mark.to_ne_bytes()));
        }
        exprs.push(reject(proto));
        let mut list = Vec::new();
        for expr in exprs {
            push_attr(&mut list, NFTA_LIST_ELEM | NLA_F_NESTED, &expr);
        }
        let mut rule = nfgenmsg(NFPROTO_INET);
        push_attr(&mut rule, NFTA_RULE_TABLE, &cstr(TABLE));
        push_attr(&mut rule, NFTA_RULE_CHAIN, &cstr("output"));
        push_attr(&mut rule, NFTA_RULE_EXPRESSIONS | NLA_F_NESTED, &list);
        out.push((nft(NFT_MSG_NEWRULE), NLM_F_CREATE | NLM_F_ACK, rule));
    }
    let mut end = nfgenmsg(0);
    end[2..4].copy_from_slice(&NFNL_SUBSYS_NFTABLES.to_be_bytes());
    out.push((NFNL_MSG_BATCH_END, 0, end));
    out
}

/// `struct nfgenmsg`: family, version, resource id (big endian).
pub(super) fn nfgenmsg(family: u8) -> Vec<u8> {
    vec![family, 0, 0, 0]
}

pub(super) fn cstr(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

pub(super) fn expr(name: &str, data: &[u8]) -> Vec<u8> {
    let mut e = Vec::new();
    push_attr(&mut e, NFTA_EXPR_NAME, &cstr(name));
    push_attr(&mut e, NFTA_EXPR_DATA | NLA_F_NESTED, data);
    e
}

pub(super) fn meta(key: u32) -> Vec<u8> {
    let mut d = Vec::new();
    push_attr(&mut d, NFTA_META_KEY, &key.to_be_bytes());
    push_attr(&mut d, NFTA_META_DREG, &NFT_REG_1.to_be_bytes());
    expr("meta", &d)
}

pub(super) fn cmp(op: u32, value: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    push_attr(&mut data, NFTA_DATA_VALUE, value);
    let mut d = Vec::new();
    push_attr(&mut d, NFTA_CMP_SREG, &NFT_REG_1.to_be_bytes());
    push_attr(&mut d, NFTA_CMP_OP, &op.to_be_bytes());
    push_attr(&mut d, NFTA_CMP_DATA | NLA_F_NESTED, &data);
    expr("cmp", &d)
}

pub(super) fn payload(base: u32, offset: u32, len: u32) -> Vec<u8> {
    let mut d = Vec::new();
    push_attr(&mut d, NFTA_PAYLOAD_DREG, &NFT_REG_1.to_be_bytes());
    push_attr(&mut d, NFTA_PAYLOAD_BASE, &base.to_be_bytes());
    push_attr(&mut d, NFTA_PAYLOAD_OFFSET, &offset.to_be_bytes());
    push_attr(&mut d, NFTA_PAYLOAD_LEN, &len.to_be_bytes());
    expr("payload", &d)
}

/// TCP gets a reset, UDP an ICMP port unreachable, so a resolver fails over
/// at once instead of waiting for a timeout.
fn reject(proto: u8) -> Vec<u8> {
    let mut d = Vec::new();
    if proto == IPPROTO_TCP {
        push_attr(&mut d, NFTA_REJECT_TYPE, &NFT_REJECT_TCP_RST.to_be_bytes());
    } else {
        push_attr(
            &mut d,
            NFTA_REJECT_TYPE,
            &NFT_REJECT_ICMPX_UNREACH.to_be_bytes(),
        );
        push_attr(
            &mut d,
            NFTA_REJECT_ICMP_CODE,
            &[NFT_REJECT_ICMPX_PORT_UNREACH],
        );
    }
    expr("reject", &d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_shape() {
        let batch = batch(7, Some(0x52), false);
        let kinds: Vec<u16> = batch.iter().map(|m| m.0).collect();
        assert_eq!(
            kinds,
            [
                NFNL_MSG_BATCH_BEGIN,
                (10 << 8) | NFT_MSG_NEWTABLE,
                (10 << 8) | NFT_MSG_NEWCHAIN,
                (10 << 8) | NFT_MSG_NEWRULE,
                (10 << 8) | NFT_MSG_NEWRULE,
                NFNL_MSG_BATCH_END,
            ]
        );
        // The batch markers name the nftables subsystem.
        assert_eq!(&batch[0].2[2..4], &10u16.to_be_bytes());
        // The table carries the owner flag.
        let table = &batch[1].2;
        assert!(
            table.windows(8).any(|w| w == [8, 0, 2, 0, 0, 0, 0, 2]),
            "{table:?}"
        );
        // With a bypass mark each rule has one more meta/cmp pair.
        let without = super::batch(7, None, false);
        assert!(batch[3].2.len() > without[3].2.len());
        assert!(batch[0].1 & NLM_F_ACK == 0 && batch[1].1 & NLM_F_ACK != 0);
        let replace = super::batch(7, None, true);
        let kinds: Vec<u16> = replace.iter().map(|m| m.0).collect();
        assert_eq!(
            kinds,
            [
                NFNL_MSG_BATCH_BEGIN,
                (10 << 8) | NFT_MSG_DELRULE,
                (10 << 8) | NFT_MSG_NEWRULE,
                (10 << 8) | NFT_MSG_NEWRULE,
                NFNL_MSG_BATCH_END,
            ]
        );
    }
}
