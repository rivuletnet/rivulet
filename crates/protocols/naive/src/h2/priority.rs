//! Chromium's HTTP/2 priority dependencies (net/spdy/http2_priority_dependencies.cc):
//! every stream depends exclusively on the newest open stream of the same or a
//! higher priority, which turns the tree into one list ordered by priority.

/// SPDY/3-style priority, 0 highest to 7 lowest.
pub(crate) type SpdyPriority = u8;

/// Priority of the preamble GET (`HIGHEST`, weight 256).
pub(crate) const PREAMBLE: SpdyPriority = 0;
/// Priority of tunnel CONNECT requests (weight 147).
pub(crate) const TUNNEL: SpdyPriority = 3;

/// Weight on the wire minus one, as in the PRIORITY field of HEADERS
/// (`Spdy3PriorityToHttp2Weight`).
pub(crate) fn wire_weight(priority: SpdyPriority) -> u8 {
    const WEIGHTS: [u16; 8] = [256, 220, 183, 147, 110, 73, 37, 1];
    (WEIGHTS[usize::from(priority.min(7))] - 1) as u8
}

/// Open streams per priority, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Dependencies {
    lists: [Vec<u32>; 8],
}

impl Dependencies {
    /// Registers a new stream and returns its parent stream ID.
    pub(crate) fn on_create(&mut self, id: u32, priority: SpdyPriority) -> u32 {
        let priority = usize::from(priority.min(7));
        let parent = self.lists[..=priority]
            .iter()
            .rev()
            .find_map(|list| list.last().copied())
            .unwrap_or(0);
        self.lists[priority].push(id);
        parent
    }

    /// Forgets a destroyed stream.
    pub(crate) fn on_destroy(&mut self, id: u32) {
        for list in &mut self.lists {
            list.retain(|&s| s != id);
        }
    }

    /// Encodes the five-byte HEADERS priority field: exclusive bit, parent, weight.
    pub(crate) fn field(parent: u32, priority: SpdyPriority) -> [u8; 5] {
        let p = (parent | 0x8000_0000).to_be_bytes();
        [p[0], p[1], p[2], p[3], wire_weight(priority)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_captured_parents() {
        // concurrent: GET 1 closes before CONNECT 3; GET 5 closes, CONNECT 7
        // follows 3; after 3 closes, GET 9 closes and CONNECT 11 follows 7.
        let mut d = Dependencies::default();
        assert_eq!(d.on_create(1, PREAMBLE), 0);
        d.on_destroy(1);
        assert_eq!(d.on_create(3, TUNNEL), 0);
        assert_eq!(d.on_create(5, PREAMBLE), 0);
        d.on_destroy(5);
        assert_eq!(d.on_create(7, TUNNEL), 3);
        d.on_destroy(3);
        assert_eq!(d.on_create(9, PREAMBLE), 0);
        d.on_destroy(9);
        assert_eq!(d.on_create(11, TUNNEL), 7);
        // A CONNECT created while the GET is open depends on it.
        let mut d = Dependencies::default();
        d.on_create(1, PREAMBLE);
        assert_eq!(d.on_create(3, TUNNEL), 1);
    }

    #[test]
    fn priority_fields() {
        assert_eq!(Dependencies::field(0, PREAMBLE), [0x80, 0, 0, 0, 0xff]);
        assert_eq!(Dependencies::field(7, TUNNEL), [0x80, 0, 0, 7, 0x92]);
    }
}
