//! Checked decoding of the zlib stream, breadth-first domain trie and address intervals.
use super::{Error, Result, RuleSet};
use crate::{
    index::Room,
    set::{Builder, Groups, LIMIT, SetExpr, field},
    trie::Zeros,
};
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};
use serde_json::Value;
use std::{
    io::BufRead,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

pub(super) fn read(input: &mut impl BufRead, mut room: Room) -> Result<RuleSet> {
    let mut magic = [0; 4];
    let start = input.read_exact(&mut magic);
    if start.is_err() || !matches!(magic, [b'S', b'R', b'S', 1..=5]) {
        return Err(Error::new("byte 0: expected SRS version 1–5"));
    }
    let builder = Builder::new(room);
    let data = decompress(input, &mut room)?;
    let mut r = Reader {
        data: &data,
        pos: 0,
        budget: LIMIT,
        builder,
    };
    let result = r.rules(0).and_then(|rules| {
        if r.pos == data.len() {
            Ok(rules)
        } else {
            Err(Error::new("trailing payload"))
        }
    });
    match result {
        Ok(rules) => Ok(r.builder.finish(SetExpr::Any(rules))),
        Err(e) => Err(e.at(format!("SRS payload byte {}", r.pos))),
    }
}

fn decompress(input: &mut impl BufRead, room: &mut Room) -> Result<Vec<u8>> {
    const STEP: usize = 64 << 10;
    let invalid =
        |e: MZError| Error::new(format!("byte 4: invalid or oversized zlib stream ({e:?})"));
    let mut state = InflateState::new_boxed(DataFormat::Zlib);
    let mut data = Vec::new();
    let mut len = 0;
    loop {
        let bytes = input.fill_buf().map_err(|e| Error::new(e.to_string()))?;
        let end = bytes.is_empty();
        if data.len() - len < STEP {
            let more = STEP.max(len / 8);
            if len > LIMIT {
                return Err(invalid(MZError::Buf));
            }
            // Growing keeps the old copy for a moment.
            room.take(2 * more)?;
            data.reserve_exact(more);
            data.resize(len + more, 0);
        }
        let step = inflate(&mut state, bytes, &mut data[len..], MZFlush::None);
        len += step.bytes_written;
        input.consume(step.bytes_consumed);
        match step.status {
            Ok(MZStatus::StreamEnd) => break,
            Ok(_) if end && step.bytes_written == 0 => return Err(invalid(MZError::Buf)),
            Ok(_) => {}
            Err(e) => return Err(invalid(e)),
        }
    }
    if len > LIMIT {
        return Err(invalid(MZError::Buf));
    }
    data.truncate(len);
    Ok(data)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    budget: usize,
    builder: Builder,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self
            .data
            .get(self.pos..)
            .and_then(|s| s.get(..n))
            .ok_or_else(|| Error::new("truncated payload"))?;
        self.pos += n;
        Ok(s)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn boolean(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::new("invalid boolean")),
        }
    }
    fn word(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn count(&mut self) -> Result<usize> {
        let mut n = 0;
        for shift in (0..=28).step_by(7) {
            let b = self.byte()?;
            n |= usize::from(b & 127) << shift;
            if b < 128 && n <= LIMIT {
                return Ok(n);
            }
        }
        Err(Error::new("oversized length"))
    }
    fn charge(&mut self, n: usize) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(n)
            .ok_or_else(|| Error::new("expanded rule-set limit exceeded"))?;
        Ok(())
    }
    fn rules(&mut self, depth: usize) -> Result<Vec<SetExpr>> {
        if depth > 100 {
            return Err(Error::new("logical depth exceeds 100"));
        }
        let n = self.count()?;
        self.charge(n.saturating_mul(64))?;
        self.builder.keep(n.saturating_mul(256))?;
        (0..n).map(|_| self.rule(depth)).collect()
    }
    fn rule(&mut self, depth: usize) -> Result<SetExpr> {
        match self.byte()? {
            1 => {
                let mode = self.byte()?;
                let children = self.rules(depth + 1)?;
                if children.is_empty() {
                    return Err(Error::new("empty logical rule"));
                }
                let expr = match mode {
                    0 => SetExpr::All(children),
                    1 => SetExpr::Any(children),
                    _ => return Err(Error::new("invalid logical mode")),
                };
                Ok(expr.inverted(self.boolean()?))
            }
            0 => {
                let mut groups = Groups::default();
                let mut seen = 0u32;
                loop {
                    let tag = self.byte()?;
                    if tag == 255 {
                        return groups.finish(self.boolean()?);
                    }
                    if tag > 10 {
                        return Err(Error::new(format!("unsupported rule item {tag}")));
                    }
                    if seen & (1 << tag) != 0 {
                        return Err(Error::new("duplicate rule item"));
                    }
                    seen |= 1 << tag;
                    match tag {
                        2 => groups.add(self.hosts()?),
                        5 | 6 => groups.add(self.ranges(tag == 5)?),
                        _ => {
                            let key = [
                                "query_type",
                                "network",
                                "",
                                "domain_keyword",
                                "domain_regex",
                                "",
                                "",
                                "source_port",
                                "source_port_range",
                                "port",
                                "port_range",
                            ][usize::from(tag)];
                            let n = self.count()?;
                            self.charge(n.saturating_mul(16))?;
                            let mut values = Vec::new();
                            for _ in 0..n {
                                values.push(if matches!(tag, 0 | 7 | 9) {
                                    Value::from(u16::from_be_bytes(
                                        self.take(2)?.try_into().unwrap(),
                                    ))
                                } else {
                                    let len = self.count()?;
                                    Value::from(
                                        std::str::from_utf8(self.take(len)?)
                                            .map_err(|_| Error::new("invalid UTF-8"))?,
                                    )
                                });
                            }
                            if let Some(f) = field(&mut self.builder, key, values)? {
                                groups.add(f)
                            }
                        }
                    }
                }
            }
            _ => Err(Error::new("invalid rule kind")),
        }
    }
    fn addr(&mut self) -> Result<IpAddr> {
        match self.count()? {
            4 => Ok(Ipv4Addr::from(<[u8; 4]>::try_from(self.take(4)?).unwrap()).into()),
            16 => Ok(Ipv6Addr::from(<[u8; 16]>::try_from(self.take(16)?).unwrap()).into()),
            _ => Err(Error::new("invalid address width")),
        }
    }
    fn ranges(&mut self, source: bool) -> Result<SetExpr> {
        if self.byte()? != 1 {
            return Err(Error::new("unsupported address range encoding"));
        }
        let n = self.word()?;
        if n > LIMIT as u64 / 32 {
            return Err(Error::new("too many address ranges"));
        }
        self.charge(n as usize * 32)?;
        let field = self.builder.addresses(source);
        for _ in 0..n {
            let a = self.addr()?;
            let b = self.addr()?;
            if a.is_ipv4() != b.is_ipv4() || a > b {
                return Err(Error::new("invalid address range"));
            }
            self.builder.range(source, field, a, b)?;
        }
        Ok(SetExpr::Ranges { source, field })
    }
    fn bitmap(&mut self) -> Result<&'a [u8]> {
        let count = self.count()?;
        self.take(count * 8)
    }
    fn hosts(&mut self) -> Result<SetExpr> {
        fn bit(map: &[u8], i: usize) -> Option<bool> {
            Some(map.get((i / 64) * 8 + 7 - (i % 64) / 8)? & (1 << (i % 8)) != 0)
        }
        if self.byte()? != 0 {
            return Err(Error::new("unsupported domain trie encoding"));
        }
        let ends = self.bitmap()?;
        let layout = self.bitmap()?;
        let n = self.count()?;
        let labels = self.take(n)?;
        // Older writers may omit trailing zero words from the terminal bitmap.
        // Every child edge contributes one zero and each node one delimiter.
        let required_bits = 2 * n + 1;
        if layout.len() * 8 < required_bits
            || layout
                .iter()
                .map(|b| b.count_ones() as usize)
                .sum::<usize>()
                != n + 1
        {
            return Err(Error::new("invalid domain layout bitmap"));
        }
        // A zero introduces a child, a one terminates its parent's child list.
        // Nodes are numbered in the order of the edges leading to them, so the
        // zeros alone lead from a node to its parent.
        let field = self.builder.names();
        let zeros = Zeros::new(layout);
        let mut children = 0;
        let mut cursor = 0;
        let mut key = Vec::new();
        let mut name = String::new();
        for node in 0..=n {
            if node > children {
                return Err(Error::new("disconnected domain trie"));
            }
            while !bit(layout, cursor).ok_or_else(|| Error::new("missing trie delimiter"))? {
                if children == n {
                    return Err(Error::new("missing edge label"));
                }
                children += 1;
                cursor += 1;
            }
            cursor += 1;
            if bit(ends, node) == Some(true) {
                key.clear();
                let mut ancestor = node;
                while ancestor > 0 {
                    if key.len() > 1024 {
                        return Err(Error::new("oversized trie key"));
                    }
                    key.push(labels[ancestor - 1]);
                    // The ones before the edge are the nodes before the parent.
                    ancestor = zeros.position(layout, ancestor - 1) - (ancestor - 1);
                }
                self.charge(key.len() + 24)?;
                // The wire reverses Unicode scalar order, retaining UTF-8 within scalars.
                key.reverse();
                let text =
                    std::str::from_utf8(&key).map_err(|_| Error::new("invalid domain UTF-8"))?;
                name.clear();
                name.extend(text.chars().rev());
                if let Some(s) = name.strip_prefix(['\r', '\n']) {
                    self.builder.suffix(field, s)?;
                } else if name.is_empty() {
                    return Err(Error::new("empty domain key"));
                } else {
                    self.builder.exact(field, &name)?;
                }
            }
        }
        if children != n {
            return Err(Error::new("unused domain labels"));
        }
        Ok(SetExpr::Names(field))
    }
}
