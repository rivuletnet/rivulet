//! Text and YAML rule providers, based on public mihomo and Surge documentation.
use crate::{
    Error, Result, RuleSet,
    index::Room,
    set::{Entry, LineBuilder},
};
use rivulet_config::rules::{Classical, Matcher, MihomoBehavior, classical};
use rivulet_core::addr::DomainName;
use serde::{
    Deserialize,
    de::{DeserializeSeed, Deserializer, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_saphyr::Spanned;
use std::{fmt, io::BufRead};

#[derive(Clone, Copy)]
enum Dialect {
    Mihomo(MihomoBehavior),
    SurgeDomain,
}

pub(crate) fn read(
    behavior: MihomoBehavior,
    yaml: bool,
    input: &mut impl BufRead,
    room: Room,
) -> Result<RuleSet> {
    read_provider(Dialect::Mihomo(behavior), yaml, input, room)
}

pub(crate) fn read_surge_domains(input: &mut impl BufRead, room: Room) -> Result<RuleSet> {
    read_provider(Dialect::SurgeDomain, false, input, room)
}

/// Entries as they are read.
struct Provider {
    dialect: Dialect,
    list: LineBuilder,
}
impl Provider {
    fn add(&mut self, line: u64, value: Option<&str>) -> Result<()> {
        let mut no_resolve = 0;
        let entry = value
            .map(str::trim)
            .ok_or("malformed")
            .and_then(|value| match self.dialect {
                Dialect::Mihomo(MihomoBehavior::Domain) => domain(value),
                Dialect::SurgeDomain => match value.strip_prefix('.') {
                    Some(value) => name(value).map(Entry::Suffix),
                    None => name(value).map(Entry::Exact),
                },
                Dialect::Mihomo(MihomoBehavior::Ipcidr) => {
                    value.parse().map(Entry::Range).map_err(|_| "malformed")
                }
                Dialect::Mihomo(MihomoBehavior::Classical) => {
                    let (rule, count) = classical(value)?;
                    no_resolve = count;
                    from_classical(rule)
                }
            });
        match entry {
            Ok(entry) => self.list.add(line, entry, no_resolve),
            Err(reason) => self.list.skip(reason),
        }
    }
}

/// Longest line taken for an entry.
const LINE: usize = 64 << 10;

fn read_provider(
    dialect: Dialect,
    yaml: bool,
    input: &mut impl BufRead,
    room: Room,
) -> Result<RuleSet> {
    let mut provider = Provider {
        dialect,
        list: LineBuilder::new(room),
    };
    if yaml {
        read_yaml(&mut provider, input)?;
    } else {
        let mut line = Vec::new();
        for number in 1.. {
            line.clear();
            if !read_line(input, &mut line)? {
                break;
            }
            let bytes = match number {
                1 => line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line),
                _ => &line,
            };
            let text = std::str::from_utf8(bytes).map(str::trim).ok();
            if !text.is_some_and(|s| {
                s.is_empty()
                    || s.starts_with('#')
                    || (matches!(dialect, Dialect::SurgeDomain) && s.starts_with("//"))
            }) {
                provider.add(number, text)?;
            }
        }
    }
    provider.list.finish().map_err(|report| {
        let kind = match dialect {
            Dialect::Mihomo(_) => "mihomo",
            Dialect::SurgeDomain => "Surge domain",
        };
        Error::new(format!(
            "no recognized {kind} entries{}",
            report.skipped_summary()
        ))
    })
}

/// The next line, cut where nothing that long is an entry. False at the end.
fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> Result<bool> {
    let mut any = false;
    loop {
        let data = input.fill_buf().map_err(|e| Error::new(e.to_string()))?;
        if data.is_empty() {
            return Ok(any);
        }
        any = true;
        let end = data.iter().position(|&b| b == b'\n');
        let part = &data[..end.unwrap_or(data.len())];
        line.extend_from_slice(&part[..part.len().min(LINE - line.len())]);
        let used = end.map_or(data.len(), |end| end + 1);
        input.consume(used);
        if end.is_some() {
            return Ok(true);
        }
    }
}

fn read_yaml(provider: &mut Provider, input: &mut impl BufRead) -> Result<()> {
    let mut failed = None;
    let mut options = serde_saphyr::Options::default();
    // The file is limited already, and its entries may be many. What it nests
    // and repeats is limited here: it is the stack's, and has no size in it.
    if let Some(budget) = &mut options.budget {
        budget.max_events = usize::MAX;
        budget.max_nodes = usize::MAX;
        budget.max_total_scalar_bytes = usize::MAX;
        budget.max_recorded_anchor_bytes = 1 << 20;
    }
    let read = serde_saphyr::with_deserializer_from_reader_with_options(input, options, |d| {
        d.deserialize_map(Document {
            provider,
            failed: &mut failed,
        })
    });
    match (failed, read) {
        (Some(e), _) => Err(e),
        (None, Err(e)) => Err(Error::new(format!("invalid mihomo YAML: {e}"))),
        (None, Ok(())) => Ok(()),
    }
}

struct Document<'a> {
    provider: &'a mut Provider,
    /// What went wrong other than in the YAML.
    failed: &'a mut Option<Error>,
}
impl<'de> Visitor<'de> for Document<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a rule provider")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        let mut any = false;
        while let Some(key) = map.next_key::<String>()? {
            if key != "payload" {
                map.next_value::<IgnoredAny>()?;
            } else if any {
                return Err(A::Error::duplicate_field("payload"));
            } else {
                any = true;
                map.next_value_seed(Payload {
                    provider: self.provider,
                    failed: self.failed,
                })?;
            }
        }
        if any {
            Ok(())
        } else {
            Err(A::Error::missing_field("payload"))
        }
    }
}
struct Payload<'a> {
    provider: &'a mut Provider,
    failed: &'a mut Option<Error>,
}
impl<'de> DeserializeSeed<'de> for Payload<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for Payload<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of entries")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> std::result::Result<(), A::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Item {
            Text(String),
            Invalid(IgnoredAny),
        }
        while let Some(item) = list.next_element::<Spanned<Item>>()? {
            let value = match &item.value {
                Item::Text(text) => Some(text.as_str()),
                Item::Invalid(_) => None,
            };
            if let Err(e) = self.provider.add(item.referenced.line(), value) {
                *self.failed = Some(e);
                return Err(A::Error::custom("stopped"));
            }
        }
        Ok(())
    }
}

type EntryResult<'a, T = Entry> = std::result::Result<T, &'a str>;

fn name(value: &str) -> EntryResult<'_, DomainName> {
    DomainName::new(value).map_err(|_| "malformed")
}

fn domain(value: &str) -> EntryResult<'_> {
    if let Some(suffix) = value.strip_prefix("+.") {
        return name(suffix).map(Entry::Suffix);
    }
    if let Some(suffix) = value.strip_prefix('.') {
        return name(suffix).map(Entry::Subdomain);
    }
    if !value.contains('*') {
        return name(value).map(Entry::Exact);
    }
    // Each full wildcard label consumes exactly one nonempty DNS label.
    let name = value.strip_suffix('.').unwrap_or(value);
    DomainName::new(&name.replace('*', "x")).map_err(|_| "malformed")?;
    let mut pattern = String::from("^");
    for (i, label) in name.split('.').enumerate() {
        if i != 0 {
            pattern.push_str(r"\.");
        }
        if label == "*" {
            pattern.push_str("[^.]+");
        } else {
            if label.contains('*') {
                return Err("malformed");
            }
            pattern.push_str(&regex::escape(&label.to_ascii_lowercase()));
        }
    }
    pattern.push('$');
    let pattern = Matcher::DomainRegex(vec![pattern]);
    Ok(Entry::Other(Classical::Field(pattern)))
}

fn from_classical(rule: Classical) -> EntryResult<'static> {
    Ok(match rule {
        Classical::Host { name: host, suffix } => {
            let host = DomainName::new(&host).map_err(|_| "malformed")?;
            if suffix {
                Entry::Suffix(host)
            } else {
                Entry::Exact(host)
            }
        }
        Classical::Field(Matcher::IpCidr(nets)) if nets.len() == 1 => Entry::Range(nets[0]),
        rule => Entry::Other(rule),
    })
}
