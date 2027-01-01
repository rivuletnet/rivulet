use crate::coding::{Generation, add, coefficients};
use std::collections::VecDeque;

use super::{FECDATA, FECREPAIR, FRAG_HEADER, MTU, REPAIR_HEADER, SOURCE_HEADER, short, word};

const MAX_SOURCES: usize = 256;
const GENERATIONS: usize = 64;
const MAX_SYMBOL: usize = 2 + FRAG_HEADER + MTU;

#[derive(Clone, Copy, Default)]
enum Protection {
    Light,
    #[default]
    Normal,
    Strong,
}

impl Protection {
    fn update(self, loss_per_mille: Option<u16>) -> Self {
        // Separate entry and exit thresholds so small changes in the
        // peer's estimate don't alternate the repair rate every group.
        match (self, loss_per_mille) {
            (_, Some(..=5)) | (Self::Light, Some(..15)) => Self::Light,
            (_, Some(80..)) | (Self::Strong, Some(51..)) => Self::Strong,
            _ => Self::Normal,
        }
    }

    fn group_size(self) -> usize {
        // Close sooner on lossy paths instead of adding a third repair.
        match self {
            Self::Strong => 6,
            Self::Light | Self::Normal => 8,
        }
    }

    fn repairs(self, sources: usize) -> u32 {
        match self {
            Self::Light => 1,
            Self::Normal | Self::Strong => sources.div_ceil(4) as u32,
        }
    }
}

#[derive(Default)]
pub(super) struct Fec {
    generation: u32,
    sources: Vec<Vec<u8>>,
    active: Protection,
    next: Protection,
    incoming: VecDeque<(u32, Generation)>,
}

impl Fec {
    pub(super) fn set_loss(&mut self, loss_per_mille: Option<u16>) {
        self.next = self.next.update(loss_per_mille);
    }

    pub(super) fn send(&mut self, source: Vec<u8>, out: &mut Vec<Vec<u8>>) {
        // A fragmented packet can end one generation and start the next.
        if self.sources.is_empty() {
            self.active = self.next;
        }
        let mut wrapped = Vec::with_capacity(SOURCE_HEADER + source.len());
        wrapped.push(FECDATA);
        wrapped.extend(self.generation.to_be_bytes());
        wrapped.extend((self.sources.len() as u16).to_be_bytes());
        wrapped.extend_from_slice(&source);
        out.push(wrapped);
        self.sources.push(source);
        if self.sources.len() == self.active.group_size() {
            self.flush(out);
        }
    }

    // These originals have already gone out. A repair for the old width
    // cannot fit, and the next generation must never reuse its identifier.
    pub(super) fn retire_oversized(&mut self, limit: usize) {
        if self
            .sources
            .iter()
            .any(|s| s.len() + 2 + REPAIR_HEADER > limit)
        {
            self.sources.clear();
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.sources.is_empty()
    }

    pub(super) fn flush(&mut self, out: &mut Vec<Vec<u8>>) {
        let Some(longest) = self.sources.iter().map(Vec::len).max() else {
            return;
        };
        let width = longest + 2;
        let k = self.sources.len();
        // For k <= 8 the two rows for seeds 0 and 1 are independent
        // on every pair of missing columns. Seeds are local to a generation.
        for seed in 0..self.active.repairs(k) {
            let mut repair = Vec::with_capacity(REPAIR_HEADER + width);
            repair.push(FECREPAIR);
            repair.extend(self.generation.to_be_bytes());
            repair.extend((k as u16).to_be_bytes());
            repair.extend((width as u16).to_be_bytes());
            repair.extend(seed.to_be_bytes());
            repair.resize(REPAIR_HEADER + width, 0);
            let (length, bytes) = repair[REPAIR_HEADER..].split_at_mut(2);
            for (source, c) in self.sources.iter().zip(coefficients(seed)) {
                add(length, &(source.len() as u16).to_be_bytes(), c);
                add(bytes, source, c);
            }
            out.push(repair);
        }
        self.generation = self.generation.wrapping_add(1);
        self.sources.clear();
    }

    fn incoming(&mut self, id: u32) -> &mut Generation {
        if let Some(i) = self.incoming.iter().rposition(|(n, _)| *n == id) {
            return &mut self.incoming[i].1;
        }
        if self.incoming.len() == GENERATIONS {
            self.incoming.pop_front();
        }
        self.incoming.push_back((id, Generation::default()));
        &mut self.incoming.back_mut().unwrap().1
    }

    pub(super) fn source(&mut self, id: u32, index: usize, frame: &[u8]) -> Vec<Vec<u8>> {
        if index >= MAX_SOURCES {
            return Vec::new();
        }
        let group = self.incoming(id);
        group
            .source(index, frame)
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect()
    }

    pub(super) fn repair(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let k = short(frame, 5);
        if k > 128 {
            return Vec::new();
        }
        let width = short(frame, 7);
        let Some(data) = frame.get(REPAIR_HEADER..REPAIR_HEADER + width) else {
            return Vec::new();
        };
        self.decode(word(frame, 1), k, word(frame, 9), data)
    }

    pub(super) fn decode(&mut self, id: u32, k: usize, seed: u32, data: &[u8]) -> Vec<Vec<u8>> {
        if !(1..=MAX_SOURCES).contains(&k) || !(7..=MAX_SYMBOL).contains(&data.len()) {
            return Vec::new();
        }
        self.incoming(id)
            .repair(coefficients(seed).take(k).collect(), data)
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect()
    }
}
