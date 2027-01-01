//! Tsubasa v2 packet frames (§5.1, §5.5). The caller handles fields and report bits.

mod fec;
mod reassembly;
#[cfg(test)]
mod tests;

// Inner IP MTU matches the server's default TUN. Larger packets are
// fragmented at the protocol layer to stay inside the wire budget.
pub(super) const MTU: usize = 1380;
const MAX_FRAME: usize = 1200;
const DATA: u8 = 1;
const FRAG: u8 = 2;
const FECDATA: u8 = 7;
const FECREPAIR: u8 = 8;

const DATA_HEADER: usize = 7;
const FRAG_HEADER: usize = 13;
const SOURCE_HEADER: usize = 7;
const REPAIR_HEADER: usize = 13;

/// Keep a full TCP segment in one data frame, even with repair enabled.
pub(super) const TCP_MTU: usize = MAX_FRAME - REPAIR_HEADER - 2 - DATA_HEADER;

pub(crate) struct Frames {
    sequence: u32,
    pub(super) compact: bool,
    received: u32,
    generation: u32,
    limit: usize,
    fec: Option<fec::Fec>,
    packets: reassembly::Packets,
}

impl Frames {
    pub(crate) fn new(fec: bool) -> Self {
        Self {
            sequence: 0,
            compact: false,
            received: 0,
            generation: 0,
            limit: MAX_FRAME,
            fec: fec.then(fec::Fec::default),
            packets: reassembly::Packets::default(),
        }
    }

    /// Smoothed loss reported by the peer for our outgoing traffic.
    /// Pass None when feedback is unavailable or stale.
    pub(crate) fn set_loss(&mut self, loss_per_mille: Option<u16>) {
        if let Some(fec) = &mut self.fec {
            fec.set_loss(loss_per_mille);
        }
    }

    pub(super) fn set_limit(&mut self, limit: usize) {
        let limit = limit.min(MAX_FRAME);
        if limit < self.limit
            && let Some(fec) = &mut self.fec
        {
            fec.retire_oversized(limit);
        }
        self.limit = limit;
    }

    pub(crate) fn send(&mut self, packet: &[u8]) -> Vec<Vec<u8>> {
        if packet.is_empty() || packet.len() > MTU {
            return Vec::new();
        }
        let seq = self.sequence;
        self.sequence = seq.wrapping_add(1);
        // The repair must fit even with the two-byte symbol length.
        let limit = if self.fec.is_some() {
            self.limit - REPAIR_HEADER - 2
        } else {
            self.limit
        };
        let mut out = Vec::new();
        let mut emit = |frame| match &mut self.fec {
            Some(fec) => fec.send(frame, &mut out),
            None => out.push(frame),
        };
        let total = (packet.len() as u16).to_be_bytes();
        if packet.len() <= limit - DATA_HEADER {
            let mut frame = Vec::with_capacity(DATA_HEADER + packet.len());
            frame.push(DATA);
            frame.extend(total);
            frame.extend(seq.to_be_bytes());
            frame.extend_from_slice(packet);
            emit(frame);
        } else {
            let size = limit - FRAG_HEADER;
            for (i, part) in packet.chunks(size).enumerate() {
                let mut frame = Vec::with_capacity(FRAG_HEADER + part.len());
                frame.push(FRAG);
                frame.extend((seq as u16).to_be_bytes());
                frame.extend(seq.to_be_bytes());
                frame.extend(((i * size) as u16).to_be_bytes());
                frame.extend(total);
                frame.extend((part.len() as u16).to_be_bytes());
                frame.extend_from_slice(part);
                emit(frame);
            }
        }
        out
    }

    pub(crate) fn pending(&self) -> bool {
        self.fec.as_ref().is_some_and(fec::Fec::pending)
    }

    pub(crate) fn flush(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if let Some(fec) = &mut self.fec {
            fec.flush(&mut out);
        }
        out
    }

    fn source<'a>(&mut self, bytes: &'a [u8]) -> Option<Source<'a>> {
        let source = if self.compact && bytes.first() == Some(&0x14) {
            let (&[_, a, b, c], data) = bytes.split_first_chunk::<4>()?;
            if !(1..=MTU).contains(&data.len()) {
                return None;
            }
            let seq = extend(self.received, u32::from_be_bytes([0, a, b, c]), 24);
            Source {
                raw: bytes,
                seq,
                data,
                fragment: None,
            }
        } else {
            Source::parse(bytes)?
        };
        if source.seq.wrapping_sub(self.received) as i32 > 0 {
            self.received = source.seq;
        }
        Some(source)
    }

    fn generation(&mut self, frame: &[u8], compact: bool) -> u32 {
        let id = if compact {
            extend(self.generation, short(frame, 1) as u32, 16)
        } else {
            word(frame, 1)
        };
        if id.wrapping_sub(self.generation) as i32 > 0 {
            self.generation = id;
        }
        id
    }

    pub(crate) fn receive(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let recovered = match frame.first().copied() {
            Some(kind @ (FECDATA | 0x15))
                if (kind == FECDATA && frame.len() >= SOURCE_HEADER)
                    || (kind == 0x15 && self.compact && frame.len() >= 4) =>
            {
                let compact = kind == 0x15;
                let (index, h) = if compact {
                    (usize::from(frame[3]), 4)
                } else {
                    (short(frame, 5), SOURCE_HEADER)
                };
                let Some(source) = self.source(&frame[h..]) else {
                    return out;
                };
                out.extend(self.packets.accept(&source));
                let generation = self.generation(frame, compact);
                let Some(fec) = &mut self.fec else {
                    return out;
                };
                fec.source(generation, index, source.raw)
            }
            Some(FECREPAIR) if frame.len() >= REPAIR_HEADER => {
                self.generation(frame, false);
                let Some(fec) = &mut self.fec else {
                    return out;
                };
                fec.repair(frame)
            }
            Some(0x16) if self.compact && frame.len() >= 5 => {
                let id = self.generation(frame, true);
                let Some(fec) = &mut self.fec else {
                    return out;
                };
                let seed = crate::coding::repair_seed(id, u16::from(frame[4]));
                fec.decode(id, usize::from(frame[3]) + 1, seed, &frame[5..])
            }
            _ => {
                if let Some(source) = self.source(frame) {
                    out.extend(self.packets.accept(&source));
                }
                return out;
            }
        };
        for bytes in recovered {
            if let Some(source) = self.source(&bytes) {
                out.extend(self.packets.accept(&source));
            }
        }
        out
    }
}

fn extend(high: u32, value: u32, bits: u32) -> u32 {
    let shift = 32 - bits;
    let delta = ((value.wrapping_sub(high) << shift) as i32) >> shift;
    high.wrapping_add_signed(delta)
}

// Only read fields after checking the corresponding fixed header.
fn short(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

struct Fragment {
    message: usize,
    offset: usize,
    total: usize,
}

struct Source<'a> {
    raw: &'a [u8],
    seq: u32,
    data: &'a [u8],
    fragment: Option<Fragment>,
}

impl<'a> Source<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        let (header, len, fragment) = match *bytes.first()? {
            DATA if bytes.len() >= DATA_HEADER => (DATA_HEADER, short(bytes, 1), None),
            FRAG if bytes.len() >= FRAG_HEADER => {
                let part = Fragment {
                    message: short(bytes, 1),
                    offset: short(bytes, 7),
                    total: short(bytes, 9),
                };
                let len = short(bytes, 11);
                if part.total > MTU || part.offset + len > part.total {
                    return None;
                }
                (FRAG_HEADER, len, Some(part))
            }
            _ => return None,
        };
        if !(1..=MTU).contains(&len) {
            return None;
        }
        // In FECDATA the remaining padding belongs to the outer frame.
        let raw = bytes.get(..header + len)?;
        Some(Self {
            raw,
            seq: word(raw, 3),
            data: &raw[header..],
            fragment,
        })
    }
}
