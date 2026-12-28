//! A task that sends the datagrams others prepare.
//!
//! A send costs about as much as encrypting what it carries, so whoever does
//! both in turn is held to one core. While there is more to prepare, the
//! datagrams go to this task instead. They leave in the order they were
//! handed over; what gathers while a send runs joins into larger ones.
use super::MAX_SEND;
use quinn_udp::EcnCodepoint;
use std::{
    collections::VecDeque,
    future::Future,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::{sync::Notify, task::JoinHandle};

/// Bytes waiting for the task at which it takes no more: enough to fill the
/// next send while one runs, little enough to add no delay worth noticing.
const ROOM: usize = 128 << 10;

/// Datagrams to one address that go out in one send: all of `segment`
/// bytes but the last, which may be shorter (and then ends the run).
#[derive(Debug)]
pub(crate) struct Run {
    pub(crate) to: SocketAddr,
    pub(crate) from: Option<IpAddr>,
    pub(crate) ecn: Option<EcnCodepoint>,
    pub(crate) segment: usize,
    pub(crate) data: Vec<u8>,
}

impl Run {
    pub(crate) fn count(&self) -> usize {
        self.data.len().div_ceil(self.segment.max(1))
    }

    /// Adds the datagrams of `next` if one send of at most `max_segments`
    /// can carry both.
    pub(crate) fn join(&mut self, next: &Datagrams<'_>, max_segments: usize) -> bool {
        let fits = self.to == next.to
            && self.from == next.from
            && self.ecn == next.ecn
            && self.segment > 0
            && self.data.len().is_multiple_of(self.segment)
            && (next.segment == self.segment || next.data.len() < self.segment)
            && self.data.len() + next.data.len() <= (max_segments * self.segment).min(MAX_SEND);
        if fits {
            self.data.extend_from_slice(next.data);
        }
        fits
    }
}

/// Datagrams of `segment` bytes each, but the last may be shorter.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Datagrams<'a> {
    pub(crate) to: SocketAddr,
    pub(crate) from: Option<IpAddr>,
    pub(crate) ecn: Option<EcnCodepoint>,
    pub(crate) segment: usize,
    pub(crate) data: &'a [u8],
}

impl Datagrams<'_> {
    pub(crate) fn to_run(self) -> Run {
        Run {
            to: self.to,
            from: self.from,
            ecn: self.ecn,
            segment: self.segment,
            data: self.data.to_vec(),
        }
    }
}

/// How the task sends.
pub(crate) trait Way: Send + Sync + 'static {
    /// Sends all of `runs` in order, waiting for room in the socket buffers.
    fn send(&self, runs: &mut VecDeque<Run>) -> impl Future<Output = ()> + Send;
}

#[derive(Debug, Default)]
struct State {
    runs: VecDeque<Run>,
    bytes: usize,
    /// The task has not sent everything handed to it.
    busy: bool,
    /// Nothing follows: the task ends once it has sent what it has.
    finished: bool,
}

#[derive(Debug, Default)]
struct Queue {
    state: Mutex<State>,
    work: Notify,
    room: Notify,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn serve(&self, way: impl Way) {
        loop {
            let mut runs = {
                let mut state = self.lock();
                state.bytes = 0;
                state.busy = !state.runs.is_empty();
                if state.finished && !state.busy {
                    return;
                }
                std::mem::take(&mut state.runs)
            };
            if runs.is_empty() {
                self.work.notified().await;
            } else {
                self.room.notify_waiters();
                way.send(&mut runs).await;
            }
        }
    }
}

/// The task and what it has yet to send. It has one owner, whose datagrams
/// keep their order; dropping this ends the task at once.
#[derive(Debug)]
pub(crate) struct Sending {
    queue: Arc<Queue>,
    task: JoinHandle<()>,
}

impl Drop for Sending {
    fn drop(&mut self) {
        // The task holds the sockets, whose port the next ones may need.
        if !self.queue.lock().finished {
            self.task.abort();
        }
    }
}

impl Sending {
    pub(crate) fn start(way: impl Way) -> Self {
        let queue = Arc::<Queue>::default();
        let served = queue.clone();
        let task = tokio::spawn(async move { served.serve(way).await });
        Self { queue, task }
    }

    /// Whether everything handed over was sent: only then may the owner
    /// send by itself without overtaking.
    pub(crate) fn is_idle(&self) -> bool {
        !self.queue.lock().busy
    }

    /// Whether the task takes more.
    pub(crate) fn has_room(&self) -> bool {
        self.queue.lock().bytes < ROOM
    }

    /// Hands over runs. Returns whether the task was idle and starts now.
    pub(crate) fn hand(&self, runs: &mut VecDeque<Run>) -> bool {
        self.add(|state| {
            state.bytes += runs.iter().map(|run| run.data.len()).sum::<usize>();
            state.runs.append(runs);
        })
    }

    /// Hands over a copy of `datagrams`, in the send of those before them if
    /// at most `max_segments` can go together.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn copy(&self, datagrams: &Datagrams<'_>, max_segments: usize) {
        self.add(|state| {
            state.bytes += datagrams.data.len();
            if state
                .runs
                .back_mut()
                .is_some_and(|run| run.join(datagrams, max_segments))
            {
                return;
            }
            state.runs.push_back(datagrams.to_run());
        });
    }

    fn add(&self, add: impl FnOnce(&mut State)) -> bool {
        let mut state = self.queue.lock();
        add(&mut state);
        let starts = !std::mem::replace(&mut state.busy, true);
        drop(state);
        if starts {
            self.queue.work.notify_one();
        }
        starts
    }

    /// Waits until the task takes more.
    pub(crate) fn room(&self) -> impl Future<Output = ()> + Send + Sync + use<> {
        let queue = self.queue.clone();
        async move {
            loop {
                let mut room = std::pin::pin!(queue.room.notified());
                room.as_mut().enable();
                if queue.lock().bytes < ROOM {
                    return;
                }
                room.await;
            }
        }
    }

    /// Lets the task send what it has before it ends.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn finish(self) {
        self.queue.lock().finished = true;
        self.queue.work.notify_one();
    }
}
