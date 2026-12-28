//! The last hour of finished flows and occasional events, kept in the state
//! directory.
//!
//! Every finished flow, failed ones included, and every event of
//! [`kept`] is written as a JSON line into the file of its five-minute
//! interval, `timeline/<start>.jsonl` (`<start>` in Unix milliseconds),
//! whose first line names the format. Files older than an hour are
//! removed.
//!
//! The kernel's own flows (`origin.kind` `rivulet`) are kept apart, in
//! `timeline/rivulet/<start>.jsonl`, and only the latest of them: the newest
//! files that hold [`Timeline::rivulet_cap`] of them, so they cannot crowd
//! out the applications'.
//!
//! Recording only appends the line to a batch in memory: a batch is handed to
//! the writer task when it reaches [`BATCH_BYTES`] or the next line belongs
//! to another interval, and the rest at exit or before a handover. Nothing
//! wakes on a timer to write, so a crash loses at most one batch. Queries
//! read the files of the range and what is still in memory.
use rivulet_control::{
    Event,
    types::{Flow, TimelineEntry},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tokio::sync::Notify;

mod incidents;
mod review;

/// Directory in the state directory.
pub(crate) const DIR: &str = "timeline";
/// Directory of the kernel's own flows, in [`DIR`].
pub(crate) const RIVULET_DIR: &str = "rivulet";
/// Length of the interval of a file.
pub(crate) const SLOT_MS: u64 = 5 * 60_000;
/// How long lines are kept.
pub(crate) const KEEP_MS: u64 = 60 * 60_000;
/// A batch is handed to the writer once it holds this much.
pub(crate) const BATCH_BYTES: usize = 32 << 10;
/// Batches waiting for the writer; when it falls behind further, the
/// oldest is dropped.
const UNSAVED_BATCHES: usize = 4;
/// Format of the files, in their first line.
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Header {
    rivulet_timeline: u32,
}

/// A line of a file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Line {
    /// A finished flow, as `flows.list` lists it, with the routing tags it
    /// used for filtering.
    Flow {
        flow: Box<Flow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
        #[serde(default)]
        atlas: bool,
    },
    /// An event.
    Event(Box<TimelineEntry>),
    /// A phase change is kept once, even for an idle session or after
    /// all the flows that used it have ended.
    Session {
        key: rivulet_core::session::FlowSessionKey,
        event: Box<rivulet_core::session::SessionObservation>,
    },
}

// Old flows used a bit where the aggregate and event formats used a prefix.
pub(crate) fn restore_product(service: &mut Option<String>) {
    if let Some(id) = service
        && !id.contains(':')
    {
        id.insert_str(0, "atlas:");
    }
}

impl Line {
    fn read(bytes: &[u8]) -> serde_json::Result<Self> {
        let mut line = serde_json::from_slice(bytes)?;
        if let Self::Flow {
            flow, atlas: true, ..
        } = &mut line
        {
            restore_product(&mut flow.service);
        }
        Ok(line)
    }

    /// When the flow ended or the event was sent.
    pub fn at_ms(&self) -> u64 {
        match self {
            Line::Flow { flow, .. } => flow.ended_ms.unwrap_or(flow.started_ms),
            Line::Event(entry) => entry.at_ms,
            Line::Session { event, .. } => event.at_ms,
        }
    }
}

/// Whether the timeline keeps `event`: the occasional ones. Flows are kept
/// as lines of their own; per-second traffic, log entries and the events
/// of single flows, latency tests, Tailscale's state and Taildrop are not.
pub(crate) fn kept(event: &Event) -> bool {
    match event {
        Event::NetworkChanged(_)
        | Event::ConclusionStarted(_)
        | Event::ConclusionUpdated(_)
        | Event::ConclusionEnded(_)
        | Event::MemoryReclaimed(_)
        | Event::InsightFindingStarted(_)
        | Event::InsightFindingEnded(_)
        | Event::GroupSwitched(_)
        | Event::SelectorChanged(_)
        | Event::ConfigApplied(_)
        | Event::ProfileChanged(_)
        | Event::ModeChanged(_)
        | Event::FakeipChanged(_)
        | Event::SocketFailed(_)
        | Event::StateProblem(_)
        | Event::ConfigProblem(_)
        | Event::ResourceProblem(_)
        | Event::RoutingProblem(_)
        | Event::SystemProblem(_)
        | Event::ControlProblem(_)
        | Event::RoutesChanged(_)
        | Event::RuleSetUpdated(_)
        | Event::RuleSetFailed(_)
        | Event::SubscriptionUpdated(_)
        | Event::SubscriptionFailed(_)
        | Event::ManagedFailed(_)
        | Event::ManagedPending(_)
        | Event::FollowChanged(_)
        | Event::OverlayAdded(_)
        | Event::OverlayRemoved(_)
        | Event::OverlayExpired(_)
        | Event::OverlayInvalidated(_) => true,
        // Taking over nothing while standing by is what was asked for.
        Event::CaptureChanged(change) => !change.status.standby,
        // A locked phone can wake hundreds of times an hour. Keep actual
        // network changes here and leave wake diagnostics in the log.
        Event::UpdateChanged(_)
        | Event::SystemResumed(_)
        | Event::FlowOpened(_)
        | Event::FlowClosed(_)
        | Event::FlowRejected(_)
        | Event::ProfileListChanged(_)
        | Event::AgentChanges(_)
        | Event::LinkChanged(_)
        | Event::ComponentError(_)
        | Event::ComponentRebuilt(_)
        | Event::LatencyTested(_)
        | Event::TailscaleStatus(_)
        | Event::TaildropReceived(_)
        | Event::TaildropSending(_)
        | Event::Traffic(_)
        | Event::TrafficTotal(_)
        | Event::Lifecycle(_)
        | Event::NetworkNamed(_)
        // The conclusions they make are kept: one row each.
        | Event::ObservationAdded(_)
        | Event::ObservationCleared(_)
        | Event::LinkViewed(_)
        | Event::AttentionRaised(_)
        | Event::AttentionUpdated(_)
        | Event::AttentionResolved(_)
        | Event::Log(_) => false,
    }
}

/// The entries of the timeline as `insight.timeline` gives them, oldest
/// first: each with its level, and each conclusion one entry. Its
/// `conclusion_started` carries what it said last and, once it ended, when
/// and why; one that started before the range is its `conclusion_ended` or
/// its latest `conclusion_updated`. A conclusion that held again within the
/// cooldown continues the entry it ended.
pub(crate) fn rows(entries: Vec<TimelineEntry>) -> Vec<TimelineEntry> {
    use std::collections::HashMap;
    let mut out: Vec<TimelineEntry> = Vec::with_capacity(entries.len());
    // The entry of each conclusion's key, and whether it ended.
    let mut open: HashMap<String, usize> = HashMap::new();
    let mut closed: HashMap<String, usize> = HashMap::new();
    for mut entry in entries {
        entry.level = Some(crate::conclusions::event_level(&entry.event));
        match &entry.event {
            Event::ConclusionStarted(c) => {
                let key = c.key.clone();
                let rejoined = closed.get(&key).copied().filter(|&at| {
                    out[at].ended_ms.is_some_and(|ended| {
                        ended.saturating_add(crate::conclusions::COOLDOWN_MS) >= entry.at_ms
                    })
                });
                if let Some(at) = rejoined {
                    let row = &mut out[at];
                    row.event = entry.event;
                    row.level = entry.level;
                    row.ended_ms = None;
                    row.ended = None;
                    closed.remove(&key);
                    open.insert(key, at);
                } else {
                    open.insert(key, out.len());
                    out.push(entry);
                }
            }
            Event::ConclusionUpdated(c) => {
                let key = c.key.clone();
                if let Some(&at) = open.get(&key) {
                    let row = &mut out[at];
                    row.level = entry.level;
                    row.event = Event::ConclusionStarted(c.clone());
                } else {
                    open.insert(key, out.len());
                    out.push(entry);
                }
            }
            Event::ConclusionEnded(e) => {
                let key = e.conclusion.key.clone();
                let at = match open.remove(&key) {
                    Some(at) => {
                        let row = &mut out[at];
                        if let Event::ConclusionUpdated(_) = row.event {
                            row.event = entry.event.clone();
                        }
                        at
                    }
                    None => {
                        out.push(entry.clone());
                        out.len() - 1
                    }
                };
                let row = &mut out[at];
                row.ended_ms = Some(e.ended_ms);
                row.ended = Some(e.ended);
                closed.insert(key, at);
            }
            _ => out.push(entry),
        }
    }
    out
}

/// Lines of one interval, encoded.
#[derive(Debug, Default)]
struct Batch {
    slot_ms: u64,
    bytes: Vec<u8>,
    /// Lines of the kernel's own flows.
    rivulet: bool,
}

#[derive(Debug)]
struct State {
    incidents: incidents::Book,
    incident_warning: Option<rivulet_control::StateProblem>,
    running: Batch,
    running_rivulet: Batch,
    /// Batches the writer has not saved yet, oldest first.
    unsaved: Vec<Batch>,
    /// Batches dropped since the last save because the writer fell behind.
    dropped: u64,
    /// Another process owns the files: record nothing, write nothing.
    detached: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            incidents: incidents::Book::default(),
            incident_warning: None,
            running: Batch::default(),
            running_rivulet: Batch {
                rivulet: true,
                ..Batch::default()
            },
            unsaved: Vec::new(),
            dropped: 0,
            detached: false,
        }
    }
}

impl State {
    fn running(&mut self, rivulet: bool) -> &mut Batch {
        if rivulet {
            &mut self.running_rivulet
        } else {
            &mut self.running
        }
    }
}

/// What the writer knows of the files.
#[derive(Debug, Default)]
struct Files {
    /// Lines of the kernel's own flows in each file, once counted.
    rivulet_lines: Option<std::collections::BTreeMap<u64, usize>>,
}

/// The kept flows and events of the last hour.
#[derive(Debug)]
pub(crate) struct Timeline {
    dir: PathBuf,
    /// The kernel's own flows kept on disk: at least this many, as whole
    /// files, when there are.
    rivulet_cap: usize,
    state: Mutex<State>,
    /// Serializes the work on the files.
    files: Mutex<Files>,
    wake: Notify,
}

impl rivulet_core::session::SessionObserver for Timeline {
    fn observed(
        &self,
        key: rivulet_core::session::FlowSessionKey,
        event: rivulet_core::session::SessionObservation,
    ) {
        self.add(
            event.at_ms,
            &Line::Session {
                key,
                event: Box::new(event),
            },
            false,
        );
    }
}

impl Timeline {
    /// The timeline kept in `state_dir`. A `detached` one records and
    /// writes nothing until [`Timeline::attach`].
    pub fn new(state_dir: &Path, detached: bool) -> Self {
        let dir = state_dir.join(DIR);
        let (incidents, incident_warning) = if detached {
            (incidents::Book::default(), None)
        } else {
            incidents::Book::load(&dir)
        };
        Timeline {
            dir,
            rivulet_cap: 1000,
            state: Mutex::new(State {
                incidents,
                incident_warning,
                detached,
                ..State::default()
            }),
            files: Mutex::new(Files::default()),
            wake: Notify::new(),
        }
    }

    /// Keeps at least the latest `cap` of the kernel's own flows on disk.
    pub fn with_rivulet_cap(mut self, cap: usize) -> Self {
        self.rivulet_cap = cap;
        self
    }

    /// Adds a finished flow, at its end.
    pub fn flow(&self, flow: &Flow, tags: &[String]) {
        #[derive(Serialize)]
        #[serde(rename_all = "snake_case")]
        enum Out<'a> {
            Flow { flow: &'a Flow, tags: &'a [String] },
        }
        let at = flow.ended_ms.unwrap_or(flow.started_ms);
        let rivulet = crate::flows::is_rivulet(flow);
        if rivulet && self.rivulet_cap == 0 {
            return;
        }
        let failure = if !rivulet && review::failed(flow) {
            review::key(flow)
        } else {
            None
        };
        self.record(at, &Out::Flow { flow, tags }, rivulet, failure);
    }

    /// Adds an event sent at `at_ms` on `network_id`.
    pub fn event(&self, at_ms: u64, network_id: Option<&str>, event: &Event) {
        if let Event::SystemProblem(rivulet_control::SystemProblem::RoutingLoop {
            inbound,
            network,
            ..
        }) = event
        {
            let mut state = self.state.lock().unwrap();
            if !state.detached {
                state.incidents.record(at_ms, network_id, inbound, network);
                self.wake.notify_one();
            }
        }
        #[derive(Serialize)]
        struct Entry<'a> {
            at_ms: u64,
            #[serde(skip_serializing_if = "Option::is_none")]
            network_id: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            actor: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            account: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            from_device: Option<String>,
            event: &'a Event,
        }
        let requester = rivulet_control::Requester::current();
        #[derive(Serialize)]
        #[serde(rename_all = "snake_case")]
        enum Out<'a> {
            Event(Entry<'a>),
        }
        self.add(
            at_ms,
            &Out::Event(Entry {
                at_ms,
                network_id,
                actor: requester.actor,
                account: requester.account,
                from_device: requester.device.map(|from| from.id),
                event,
            }),
            false,
        );
    }

    pub fn incident_warning(&self) -> Option<rivulet_control::StateProblem> {
        self.state.lock().unwrap().incident_warning.take()
    }

    pub fn incidents(
        &self,
        query: &rivulet_control::types::InsightIncidentsQuery,
        now: u64,
    ) -> rivulet_control::types::InsightIncidents {
        self.state.lock().unwrap().incidents.query(query, now)
    }

    fn add(&self, at_ms: u64, line: &impl Serialize, rivulet: bool) {
        self.record(at_ms, line, rivulet, None);
    }

    fn record(
        &self,
        at_ms: u64,
        line: &impl Serialize,
        rivulet: bool,
        failure: Option<rivulet_control::types::FlowSessionKey>,
    ) {
        let mut state = self.state.lock().unwrap();
        if state.detached {
            return;
        }
        if let Some(key) = failure {
            state.incidents.failure(key, at_ms);
        }
        let slot = at_ms - at_ms % SLOT_MS;
        if slot != state.running(rivulet).slot_ms {
            self.hand_over(&mut state, rivulet);
            state.running(rivulet).slot_ms = slot;
        }
        let bytes = &mut state.running(rivulet).bytes;
        let len = bytes.len();
        if serde_json::to_writer(&mut *bytes, line).is_err() {
            bytes.truncate(len);
            return;
        }
        bytes.push(b'\n');
        if bytes.len() >= BATCH_BYTES {
            self.hand_over(&mut state, rivulet);
        }
    }

    /// Gives a running batch to the writer.
    fn hand_over(&self, state: &mut State, rivulet: bool) {
        let running = state.running(rivulet);
        if running.bytes.is_empty() {
            return;
        }
        let mut bytes = std::mem::take(&mut running.bytes);
        // Growing by doubling may have left up to as much again unused.
        bytes.shrink_to_fit();
        let batch = Batch {
            slot_ms: running.slot_ms,
            bytes,
            rivulet,
        };
        let waiting = state.unsaved.iter().filter(|b| b.rivulet == rivulet);
        if waiting.count() == UNSAVED_BATCHES {
            let oldest = state.unsaved.iter().position(|b| b.rivulet == rivulet);
            state
                .unsaved
                .remove(oldest.expect("a batch of the stream waits"));
            state.dropped += 1;
        }
        state.unsaved.push(batch);
        self.wake.notify_one();
    }

    /// Resolves when there is something to write.
    pub async fn wanted(&self) {
        self.wake.notified().await;
    }

    /// Saves the batches handed over and removes the files older than an
    /// hour before `now_ms`. Reports the batches the writer fell behind on.
    pub fn flush(&self, now_ms: u64) -> io::Result<()> {
        let mut files = self.files.lock().unwrap();
        let (batches, dropped, incidents) = {
            let mut state = self.state.lock().unwrap();
            if state.detached {
                return Ok(());
            }
            (
                std::mem::take(&mut state.unsaved),
                std::mem::take(&mut state.dropped),
                state.incidents.snapshot(now_ms),
            )
        };
        let mut result = Ok(());
        if let Some(book) = incidents
            && let Err(e) = book.save(&self.dir)
        {
            self.state.lock().unwrap().incidents.retry();
            result = Err(e);
        }
        let rivulet_dir = self.dir.join(RIVULET_DIR);
        if batches.iter().any(|b| b.rivulet) {
            rivulet_core::fs::private_dir(&self.dir)?;
            std::fs::create_dir_all(&rivulet_dir)?;
            files
                .rivulet_lines
                .get_or_insert_with(|| count_lines(&rivulet_dir));
        } else if !batches.is_empty() {
            rivulet_core::fs::private_dir(&self.dir)?;
        }
        for batch in &batches {
            let dir = if batch.rivulet {
                &rivulet_dir
            } else {
                &self.dir
            };
            if let Err(e) = append(dir, batch) {
                result = result.and(Err(e));
            } else if batch.rivulet
                && let Some(lines) = &mut files.rivulet_lines
            {
                *lines.entry(batch.slot_ms).or_default() +=
                    batch.bytes.iter().filter(|b| **b == b'\n').count();
            }
        }
        prune(&self.dir, now_ms);
        prune(&rivulet_dir, now_ms);
        if let Some(lines) = &mut files.rivulet_lines {
            keep_latest(&rivulet_dir, lines, self.rivulet_cap);
        }
        if dropped > 0 {
            result = result.and(Err(io::Error::other(format!(
                "dropped {dropped} batches of the timeline while writing fell behind"
            ))));
        }
        result
    }

    /// Saves everything recorded, for a shutdown.
    pub fn close(&self, now_ms: u64) -> io::Result<()> {
        {
            let mut state = self.state.lock().unwrap();
            if state.detached {
                return Ok(());
            }
            self.hand_over(&mut state, false);
            self.hand_over(&mut state, true);
        }
        self.flush(now_ms)
    }

    /// Saves everything and stops recording and writing: another process
    /// takes over the files.
    pub fn detach(&self, now_ms: u64) -> io::Result<()> {
        let result = self.close(now_ms);
        let _files = self.files.lock().unwrap();
        self.state.lock().unwrap().detached = true;
        result
    }

    /// Records and writes again, after [`Timeline::detach`] or a start
    /// detached for a handover.
    pub fn attach(&self) -> Option<rivulet_control::StateProblem> {
        let mut files = self.files.lock().unwrap();
        // The other process wrote files meanwhile.
        *files = Files::default();
        let (incidents, incident_warning) = incidents::Book::load(&self.dir);
        let mut state = self.state.lock().unwrap();
        *state = State {
            incidents,
            ..State::default()
        };
        incident_warning
    }

    /// The kept lines from `since_ms` up to `until_ms`, oldest first, with
    /// a warning per file of another format or that cannot be read (which
    /// is removed).
    pub fn read(
        &self,
        since_ms: u64,
        until_ms: u64,
    ) -> (Vec<Line>, Vec<rivulet_control::StateProblem>) {
        self.read_matching(since_ms, until_ms, |_| true)
    }

    /// Discard unrelated records as they are decoded, before retaining and
    /// sorting the matches. The predicate runs under the timeline file lock.
    pub fn read_matching(
        &self,
        since_ms: u64,
        until_ms: u64,
        keep: impl Fn(&Line) -> bool,
    ) -> (Vec<Line>, Vec<rivulet_control::StateProblem>) {
        let mut lines = Vec::new();
        let warnings = self.visit(since_ms, until_ms, &mut |line| {
            if keep(&line) {
                lines.push(line);
            }
        });
        lines.sort_by_key(Line::at_ms);
        (lines, warnings)
    }

    /// Calls `visit` with each kept line from `since_ms` up to `until_ms`
    /// as written, a line at a time: the files oldest first, then what is
    /// still in memory. Warns like [`Timeline::read`]. The files stay
    /// locked meanwhile, so the writer waits.
    pub fn visit(
        &self,
        since_ms: u64,
        until_ms: u64,
        visit: &mut dyn FnMut(Line),
    ) -> Vec<rivulet_control::StateProblem> {
        let mut warnings = Vec::new();
        let mut keep = |line: Line| {
            // Older versions wrote events we no longer keep.
            if (since_ms..until_ms).contains(&line.at_ms())
                && !matches!(&line, Line::Event(entry) if !kept(&entry.event))
            {
                visit(line);
            }
        };
        let _files = self.files.lock().unwrap();
        for dir in [self.dir.clone(), self.dir.join(RIVULET_DIR)] {
            for slot in slots(&dir) {
                if slot + SLOT_MS <= since_ms || slot >= until_ms {
                    continue;
                }
                let path = file(&dir, slot);
                if let Err(e) = visit_file(&path, &mut keep)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    warnings.push(rivulet_control::StateProblem::unreadable(
                        rivulet_control::StateStore::Timeline,
                        e,
                    ));
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        let memory: Vec<Vec<u8>> = {
            let state = self.state.lock().unwrap();
            state
                .unsaved
                .iter()
                .chain([&state.running, &state.running_rivulet])
                .filter(|b| b.slot_ms + SLOT_MS > since_ms && b.slot_ms < until_ms)
                .map(|b| b.bytes.clone())
                .collect()
        };
        for bytes in memory {
            // Lines in memory were encoded here; skip any that are not.
            bytes
                .split(|b| *b == b'\n')
                .filter(|l| !l.is_empty())
                .filter_map(|l| Line::read(l).ok())
                .for_each(&mut keep);
        }
        warnings
    }
}

fn file(dir: &Path, slot_ms: u64) -> PathBuf {
    dir.join(format!("{slot_ms}.jsonl"))
}

/// The intervals with a file, oldest first.
fn slots(dir: &Path) -> Vec<u64> {
    let mut slots: Vec<u64> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".jsonl")?.parse().ok())
        .collect();
    slots.sort_unstable();
    slots
}

fn header() -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&Header {
        rivulet_timeline: VERSION,
    })
    .expect("a header encodes");
    bytes.push(b'\n');
    bytes
}

/// Whether `path` starts with the header of this format.
fn has_header(path: &Path) -> io::Result<bool> {
    let mut first = String::new();
    io::BufReader::new(std::fs::File::open(path)?).read_line(&mut first)?;
    Ok(serde_json::from_str::<Header>(&first).is_ok_and(|h| h.rivulet_timeline == VERSION))
}

/// Appends a batch to the file of its interval, starting it (or replacing
/// one of another format) with the header.
fn append(dir: &Path, batch: &Batch) -> io::Result<()> {
    let path = file(dir, batch.slot_ms);
    let fresh = !has_header(&path).unwrap_or(false);
    if fresh {
        let mut bytes = header();
        bytes.extend_from_slice(&batch.bytes);
        return crate::state::write_atomic(&path, &bytes);
    }
    // One write, so a crash leaves at most a torn last line.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(&batch.bytes)
}

/// Reads the lines of a file into `out`; an error for a file of another
/// format. A line this build does not decode is skipped on its own: an
/// event of a kind another build wrote (one since removed, or a newer
/// one) or a torn last line a crash in an append leaves.
/// Calls `visit` with each line of a file, reading a line at a time.
fn visit_file(path: &Path, visit: &mut dyn FnMut(Line)) -> io::Result<()> {
    let mut reader = io::BufReader::new(std::fs::File::open(path)?);
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line)?;
    if !serde_json::from_slice::<Header>(&line).is_ok_and(|h| h.rivulet_timeline == VERSION) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a timeline file of this version",
        ));
    }
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        // A line cut short by a crash, or of an event kind this version
        // does not know, is skipped.
        if let Ok(parsed) = Line::read(&line) {
            visit(parsed);
        }
    }
}

/// Removes the files of intervals that ended more than an hour before
/// `now_ms`, and those more than an interval ahead of it (from a clock
/// that went back).
fn prune(dir: &Path, now_ms: u64) {
    for slot in slots(dir) {
        if slot + SLOT_MS + KEEP_MS <= now_ms || slot > now_ms + SLOT_MS {
            let _ = std::fs::remove_file(file(dir, slot));
        }
    }
}

/// Lines in each file of `dir`, the header not counted.
fn count_lines(dir: &Path) -> std::collections::BTreeMap<u64, usize> {
    slots(dir)
        .into_iter()
        .map(|slot| {
            let lines = std::fs::read(file(dir, slot))
                .map(|bytes| {
                    bytes
                        .iter()
                        .filter(|b| **b == b'\n')
                        .count()
                        .saturating_sub(1)
                })
                .unwrap_or(0);
            (slot, lines)
        })
        .collect()
}

/// Removes the files of `dir` older than the newest ones that hold `cap`
/// lines together, and forgets the files no longer there.
fn keep_latest(dir: &Path, lines: &mut std::collections::BTreeMap<u64, usize>, cap: usize) {
    let present: std::collections::BTreeSet<u64> = slots(dir).into_iter().collect();
    lines.retain(|slot, _| present.contains(slot));
    let mut held = 0;
    let mut cut = None;
    for (&slot, &count) in lines.iter().rev() {
        if held >= cap {
            cut = Some(slot);
            break;
        }
        held += count;
    }
    if let Some(cut) = cut {
        let old: Vec<u64> = lines.range(..=cut).map(|(slot, _)| *slot).collect();
        for slot in old {
            let _ = std::fs::remove_file(file(dir, slot));
            lines.remove(&slot);
        }
    }
}

/// See [`crate::timeline_heavy_hour`].
pub(crate) fn heavy_hour(state_dir: &Path, now_ms: u64, per_slot: usize) {
    let timeline = Timeline::new(state_dir, false);
    let slot = now_ms - now_ms % SLOT_MS;
    let mut id = 0;
    for k in (0..12).rev() {
        let start = slot.saturating_sub(k * SLOT_MS);
        for i in 0..per_slot {
            id += 1;
            let ended = (start + (i as u64 * SLOT_MS) / per_slot as u64).min(now_ms - 1);
            let domain = format!("img{}.cdn-{}.video-service.example.com", i % 200, i % 50);
            let flow: Flow = serde_json::from_value(serde_json::json!({
                "id": id, "generation": 3, "inbound": "tun-in",
                "source": format!("172.19.0.1:{}", 40000 + i % 20000),
                "destination": format!("{domain}:443"), "network": "tcp",
                "domain": domain, "registrable_domain": "video-service.example.com",
                "service": "video-service", "network_id": "1f3a9c0d5e7b2468",
                "domain_source": "fakeip", "app": "com.example.VideoPlayer",
                "process": "VideoPlayer",
                "route": {
                    "outbound": format!("Hong Kong {:02}", i % 30),
                    "reason": "rule 12 matched domain_suffix video-service.example.com",
                    "chain": ["proxy", "auto-hk", format!("Hong Kong {:02}", i % 30)],
                    "selectors": [{"group": "proxy", "member": "auto-hk"}],
                    "group": "auto-hk", "member": format!("Hong Kong {:02}", i % 30),
                },
                "state": "closed", "uploaded_bytes": 2_000 + i, "downloaded_bytes": 300_000 + i,
                "upload_rate": 0, "download_rate": 0,
                "started_ms": ended.saturating_sub(4_000), "ended_ms": ended,
                "timing": {
                    "reused": false, "resolve_ms": 0.4, "connect_ms": 41.2, "tls_ms": 88.5,
                    "node_rtt_ms": 39.8, "site_ms": 120.3, "site_estimated": true,
                    "first_download_ms": 260.1,
                },
                "end": {"reason": "completed"},
            }))
            .expect("a flow");
            timeline.flow(&flow, &["proxy".into()]);
            if i % 20 == 19 {
                timeline.flush(now_ms).expect("the timeline is written");
            }
        }
        timeline.flush(now_ms).expect("the timeline is written");
    }
    timeline.close(now_ms).expect("the timeline is written");
}

#[cfg(test)]
mod tests;
