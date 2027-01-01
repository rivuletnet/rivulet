//! Per-path replay bitmap (§4). One spare word allows recycling whole
//! words even when the 8128-number window starts partway through one.
const WORDS: usize = 128;
const WIDTH: u64 = (WORDS as u64 - 1) * 64;

pub(super) struct Window {
    highest: u64,
    seen: [u64; WORDS],
}

impl Default for Window {
    fn default() -> Self {
        Self {
            highest: 0,
            seen: [0; WORDS],
        }
    }
}

impl Window {
    pub(super) fn next(&self) -> u64 {
        self.highest + 1
    }

    /// Call only after authenticating the packet.
    pub(super) fn accept(&mut self, number: u64) -> bool {
        let word = number / 64;
        if number > self.highest {
            let advanced = word - self.highest / 64;
            for offset in 0..advanced.min(WORDS as u64) {
                self.seen[(word - offset) as usize % WORDS] = 0;
            }
            self.highest = number;
        } else if self.highest - number >= WIDTH {
            return false;
        }
        let slot = &mut self.seen[word as usize % WORDS];
        let bit = 1 << (number % 64);
        let fresh = *slot & bit == 0;
        *slot |= bit;
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_packets_wraparound_and_large_jumps() {
        let mut window = Window::default();
        assert!(window.accept(0));
        assert!(!window.accept(0));
        assert!(window.accept(8192));
        assert!(window.accept(8192 - WIDTH + 1));
        assert!(!window.accept(8192 - WIDTH));
        assert!(!window.accept(8192 - WIDTH + 1));
        assert!(window.accept(8191));
        assert!(window.accept(8192 + 63));
        assert!(!window.accept(8192));
        let last = (1 << 56) - 1;
        assert!(window.accept(last));
        assert!(window.accept(last - WIDTH + 1));
        assert!(!window.accept(last - WIDTH));
        assert!(!window.accept(last));
    }
}
