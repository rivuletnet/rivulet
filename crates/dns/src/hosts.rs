//! Fixed answers from configuration and the operating system's hosts file.
use crate::message::{Question, empty_answer};
use hickory_proto::{
    op::Message,
    rr::{
        RData, Record, RecordType,
        rdata::{A, AAAA},
    },
};
use rivulet_core::{addr::DomainName, component::ResolveStrategy};
use serde::Serialize;
use std::{collections::HashMap, fmt, net::IpAddr};

const TTL: u32 = 10;

/// The source of a fixed answer, including an empty success.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "source")]
pub enum HostsSource {
    /// Fixed by the configuration.
    #[serde(rename = "dns.hosts")]
    Config,
    /// Found in the system hosts file.
    #[serde(rename = "system_hosts")]
    System {
        /// One-based line numbers for the returned addresses, or for the
        /// matched name if the answer is empty.
        lines: Vec<usize>,
    },
}

impl fmt::Display for HostsSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config => f.write_str("dns.hosts"),
            Self::System { lines } => {
                let label = if lines.len() == 1 { "line" } else { "lines" };
                write!(f, "system hosts file {label} ")?;
                for (i, line) in lines.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{line}")?;
                }
                Ok(())
            }
        }
    }
}

/// Parsed system hosts entries and the number of malformed lines.
#[derive(Debug, Default)]
pub struct SystemHosts {
    entries: HashMap<DomainName, Vec<(IpAddr, usize)>>,
    skipped: usize,
}

impl SystemHosts {
    /// Parses ordinary hosts lines, skipping malformed lines as a whole.
    pub fn parse(bytes: &[u8]) -> Self {
        let mut hosts = Self::default();
        for (i, line) in bytes.split(|&b| b == b'\n').enumerate() {
            let body = line.split(|&b| b == b'#').next().unwrap_or_default();
            match parse_line(body) {
                Ok(Some((ip, names))) => {
                    for name in names {
                        let entries = hosts.entries.entry(name).or_default();
                        if entries.last() != Some(&(ip, i + 1)) {
                            entries.push((ip, i + 1));
                        }
                    }
                }
                Ok(None) => {}
                Err(()) => hosts.skipped += 1,
            }
        }
        hosts
    }

    /// Number of malformed lines skipped.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    pub(crate) fn answer(
        &self,
        name: &DomainName,
        question: &Question,
        strategy: Option<ResolveStrategy>,
    ) -> Option<(Message, HostsSource)> {
        let entries = self.entries.get(name)?;
        let mut lines = Vec::new();
        let message = answer_records(
            question,
            entries.iter().filter_map(|&(ip, line)| {
                let data = record_data(question.query_type(), strategy, ip)?;
                lines.push(line);
                Some(data)
            }),
        );
        if lines.is_empty() {
            lines.extend(entries.iter().map(|&(_, line)| line));
        }
        Some((message, HostsSource::System { lines }))
    }
}

fn parse_line(body: &[u8]) -> Result<Option<(IpAddr, Vec<DomainName>)>, ()> {
    let mut fields = std::str::from_utf8(body)
        .map_err(|_| ())?
        .split_ascii_whitespace();
    let Some(address) = fields.next() else {
        return Ok(None);
    };
    let ip = address.parse().map_err(|_| ())?;
    let names = fields
        .map(DomainName::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())?;
    if names.is_empty() {
        return Err(());
    }
    Ok(Some((ip, names)))
}

fn record_data(kind: RecordType, strategy: Option<ResolveStrategy>, ip: IpAddr) -> Option<RData> {
    match (kind, ip) {
        (RecordType::A, IpAddr::V4(ip)) if strategy != Some(ResolveStrategy::Ipv6Only) => {
            Some(RData::A(A(ip)))
        }
        (RecordType::AAAA, IpAddr::V6(ip)) if strategy != Some(ResolveStrategy::Ipv4Only) => {
            Some(RData::AAAA(AAAA(ip)))
        }
        _ => None,
    }
}

pub(crate) fn answer(
    question: &Question,
    strategy: Option<ResolveStrategy>,
    addresses: impl IntoIterator<Item = IpAddr>,
) -> Message {
    answer_records(
        question,
        addresses
            .into_iter()
            .filter_map(|ip| record_data(question.query_type(), strategy, ip)),
    )
}

fn answer_records(question: &Question, records: impl IntoIterator<Item = RData>) -> Message {
    let mut message = empty_answer(question);
    for data in records {
        message.add_answer(Record::from_rdata(question.name().clone(), TTL, data));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::addresses;

    #[test]
    fn parses_aliases_comments_and_both_families() {
        let hosts = SystemHosts::parse(
            b"# hosts\n\n192.0.2.1 Main.test Alias.test. # comment\r\n\
              2001:db8::1 main.test alias.test\n\
              invalid invalid.test\n192.0.2.2\n192.0.2.3 bad*name valid.test\n\
              192.0.2.4 \xff\n",
        );
        assert_eq!(hosts.skipped(), 4);
        for name in ["main.test", "alias.test"] {
            let name = DomainName::new(name).unwrap();
            for (kind, ip, line) in [
                (RecordType::A, "192.0.2.1", 3),
                (RecordType::AAAA, "2001:db8::1", 4),
            ] {
                let question = Question::for_domain(&name, kind);
                let (answer, source) = hosts.answer(&name, &question, None).unwrap();
                assert_eq!(addresses(&answer), [ip.parse::<IpAddr>().unwrap()]);
                assert_eq!(source, HostsSource::System { lines: vec![line] });
            }
        }
        let name = DomainName::new("valid.test").unwrap();
        assert!(
            hosts
                .answer(&name, &Question::for_domain(&name, RecordType::A), None)
                .is_none()
        );
    }
}
