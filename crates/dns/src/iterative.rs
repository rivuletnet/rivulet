//! Bounded nonrecursive TCP queries through the actual application outbound.
use crate::{Question, client};
use hickory_proto::{
    op::{Message, ResponseCode},
    rr::{DNSClass, Name, RData, Record, RecordType},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{BoxFuture, Dialer},
    tag::Tag,
};
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

/// IANA root hints (https://www.internic.net/domain/named.root).
const ROOTS: &[&str] = &[
    "198.41.0.4",
    "2001:503:ba3e::2:30",
    "170.247.170.2",
    "2801:1b8:10::b",
    "192.33.4.12",
    "2001:500:2::c",
    "199.7.91.13",
    "2001:500:2d::d",
    "192.203.230.10",
    "2001:500:a8::e",
    "192.5.5.241",
    "2001:500:2f::f",
    "192.112.36.4",
    "2001:500:12::d0d",
    "198.97.190.53",
    "2001:500:1::53",
    "192.36.148.17",
    "2001:7fe::53",
    "192.58.128.30",
    "2001:503:c27::2:30",
    "193.0.14.129",
    "2001:7fd::1",
    "199.7.83.42",
    "2001:500:9f::42",
    "202.12.27.33",
    "2001:dc3::35",
];

#[derive(Debug)]
pub(super) struct Negative {
    pub soa: Box<Record>,
    pub authority: IpAddr,
    pub aliases: Vec<Record>,
}

enum Answer {
    Addresses(Vec<IpAddr>),
    Missing(Negative),
    NoData(u32),
}

struct Lookup<'a> {
    dialer: &'a dyn Dialer,
    tag: &'a Tag,
    pool: &'a BufPool,
    // Includes lookups of nameservers and CNAME targets.
    visited: HashSet<(Name, IpAddr, Question)>,
    roots: Vec<IpAddr>,
}

pub(super) async fn confirm(
    dialer: &dyn Dialer,
    tag: &Tag,
    pool: &BufPool,
    name: &DomainName,
) -> (u32, Option<Negative>) {
    let mut lookup = Lookup {
        dialer,
        tag,
        pool,
        visited: HashSet::new(),
        roots: ROOTS
            .iter()
            .map(|s| s.parse().expect("numeric root hint"))
            .collect(),
    };
    let q = Question::for_domain(name, RecordType::A);
    match lookup.resolve(q).await {
        Some(Answer::Missing(result)) => (result.soa.ttl, Some(result)),
        Some(Answer::NoData(ttl)) => (ttl, None),
        _ => (300, None),
    }
}

fn address(r: &Record) -> Option<IpAddr> {
    match &r.data {
        RData::A(ip) => Some(ip.0.into()),
        RData::AAAA(ip) => Some(ip.0.into()),
        _ => None,
    }
}

// Public delegations cannot authorize contacting local DNS listeners at the exit.
fn public_nameserver(server: IpAddr) -> bool {
    match server.to_canonical() {
        IpAddr::V4(ip) => {
            !(ip.is_unspecified()
                || ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.octets()[0] == 0
                || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])))
        }
        IpAddr::V6(ip) => {
            !(ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_multicast())
        }
    }
}

impl Lookup<'_> {
    fn resolve(&mut self, q: Question) -> BoxFuture<'_, Option<Answer>> {
        self.walk(q, Name::root(), self.roots.clone())
    }

    fn walk(
        &mut self,
        q: Question,
        zone: Name,
        servers: Vec<IpAddr>,
    ) -> BoxFuture<'_, Option<Answer>> {
        Box::pin(async move {
            for server in servers {
                if !public_nameserver(server) {
                    continue;
                }
                if self.visited.len() >= 64 {
                    return None;
                }
                if !self.visited.insert((zone.clone(), server, q.clone())) {
                    continue;
                }
                let mut request = q.to_query(client::random_id(), None);
                request.metadata.recursion_desired = false;
                let target = Target::Socket(SocketAddr::new(server, 53));
                let exchange = client::stream::exchange_message(
                    self.dialer,
                    self.tag,
                    &target,
                    &q,
                    &request,
                    self.pool,
                );
                let Ok(Ok(reply)) = tokio::time::timeout(Duration::from_secs(2), exchange).await
                else {
                    continue;
                };
                if reply.metadata.truncation || reply.metadata.op_code != request.metadata.op_code {
                    continue;
                }
                if let Some(answer) = self.response(&q, &zone, server, reply).await {
                    return Some(answer);
                }
            }
            None
        })
    }

    async fn response(
        &mut self,
        q: &Question,
        zone: &Name,
        server: IpAddr,
        reply: Message,
    ) -> Option<Answer> {
        use ResponseCode::{NXDomain, NoError};
        if !matches!(reply.metadata.response_code, NoError | NXDomain) {
            return None;
        }
        if reply.metadata.authoritative {
            let records = reply
                .answers
                .iter()
                .filter(|r| r.dns_class == DNSClass::IN && &r.name == q.name());
            if let Some((record, target)) = records.clone().find_map(|r| match &r.data {
                RData::CNAME(cname) => Some((r, &cname.0)),
                _ => None,
            }) {
                // The alias may cross a zone boundary. Retain only a chain we
                // verified and never serve it past the lifetime of an alias.
                let mut answer = self.resolve(Question::new(target, q.query_type())).await?;
                if let Answer::Missing(proof) = &mut answer {
                    proof.soa.ttl = proof.soa.ttl.min(record.ttl);
                    proof.aliases.push(record.clone());
                }
                return Some(answer);
            }
            let soa = reply.authorities.iter().find_map(|r| match &r.data {
                RData::SOA(data) if r.dns_class == DNSClass::IN && &r.name == zone => {
                    let mut record = r.clone();
                    record.ttl = record.ttl.min(data.minimum).min(300);
                    Some(record)
                }
                _ => None,
            });
            if reply.metadata.response_code == NXDomain {
                if !reply.answers.is_empty() {
                    return None;
                }
                return Some(Answer::Missing(Negative {
                    soa: Box::new(soa?),
                    authority: server,
                    aliases: Vec::new(),
                }));
            }
            let addresses: Vec<_> = records
                .filter(|r| r.record_type() == q.query_type())
                .filter_map(address)
                .collect();
            return Some(if addresses.is_empty() {
                Answer::NoData(soa.map_or(300, |s| s.ttl))
            } else {
                Answer::Addresses(addresses)
            });
        }
        if reply.metadata.response_code != NoError {
            return None;
        }
        // A referral must make progress toward the question. Only the child's
        // own NS names can receive glue from this delegation.
        let ns: Vec<_> = reply
            .authorities
            .iter()
            .filter_map(|r| match &r.data {
                RData::NS(ns)
                    if r.dns_class == DNSClass::IN
                        && &r.name != zone
                        && zone.zone_of(&r.name)
                        && r.name.zone_of(q.name()) =>
                {
                    Some((&r.name, &ns.0))
                }
                _ => None,
            })
            .collect();
        let child = *ns
            .iter()
            .map(|(owner, _)| owner)
            .max_by_key(|name| name.num_labels())?;
        let hosts: Vec<_> = ns
            .iter()
            .filter(|(owner, _)| *owner == child)
            .map(|(_, host)| *host)
            .take(32)
            .collect();
        let glue = reply
            .additionals
            .iter()
            .filter(|r| {
                r.dns_class == DNSClass::IN && child.zone_of(&r.name) && hosts.contains(&&r.name)
            })
            .filter_map(address)
            .collect();
        if let Some(answer) = self.walk(q.clone(), child.clone(), glue).await {
            return Some(answer);
        }
        for host in hosts.into_iter().filter(|host| !child.zone_of(host)) {
            for family in [RecordType::A, RecordType::AAAA] {
                if let Some(Answer::Addresses(ips)) =
                    self.resolve(Question::new(host, family)).await
                    && let Some(answer) = self.walk(q.clone(), child.clone(), ips).await
                {
                    return Some(answer);
                }
            }
        }
        None
    }
}
