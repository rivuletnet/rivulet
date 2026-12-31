use super::{Fragment, Source};

// Track completed datagrams independently of the packet counter: a repair
// can deliver the same seq as a late original under a different counter.
const BLOCKS: usize = 128;
const PARTIALS: usize = 256;

#[derive(Default)]
pub(super) struct Packets {
    newest_block: u32,
    delivered: Vec<u64>,
    partials: Vec<Option<Partial>>,
}

impl Packets {
    pub(super) fn accept(&mut self, source: &Source<'_>) -> Option<Vec<u8>> {
        let seq = source.seq;
        let block = seq & !63;
        if self.delivered.is_empty() {
            self.newest_block = block;
            self.delivered.resize(BLOCKS, 0);
        }
        let delta = (block.wrapping_sub(self.newest_block) as i32) / 64;
        if delta > 0 {
            let advance = (delta as usize).min(BLOCKS);
            self.delivered.rotate_right(advance);
            self.delivered[..advance].fill(0);
            // A slot can go unused for an entire sequence-number cycle.
            // Sweep once per window so stale fragments cannot survive reuse.
            let window = (BLOCKS * 64) as u32;
            if block / window != self.newest_block / window {
                for slot in &mut self.partials {
                    if let Some(old) = slot
                        && block.wrapping_sub(old.seq & !63) >= window
                    {
                        *slot = None;
                    }
                }
            }
            self.newest_block = block;
        }
        let bits = self.delivered.get_mut((-delta).max(0) as usize)?;
        let mask = 1 << (seq % 64);
        if *bits & mask != 0 {
            return None;
        }

        let packet = if let Some(part) = &source.fragment {
            // A fixed number of slots bounds storage even if every packet
            // arrives with just its last byte. Never mix reused message IDs.
            self.partials.resize_with(PARTIALS, || None);
            let slot = &mut self.partials[seq as usize % PARTIALS];
            if let Some(old) = slot
                && old.seq != seq
            {
                if (seq.wrapping_sub(old.seq) as i32) < 0 {
                    return None;
                }
                *slot = None;
            }
            let pending = slot.get_or_insert_with(|| Partial::new(seq, part));
            if !pending.insert(part, source.data) {
                return None;
            }
            slot.take()?.bytes
        } else {
            source.data.to_vec()
        };
        *bits |= mask;
        Some(packet)
    }
}

struct Partial {
    seq: u32,
    message: usize,
    bytes: Vec<u8>,
    present: Vec<bool>,
    remaining: usize,
}

impl Partial {
    fn new(seq: u32, part: &Fragment) -> Self {
        Self {
            seq,
            message: part.message,
            bytes: vec![0; part.total],
            present: vec![false; part.total],
            remaining: part.total,
        }
    }

    fn insert(&mut self, part: &Fragment, data: &[u8]) -> bool {
        if self.message != part.message || self.bytes.len() != part.total {
            return false;
        }
        let range = part.offset..part.offset + data.len();
        if range
            .clone()
            .zip(data)
            .any(|(i, &b)| self.present[i] && self.bytes[i] != b)
        {
            return false;
        }
        for (i, &byte) in range.zip(data) {
            if !self.present[i] {
                self.bytes[i] = byte;
                self.present[i] = true;
                self.remaining -= 1;
            }
        }
        self.remaining == 0
    }
}
