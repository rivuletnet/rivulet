use super::{packet::put, pipe::Shared};
use std::collections::BTreeMap;

// Only a reader making progress earns more room. Keep the initial
// handshake small and cap the sum of unread bytes at the connection.
pub(super) const WINDOW: u64 = 256 * 1024;
pub(super) const TOTAL: u64 = 2 * 1024 * 1024;
const MAX_WINDOW: u64 = 1 << 20;
pub(super) const DEFAULT: u64 = 8 * 1024 * 1024;
pub(super) struct Flow {
    pub pipe: Shared,
    pub sent: u64,
    pub limit: u64,
    pub explicit: bool,
    pub read: u64,
    offered: u64,
    end: Option<u64>,
    pending: BTreeMap<u64, Vec<u8>>,
    pub used: u64,
}
impl Drop for Flow {
    fn drop(&mut self) {
        let mut p = self.pipe.lock().unwrap();
        if !p.closed || !p.eof {
            p.fail()
        }
    }
}
impl Flow {
    pub fn new(pipe: Shared, limit: u64) -> Self {
        Self {
            pipe,
            sent: 0,
            limit,
            explicit: false,
            read: 0,
            offered: WINDOW,
            end: None,
            pending: BTreeMap::new(),
            used: 0,
        }
    }
    pub fn receive(&mut self, offset: u64, bytes: &[u8], fin: bool, room: u64) -> Option<u64> {
        let last = offset.checked_add(bytes.len() as u64)?;
        let extra = last.saturating_sub(self.used);
        if last > self.offered
            || extra > room
            || self.end.is_some_and(|e| last > e || (fin && e != last))
            || (fin && last < self.used)
        {
            return None;
        }
        if fin {
            self.end = Some(last)
        }

        if offset > self.read {
            if !bytes.is_empty() {
                self.queue(offset, last, bytes)?;
            }
        } else if last > self.read || (fin && last == self.read) {
            let mut p = self.pipe.lock().unwrap();
            let mut deliver = |at: u64, part: &[u8], read: &mut u64| {
                let tail = part.get((*read - at) as usize..).unwrap_or_default();
                if p.discard {
                    p.consumed += tail.len() as u64
                } else {
                    p.input.extend(tail)
                }
                *read += tail.len() as u64;
            };
            deliver(offset, bytes, &mut self.read);
            while self
                .pending
                .first_key_value()
                .is_some_and(|(&at, _)| at <= self.read)
            {
                let (at, part) = self.pending.pop_first().unwrap();
                deliver(at, &part, &mut self.read);
            }
            p.eof = self.end == Some(self.read);
            if let Some(w) = p.reader.take() {
                drop(p);
                w.wake()
            }
        }
        self.used = self.used.max(last);
        Some(extra)
    }

    fn queue(&mut self, offset: u64, last: u64, bytes: &[u8]) -> Option<()> {
        const MAX_RANGES: usize = 1024;
        // In a burst behind a gap most packets follow all buffered bytes.
        // A single missing packet can hold more than MAX_RANGES packets
        // behind it. Count contiguous bursts in bounded chunks instead.
        if let Some(mut tail) = self.pending.last_entry()
            && *tail.key() + tail.get().len() as u64 == offset
            && tail.get().len() + bytes.len() <= 16 * 1024
        {
            tail.get_mut().extend_from_slice(bytes);
            return Some(());
        }
        if self
            .pending
            .last_key_value()
            .is_none_or(|(&at, data)| at + data.len() as u64 <= offset)
        {
            if self.pending.len() == MAX_RANGES {
                return None;
            }
            self.pending.insert(offset, bytes.to_vec());
            return Some(());
        }
        // Only the immediate predecessor can overlap the start. Preserve
        // disjoint ranges and never overwrite an earlier buffered payload.
        let mut cursor = offset;
        if let Some((&at, data)) = self.pending.range(..offset).next_back() {
            cursor = cursor.max(at + data.len() as u64);
        }
        let mut additions = Vec::new();
        for (&at, data) in self.pending.range(offset..last) {
            if cursor < at {
                additions.push((
                    cursor,
                    bytes[(cursor - offset) as usize..(at - offset) as usize].to_vec(),
                ))
            }
            cursor = cursor.max(at + data.len() as u64);
        }
        if cursor < last {
            additions.push((cursor, bytes[(cursor - offset) as usize..].to_vec()))
        }
        if self.pending.len() + additions.len() > MAX_RANGES {
            return None;
        }
        self.pending.extend(additions);
        Some(())
    }

    pub fn output(
        &mut self,
        id: u64,
        available: u64,
        consumed: &mut u64,
        sent: &mut u64,
    ) -> (Vec<u8>, bool) {
        let mut p = self.pipe.lock().unwrap();
        let mut frame = Vec::new();
        *consumed += p.consumed;
        let read = self.read - p.input.len() as u64;
        p.consumed = 0;
        if p.aborted || (p.closed && p.discard && !p.eof) {
            frame.push(4);
            put(&mut frame, id);
            frame.push(3);
            return (frame, true);
        }
        let window = read.clamp(WINDOW, MAX_WINDOW);
        let next = read + window;
        if !p.eof && next >= self.offered + window / 8 {
            self.offered = next;
            frame.push(3);
            put(&mut frame, id);
            put(&mut frame, self.offered);
        }
        let room = available.min(self.limit.saturating_sub(self.sent)) as usize;
        let closing = p.closing;
        if let Some(buf) = &mut p.write
            && room > 0
        {
            let len = room.min(buf.as_slice().len());
            let fin = closing && len == buf.as_slice().len();
            frame.extend([1, u8::from(fin)]);
            put(&mut frame, id);
            put(&mut frame, self.sent);
            put(&mut frame, len as u64);
            frame.extend(&buf.as_slice()[..len]);
            self.sent += len as u64;
            *sent += len as u64;
            buf.advance(len);
            if buf.as_slice().is_empty() {
                p.write = None;
                p.closed = fin;
            }
        } else if closing && !p.closed && p.write.is_none() {
            frame.extend([1, 1]);
            put(&mut frame, id);
            put(&mut frame, self.sent);
            frame.push(0);
            p.closed = true;
        }
        if p.write.is_none()
            && let Some(w) = p.writer.take()
        {
            w.wake()
        }
        let done = p.closed && p.eof;
        (frame, done)
    }
}
