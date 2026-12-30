//! Pin each file and its committed prefix together with the pending batches.
//! An append cannot extend the prefix, and replacing or pruning a path does
//! not change the open file. Only readers wait for a reader.
use super::{
    KEEP_MS, Line, RIVULET_DIR, SLOT_MS, Timeline, file, has_header, kept, read_header, slots,
};
use rivulet_control::{StateProblem, StateStore};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    ops::ControlFlow,
    path::PathBuf,
    sync::MutexGuard,
};

/// A full hour, both boundary slots and room for an interrupted flush.
const FILES_PER_STREAM: usize = (KEEP_MS / SLOT_MS) as usize + 2 + super::UNSAVED_BATCHES;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    All,
    Events,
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
        let line = Line::read(bytes).ok()?;
        match &line {
            Line::Event(entry) if kept(&entry.event) => Some(line),
            Line::Event(_) => None,
            _ if matches!(self, Self::All) => Some(line),
            _ => None,
        }
    }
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
    memory: Vec<Vec<u8>>,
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
        snapshot.memory = state
            .unsaved
            .iter()
            .chain([&state.running, &state.running_rivulet])
            .filter(|b| !b.bytes.is_empty() && overlaps(b.slot_ms))
            .map(|b| b.bytes.clone())
            .collect();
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
        let result = snapshot.scan(|bytes| {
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
    fn scan(&mut self, mut visit: impl FnMut(&[u8]) -> ControlFlow<()>) -> ControlFlow<()> {
        let mut bytes = Vec::new();
        for prefix in &mut self.files {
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
            loop {
                bytes.clear();
                match reader.read_until(b'\n', &mut bytes) {
                    Ok(0) => break,
                    Ok(_) => visit(&bytes)?,
                    Err(e) => {
                        self.warnings.push(unreadable(e));
                        break;
                    }
                }
            }
        }
        for batch in &self.memory {
            for line in batch.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                visit(line)?;
            }
        }
        ControlFlow::Continue(())
    }
}
