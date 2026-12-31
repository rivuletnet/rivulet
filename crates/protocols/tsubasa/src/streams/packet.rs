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
    pub complete: Vec<u64>,
}
pub(super) struct Packet<'a> {
    pub ack: Option<Ack>,
    pub number: u64,
    pub floor: u64,
    pub events: Vec<Event<'a>>,
    pub member: Option<(u64, usize)>,
    pub numbered: &'a [u8],
    pub repair: Option<Repair<'a>>,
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
    let mut complete = Vec::with_capacity(entries as usize);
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
        // Every local stripe has exactly one original.
        if state == 0 || state == 2 {
            complete.push(first)
        }
    }
    c.0.is_empty().then_some(Ack {
        last,
        next,
        settled: if count & 1 == 0 {
            settled
        } else {
            settled.min(first.saturating_add(1))
        },
        complete,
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
        events: Vec::new(),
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
                p.events.push(Event::Data(id, offset, data, fin));
            }
            3 => p.events.push(Event::Credit(c.number()?, c.number()?)),
            4 => {
                p.events.push(Event::Reset(c.number()?));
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
            14 => p.events.push(Event::Initial(c.number()?, c.number()?)),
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
    pub fn mark(&mut self, n: u64, floor: u64) -> bool {
        if floor > self.floor {
            self.floor = floor;
            self.next = self.next.max(floor);
            self.gaps.retain(|x| *x >= floor);
        }
        if n < self.next || n - self.next > 65536 || !self.gaps.insert(n) {
            return false;
        }
        self.last = self.last.max(n);
        while self.gaps.remove(&self.next) {
            self.next += 1
        }
        true
    }
    pub fn ack(&self, stripes: &super::stripes::Stripes) -> Vec<u8> {
        let mut out = vec![13];
        put(&mut out, self.last);
        put(&mut out, 0);
        put(&mut out, self.last + 1 - self.next);
        stripes.report(self.next, self.last, &mut out);
        let mut packet = vec![0];
        put(&mut packet, out.len() as u64);
        packet.extend(out);
        packet
    }
}
