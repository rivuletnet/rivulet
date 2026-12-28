//! External rule sets, translated before policy compilation.
use crate::{
    Error, Result,
    index::{HostKind, Names, Ranges, Room},
    mrs::{Domains, IpRanges, Mrs},
};
use ipnet::IpNet;
use rivulet_config::rules::{Classical, Matcher, RuleSetFormat, port_range, query_type};
use rivulet_core::addr::DomainName;
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, io::BufRead, net::IpAddr, sync::Arc};

/// Largest rule-set file accepted, compressed or not, in bytes.
pub const LIMIT: usize = 32 << 20;

/// Parsed, caller-supplied rule-set resource. Parsing and compilation are independent of storage.
/// Cloning shares it, and so do the tables compiled with it.
#[derive(Clone, Debug)]
pub struct RuleSet(pub(crate) Arc<Content>);

#[derive(Debug)]
pub(crate) struct Content {
    pub expr: SetExpr,
    pub lists: Lists,
    /// For a list with one entry a line: where its entries are. `expr` has
    /// only those that are neither names nor address ranges, which are
    /// field 0 of the lists.
    pub lines: Option<Lines>,
    /// Memory taken outside the lists.
    rest: usize,
}

/// The values of the rules' fields.
#[derive(Debug, Default)]
pub(crate) struct Lists {
    pub names: Names,
    pub destinations: Ranges,
    pub sources: Ranges,
}
impl Lists {
    pub fn finish(&mut self) {
        self.names.finish();
        self.destinations.finish();
        self.sources.finish();
    }
    fn bytes(&self) -> usize {
        self.names.bytes() + self.destinations.bytes() + self.sources.bytes()
    }
}

/// Where the entries of a list with one entry a line are.
#[derive(Debug)]
pub(crate) struct Lines {
    names: Runs,
    ranges: Runs,
    /// Of each part of the expression.
    others: Vec<Line>,
    count: u32,
    pub last: LastLine,
    pub report: ImportReport,
}
/// What the last entry is; its reason is the one a miss is given.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LastLine {
    Name,
    Range,
    Other,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Line {
    entry: u32,
    line: u32,
}
/// Entries of one kind, whose numbers mostly advance with their lines: only
/// where they stop doing so is written down.
#[derive(Debug, Default)]
struct Runs(Vec<(u32, Line)>);
impl Runs {
    fn add(&mut self, number: usize, at: Line, room: &mut Room) -> Result<()> {
        let number = number as u32;
        if self.0.last().is_none_or(|(first, start)| {
            let ahead = number - first;
            (start.entry + ahead, start.line + ahead) != (at.entry, at.line)
        }) {
            room.take(2 * size_of::<(u32, Line)>())?;
            self.0.push((number, at));
        }
        Ok(())
    }
    fn at(&self, number: usize) -> Line {
        let number = number as u32;
        let run = self.0.partition_point(|(first, _)| *first <= number);
        let (first, start) = self.0[run - 1];
        Line {
            entry: start.entry + number - first,
            line: start.line + number - first,
        }
    }
}
impl Lines {
    pub fn has_names(&self) -> bool {
        !self.names.0.is_empty()
    }
    pub fn has_ranges(&self) -> bool {
        !self.ranges.0.is_empty()
    }
    /// Of a name of field 0, by its number among them.
    pub fn name(&self, number: usize) -> u64 {
        self.names.at(number).line.into()
    }
    /// Of a destination range of field 0, by its number among them.
    pub fn range(&self, number: usize) -> u64 {
        self.ranges.at(number).line.into()
    }
    /// Of a part of the expression.
    pub fn other(&self, part: usize) -> u64 {
        self.others[part].line.into()
    }
}

/// Takes the values of a rule set in as they are read.
pub(crate) struct Builder {
    lists: Lists,
    pub room: Room,
    rest: usize,
}
impl Builder {
    pub fn new(room: Room) -> Self {
        Self {
            lists: Lists::default(),
            room,
            rest: 0,
        }
    }
    /// Makes room for something kept outside the lists.
    pub fn keep(&mut self, bytes: usize) -> Result<()> {
        self.rest += bytes;
        self.room.take(bytes)
    }
    pub fn names(&mut self) -> u32 {
        self.lists.names.field()
    }
    pub fn exact(&mut self, field: u32, name: &str) -> Result<()> {
        let names = &mut self.lists.names;
        names.insert(name, HostKind::Exact, field, &mut self.room)
    }
    /// A suffix with a leading dot is for the names below it only.
    pub fn suffix(&mut self, field: u32, name: &str) -> Result<()> {
        let (name, kind) = match name.strip_prefix('.') {
            Some(name) => (name, HostKind::Subdomain),
            None => (name, HostKind::Suffix),
        };
        self.lists.names.insert(name, kind, field, &mut self.room)
    }
    pub fn addresses(&mut self, source: bool) -> u32 {
        if source {
            self.lists.sources.field()
        } else {
            self.lists.destinations.field()
        }
    }
    pub fn range(&mut self, source: bool, field: u32, lo: IpAddr, hi: IpAddr) -> Result<()> {
        let ranges = if source {
            &mut self.lists.sources
        } else {
            &mut self.lists.destinations
        };
        ranges.insert(lo, hi, field, &mut self.room)
    }
    pub fn net(&mut self, source: bool, field: u32, net: &IpNet) -> Result<()> {
        self.range(source, field, net.network(), net.broadcast())
    }
    pub fn finish(self, expr: SetExpr) -> RuleSet {
        self.build(expr, None)
    }
    fn build(mut self, expr: SetExpr, lines: Option<Lines>) -> RuleSet {
        self.lists.finish();
        RuleSet(Arc::new(Content {
            expr,
            lists: self.lists,
            lines,
            rest: self.rest,
        }))
    }
    /// Values a matcher keeps itself.
    fn matcher(&mut self, matcher: Matcher) -> Result<SetExpr> {
        let source = matches!(matcher, Matcher::SourceIpCidr(_));
        match &matcher {
            Matcher::IpCidr(nets) | Matcher::SourceIpCidr(nets) => {
                let field = self.addresses(source);
                for net in nets {
                    self.net(source, field, net)?;
                }
                return Ok(SetExpr::Ranges { source, field });
            }
            Matcher::DomainRegex(v) | Matcher::DomainWildcard(v) => {
                self.keep(v.iter().map(|p| PATTERN + p.len() * PATTERN_BYTE).sum())?;
            }
            Matcher::DomainKeyword(v) => {
                self.keep(v.iter().map(|k| k.len() * KEYWORD_BYTE).sum())?;
            }
            _ => {}
        }
        Ok(SetExpr::Field(matcher))
    }
    fn classical(&mut self, rule: Classical) -> Result<SetExpr> {
        let parts = |builder: &mut Self, parts: Vec<Classical>| -> Result<Vec<SetExpr>> {
            builder.keep(parts.len() * OTHER)?;
            parts.into_iter().map(|p| builder.classical(p)).collect()
        };
        Ok(match rule {
            Classical::Host { name, suffix } => {
                let field = self.names();
                if suffix {
                    self.suffix(field, &name)?;
                } else {
                    self.exact(field, &name)?;
                }
                SetExpr::Names(field)
            }
            Classical::Field(matcher) => self.matcher(matcher)?,
            Classical::All(v) => SetExpr::All(parts(self, v)?),
            Classical::Any(v) => SetExpr::Any(parts(self, v)?),
            Classical::Not(part) => SetExpr::Not(Box::new(self.classical(*part)?)),
        })
    }
}

/// What a rule, a pattern and each of its bytes, and each byte of a keyword
/// take at most while the traffic and the DNS table are built: measured,
/// rounded up.
const OTHER: usize = 512;
const PATTERN: usize = 4096;
const PATTERN_BYTE: usize = 128;
const KEYWORD_BYTE: usize = 64;

/// Takes in a list with one entry a line.
pub(crate) struct LineBuilder {
    builder: Builder,
    lines: Lines,
    others: Vec<SetExpr>,
    names: usize,
    ranges: usize,
}
/// One line.
pub(crate) enum Entry {
    Exact(DomainName),
    Suffix(DomainName),
    Subdomain(DomainName),
    Range(IpNet),
    Other(Classical),
}
impl LineBuilder {
    pub fn new(room: Room) -> Self {
        let mut builder = Builder::new(room);
        builder.lists.names.field();
        builder.lists.destinations.field();
        Self {
            builder,
            lines: Lines {
                names: Runs::default(),
                ranges: Runs::default(),
                others: Vec::new(),
                count: 0,
                last: LastLine::Other,
                report: ImportReport::default(),
            },
            others: Vec::new(),
            names: 0,
            ranges: 0,
        }
    }
    pub fn skip(&mut self, reason: &str) -> Result<()> {
        let skipped = &mut self.lines.report.skipped;
        if let Some(count) = skipped.get_mut(reason) {
            *count += 1;
            return Ok(());
        }
        // The names of unknown rule types are the file's.
        self.builder.keep(OTHER + reason.len())?;
        skipped.insert(reason.to_owned(), 1);
        Ok(())
    }
    pub fn add(&mut self, line: u64, entry: Entry, no_resolve: u64) -> Result<()> {
        let at = Line {
            entry: self.lines.count,
            line: line as u32,
        };
        let builder = &mut self.builder;
        let (name, kind) = match entry {
            Entry::Exact(name) => (name, HostKind::Exact),
            Entry::Suffix(name) => (name, HostKind::Suffix),
            Entry::Subdomain(name) => (name, HostKind::Subdomain),
            Entry::Range(net) => {
                builder.net(false, 0, &net)?;
                self.lines.ranges.add(self.ranges, at, &mut builder.room)?;
                self.ranges += 1;
                return self.count(LastLine::Range, no_resolve);
            }
            Entry::Other(rule) => {
                builder.keep(OTHER)?;
                let rule = builder.classical(rule)?;
                self.others.push(rule);
                self.lines.others.push(at);
                return self.count(LastLine::Other, no_resolve);
            }
        };
        let names = &mut builder.lists.names;
        names.insert(name.as_str(), kind, 0, &mut builder.room)?;
        self.lines.names.add(self.names, at, &mut builder.room)?;
        self.names += 1;
        self.count(LastLine::Name, no_resolve)
    }
    fn count(&mut self, last: LastLine, no_resolve: u64) -> Result<()> {
        self.lines.count += 1;
        self.lines.last = last;
        self.lines.report.no_resolve += no_resolve;
        Ok(())
    }
    /// The rule set, or what was skipped when nothing else was there.
    pub fn finish(self) -> std::result::Result<RuleSet, ImportReport> {
        if self.lines.count == 0 {
            return Err(self.lines.report);
        }
        Ok(self
            .builder
            .build(SetExpr::Any(self.others), Some(self.lines)))
    }
}

/// Diagnostics for a successfully loaded mihomo provider.
#[derive(Debug, Default)]
pub struct ImportReport {
    /// Number of skipped entries by reason or unsupported classical rule type.
    pub skipped: BTreeMap<String, u64>,
    /// Occurrences of the ignored flag in recognized entries.
    pub no_resolve: u64,
}

impl ImportReport {
    pub(crate) fn skipped_summary(&self) -> String {
        if self.skipped.is_empty() {
            return String::new();
        }
        let reasons: Vec<_> = self
            .skipped
            .iter()
            .map(|(reason, n)| format!("{reason}: {n}"))
            .collect();
        format!("; skipped {}", reasons.join(", "))
    }

    /// A warning when partially loaded, or a note about ignored flags.
    pub fn message(&self, recognized: usize) -> Option<String> {
        if self.skipped.is_empty() && self.no_resolve == 0 {
            return None;
        }
        let mut message = format!("recognized {recognized} entries{}", self.skipped_summary());
        if self.no_resolve != 0 {
            use std::fmt::Write;
            let _ = write!(message, "; ignored no-resolve: {}", self.no_resolve);
        }
        Some(message)
    }
}

#[derive(Debug)]
pub(crate) enum SetExpr {
    /// A field of the listed names.
    Names(u32),
    /// A field of the listed destination or source ranges.
    Ranges {
        source: bool,
        field: u32,
    },
    MrsDomains(Arc<Domains>),
    MrsIp(Arc<IpRanges>),
    Field(Matcher),
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
}

impl SetExpr {
    pub(crate) fn inverted(self, invert: bool) -> Self {
        if invert {
            Self::Not(Box::new(self))
        } else {
            self
        }
    }
}
#[derive(Default)]
pub(crate) struct Groups {
    address: Vec<SetExpr>,
    port: Vec<SetExpr>,
    source_port: Vec<SetExpr>,
    other: Vec<SetExpr>,
}

impl Groups {
    pub(crate) fn add(&mut self, field: SetExpr) {
        use Matcher::*;
        let group = match &field {
            SetExpr::Names(_)
            | SetExpr::Ranges { source: false, .. }
            | SetExpr::Field(DomainKeyword(_) | DomainRegex(_)) => &mut self.address,
            SetExpr::Field(Port(_) | PortRange(_)) => &mut self.port,
            SetExpr::Field(SourcePort(_) | SourcePortRange(_)) => &mut self.source_port,
            _ => &mut self.other,
        };
        group.push(field);
    }
    pub(crate) fn finish(mut self, invert: bool) -> Result<SetExpr> {
        for mut group in [self.address, self.port, self.source_port] {
            match group.len() {
                0 => {}
                1 => self.other.append(&mut group),
                _ => self.other.push(SetExpr::Any(group)),
            }
        }
        if self.other.is_empty() {
            return Err(Error::new("missing conditions"));
        }
        Ok(SetExpr::All(self.other).inverted(invert))
    }
}

impl RuleSet {
    /// A rule set without rules, which matches nothing.
    pub fn empty() -> Self {
        Builder::new(Room::new(0)).finish(SetExpr::Any(Vec::new()))
    }
    /// Counts of skipped entries and ignored flags in a mihomo provider.
    pub fn import_report(&self) -> Option<&ImportReport> {
        self.0.lines.as_ref().map(|lines| &lines.report)
    }
    /// Number of top-level rules (entries).
    pub fn rules(&self) -> usize {
        match &self.0.lines {
            Some(lines) => lines.count as usize,
            None => self.0.parts().len(),
        }
    }
    /// About how much memory it takes, in bytes, with what a table compiled
    /// with it adds.
    pub fn memory(&self) -> usize {
        fn lists(e: &SetExpr) -> usize {
            match e {
                SetExpr::MrsDomains(domains) => domains.bytes(),
                SetExpr::MrsIp(ranges) => ranges.bytes(),
                _ => 0,
            }
        }
        self.0.lists.bytes() + self.0.rest + lists(&self.0.expr)
    }
    /// How many values of each kind the rule set holds, over all its
    /// entries (a sing-box `.srs` usually has one entry with many domains).
    pub fn items(&self) -> RuleSetItems {
        fn visit(e: &SetExpr, items: &mut RuleSetItems) {
            match e {
                SetExpr::MrsDomains(domains) => {
                    let (exact, suffix) = domains.counts();
                    items.domain += exact;
                    items.domain_suffix += suffix;
                }
                SetExpr::MrsIp(ranges) => items.ip_cidr += ranges.ranges().len() as u64,
                SetExpr::Field(Matcher::DomainKeyword(v)) => items.domain_keyword += v.len() as u64,
                SetExpr::Field(Matcher::DomainRegex(v)) => items.domain_regex += v.len() as u64,
                SetExpr::Field(_) | SetExpr::Names(_) | SetExpr::Ranges { .. } => {}
                SetExpr::All(v) | SetExpr::Any(v) => v.iter().for_each(|e| visit(e, items)),
                SetExpr::Not(e) => visit(e, items),
            }
        }
        let lists = &self.0.lists;
        let [domain, domain_suffix] = lists.names.counts();
        let mut items = RuleSetItems {
            rules: self.rules() as u64,
            domain,
            domain_suffix,
            ip_cidr: lists.destinations.len() as u64,
            source_ip_cidr: lists.sources.len() as u64,
            ..RuleSetItems::default()
        };
        visit(&self.0.expr, &mut items);
        items
    }
    /// The entries whose domain or address conditions hold for `target`, a
    /// domain name or an IP address, with the value that matched. A value
    /// under an inverted condition is not a match. Conditions on other
    /// facts (ports, network…) are not evaluated; `other_conditions` says
    /// whether the entry has any.
    pub fn lookup(&self, target: &str) -> Vec<EntryHit> {
        let ip = target
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .ok();
        let name = target.trim_end_matches('.').to_ascii_lowercase();
        let content = &*self.0;
        let target = Lookup::new(&content.lists, ip, &name);
        let mut hits = Vec::new();
        if let Some(lines) = &content.lines {
            let plain = |at: Line, (field, value): (&'static str, String)| EntryHit {
                entry: at.entry as usize,
                line: Some(at.line.into()),
                field,
                value,
                other_conditions: false,
            };
            for (field, number, value) in &target.names {
                if *field == 0 {
                    hits.push(plain(lines.names.at(*number), value.clone()));
                }
            }
            for (field, number, value) in &target.ranges {
                if *field == 0 {
                    let value = ("ip_cidr", value.clone());
                    hits.push(plain(lines.ranges.at(*number), value));
                }
            }
        }
        for (part, e) in content.parts().iter().enumerate() {
            let mut found = Vec::new();
            find(e, &target, &mut found);
            let (entry, line) = match &content.lines {
                Some(lines) => {
                    let at = lines.others[part];
                    (at.entry as usize, Some(at.line.into()))
                }
                None => (part, None),
            };
            let other_conditions = !pure(e);
            hits.extend(found.into_iter().map(|(field, value)| EntryHit {
                entry,
                line,
                field,
                value,
                other_conditions,
            }));
        }
        hits.sort_by_key(|hit| hit.entry);
        hits
    }
    /// Parses a bounded sing-box, mihomo or Surge rule set.
    pub fn parse(format: RuleSetFormat, bytes: &[u8]) -> Result<Self> {
        Self::read(format, bytes, usize::MAX)
    }
    /// Reads a rule set as [`RuleSet::parse`] does, in little more memory
    /// than it keeps. One that would take more than `memory` bytes is
    /// refused before it does ([`Error::is_too_large`]). A list is read to
    /// its end only when it is accepted.
    pub fn read(format: RuleSetFormat, input: impl BufRead, memory: usize) -> Result<Self> {
        let room = Room::new(memory);
        let mut input = Limited { input, left: LIMIT };
        match format {
            RuleSetFormat::Srs => crate::srs::read(&mut input, room),
            RuleSetFormat::SurgeDomain => crate::mihomo::read_surge_domains(&mut input, room),
            RuleSetFormat::MihomoYaml(behavior) => {
                crate::mihomo::read(behavior, true, &mut input, room)
            }
            RuleSetFormat::MihomoText(behavior) => {
                crate::mihomo::read(behavior, false, &mut input, room)
            }
            RuleSetFormat::MihomoMrs(behavior) => {
                let expr = match crate::mrs::read(&mut input, behavior, room)? {
                    Mrs::Domain(domains) => SetExpr::MrsDomains(Arc::new(domains)),
                    Mrs::IpCidr(ranges) => SetExpr::MrsIp(Arc::new(ranges)),
                };
                Ok(Builder::new(room).finish(expr))
            }
            RuleSetFormat::Json => crate::json::read(&mut input, room),
        }
    }
}
impl Content {
    fn parts(&self) -> &[SetExpr] {
        match &self.expr {
            SetExpr::Any(rules) => rules,
            other => std::slice::from_ref(other),
        }
    }
}

const TOO_LONG: &str = "rule set exceeds 32 MiB";
/// Input which fails beyond the longest rule set accepted.
struct Limited<R> {
    input: R,
    left: usize,
}
impl<R: BufRead> std::io::Read for Limited<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let data = self.fill_buf()?;
        let n = data.len().min(out.len());
        out[..n].copy_from_slice(&data[..n]);
        self.consume(n);
        Ok(n)
    }
}
impl<R: BufRead> BufRead for Limited<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        let data = self.input.fill_buf()?;
        if self.left == 0 && !data.is_empty() {
            return Err(std::io::Error::other(TOO_LONG));
        }
        Ok(&data[..data.len().min(self.left)])
    }
    fn consume(&mut self, n: usize) {
        self.left -= n;
        self.input.consume(n);
    }
}

pub(crate) fn field(
    builder: &mut Builder,
    key: &str,
    values: Vec<Value>,
) -> Result<Option<SetExpr>> {
    fn read<T>(values: Vec<Value>, f: impl Fn(Value) -> Option<T>) -> Result<Vec<T>> {
        values
            .into_iter()
            .enumerate()
            .map(|(i, v)| f(v).ok_or_else(|| invalid(i)))
            .collect()
    }
    fn string(v: Value) -> Option<String> {
        if let Value::String(s) = v {
            Some(s)
        } else {
            None
        }
    }
    let empty = values.is_empty();
    let matcher = match key {
        "domain_regex" => Matcher::DomainRegex(read(values, string)?),
        "domain_keyword" => Matcher::DomainKeyword(read(values, string)?),
        "network" => Matcher::Network(read(values, |v| serde_json::from_value(v).ok())?),
        "query_type" => Matcher::QueryType(read(values, |v| {
            v.as_str()
                .and_then(query_type)
                .or_else(|| v.as_u64()?.try_into().ok())
        })?),
        "port" | "source_port" => {
            let values = read(values, |v| v.as_u64()?.try_into().ok())?;
            if key == "port" {
                Matcher::Port(values)
            } else {
                Matcher::SourcePort(values)
            }
        }
        "port_range" | "source_port_range" => {
            let values = read(values, |v| {
                if v.as_str() == Some(":") {
                    Some(0..=u16::MAX)
                } else {
                    port_range(v.as_str()?)
                }
            })?;
            if key == "port_range" {
                Matcher::PortRange(values)
            } else {
                Matcher::SourcePortRange(values)
            }
        }
        _ => return Err(Error::new(format!("unsupported headless field {key}"))),
    };
    let matcher = builder.matcher(matcher)?;
    Ok((!empty).then_some(matcher))
}
pub(crate) fn invalid(item: usize) -> Error {
    Error::new(format!("item {item}: invalid value"))
}

/// Item counts of a rule set; see [`RuleSet::items`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct RuleSetItems {
    /// Top-level rules (entries).
    pub rules: u64,
    /// Exact domains.
    pub domain: u64,
    /// Domain suffixes.
    pub domain_suffix: u64,
    /// Domain keywords.
    pub domain_keyword: u64,
    /// Domain regular expressions.
    pub domain_regex: u64,
    /// Destination address ranges.
    pub ip_cidr: u64,
    /// Source address ranges.
    pub source_ip_cidr: u64,
}

/// An entry of a rule set that holds for a looked-up name or address.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct EntryHit {
    /// Zero-based entry (top-level rule) index.
    pub entry: usize,
    /// One-based source line for a mihomo rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// The field that matched: `domain`, `domain_suffix`, `domain_keyword`,
    /// `domain_regex`, `domain_wildcard` or `ip_cidr`.
    pub field: &'static str,
    /// The value that matched, as the rule set has it (an address range as
    /// a prefix when it is one, otherwise `first-last`).
    pub value: String,
    /// Whether the entry also has conditions on other facts, such as ports.
    pub other_conditions: bool,
}

/// Whether the entry is only address conditions combined with "or", so a
/// matching value makes the whole entry match.
fn pure(e: &SetExpr) -> bool {
    match e {
        SetExpr::Names(_)
        | SetExpr::Ranges { source: false, .. }
        | SetExpr::MrsDomains(_)
        | SetExpr::MrsIp(_) => true,
        SetExpr::Field(
            Matcher::DomainKeyword(_) | Matcher::DomainRegex(_) | Matcher::DomainWildcard(_),
        ) => true,
        SetExpr::All(v) if v.len() == 1 => pure(&v[0]),
        SetExpr::Any(v) => v.iter().all(pure),
        _ => false,
    }
}

/// The listed values that hold for a looked-up target: the field, which
/// value of the field, and the field's name with the value as written.
struct Lookup<'a> {
    ip: Option<IpAddr>,
    name: &'a str,
    names: Vec<(u32, usize, (&'static str, String))>,
    ranges: Vec<(u32, usize, String)>,
}
impl<'a> Lookup<'a> {
    fn new(lists: &Lists, ip: Option<IpAddr>, name: &'a str) -> Self {
        let mut names = Vec::new();
        let mut plain = 0;
        // Every value is compared: case is ignored and repetitions count.
        for listed in lists.names.iter().filter(|_| ip.is_none()) {
            let number = plain;
            plain += usize::from(listed.field == 0);
            if !listed.covers(name) {
                continue;
            }
            let value = match listed.kind {
                HostKind::Exact => ("domain", listed.text().to_owned()),
                HostKind::Suffix => ("domain_suffix", listed.text().to_owned()),
                HostKind::Subdomain => ("domain_suffix", format!(".{}", listed.text())),
            };
            names.push((listed.field, number, value));
        }
        let ranges = ip.map(|ip| lists.destinations.all(ip)).unwrap_or_default();
        Self {
            ip,
            name,
            names,
            ranges: ranges
                .into_iter()
                .map(|(field, number, lo, hi)| (field, number, range_text(lo, hi)))
                .collect(),
        }
    }
}

fn find(e: &SetExpr, target: &Lookup, out: &mut Vec<(&'static str, String)>) {
    let (ip, name) = (target.ip, target.name);
    match e {
        SetExpr::MrsDomains(domains) if ip.is_none() => domains.lookup(name, out),
        SetExpr::MrsIp(ranges) => {
            if let Some((lo, hi)) = ip.and_then(|ip| ranges.find(ip)) {
                out.push(("ip_cidr", range_text(lo, hi)));
            }
        }
        SetExpr::Names(field) => {
            let values = target.names.iter().filter(|(f, ..)| f == field);
            // Exact names first.
            for exact in [true, false] {
                out.extend(
                    values
                        .clone()
                        .filter(|(.., (kind, _))| (*kind == "domain") == exact)
                        .map(|(.., value)| value.clone()),
                );
            }
        }
        SetExpr::Ranges {
            source: false,
            field,
        } => out.extend(
            target
                .ranges
                .iter()
                .filter(|(f, ..)| f == field)
                .map(|(.., value)| ("ip_cidr", value.clone())),
        ),
        SetExpr::Field(Matcher::DomainKeyword(v)) if ip.is_none() => {
            out.extend(
                v.iter()
                    .filter(|k| name.contains(k.as_str()))
                    .map(|k| ("domain_keyword", k.clone())),
            );
        }
        SetExpr::Field(Matcher::DomainRegex(v)) if ip.is_none() => {
            out.extend(
                v.iter()
                    .filter(|r| regex::Regex::new(r).is_ok_and(|re| re.is_match(name)))
                    .map(|r| ("domain_regex", r.clone())),
            );
        }
        SetExpr::Field(Matcher::DomainWildcard(v)) if ip.is_none() => {
            out.extend(
                v.iter()
                    .filter(|glob| {
                        regex::Regex::new(&crate::pattern::wildcard(glob))
                            .is_ok_and(|re| re.is_match(name))
                    })
                    .map(|glob| ("domain_wildcard", glob.clone())),
            );
        }
        SetExpr::All(v) | SetExpr::Any(v) => v.iter().for_each(|e| find(e, target, out)),
        // A value under an inversion makes the entry not match.
        _ => {}
    }
}

/// An address range as a prefix when it is one.
fn range_text(lo: IpAddr, hi: IpAddr) -> String {
    let (lo_n, hi_n, width) = match (lo, hi) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (u128::from(u32::from(a)), u128::from(u32::from(b)), 32),
        (IpAddr::V6(a), IpAddr::V6(b)) => (u128::from(a), u128::from(b), 128),
        _ => return format!("{lo}-{hi}"),
    };
    let span = hi_n - lo_n;
    if (span == u128::MAX || (span + 1).is_power_of_two()) && lo_n & span == 0 {
        let bits = if span == u128::MAX {
            128
        } else {
            (span + 1).trailing_zeros()
        };
        format!("{lo}/{}", width - bits)
    } else {
        format!("{lo}-{hi}")
    }
}
