//! Pin each file and its committed prefix together with the pending batches.
//! An append cannot extend the prefix, and replacing or pruning a path does
//! not change the open file. Only readers wait for a reader.
use super::{
    Batch, KEEP_MS, Line, RIVULET_DIR, SLOT_MS, Timeline, file, has_header, kept, read_header,
    slots,
};
use rivulet_control::{
    StateProblem, StateStore,
    types::{FlowList, FlowPage, FlowSessionTrace},
};
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    ops::ControlFlow,
    path::PathBuf,
    sync::{Arc, MutexGuard},
};

/// A full hour, both boundary slots and room for an interrupted flush.
const FILES_PER_STREAM: usize = (KEEP_MS / SLOT_MS) as usize + 2 + super::UNSAVED_BATCHES;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    All,
    Events,
    Flows,
}

impl Kind {
    fn decode(self, bytes: &[u8]) -> Option<Line> {
        // Skip canonical lines of other kinds before deserializing any
        // strings. Fall back to the normal decoder for older spellings.
        if matches!(self, Self::Events)
            && (bytes.starts_with(br#"{"flow":"#) || bytes.starts_with(br#"{"session":"#))
        {
            return None;
        }
        if matches!(self, Self::Flows)
            && (bytes.starts_with(br#"{"event":"#) || bytes.starts_with(br#"{"session":"#))
        {
            return None;
        }
        let line = Line::read(bytes).ok()?;
        match &line {
            Line::Event(entry) if !matches!(self, Self::Flows) && kept(&entry.event) => Some(line),
            Line::Event(_) => None,
            Line::Flow { .. } if matches!(self, Self::Flows) => Some(line),
            _ if matches!(self, Self::All) => Some(line),
            _ => None,
        }
    }
}

/// Order within one snapshot, including ties at the same millisecond.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    source: usize,
    offset: u64,
    len: usize,
}

struct Prefix {
    path: PathBuf,
    file: File,
    len: u64,
}

impl Prefix {
    fn open(path: PathBuf) -> io::Result<Self> {
        let file = File::open(&path)?;
        let len = file.metadata()?.len();
        Ok(Self { path, file, len })
    }
}

fn unreadable(e: io::Error) -> StateProblem {
    StateProblem::unreadable(StateStore::Timeline, e)
}

struct Snapshot<'a> {
    timeline: &'a Timeline,
    files: Vec<Prefix>,
    memory: Vec<Arc<Batch>>,
    warnings: Vec<StateProblem>,
    _reader: MutexGuard<'a, ()>,
}

impl Timeline {
    fn snapshot(&self, since: u64, until: u64) -> Snapshot<'_> {
        let mut snapshot = Snapshot {
            timeline: self,
            files: Vec::new(),
            memory: Vec::new(),
            warnings: Vec::new(),
            _reader: self.reader.lock().unwrap(),
        };
        let overlaps = |slot: u64| slot.saturating_add(SLOT_MS) > since && slot < until;
        let _files = self.files.lock().unwrap();
        for dir in [self.dir.clone(), self.dir.join(RIVULET_DIR)] {
            let mut slots = slots(&dir);
            slots.retain(|&slot| overlaps(slot) && slot.is_multiple_of(SLOT_MS));
            let excess = slots.len().saturating_sub(FILES_PER_STREAM);
            if excess != 0 {
                snapshot.warnings.push(unreadable(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "too many timeline intervals",
                )));
            }
            for &slot in &slots[excess..] {
                match Prefix::open(file(&dir, slot)) {
                    Ok(prefix) => snapshot.files.push(prefix),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => snapshot.warnings.push(unreadable(e)),
                }
            }
        }
        let state = self.state.lock().unwrap();
        // Pending batches are immutable. Only the two running tails can
        // still grow and must be copied under the recording lock.
        snapshot.memory.extend(
            state
                .unsaved
                .iter()
                .filter(|b| overlaps(b.slot_ms))
                .cloned(),
        );
        for batch in [&state.running, &state.running_rivulet] {
            if !batch.bytes.is_empty() && overlaps(batch.slot_ms) {
                snapshot.memory.push(Arc::new(batch.clone()));
            }
        }
        snapshot
    }

    /// Files in slot order within each stream, then batches still in memory.
    pub fn visit(&self, since: u64, until: u64, visit: &mut dyn FnMut(Line)) -> Vec<StateProblem> {
        self.scan(since, until, Kind::All, |line| {
            visit(line);
            ControlFlow::Continue(())
        })
        .1
    }

    pub(crate) fn scan(
        &self,
        since: u64,
        until: u64,
        kind: Kind,
        mut visit: impl FnMut(Line) -> ControlFlow<()>,
    ) -> (ControlFlow<()>, Vec<StateProblem>) {
        let mut snapshot = self.snapshot(since, until);
        let result = snapshot.scan(|_, bytes| {
            if let Some(line) = kind.decode(bytes)
                && (since..until).contains(&line.at_ms())
            {
                return visit(line);
            }
            ControlFlow::Continue(())
        });
        (result, snapshot.warnings)
    }
}

impl Snapshot<'_> {
    /// Fetch only records selected by a completed scan of this snapshot.
    fn at(&mut self, pos: Position, buffer: &mut Vec<u8>) -> Option<Line> {
        if let Some(prefix) = self.files.get_mut(pos.source) {
            buffer.resize(pos.len, 0);
            let file = &mut prefix.file;
            if let Err(e) = file
                .seek(SeekFrom::Start(pos.offset))
                .and_then(|_| file.read_exact(buffer))
            {
                self.warnings.push(unreadable(e));
                return None;
            }
            Line::read(buffer).ok()
        } else {
            let batch = &self.memory[pos.source - self.files.len()];
            Line::read(&batch.bytes[pos.offset as usize..][..pos.len]).ok()
        }
    }

    fn scan(
        &mut self,
        mut visit: impl FnMut(Position, &[u8]) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let mut bytes = Vec::new();
        for (source, prefix) in self.files.iter_mut().enumerate() {
            let mut reader = BufReader::new((&mut prefix.file).take(prefix.len));
            match read_header(&mut reader) {
                Ok(true) => {}
                Ok(false) => {
                    self.warnings.push(unreadable(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "not a timeline file of this version",
                    )));
                    // The writer may already have replaced it. Never unlink
                    // a good replacement or another process's file.
                    let mut files = self.timeline.files.lock().unwrap();
                    if !self.timeline.state.lock().unwrap().detached
                        && matches!(has_header(&prefix.path), Ok(false))
                        && std::fs::remove_file(&prefix.path).is_ok()
                    {
                        files.rivulet_lines = None;
                    }
                    continue;
                }
                Err(e) => {
                    self.warnings.push(unreadable(e));
                    continue;
                }
            }
            let mut offset = prefix.len - reader.get_ref().limit() - reader.buffer().len() as u64;
            loop {
                bytes.clear();
                match reader.read_until(b'\n', &mut bytes) {
                    Ok(0) => break,
                    Ok(len) => {
                        visit(
                            Position {
                                source,
                                offset,
                                len,
                            },
                            &bytes,
                        )?;
                        offset += len as u64;
                    }
                    Err(e) => {
                        self.warnings.push(unreadable(e));
                        break;
                    }
                }
            }
        }
        for (i, batch) in self.memory.iter().enumerate() {
            let source = self.files.len() + i;
            let mut offset = 0;
            for line in batch.bytes.split_inclusive(|b| *b == b'\n') {
                visit(
                    Position {
                        source,
                        offset,
                        len: line.len(),
                    },
                    line,
                )?;
                offset += line.len() as u64;
            }
        }
        ControlFlow::Continue(())
    }
}

impl Timeline {
    /// Count every match, but keep only the newest page's worth of offsets
    /// and those ahead of it. A count alone needs none, even at a deep offset.
    pub(crate) fn closed_page(
        &self,
        page: &FlowPage,
        since: u64,
        until: u64,
    ) -> (FlowList, Vec<StateProblem>) {
        let key = page.filter.session;
        let mut trace = key.map(|session| FlowSessionTrace {
            session,
            since_ms: since,
            until_ms: until,
            events: Vec::new(),
        });
        let kind = if key.is_some() {
            Kind::All
        } else {
            Kind::Flows
        };
        let mut snapshot = self.snapshot(since, until);
        let mut total = 0;
        let mut newest = BinaryHeap::new();
        let keep = page.offset.saturating_add(u64::from(page.limit));
        let _ = snapshot.scan(|pos, bytes| {
            match kind.decode(bytes) {
                Some(Line::Flow { flow, tags, .. })
                    if let Some(at) = flow.ended_ms
                        && (since..until).contains(&at)
                        && crate::flows::matches(&flow, &tags, &page.filter) =>
                {
                    total += 1;
                    if page.limit != 0 {
                        newest.push(Reverse((at, pos)));
                        if newest.len() as u64 > keep {
                            newest.pop();
                        }
                    }
                }
                Some(Line::Session {
                    key: session,
                    event,
                }) if key == Some(session)
                    && (since..until).contains(&event.at_ms)
                    && let Some(trace) = &mut trace =>
                {
                    trace.events.push(*event);
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        if let Some(trace) = &mut trace {
            trace.events.sort_by_key(|event| event.at_ms);
        }
        // Pop the oldest retained entries first, leaving the skipped prefix.
        let mut flows = Vec::new();
        let mut buffer = Vec::new();
        while newest.len() as u64 > page.offset {
            let Reverse((_, pos)) = newest.pop().expect("more than offset");
            if let Some(Line::Flow { flow, .. }) = snapshot.at(pos, &mut buffer) {
                flows.push(*flow);
            }
        }
        flows.reverse();
        (
            FlowList {
                flows,
                total,
                trace,
            },
            snapshot.warnings,
        )
    }
}

impl Timeline {
    /// A report's header counts events and flows in one snapshot. Only the
    /// last `limit` flows contribute private values; revisit their offsets
    /// instead of saving their payloads or rereading the omitted prefix.
    pub(crate) fn report_counts(
        &self,
        since: u64,
        until: u64,
        limit: usize,
        mut count: impl FnMut(Line),
    ) -> (u64, Vec<StateProblem>) {
        let mut snapshot = self.snapshot(since, until);
        let mut tail = std::collections::VecDeque::new();
        let mut skipped = 0;
        let _ = snapshot.scan(|pos, bytes| {
            if let Some(line) = Kind::All.decode(bytes)
                && (since..until).contains(&line.at_ms())
            {
                match line {
                    Line::Event(_) => count(line),
                    Line::Flow { .. } => {
                        tail.push_back(pos);
                        if tail.len() > limit {
                            tail.pop_front();
                            skipped += 1;
                        }
                    }
                    Line::Session { .. } => {}
                }
            }
            ControlFlow::Continue(())
        });
        let mut buffer = Vec::new();
        for pos in tail {
            if let Some(line) = snapshot.at(pos, &mut buffer) {
                count(line);
            }
        }
        (skipped, snapshot.warnings)
    }
}
