//! DNS message helpers shared by the clients, the cache and the hijack path.
use hickory_proto::{
    op::{Edns, Message, MessageType, OpCode, Query, ResponseCode},
    rr::{
        DNSClass, Name, RData, RecordType,
        rdata::opt::{ClientSubnet, EdnsOption},
    },
};
use ipnet::IpNet;
use rivulet_core::{
    addr::DomainName,
    error::{FlowError, FlowErrorKind},
};
use std::net::IpAddr;

/// EDNS payload size advertised upstream and to clients (DNS Flag Day 2020).
pub(crate) const EDNS_PAYLOAD: u16 = 1232;

/// The question of one lookup, normalized to a lowercase fully qualified name.
///
/// Together with the server tag and client subnet it is the cache key, so two
/// spellings of the same name share an entry.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Question {
    // Kept off the wire, but part of the cache and in-flight lookup key.
    pub(crate) node_lookup: bool,
    name: Name,
    query_type: RecordType,
}
impl Question {
    /// Normalizes a name taken from a query.
    pub fn new(name: &Name, query_type: RecordType) -> Self {
        let mut name = name.to_lowercase();
        name.set_fqdn(true);
        Self {
            name,
            query_type,
            node_lookup: false,
        }
    }
    /// Builds the question for a validated host name.
    pub fn for_domain(name: &DomainName, query_type: RecordType) -> Self {
        let mut name = Name::from_ascii(name.as_str()).expect("DomainName is a valid DNS name");
        name.set_fqdn(true);
        Self {
            name,
            query_type,
            node_lookup: false,
        }
    }
    /// Lowercase fully qualified name.
    pub fn name(&self) -> &Name {
        &self.name
    }
    /// Queried record type.
    pub fn query_type(&self) -> RecordType {
        self.query_type
    }
    /// The name as a host name usable by routing conditions, if it is one.
    pub fn domain(&self) -> Option<DomainName> {
        DomainName::new(&self.name.to_ascii()).ok()
    }
    /// Builds a recursive query with EDNS and the optional client subnet.
    pub(crate) fn to_query(&self, id: u16, subnet: Option<IpNet>) -> Message {
        let mut message = Message::new(id, MessageType::Query, OpCode::Query);
        message.metadata.recursion_desired = true;
        message.add_query(Query::query(self.name.clone(), self.query_type));
        let mut edns = Edns::new();
        edns.set_max_payload(EDNS_PAYLOAD);
        if let Some(net) = subnet {
            let net = net.trunc();
            edns.options_mut()
                .insert(EdnsOption::Subnet(ClientSubnet::new(
                    net.addr(),
                    net.prefix_len(),
                    0,
                )));
        }
        message.set_edns(edns);
        message
    }
    /// Checks that a response answers exactly this question.
    pub(crate) fn check(&self, id: u16, response: &Message) -> Result<(), FlowError> {
        let ok = response.metadata.id == id
            && response.metadata.message_type == MessageType::Response
            && response.queries.len() == 1
            && response.queries[0].query_type() == self.query_type
            && response.queries[0].query_class() == DNSClass::IN
            && response.queries[0].name().to_lowercase() == self.name;
        if ok {
            Ok(())
        } else {
            Err(protocol("response does not match the query"))
        }
    }
}

pub(crate) fn protocol(message: &'static str) -> FlowError {
    FlowError::new(FlowErrorKind::Protocol, message)
}

/// Encodes a message, mapping encoder failures to protocol errors.
pub(crate) fn encode(message: &Message) -> Result<Vec<u8>, FlowError> {
    message
        .to_vec()
        .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))
}

/// Decodes a message, mapping decoder failures to protocol errors.
pub(crate) fn decode(bytes: &[u8]) -> Result<Message, FlowError> {
    Message::from_vec(bytes).map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))
}

/// Address records in the answer section, in order.
pub fn addresses(message: &Message) -> Vec<IpAddr> {
    message
        .answers
        .iter()
        .filter_map(|r| match &r.data {
            RData::A(a) => Some(IpAddr::V4(a.0)),
            RData::AAAA(a) => Some(IpAddr::V6(a.0)),
            _ => None,
        })
        .collect()
}

/// How a filtering server answers for a name it blocks: it refuses, or gives
/// nothing but the address of nowhere (`0.0.0.0`, `::`). One that refuses
/// everything does the same, so this alone does not tell.
pub fn turns_away(message: &Message) -> bool {
    match message.metadata.response_code {
        ResponseCode::Refused => true,
        ResponseCode::NoError => {
            let ips = addresses(message);
            !ips.is_empty() && ips.iter().all(IpAddr::is_unspecified)
        }
        _ => false,
    }
}

/// Whether the message has an address to go to: the server does its work.
pub fn leads_somewhere(message: &Message) -> bool {
    message.metadata.response_code == ResponseCode::NoError
        && addresses(message).iter().any(|ip| !ip.is_unspecified())
}

/// Address records in the answer section with their TTLs.
pub(crate) fn addresses_with_ttl(message: &Message) -> Vec<(IpAddr, u32)> {
    message
        .answers
        .iter()
        .filter_map(|r| match &r.data {
            RData::A(a) => Some((IpAddr::V4(a.0), r.ttl)),
            RData::AAAA(a) => Some((IpAddr::V6(a.0), r.ttl)),
            _ => None,
        })
        .collect()
}

/// Whether a response is NXDOMAIN, or NOERROR without records of the queried type.
pub(crate) fn is_negative(message: &Message, query_type: RecordType) -> bool {
    match message.metadata.response_code {
        ResponseCode::NXDomain => true,
        ResponseCode::NoError => !message
            .answers
            .iter()
            .any(|r| r.record_type() == query_type || r.record_type() == RecordType::CNAME),
        _ => false,
    }
}

/// Seconds a response may be cached before clamping, or None if it must not be.
///
/// Positive answers use the smallest answer TTL. Negative answers follow
/// RFC 2308: the SOA record's TTL capped by its MINIMUM field; a negative
/// answer without SOA is not cached. Other response codes and truncated
/// responses are never cached.
pub(crate) fn cache_ttl(message: &Message, query_type: RecordType) -> Option<u32> {
    if message.metadata.truncation {
        return None;
    }
    match message.metadata.response_code {
        ResponseCode::NoError | ResponseCode::NXDomain => {}
        _ => return None,
    }
    if is_negative(message, query_type) {
        return message.authorities.iter().find_map(|r| match &r.data {
            RData::SOA(soa) => Some(r.ttl.min(soa.minimum)),
            _ => None,
        });
    }
    message.answers.iter().map(|r| r.ttl).min()
}

/// Lowercase response code name for explanations, such as `noerror` or `servfail`.
pub(crate) fn rcode_name(code: ResponseCode) -> String {
    format!("{code:?}").to_ascii_lowercase()
}

/// Smallest TTL over all non-OPT records, if any.
pub(crate) fn min_ttl(message: &Message) -> Option<u32> {
    message
        .answers
        .iter()
        .chain(&message.authorities)
        .map(|r| r.ttl)
        .min()
}

/// Builds the response sent to a client from an upstream answer.
///
/// The client's id, opcode, question spelling and RD flag are preserved; EDNS
/// is included only if the client used it.
pub(crate) fn reply(request: &Message, answer: Option<&Message>, code: ResponseCode) -> Message {
    let mut out = Message::new(
        request.metadata.id,
        MessageType::Response,
        request.metadata.op_code,
    );
    out.metadata.recursion_desired = request.metadata.recursion_desired;
    out.metadata.recursion_available = true;
    out.metadata.checking_disabled = request.metadata.checking_disabled;
    out.queries = request.queries.clone();
    out.metadata.response_code = code;
    if let Some(answer) = answer {
        out.metadata.response_code = answer.metadata.response_code;
        out.metadata.authentic_data = answer.metadata.authentic_data;
        out.answers = answer.answers.clone();
        out.authorities = answer.authorities.clone();
        out.additionals = answer
            .additionals
            .iter()
            .filter(|r| r.record_type() != RecordType::OPT)
            .cloned()
            .collect();
    }
    if request.edns.is_some() {
        let mut edns = Edns::new();
        edns.set_max_payload(EDNS_PAYLOAD);
        out.set_edns(edns);
    }
    out
}

/// A synthesized empty answer for the question: NOERROR without records.
pub(crate) fn empty_answer(question: &Question) -> Message {
    let mut message = Message::new(0, MessageType::Response, OpCode::Query);
    message.metadata.recursion_available = true;
    message.add_query(Query::query(question.name.clone(), question.query_type));
    message
}

/// Shortens every record TTL to what remains after `elapsed` seconds, after
/// clamping the original TTL to the server's bounds.
pub(crate) fn age(message: &mut Message, elapsed: u32, min: u32, max: Option<u32>) {
    for record in message
        .answers
        .iter_mut()
        .chain(message.authorities.iter_mut())
        .chain(message.additionals.iter_mut())
    {
        if record.record_type() == RecordType::OPT {
            continue;
        }
        let clamped = record.ttl.max(min).min(max.unwrap_or(u32::MAX));
        record.ttl = clamped.saturating_sub(elapsed);
    }
}

/// Sets every record TTL to the same value, used for stale answers.
pub(crate) fn set_ttl(message: &mut Message, ttl: u32) {
    for record in message
        .answers
        .iter_mut()
        .chain(message.authorities.iter_mut())
        .chain(message.additionals.iter_mut())
    {
        if record.record_type() != RecordType::OPT {
            record.ttl = ttl;
        }
    }
}

#[cfg(test)]
#[path = "../../core/tests/support/damage.rs"]
mod damage;

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::rr::{
        Record,
        rdata::{A, SOA},
    };

    fn response(code: ResponseCode) -> Message {
        let mut m = Message::new(1, MessageType::Response, OpCode::Query);
        m.metadata.response_code = code;
        m
    }
    fn name(s: &str) -> Name {
        Name::from_ascii(s).unwrap()
    }

    /// What an upstream can answer with: compressed names that point
    /// anywhere, lengths and counts that are not true.
    #[test]
    fn damaged_answers_are_refused_or_used() {
        use hickory_proto::rr::rdata::{AAAA, CNAME};
        let question = Question::new(&name("www.example.test."), RecordType::A);
        let mut m = response(ResponseCode::NoError);
        m.add_query(Query::query(name("www.example.test."), RecordType::A));
        let cdn = "cdn.example.test.";
        for (owner, data) in [
            ("www.example.test.", RData::CNAME(CNAME(name(cdn)))),
            (cdn, RData::A(A::new(192, 0, 2, 1))),
            (cdn, RData::AAAA(AAAA::new(1, 2, 3, 4, 5, 6, 7, 8))),
        ] {
            m.add_answer(Record::from_rdata(name(owner), 300, data));
        }
        let good = encode(&m).unwrap();
        let mut damage = damage::Damage::new(2);
        let mut used = 0;
        for i in 0..20_000 {
            let bytes = if i % 20 == 0 {
                damage.noise(300)
            } else {
                damage.of(&good)
            };
            let Ok(mut answer) = decode(&bytes) else {
                continue;
            };
            used += 1;
            let _ = question.check(1, &answer);
            addresses(&answer);
            addresses_with_ttl(&answer);
            is_negative(&answer, RecordType::A);
            cache_ttl(&answer, RecordType::A);
            min_ttl(&answer);
            turns_away(&answer);
            leads_somewhere(&answer);
            age(&mut answer, 10, 0, Some(60));
            let request = question.to_query(7, None);
            let _ = encode(&reply(&request, Some(&answer), ResponseCode::NoError));
            for query in &answer.queries {
                Question::new(query.name(), query.query_type()).domain();
            }
        }
        assert!(used > 1000, "{used}");
    }

    #[test]
    fn ttl_rules() {
        let mut m = response(ResponseCode::NoError);
        m.add_answer(Record::from_rdata(
            name("a.test."),
            300,
            RData::A(A::new(1, 2, 3, 4)),
        ));
        m.add_answer(Record::from_rdata(
            name("a.test."),
            60,
            RData::A(A::new(1, 2, 3, 5)),
        ));
        assert_eq!(cache_ttl(&m, RecordType::A), Some(60));
        assert_eq!(addresses(&m).len(), 2);
        let mut negative = response(ResponseCode::NXDomain);
        assert_eq!(cache_ttl(&negative, RecordType::A), None);
        let soa = SOA::new(name("test."), name("admin.test."), 1, 2, 3, 4, 30);
        negative.add_authority(Record::from_rdata(name("test."), 900, RData::SOA(soa)));
        assert_eq!(cache_ttl(&negative, RecordType::A), Some(30));
        assert_eq!(
            cache_ttl(&response(ResponseCode::ServFail), RecordType::A),
            None
        );
        age(&mut m, 10, 0, Some(100));
        assert_eq!(m.answers[0].ttl, 90);
        assert_eq!(m.answers[1].ttl, 50);
    }

    #[test]
    fn question_normalizes_and_checks() {
        let q = Question::new(&name("WwW.Example.Test"), RecordType::A);
        assert_eq!(q.name().to_ascii(), "www.example.test.");
        assert_eq!(q.domain().unwrap().as_str(), "www.example.test");
        let query = q.to_query(7, Some("10.1.2.3/24".parse().unwrap()));
        let mut answer = query.clone();
        answer.metadata.message_type = MessageType::Response;
        assert!(q.check(7, &answer).is_ok());
        assert!(q.check(8, &answer).is_err());
        let subnet = query.edns.unwrap();
        let Some(EdnsOption::Subnet(s)) =
            subnet.option(hickory_proto::rr::rdata::opt::EdnsCode::Subnet)
        else {
            panic!("missing subnet")
        };
        assert_eq!(s.addr(), "10.1.2.0".parse::<IpAddr>().unwrap());
        // Underscore labels are domain names that rules can inspect (RFC 2181).
        assert_eq!(
            Question::new(&name("_dmarc.example.test."), RecordType::TXT)
                .domain()
                .unwrap()
                .as_str(),
            "_dmarc.example.test"
        );
        let odd = Name::from_labels([&b"a b"[..], b"test"]).unwrap();
        assert!(Question::new(&odd, RecordType::TXT).domain().is_none());
    }
}
