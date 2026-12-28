//! Record-oriented resolution through the current physical network.
use crate::{Question, message};
use hickory_proto::{
    op::{Message, ResponseCode},
    rr::{Name, RData, Record, RecordType},
    serialize::binary::{BinDecoder, Restrict},
};
use rivulet_core::{
    component::BoxFuture,
    error::{FlowError, FlowErrorKind},
    reason::Reason,
};
use std::net::IpAddr;

/// A class-IN record returned by a platform DNS API. RDATA is uncompressed wire data.
#[derive(Debug)]
pub struct PlatformRecord {
    /// Fully qualified owner.
    pub name: String,
    /// DNS RR type number.
    pub kind: u16,
    /// Remaining TTL in seconds.
    pub ttl: u32,
    /// Record data without a DNS header.
    pub data: Vec<u8>,
}

/// A completed DNS query. Empty records mean NOERROR/NODATA.
#[derive(Debug)]
pub enum PlatformAnswer {
    /// Positive or empty NOERROR answer.
    Records(Vec<PlatformRecord>),
    /// The platform explicitly reported a nonexistent name.
    NameError,
}

/// An embedder that can query DNS records on one physical interface.
pub trait PlatformResolver: Send + Sync {
    /// The operation is cancelled when its future is dropped.
    fn lookup<'a>(
        &'a self,
        interface: u32,
        question: &'a Question,
    ) -> BoxFuture<'a, Result<PlatformAnswer, FlowError>>;
}

/// Why the current network cannot answer DNS queries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResolverUnavailable {
    /// Neither server addresses nor a record lookup API are provided.
    Unsupported,
    /// The underlying network is temporarily unavailable.
    NoPhysicalPath,
}
impl ResolverUnavailable {
    /// Stable value of the reason's `cause` parameter.
    pub fn cause(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::NoPhysicalPath => "no_physical_path",
        }
    }
    /// Reason for check, plan and connection details.
    pub fn reason(self) -> Reason {
        Reason::dns_system_resolver_unavailable(self.cause().into())
    }
    /// Failure returned to the caller.
    pub fn error(self) -> FlowError {
        FlowError::new(FlowErrorKind::Dns, "current network DNS unavailable")
            .with_reason(self.reason())
    }
}

pub(crate) fn response(
    question: &Question,
    answer: PlatformAnswer,
    blocked: impl Fn(IpAddr) -> bool,
) -> Result<Message, FlowError> {
    let (code, records) = match answer {
        PlatformAnswer::NameError => (ResponseCode::NXDomain, Vec::new()),
        PlatformAnswer::Records(records) => (ResponseCode::NoError, records),
    };
    let mut result = message::reply(&question.to_query(0, None), None, code);
    for record in records {
        let owner = Name::from_ascii(&record.name)
            .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))?;
        let kind = RecordType::from(record.kind);
        let length = u16::try_from(record.data.len())
            .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))?;
        let data = RData::read(
            &mut BinDecoder::new(&record.data),
            kind,
            Restrict::new(length),
        )
        .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))?;
        result.add_answer(Record::from_rdata(owner, record.ttl, data));
    }
    if message::addresses(&result)
        .into_iter()
        .any(|ip| blocked(ip.to_canonical()))
    {
        return Err(FlowError::new(
            FlowErrorKind::Dns,
            "platform returned a tunnel or FakeIP address",
        )
        .with_reason(Reason::dns_system_resolver_self_answer()));
    }
    Ok(result)
}
