// A decoded Hickory Record reserves room for its largest data variant.
// Store common answers as TTL/data pairs. Keep the DNS codec as the
// fallback for arbitrary RRs, section layouts and EDNS options.
use super::pack_name;
use crate::message;
use hickory_proto::{
    op::{Edns, Message, Metadata, Query},
    rr::{
        DNSClass, Name, RData, Record, RecordType,
        rdata::{A, AAAA, CNAME, SOA},
    },
    serialize::binary::BinDecodable,
};
use rivulet_core::error::FlowError;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Weak},
};

pub(super) enum Answer {
    V4(Header, Box<[(u32, A)]>),
    V6(Header, Box<[(u32, AAAA)]>),
    Chain(Header, Box<[Part]>),
    Negative(Header, Box<Negative>),
    Wire(Box<[u8]>),
}

// In a chain each owner is the previous CNAME target or the question.
pub(super) enum Part {
    Alias(u32, StoredName),
    V4(u32, A),
    V6(u32, AAAA),
}

pub(super) struct Negative {
    owner: StoredName,
    ttl: u32,
    mname: StoredName,
    rname: StoredName,
    serial: u32,
    refresh: i32,
    retry: i32,
    expire: i32,
    minimum: u32,
}

// CNAME targets and SOA records often repeat across thousands of
// different questions. Keep a bounded, non-owning index. A collision
// costs a compact uncompressed name, never a different spelling.
#[derive(Default)]
pub(super) struct Names(Vec<Weak<Name>>);
pub(super) enum StoredName {
    Shared(Arc<Name>),
    Encoded(Box<[u8]>),
}
impl Names {
    fn store(&mut self, name: &Name) -> StoredName {
        const SLOTS: usize = 256;
        if self.0.is_empty() {
            self.0.resize_with(SLOTS, Weak::new);
        }
        let mut hash = DefaultHasher::new();
        name.hash(&mut hash);
        let slot = &mut self.0[hash.finish() as usize % SLOTS];
        if let Some(existing) = slot.upgrade() {
            if existing.eq_case(name) {
                return StoredName::Shared(existing);
            }
            return StoredName::Encoded(pack_name(name));
        }
        let shared = Arc::new(name.clone());
        *slot = Arc::downgrade(&shared);
        StoredName::Shared(shared)
    }
    pub(super) fn bytes(&self) -> usize {
        size_of_val(self.0.as_slice())
            + self.0.iter().filter(|s| s.strong_count() != 0).count()
                * (size_of::<Name>() + 2 * size_of::<usize>())
    }
}
impl StoredName {
    fn expand(&self) -> Result<Name, FlowError> {
        match self {
            Self::Shared(name) => Ok((**name).clone()),
            Self::Encoded(bytes) => {
                Name::from_bytes(bytes).map_err(|_| message::protocol("invalid cached DNS name"))
            }
        }
    }
    fn bytes(&self) -> usize {
        match self {
            Self::Shared(_) => 0,
            Self::Encoded(bytes) => bytes.len(),
        }
    }
}

pub(super) struct Header {
    metadata: Metadata,
    kind: RecordType,
    payload: Option<(u16, bool)>,
}

impl Header {
    fn plain(m: &Message, name: &Name, kind: RecordType) -> Option<Self> {
        let [q] = m.queries.as_slice() else {
            return None;
        };
        if !q.name().eq_case(name)
            || q.query_type() != kind
            || q.query_class() != DNSClass::IN
            || !m.additionals.is_empty()
            || m.signature.is_some()
        {
            return None;
        }
        let payload = m
            .edns
            .as_ref()
            .map(|e| (e.max_payload(), e.flags().dnssec_ok));
        let header = Self {
            metadata: m.metadata,
            kind,
            payload,
        };
        (header.edns() == m.edns).then_some(header)
    }
    fn edns(&self) -> Option<Edns> {
        self.payload.map(|(size, dnssec)| {
            let mut edns = Edns::new();
            edns.set_max_payload(size).set_dnssec_ok(dnssec);
            edns
        })
    }
    fn message(&self, name: &Name) -> Message {
        let mut m = Message::new(
            self.metadata.id,
            self.metadata.message_type,
            self.metadata.op_code,
        );
        m.metadata = self.metadata;
        m.edns = self.edns();
        m.queries = vec![Query::query(name.clone(), self.kind)];
        m
    }
}

impl Answer {
    pub(super) fn pack(
        names: &mut Names,
        m: &Message,
        name: &Name,
        kind: RecordType,
        wire: Vec<u8>,
    ) -> Self {
        Self::compact(names, m, name, kind).unwrap_or_else(|| Self::Wire(wire.into_boxed_slice()))
    }
    fn compact(names: &mut Names, m: &Message, name: &Name, kind: RecordType) -> Option<Self> {
        let header = Header::plain(m, name, kind)?;
        if let [r] = m.authorities.as_slice()
            && let RData::SOA(soa) = &r.data
            && r.dns_class == DNSClass::IN
            && m.answers.is_empty()
        {
            return Some(Self::Negative(
                header,
                Box::new(Negative {
                    owner: names.store(&r.name),
                    ttl: r.ttl,
                    mname: names.store(&soa.mname),
                    rname: names.store(&soa.rname),
                    serial: soa.serial,
                    refresh: soa.refresh,
                    retry: soa.retry,
                    expire: soa.expire,
                    minimum: soa.minimum,
                }),
            ));
        }
        if !m.authorities.is_empty() || !m.answers.iter().all(|r| r.dns_class == DNSClass::IN) {
            return None;
        }
        if m.answers.iter().all(|r| r.name.eq_case(name)) {
            match kind {
                RecordType::A if m.answers.iter().all(|r| matches!(r.data, RData::A(_))) => {
                    return Some(Self::V4(
                        header,
                        m.answers
                            .iter()
                            .filter_map(|r| match r.data {
                                RData::A(ip) => Some((r.ttl, ip)),
                                _ => None,
                            })
                            .collect(),
                    ));
                }
                RecordType::AAAA if m.answers.iter().all(|r| matches!(r.data, RData::AAAA(_))) => {
                    return Some(Self::V6(
                        header,
                        m.answers
                            .iter()
                            .filter_map(|r| match r.data {
                                RData::AAAA(ip) => Some((r.ttl, ip)),
                                _ => None,
                            })
                            .collect(),
                    ));
                }
                _ => {}
            }
        }
        let mut owner = name;
        let mut parts = Vec::with_capacity(m.answers.len());
        for r in &m.answers {
            if !r.name.eq_case(owner) {
                return None;
            }
            parts.push(match &r.data {
                RData::CNAME(alias) => {
                    owner = &alias.0;
                    Part::Alias(r.ttl, names.store(owner))
                }
                RData::A(ip) => Part::V4(r.ttl, *ip),
                RData::AAAA(ip) => Part::V6(r.ttl, *ip),
                _ => return None,
            });
        }
        Some(Self::Chain(header, parts.into_boxed_slice()))
    }
    pub(super) fn expand(&self, name: &Name) -> Result<Message, FlowError> {
        Ok(match self {
            Self::V4(h, ips) => {
                let mut m = h.message(name);
                m.answers = ips
                    .iter()
                    .map(|&(ttl, ip)| Record::from_rdata(name.clone(), ttl, RData::A(ip)))
                    .collect();
                m
            }
            Self::V6(h, ips) => {
                let mut m = h.message(name);
                m.answers = ips
                    .iter()
                    .map(|&(ttl, ip)| Record::from_rdata(name.clone(), ttl, RData::AAAA(ip)))
                    .collect();
                m
            }
            Self::Chain(h, parts) => {
                let mut m = h.message(name);
                let mut owner = name.clone();
                m.answers = Vec::with_capacity(parts.len());
                for part in parts {
                    let (ttl, data) = match part {
                        Part::Alias(ttl, target) => (*ttl, RData::CNAME(CNAME(target.expand()?))),
                        Part::V4(ttl, ip) => (*ttl, RData::A(*ip)),
                        Part::V6(ttl, ip) => (*ttl, RData::AAAA(*ip)),
                    };
                    let record = Record::from_rdata(owner.clone(), ttl, data);
                    if let RData::CNAME(alias) = &record.data {
                        owner = alias.0.clone();
                    }
                    m.answers.push(record);
                }
                m
            }
            Self::Negative(h, n) => {
                let mut m = h.message(name);
                let soa = SOA::new(
                    n.mname.expand()?,
                    n.rname.expand()?,
                    n.serial,
                    n.refresh,
                    n.retry,
                    n.expire,
                    n.minimum,
                );
                m.authorities = vec![Record::from_rdata(
                    n.owner.expand()?,
                    n.ttl,
                    RData::SOA(soa),
                )];
                m
            }
            Self::Wire(bytes) => message::decode(bytes)?,
        })
    }
    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>()
            + match self {
                Self::V4(_, ips) => size_of_val(&**ips),
                Self::V6(_, ips) => size_of_val(&**ips),
                Self::Chain(_, parts) => {
                    size_of_val(&**parts)
                        + parts
                            .iter()
                            .map(|p| {
                                if let Part::Alias(_, target) = p {
                                    target.bytes()
                                } else {
                                    0
                                }
                            })
                            .sum::<usize>()
                }
                Self::Negative(_, n) => {
                    size_of_val(&**n) + n.owner.bytes() + n.mname.bytes() + n.rname.bytes()
                }
                Self::Wire(bytes) => bytes.len(),
            }
    }
}
