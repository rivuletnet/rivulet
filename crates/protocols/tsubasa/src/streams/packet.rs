//! Reliable stream packets. Validate both sections before applying either.
use std::collections::BTreeSet;

pub(super) fn put(out: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        out.push(value as u8 | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(value)
    }
    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn number(&mut self) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            if shift == 63 && b > 1 {
                return None;
            }
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Some(n);
            }
        }
        None
    }
    fn blob(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.number()?).ok()?;
        self.take(len)
    }
}

pub(super) enum Event<'a> {
    Data(u64, u64, &'a [u8], bool),
    Credit(u64, u64),
    Reset(u64),
    Initial(u64, u64),
}
pub(super) struct Ack {
    pub last: u64,
    pub next: u64,
    pub settled: u64,
    pub stripes: Vec<(u64, u16)>,
    pub truncated: bool,
}
pub(super) struct Packet<'a> {
    pub ack: Option<Ack>,
    pub gone: bool,
    pub priority: bool,
    pub number: u64,
    pub floor: u64,
    first: Option<Event<'a>>,
    rest: Vec<Event<'a>>,
    pub member: Option<(u64, usize)>,
    pub numbered: &'a [u8],
    pub repair: Option<Repair<'a>>,
}
impl<'a> Packet<'a> {
    // Most numbered packets carry just one data event.
    fn push(&mut self, event: Event<'a>) {
        if self.first.is_none() {
            self.first = Some(event);
        } else {
            self.rest.push(event);
        }
    }

    pub fn events(self) -> impl Iterator<Item = Event<'a>> {
        self.first.into_iter().chain(self.rest)
    }
}

pub(super) struct Repair<'a> {
    pub first: u64,
    pub whole: bool,
    pub priority: bool,
    pub span: u64,
    pub count: usize,
    pub seed: u32,
    pub data: &'a [u8],
}
const MAX: u64 = (1 << 62) - 1;

fn tally(c: &mut Cursor<'_>) -> Option<Ack> {
    let last = c.number()?;
    if last > MAX {
        return None;
    }
    let settled = (last + 1).checked_sub(c.number()?)?;
    let next = (last + 1).checked_sub(c.number()?)?;
    let count = c.number()?;
    let entries = count >> 1;
    // Even a completed stripe needs a delta and a state. Bound the
    // allocation before trusting the advertised count (capability bit 7).
    if entries > 1024 || entries > (c.0.len() / 2) as u64 {
        return None;
    }
    let mut stripes = Vec::with_capacity(entries as usize);
    let mut first = 0u64;
    for i in 0..entries {
        let delta = c.number()?;
        first = if i == 0 {
            last.checked_sub(delta)?
        } else {
            first.checked_add(delta)?
        };
        if first > last {
            return None;
        }
        if first == 0 || (i > 0 && delta == 0) {
            return None;
        }
        let state = c.number()?;
        if state > 257 {
            return None;
        }
        if state != 0 && c.number()? > 1024 {
            return None;
        }
        // Zero means complete, otherwise the state is one plus the
        // number of original members. It is not a receipt bitmap.
        stripes.push((first, state as u16));
    }
    Some(Ack {
        last,
        next,
        truncated: count & 1 != 0,
        settled: if count & 1 == 0 {
            settled
        } else {
            // The cumulative ACK identifies the first missing packet even
            // when the stripe list ends earlier. Never infer later gaps
            // from truncation, or cross the peer's reordering boundary.
            settled.min(first.max(next) + 1)
        },
        stripes,
    })
}

fn reports(bytes: &[u8], short: bool, priority: bool) -> Option<(Option<Ack>, bool)> {
    let mut c = Cursor(bytes);
    let mut ack = None;
    let mut gone = false;
    if bytes.is_empty() {
        return None;
    }
    while !c.0.is_empty() {
        match c.byte()? {
            13 if ack.is_none() => ack = Some(tally(&mut c)?),
            15 => gone = true,
            0x12 if priority && c.number()? <= 1000 => (),
            0x13 if short => {
                // We use the conservative global settlement boundary. A
                // per-path boundary cannot establish a gap on other paths.
                let last = ack.as_ref()?.last;
                let count = c.number()?;
                if count > 16 {
                    return None;
                }
                for _ in 0..count {
                    if c.byte()? >= 16 || c.number()? > last + 1 {
                        return None;
                    }
                }
            }
            0x15 if short => (), // COPY shares the original packet number.
            _ => return None,
        }
    }
    Some((ack, gone))
}

fn repair<'a>(c: &mut Cursor<'a>, n: u64, kind: u8) -> Option<Repair<'a>> {
    let (first, span, count, seed, data, whole, priority) = if kind >= 0x1c {
        let &[a, b, d, e, f, k, h, l] = c.take(8)?.first_chunk()?;
        let back = u32::from_be_bytes([0, a, b, d]);
        let first = n.checked_sub(u64::from(back))?;
        let span = u64::from(u16::from_be_bytes([e, f]));
        let seed = crate::coding::repair_seed(0, u16::from_be_bytes([h, l]));
        (
            first,
            span,
            u64::from(k) + 1,
            seed,
            c.take(c.0.len())?,
            kind & 1 != 0,
            kind & 2 != 0,
        )
    } else {
        let first = c.number()?;
        let span = c.number()?;
        let k = c.number()?;
        let seed = u32::from_be_bytes(c.take(4)?.try_into().ok()?);
        let priority = kind == 0x11;
        let whole = kind == 0x14 || (priority && k & 1 != 0);
        (
            first,
            span,
            if priority { k >> 1 } else { k },
            seed,
            c.blob()?,
            whole,
            priority,
        )
    };
    if first == 0
        || first >= n
        || span >= 1024
        || first + span >= n
        || !(1..=256).contains(&count)
        || count > span + 1
        || data.is_empty()
    {
        return None;
    }
    Some(Repair {
        first,
        span,
        count: count as usize,
        seed,
        data,
        whole,
        priority,
    })
}

pub(super) fn parse(bytes: &[u8]) -> Option<Packet<'_>> {
    decode(bytes, true, true)
}

pub(super) fn decode(bytes: &[u8], short: bool, priority: bool) -> Option<Packet<'_>> {
    let mut c = Cursor(bytes);
    let (ack, gone) = if c.0.first() == Some(&0) {
        c.byte()?;
        reports(c.blob()?, short, priority)?
    } else {
        (None, false)
    };
    let mut p = Packet {
        ack,
        gone,
        priority: false,
        number: 0,
        floor: 0,
        first: None,
        rest: Vec::new(),
        member: None,
        repair: None,
        numbered: c.0,
    };
    if c.0.is_empty() {
        return (p.ack.is_some() || p.gone).then_some(p);
    }
    let n = c.number()?;
    let d = c.number()?;
    if n > MAX || d >= n {
        return None;
    }
    p.number = n;
    p.floor = n - d;
    while !c.0.is_empty() {
        match c.byte()? {
            1 => {
                let fin = c.byte()? & 1 != 0;
                let id = c.number()?;
                let offset = c.number()?;
                let data = c.blob()?;
                offset.checked_add(data.len() as u64)?;
                p.push(Event::Data(id, offset, data, fin));
            }
            3 => p.push(Event::Credit(c.number()?, c.number()?)),
            4 => {
                p.push(Event::Reset(c.number()?));
                c.byte()?;
            }
            6 => (),
            kind @ (7 | 0x11 | 0x14 | 0x1c..=0x1f)
                if p.repair.is_none() && (kind == 7 || short || (priority && kind == 0x11)) =>
            {
                p.repair = Some(repair(&mut c, n, kind)?);
            }
            kind @ 0x18..=0x1b if short && p.member.is_none() => {
                let id = c.number()?;
                let offset = c.number()?;
                let (data, &[index, hi, lo]) = c.0.split_last_chunk::<3>()?;
                let back = u64::from(u16::from_be_bytes([hi, lo]));
                if back > d || back >= 1024 || u64::from(index) > back {
                    return None;
                }
                offset.checked_add(data.len() as u64)?;
                p.push(Event::Data(id, offset, data, kind & 1 != 0));
                p.member = Some((n - back, usize::from(index)));
                p.priority = kind & 2 != 0;
                c.0 = &[];
            }
            9 => {
                c.number()?;
                c.number()?;
                c.number()?;
            }
            kind @ (11 | 0x10) if p.member.is_none() && (kind == 11 || priority) => {
                p.priority = kind == 0x10;
                let index = c.number()?;
                let back = c.number()?;
                if !c.0.is_empty() || index >= 256 || back > 1023 || back > d || index > back {
                    return None;
                }
                p.member = Some((n - back, index as usize));
            }
            14 => p.push(Event::Initial(c.number()?, c.number()?)),
            _ => return None,
        }
    }
    Some(p)
}

pub(super) struct Received {
    pub floor: u64,
    pub next: u64,
    pub last: u64,
    gaps: BTreeSet<u64>,
}
impl Default for Received {
    fn default() -> Self {
        Self {
            floor: 1,
            next: 1,
            last: 0,
            gaps: BTreeSet::new(),
        }
    }
}
impl Received {
    fn advance(&mut self, next: u64) {
        self.next = next;
        while let Some(&n) = self.gaps.first()
            && n <= self.next
        {
            self.gaps.pop_first();
            if n == self.next {
                self.next += 1;
            }
        }
    }

    pub fn mark(&mut self, n: u64, floor: u64) -> bool {
        self.floor = self.floor.max(floor);
        // A floor advance can close a gap even on a duplicate packet.
        if floor > self.next {
            self.advance(floor);
        }
        if n < self.next || n - self.next > 65536 {
            return false;
        }
        self.last = self.last.max(n);
        if n > self.next {
            return self.gaps.insert(n);
        }
        self.advance(n + 1);
        true
    }
    pub fn ack(&self, stripes: &super::stripes::Stripes, token: [u8; 4]) -> Vec<u8> {
        // Leave room for the ACK prefix and even a full path report (41
        // bytes including the trailer) without sizing every ACK for 32 stripes.
        let mut out = Vec::with_capacity(64 + stripes.report_hint());
        out.extend([15, 0, 0]);
        out.extend(token);
        out.extend([0, 0, 13]);
        put(&mut out, self.last);
        put(&mut out, 0);
        put(&mut out, self.last + 1 - self.next);
        stripes.report(self.next, self.last, &mut out);
        let len = out.len() - 9;
        out[8] = len as u8;
        // At most 32 entries, so the length always fits in two varint bytes.
        if len >= 128 {
            out[8] |= 128;
            out.insert(9, (len >> 7) as u8);
        }
        let size = (out.len() - 7) as u16;
        out[1..3].copy_from_slice(&size.to_be_bytes());
        out
    }
}

// Shrink an outgoing, single-DATA packet in place. The payload stays at its
// original address. A retry starts from the retained canonical long encoding.
pub(super) fn compact(bytes: &mut [u8]) -> Option<usize> {
    let mut c = Cursor(bytes);
    if c.number()? == 0 {
        return None;
    }
    c.number()?;
    let kind = bytes.len() - c.0.len();
    if c.byte()? != 1 {
        return None;
    }
    let fin = c.byte()?;
    c.number()?;
    c.number()?;
    let length = bytes.len() - c.0.len();
    let size = usize::try_from(c.number()?).ok()?;
    let payload = bytes.len() - c.0.len();
    c.take(size)?;
    let &[11, index, distance] = c.0 else {
        return None;
    };
    if distance >= 128 || index >= 128 {
        return None;
    }
    let skip = 1 + payload - length;
    bytes.copy_within(kind + 2..length, kind + skip + 1);
    bytes.copy_within(..kind, skip);
    bytes[kind + skip] = 0x18 | (fin & 1);
    bytes[payload + size..].copy_from_slice(&[index, 0, distance]);
    Some(skip)
}
