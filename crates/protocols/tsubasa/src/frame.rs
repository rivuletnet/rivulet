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

pub(crate) struct Frames {
    sequence: u32,
    limit: usize,
    fec: Option<fec::Fec>,
    packets: reassembly::Packets,
}

impl Frames {
    pub(crate) fn new(fec: bool) -> Self {
        Self {
            sequence: 0,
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

    pub(crate) fn receive(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let recovered = match frame.first() {
            Some(&FECDATA) if frame.len() >= SOURCE_HEADER => {
                let Some(source) = Source::parse(&frame[SOURCE_HEADER..]) else {
                    return out;
                };
                // Deliver the original immediately, even without a local decoder.
                out.extend(self.packets.accept(&source));
                let Some(fec) = &mut self.fec else {
                    return out;
                };
                fec.source(word(frame, 1), short(frame, 5), source.raw)
            }
            Some(&FECREPAIR) if frame.len() >= REPAIR_HEADER => {
                let Some(fec) = &mut self.fec else {
                    return out;
                };
                fec.repair(frame)
            }
            _ => {
                if let Some(source) = Source::parse(frame) {
                    out.extend(self.packets.accept(&source));
                }
                return out;
            }
        };
        for bytes in recovered {
            if let Some(source) = Source::parse(&bytes) {
                out.extend(self.packets.accept(&source));
            }
        }
        out
    }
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
