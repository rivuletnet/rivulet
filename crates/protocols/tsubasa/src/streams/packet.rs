//! Long-form stream packets. Validate both sections before applying either.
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
    pub span: u64,
    pub count: usize,
    pub seed: u32,
    pub data: &'a [u8],
}
const MAX: u64 = (1 << 62) - 1;

fn report(bytes: &[u8]) -> Option<Ack> {
    let mut c = Cursor(bytes);
    if c.byte()? != 13 {
        return None;
    }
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
    c.0.is_empty().then_some(Ack {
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

pub(super) fn parse(bytes: &[u8]) -> Option<Packet<'_>> {
    let mut c = Cursor(bytes);
    let ack = if c.0.first() == Some(&0) {
        c.byte()?;
        Some(report(c.blob()?)?)
    } else {
        None
    };
    let mut p = Packet {
        ack,
        number: 0,
        floor: 0,
        first: None,
        rest: Vec::new(),
        member: None,
        repair: None,
        numbered: c.0,
    };
    if c.0.is_empty() {
        return p.ack.is_some().then_some(p);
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
            7 if p.repair.is_none() => {
                let first = c.number()?;
                let span = c.number()?;
                let count = c.number()?;
                if first == 0
                    || first >= n
                    || span >= 1024
                    || !(1..=256).contains(&count)
                    || count > span + 1
                {
                    return None;
                }
                let seed = u32::from_be_bytes(c.take(4)?.try_into().ok()?);
                p.repair = Some(Repair {
                    first,
                    span,
                    count: count as usize,
                    seed,
                    data: c.blob()?,
                });
            }
            9 => {
                c.number()?;
                c.number()?;
                c.number()?;
            }
            11 if p.member.is_none() => {
                let index = c.number()?;
                let back = c.number()?;
                if index >= 256 || back > 1023 || back > d || index > back {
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
