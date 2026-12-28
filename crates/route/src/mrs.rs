//! Bounded reader for mihomo MRS version 1.

use crate::{
    Error, Result,
    index::Room,
    set::LIMIT,
    trie::{Ones, Zeros, bit, byte, next_one},
};
use rivulet_config::rules::MihomoBehavior;
use ruzstd::decoding::{
    FrameDecoder, StreamingDecoder,
    errors::{FrameDecoderError, ReadFrameHeaderError},
};
use std::{
    io::{BufRead, Read},
    net::{IpAddr, Ipv6Addr},
    ops::Range,
};
use twox_hash::XxHash64;

/// The matchable set selected by the behavior byte of an MRS file.
#[derive(Debug)]
pub(crate) enum Mrs {
    /// Domain names and wildcard patterns.
    Domain(Domains),
    /// Destination address ranges.
    IpCidr(IpRanges),
}

/// Decodes an MRS file, with limits on decompression and domain index size.
pub(crate) fn read(
    input: &mut impl BufRead,
    expected: Option<MihomoBehavior>,
    mut room: Room,
) -> Result<Mrs> {
    let data = decompress(input, &mut room)?;
    let mut reader = Reader(&data);
    if reader.take(3, "magic")? != b"MRS" {
        return Err(Error::new("MRS: invalid magic"));
    }
    reader.version("file")?;
    let behavior = match reader.take(1, "behavior")?[0] {
        0 => MihomoBehavior::Domain,
        1 => MihomoBehavior::Ipcidr,
        value => return Err(Error::new(format!("MRS: unsupported behavior {value}"))),
    };
    if let Some(expected) = expected
        && expected != behavior
    {
        return Err(Error::new(format!(
            "MRS: behavior mismatch (configured {expected:?}, file contains {behavior:?})"
        )));
    }
    reader.take(8, "input count")?;
    reader.array("reserved area", 1, 0)?;
    if behavior == MihomoBehavior::Domain {
        let parts = reader.domains()?;
        Ok(Mrs::Domain(Domains::new(data, parts, &mut room)?))
    } else {
        Ok(Mrs::IpCidr(reader.ranges(&mut room)?))
    }
}

fn decompress(input: &mut impl BufRead, room: &mut Room) -> Result<Vec<u8>> {
    let failed = |e: std::io::Error| Error::new(format!("MRS: {e}"));
    if input.fill_buf().map_err(failed)?.is_empty() {
        return Err(Error::new("MRS Zstandard: empty input"));
    }
    let compression_error =
        |error: &dyn std::fmt::Display| Error::new(format!("MRS Zstandard: {error}"));
    let mut frame = FrameDecoder::new();
    frame.set_max_window_size(LIMIT as u64);
    let mut data = Vec::new();
    while !input.fill_buf().map_err(failed)?.is_empty() {
        let mut decoder = match StreamingDecoder::new_with_decoder(&mut *input, &mut frame) {
            Ok(decoder) => decoder,
            Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                length,
                ..
            })) => {
                let mut frame = (&mut *input).take(length.into());
                let skipped = std::io::copy(&mut frame, &mut std::io::sink()).map_err(failed)?;
                if skipped != u64::from(length) {
                    return Err(Error::new("MRS Zstandard: truncated skippable frame"));
                }
                continue;
            }
            Err(e) => return Err(compression_error(&e)),
        };
        let frame_start = data.len();
        let remaining = LIMIT - frame_start;
        let declared = decoder.decoder.content_size();
        if declared > remaining as u64 {
            return Err(Error::new("MRS: decompressed input exceeds 32 MiB"));
        }
        // Its size as declared, or grown a piece at a time.
        let mut step = match declared {
            0 => 64 << 10,
            n => n as usize + 1,
        };
        loop {
            let start = data.len();
            if data.capacity() == start {
                // The decoder keeps up to as much again to refer back to.
                room.take(2 * step)?;
                data.reserve_exact(step);
            }
            let end = data.capacity().min(LIMIT + 1);
            data.resize(end, 0);
            let read = decoder.read(&mut data[start..]);
            data.truncate(start + *read.as_ref().unwrap_or(&0));
            match read {
                Ok(0) => break,
                Ok(_) if data.len() > LIMIT => {
                    return Err(Error::new("MRS: decompressed input exceeds 32 MiB"));
                }
                Ok(_) => step = (data.len() / 8).max(64 << 10),
                Err(e) => return Err(compression_error(&e)),
            }
        }
        let read = data.len() - frame_start;
        if declared != 0 && declared != read as u64 {
            return Err(Error::new("MRS Zstandard: incorrect frame content size"));
        }
        if let Some(checksum) = frame.get_checksum_from_data()
            && XxHash64::oneshot(0, &data[frame_start..]) as u32 != checksum
        {
            return Err(Error::new("MRS Zstandard: incorrect frame checksum"));
        }
    }
    Ok(data)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize, field: &str) -> Result<&'a [u8]> {
        let (value, tail) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| Error::new(format!("MRS: truncated {field}")))?;
        self.0 = tail;
        Ok(value)
    }

    fn version(&mut self, kind: &str) -> Result<()> {
        let version = self.take(1, &format!("{kind} version"))?[0];
        if version != 1 {
            return Err(Error::new(format!(
                "MRS: unsupported {kind} version {version}"
            )));
        }
        Ok(())
    }

    fn array(&mut self, field: &str, width: usize, min: usize) -> Result<&'a [u8]> {
        let length = i64::from_be_bytes(
            self.take(8, &format!("{field} length"))?
                .try_into()
                .unwrap(),
        );
        let size = usize::try_from(length)
            .ok()
            .filter(|&n| n >= min)
            .and_then(|n| n.checked_mul(width))
            .filter(|&n| n <= LIMIT)
            .ok_or_else(|| Error::new(format!("MRS: invalid {field} length {length}")))?;
        self.take(size, field)
    }

    /// Where the domain arrays are, counted from the end.
    fn domains(&mut self) -> Result<Parts> {
        self.version("domain payload")?;
        let mut part = |field, width| {
            let len = self.array(field, width, 1)?.len();
            Ok((self.0.len() + len, len))
        };
        Ok(Parts {
            ends: part("domain terminal bitmap", 8)?,
            layout: part("domain child bitmap", 8)?,
            labels: part("domain edge labels", 1)?,
        })
    }

    fn ranges(&mut self, room: &mut Room) -> Result<IpRanges> {
        self.version("ipcidr payload")?;
        let records = self.array("IP ranges", 32, 1)?;
        room.take(records.len() / 32 * size_of::<(IpAddr, IpAddr)>())?;
        let mut ranges = Vec::with_capacity(records.len() / 32);
        for (i, record) in records.as_chunks::<32>().0.iter().enumerate() {
            let endpoint = |bytes: &[u8]| {
                IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(bytes).unwrap())).to_canonical()
            };
            let lo = endpoint(&record[..16]);
            let hi = endpoint(&record[16..]);
            if lo.is_ipv4() != hi.is_ipv4() || lo > hi {
                return Err(Error::new(format!("MRS: invalid IP range {i}: {lo}–{hi}")));
            }
            ranges.push((lo, hi));
        }
        ranges.sort_unstable();
        let mut merged = 0;
        for i in 0..ranges.len() {
            let (lo, hi) = ranges[i];
            if merged > 0 {
                let previous = &mut ranges[merged - 1];
                if previous.1.is_ipv4() == lo.is_ipv4()
                    && (lo <= previous.1 || adjacent(previous.1, lo))
                {
                    previous.1 = previous.1.max(hi);
                    continue;
                }
            }
            ranges[merged] = (lo, hi);
            merged += 1;
        }
        ranges.truncate(merged);
        ranges.shrink_to_fit();
        Ok(IpRanges(ranges))
    }
}

fn adjacent(hi: IpAddr, lo: IpAddr) -> bool {
    match (hi, lo) {
        (IpAddr::V4(hi), IpAddr::V4(lo)) => hi.to_bits().checked_add(1) == Some(lo.to_bits()),
        (IpAddr::V6(hi), IpAddr::V6(lo)) => hi.to_bits().checked_add(1) == Some(lo.to_bits()),
        _ => false,
    }
}

/// Sorted, disjoint closed intervals with mapped IPv4 addresses canonicalized.
#[derive(Debug)]
pub(crate) struct IpRanges(Vec<(IpAddr, IpAddr)>);

impl IpRanges {
    /// Returns the minimum and maximum address of each interval, both inclusive.
    pub fn ranges(&self) -> &[(IpAddr, IpAddr)] {
        &self.0
    }

    pub fn bytes(&self) -> usize {
        size_of_val(&*self.0)
    }

    /// Checks whether the address, interpreted in its canonical address family, is in the set.
    pub fn contains(&self, ip: IpAddr) -> bool {
        self.find(ip).is_some()
    }

    pub fn find(&self, ip: IpAddr) -> Option<(IpAddr, IpAddr)> {
        let ip = ip.to_canonical();
        let end = self.0.partition_point(|&(lo, _)| lo <= ip);
        let (lo, hi) = self.0[end.checked_sub(1)?];
        (lo.is_ipv4() == ip.is_ipv4() && ip <= hi).then_some((lo, hi))
    }
}

/// Distance from the end of the data and length.
type Part = (usize, usize);
struct Parts {
    ends: Part,
    layout: Part,
    labels: Part,
}

/// A domain set indexed by reversed UTF-8 keys: the file's own trie.
/// Edges are in the breadth-first order of their parents, and edge i leads
/// to node i + 1.
#[derive(Debug)]
pub(crate) struct Domains {
    data: Vec<u8>,
    /// Bitmap of the nodes where a key ends.
    ends: Range<usize>,
    /// For each node a zero for every child, then a one.
    layout: Range<usize>,
    labels: Range<usize>,
    suffixes: Vec<u8>,
    ones: Ones,
    sorted_labels: bool,
    exact_count: u64,
    suffix_count: u64,
}

fn valid_bitmap(bitmap: &[u8], bits: usize) -> bool {
    bitmap.len() == bits.div_ceil(64) * 8 && (bits..bitmap.len() * 8).all(|i| !bit(bitmap, i))
}

impl Domains {
    fn new(data: Vec<u8>, parts: Parts, room: &mut Room) -> Result<Self> {
        let range = |(from_end, len): Part| {
            let start = data.len() - from_end;
            start..start + len
        };
        let ranges = [parts.ends, parts.layout, parts.labels].map(range);
        let [ends, layout, labels] = ranges.clone().map(|range| &data[range]);
        let nodes = labels.len() + 1;
        let layout_bits = labels.len() + nodes;
        if !valid_bitmap(ends, nodes) || bit(ends, 0) {
            return Err(Error::new("MRS: invalid domain terminal bitmap"));
        }
        if !valid_bitmap(layout, layout_bits) {
            return Err(Error::new("MRS: invalid domain child bitmap"));
        }
        room.take(ends.len() * 2)?;
        let zeros = Zeros::new(layout);
        let mut children = 0;
        let mut suffixes = vec![0; ends.len()];
        let mut cursor = 0;
        let mut path = Vec::new();
        let mut key_budget = LIMIT;
        let mut exact_count = 0;
        let mut suffix_count = 0;
        let mut sorted_labels = true;
        for node in 0..nodes {
            if node > children {
                return Err(Error::new("MRS: disconnected domain trie"));
            }
            let start = children;
            while cursor < layout_bits && !bit(layout, cursor) {
                if children == labels.len() {
                    return Err(Error::new("MRS: domain child bitmap has too many edges"));
                }
                children += 1;
                cursor += 1;
            }
            if cursor == layout_bits {
                return Err(Error::new("MRS: missing domain child delimiter"));
            }
            cursor += 1;
            let siblings = &labels[start..children];
            if !siblings.is_sorted_by(|a, b| a < b) {
                sorted_labels = false;
                let mut seen = [false; 256];
                for &label in siblings {
                    if std::mem::replace(&mut seen[usize::from(label)], true) {
                        return Err(Error::new("MRS: duplicate domain sibling labels"));
                    }
                }
            }
            if bit(ends, node) {
                path.clear();
                let mut ancestor = node;
                while ancestor > 0 {
                    key_budget = key_budget
                        .checked_sub(1)
                        .ok_or_else(|| Error::new("MRS: domain terminal paths exceed 32 MiB"))?;
                    let label = labels[ancestor - 1];
                    path.push(label);
                    ancestor = zeros.position(layout, ancestor - 1) - (ancestor - 1);
                    if label == b'+' {
                        suffixes[byte(ancestor)] |= 1 << (ancestor % 8);
                    }
                }
                path.reverse();
                std::str::from_utf8(&path).map_err(|_| {
                    Error::new(format!("MRS: invalid UTF-8 in domain terminal {node}"))
                })?;
                if path.contains(&b'+') {
                    suffix_count += 1;
                } else if !path.contains(&b'*') {
                    exact_count += 1;
                }
            }
        }
        if cursor != layout_bits || children != labels.len() {
            return Err(Error::new("MRS: unused domain edges or child bits"));
        }
        let ones = Ones::new(layout);
        let [ends, layout, labels] = ranges;
        Ok(Self {
            data,
            ends,
            layout,
            labels,
            suffixes,
            ones,
            sorted_labels,
            exact_count,
            suffix_count,
        })
    }

    pub fn bytes(&self) -> usize {
        self.data.capacity() + self.suffixes.len() + self.ones.bytes()
    }

    fn labels(&self) -> &[u8] {
        &self.data[self.labels.clone()]
    }

    fn is_end(&self, node: usize) -> bool {
        bit(&self.data[self.ends.clone()], node)
    }

    /// The first edge of a node: its children follow the one that ends the
    /// node before it, and the ones before them are the nodes before it.
    fn start(&self, node: usize) -> usize {
        match node.checked_sub(1) {
            Some(before) => self.ones.position(&self.data[self.layout.clone()], before) + 1 - node,
            None => 0,
        }
    }

    /// The edges of a node.
    fn children(&self, node: usize) -> Range<usize> {
        let start = self.start(node);
        let end = next_one(&self.data[self.layout.clone()], start + node) - node;
        start..end
    }

    /// Where the one of these edges with `label` leads.
    fn child(&self, edges: &Range<usize>, label: u8) -> Option<usize> {
        let siblings = &self.labels()[edges.clone()];
        let edge = if self.sorted_labels {
            siblings.binary_search(&label).ok()
        } else {
            siblings.iter().position(|&b| b == label)
        };
        edge.map(|i| edges.start + i + 1)
    }

    /// The node an edge comes from.
    fn parent(&self, edge: usize) -> usize {
        let (mut low, mut high) = (0, edge + 1);
        while high - low > 1 {
            let middle = low.midpoint(high);
            if self.start(middle) <= edge {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    }

    /// Matches a domain name by Unicode simple lowercase, without IDNA or trailing-dot removal.
    pub fn contains(&self, name: &str) -> bool {
        self.visit_matches(name, false, |_, _| true)
    }

    /// Whether the set matches this zone or a name under it.
    pub fn overlaps(&self, zone: &str) -> bool {
        self.visit_matches(zone, true, |_, _| true)
    }

    pub fn counts(&self) -> (u64, u64) {
        (self.exact_count, self.suffix_count)
    }

    pub fn lookup(&self, name: &str, out: &mut Vec<(&'static str, String)>) {
        self.visit_matches(name, false, |mut node, suffix| {
            let mut path = Vec::new();
            while node != 0 {
                let edge = node - 1;
                path.push(self.labels()[edge]);
                node = self.parent(edge);
            }
            path.reverse();
            let mut value: String = std::str::from_utf8(&path).unwrap().chars().rev().collect();
            let field = if suffix {
                // A reversed ".+" suffix corresponds to a strict subdomain.
                if value.starts_with("+.") {
                    value.remove(0);
                }
                "domain_suffix"
            } else if path.contains(&b'*') {
                "domain_wildcard"
            } else {
                "domain"
            };
            out.push((field, value));
            false
        });
    }

    // A visitor returns true to stop the search on the first hit.
    fn visit_matches(
        &self,
        name: &str,
        descendants: bool,
        mut visit: impl FnMut(usize, bool) -> bool,
    ) -> bool {
        if name.split('.').any(str::is_empty) || name.contains(['*', '+']) {
            return false;
        }
        // The only unconditional expanding lowercase mapping is U+0130, whose
        // simple lowercase mapping is the first scalar of the expansion.
        let mut ascii = [0; 253];
        let unicode;
        let reversed = if name.is_ascii() && name.len() <= ascii.len() {
            for (out, byte) in ascii.iter_mut().zip(name.bytes().rev()) {
                *out = byte.to_ascii_lowercase();
            }
            &ascii[..name.len()]
        } else {
            unicode = name
                .chars()
                .rev()
                .filter_map(|c| c.to_lowercase().next())
                .collect::<String>();
            unicode.as_bytes()
        };
        let mut pending = Vec::new();
        let mut branch = Some((0, reversed));
        while let Some((mut node, mut tail)) = branch.take().or_else(|| pending.pop()) {
            while let Some((&label, rest)) = tail.split_first() {
                let edges = self.children(node);
                // In current files '+' follows a dot. An older writer could
                // also place it within a label, where it still consumes the rest.
                if bit(&self.suffixes, node) && visit(self.child(&edges, b'+').unwrap(), true) {
                    return true;
                }
                if let Some(wildcard) = self.child(&edges, b'*') {
                    match tail.iter().position(|&b| b == b'.') {
                        Some(dot) if dot != 0 => {
                            if let Some(child) = self.child(&self.children(wildcard), b'.') {
                                pending.push((child, &tail[dot + 1..]));
                            }
                        }
                        None if descendants
                            && self.child(&self.children(wildcard), b'.').is_some() =>
                        {
                            return true;
                        }
                        None if self.is_end(wildcard) && visit(wildcard, false) => return true,
                        _ => {}
                    }
                }
                let Some(child) = self.child(&edges, label) else {
                    break;
                };
                node = child;
                tail = rest;
            }
            if tail.is_empty()
                && ((self.is_end(node) && visit(node, false))
                    || (descendants && self.child(&self.children(node), b'.').is_some()))
            {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests;
