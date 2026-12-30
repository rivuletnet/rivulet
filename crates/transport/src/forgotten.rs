//! Finding connections the network forgot. A router that restarts, or makes
//! room in its table, drops what comes for a connection it no longer knows
//! without telling either end: what is sent is sent again and again, for a
//! quarter of an hour on Linux, before the system gives up.
//!
//! Giving up sooner after a fixed time would also end the connections that
//! a network gone for a few minutes comes back to. What tells the two apart
//! is another connection between the same two addresses: while it hears from
//! there, one that sends again and hears nothing is forgotten. Nothing more
//! is sent to find out, and nothing is read until a connection is made to an
//! address that has others.
use crate::tcp_info::{TcpInfo, TcpPath};
use std::{
    collections::{HashMap, hash_map::Entry},
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};
use tokio::time::Instant;

/// Minimum time between looks at the same two addresses, even during a
/// burst of connections. The first look after a quiet period is immediate.
const LOOK: Duration = Duration::from_secs(2);
/// Give forwarding tasks a turn between batches of socket queries.
const BATCH: usize = 128;
/// How close before and after a retransmission another connection has to hear
/// something for the network to have worked when it was sent.
const NEAR: Duration = Duration::from_secs(5);
/// How long after that retransmission an answer may still come. One that
/// first went unanswered because the network was gone, for as long as
/// [`NEAR`] lets pass, is sent once more by then.
const SILENCE: Duration = Duration::from_secs(15);
/// Without a word to any of them for so long, it is the network.
const NETWORK_GONE: Duration = Duration::from_secs(30);

/// This machine's address and the other end's: what lies between two of the
/// same is the same.
type Ends = (IpAddr, IpAddr);

/// The open connections by their [`Ends`].
#[derive(Default)]
pub(crate) struct Connections(Mutex<State>);

#[derive(Default)]
struct State {
    next: u64,
    ends: HashMap<Ends, Between>,
}

struct Between {
    paths: HashMap<u64, Weak<TcpPath>>,
    /// The most recent dial. Its ID distinguishes dials at the same instant.
    made: (u64, Instant),
    /// ID of the dial that started the watch. An old timer must not touch a
    /// new group that happens to have the same addresses.
    watcher: Option<u64>,
    next_look: Instant,
}

/// Takes a connection out of [`Connections`] when its socket closes.
pub(crate) struct Listed {
    all: Weak<Connections>,
    ends: Ends,
    id: u64,
}

impl std::fmt::Debug for Listed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Listed")
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        if let Some(all) = self.all.upgrade() {
            let mut state = all.lock();
            if let Entry::Occupied(mut between) = state.ends.entry(self.ends) {
                between.get_mut().paths.remove(&self.id);
                if between.get().paths.is_empty() {
                    between.remove();
                }
            }
        }
    }
}

impl Connections {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `path` was just made, which shows that the network leads there:
    /// watches the others for as long as one of them hears nothing.
    pub(crate) fn made(self: &Arc<Self>, path: &Arc<TcpPath>, local: IpAddr, remote: IpAddr) {
        let ends = (local.to_canonical(), remote.to_canonical());
        let mut state = self.lock();
        let now = Instant::now();
        let id = state.next;
        state.next += 1;
        let between = state.ends.entry(ends).or_insert_with(|| Between {
            paths: HashMap::new(),
            made: (id, now),
            watcher: None,
            next_look: now,
        });
        between.paths.insert(id, Arc::downgrade(path));
        between.made = (id, now);
        let watch = (between.paths.len() > 1 && between.watcher.is_none()).then(|| {
            between.watcher = Some(id);
            between.next_look
        });
        drop(state);
        path.list(Listed {
            all: Arc::downgrade(self),
            ends,
            id,
        });
        if let Some(at) = watch {
            tokio::spawn(watch_over(Arc::downgrade(self), ends, id, at));
        }
    }

    /// Looks at the connections between `ends` and gives up those that are
    /// forgotten. Returns whether to look again.
    async fn look(&self, ends: Ends, watcher: u64, memory: &mut Memory) -> bool {
        let (made, paths) = {
            let state = self.lock();
            let Some(between) = state.ends.get(&ends) else {
                return false;
            };
            if between.watcher != Some(watcher) {
                return false;
            }
            (between.made, between.paths.clone())
        };
        let now = Instant::now();
        let mut readings = HashMap::with_capacity(paths.len());
        for (i, (id, path)) in paths.iter().enumerate() {
            if i != 0 && i.is_multiple_of(BATCH) {
                tokio::task::yield_now().await;
            }
            if let Some(info) = path.upgrade().and_then(|p| p.info())
                && let Some(reading) = Reading::of(&info)
            {
                readings.insert(*id, reading);
            }
        }
        let forgotten = memory.look(now, made.1, &readings);
        for (i, id) in forgotten.into_iter().enumerate() {
            if i != 0 && i.is_multiple_of(BATCH) {
                tokio::task::yield_now().await;
            }
            // The socket may have made progress while we sampled the rest.
            if let Some(path) = paths[&id].upgrade()
                && let Some(info) = path.info()
                && info.unacked > 0
                && info.heard == Some(readings[&id].heard)
            {
                path.give_up();
            }
        }
        let waiting = memory.waiting(now);
        let mut state = self.lock();
        let Some(between) = state.ends.get_mut(&ends) else {
            return false;
        };
        if between.watcher != Some(watcher) {
            return false;
        }
        // A dial during the scan needs a look too, even if all readings
        // were healthy. Later dials share the deadline, never postpone it.
        let again = between.made.0 != made.0 || waiting;
        if !again {
            between.watcher = None;
            between.next_look = Instant::now() + LOOK;
        }
        again
    }
}

async fn watch_over(all: Weak<Connections>, ends: Ends, watcher: u64, at: Instant) {
    if at > Instant::now() {
        tokio::time::sleep_until(at).await;
    }
    let mut memory = Memory::default();
    while let Some(connections) = all.upgrade() {
        if !connections.look(ends, watcher, &mut memory).await {
            break;
        }
        drop(connections);
        tokio::time::sleep(LOOK).await;
    }
}

/// What a look sees of a connection.
#[derive(Clone, Copy)]
struct Reading {
    unacked: bool,
    retransmitted: u64,
    heard: u64,
}

impl Reading {
    fn of(info: &TcpInfo) -> Option<Self> {
        Some(Self {
            unacked: info.unacked > 0,
            retransmitted: info.retransmitted,
            heard: info.heard?,
        })
    }
}

/// A connection as the last look saw it.
struct Seen {
    last: Reading,
    /// Sent something and heard nothing since the look before.
    silent: bool,
    again: Option<Again>,
}

/// A retransmission that would have been answered.
struct Again {
    at: Instant,
    /// Whether another connection heard something after it, too.
    proven: bool,
}

/// What the looks at the connections between the same ends saw so far.
#[derive(Default)]
struct Memory {
    seen: HashMap<u64, Seen>,
    /// When the last look was at which any of them had heard something.
    heard: Option<Instant>,
}

impl Memory {
    /// Returns the connections that are forgotten. `made` is when the last
    /// one was made.
    fn look(&mut self, now: Instant, made: Instant, readings: &HashMap<u64, Reading>) -> Vec<u64> {
        let before = self.heard;
        self.seen.retain(|id, _| readings.contains_key(id));
        let received = readings.iter().any(|(id, reading)| {
            self.seen
                .get(id)
                .is_some_and(|seen| seen.last.heard != reading.heard)
        });
        // A dial may have waited for the next look. Credit it at the time
        // it succeeded, not when the timer fired.
        let heard = received || before.is_none_or(|last| made > last);
        if heard {
            self.heard = Some(if received { now } else { made });
        }
        let near = |then: Instant| now.duration_since(then) <= NEAR;
        let mut forgotten = Vec::new();
        for (id, reading) in readings {
            let Some(seen) = self.seen.get_mut(id) else {
                let last = *reading;
                self.seen.insert(
                    *id,
                    Seen {
                        last,
                        silent: last.unacked,
                        again: None,
                    },
                );
                continue;
            };
            let last = std::mem::replace(&mut seen.last, *reading);
            seen.silent = reading.unacked && last.heard == reading.heard;
            if !seen.silent {
                seen.again = None;
                continue;
            }
            if let Some(again) = &mut seen.again {
                again.proven |= heard;
                if !again.proven && !near(again.at) {
                    seen.again = None;
                }
            }
            match &seen.again {
                Some(again) if again.proven => {
                    if now.duration_since(again.at) >= SILENCE {
                        forgotten.push(*id);
                    }
                }
                Some(_) => {}
                None => {
                    if reading.retransmitted > last.retransmitted && before.is_some_and(near) {
                        seen.again = Some(Again {
                            at: now,
                            proven: false,
                        });
                    }
                }
            }
        }
        forgotten
    }

    /// Whether one of them may still turn out to be forgotten.
    fn waiting(&self, now: Instant) -> bool {
        self.seen.values().any(|seen| seen.silent)
            && self
                .heard
                .is_some_and(|heard| now.duration_since(heard) < NETWORK_GONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    use {
        crate::{DialOptions, EgressPolicy, SystemDialer},
        rivulet_core::{
            addr::{DomainName, Target},
            buf::BufPool,
            cancel::CancellationToken,
            component::{BoxFuture, Dialer, ResolveStrategy, Resolver},
            error::FlowError,
            flow::{FlowContext, Network},
            generation::Generation,
            stream::Duplex,
            tag::Tag,
        },
        std::future::poll_fn,
        tokio::{io::AsyncWriteExt, net::TcpListener},
    };

    /// A TCP connection as its counters show it: what it sends goes again
    /// after `first`, then after twice as long, up to two minutes.
    struct Sender {
        first: f64,
        /// When it sent what is not answered yet.
        since: Option<f64>,
        next: f64,
        wait: f64,
        reading: Reading,
    }

    impl Sender {
        fn new(first: f64) -> Self {
            let reading = Reading {
                unacked: false,
                retransmitted: 0,
                heard: 0,
            };
            Self {
                first,
                since: None,
                next: 0.0,
                wait: 0.0,
                reading,
            }
        }
        /// Sends at `now` unless something is on the way already.
        fn send(&mut self, now: f64, works: bool) {
            if self.since.is_none() {
                self.since = Some(now);
                self.wait = self.first;
                self.next = now + self.first;
                self.reading.unacked = true;
                self.arrives(works);
            }
        }
        fn arrives(&mut self, works: bool) {
            if works {
                self.since = None;
                self.reading.unacked = false;
                self.reading.heard += 1;
            }
        }
        fn tick(&mut self, now: f64, works: bool) {
            if self.since.is_some() && now >= self.next {
                self.wait = (self.wait * 2.0).min(120.0);
                self.next = now + self.wait;
                self.reading.retransmitted += 1;
                self.arrives(works);
            }
        }
    }

    /// Runs an old connection beside others for `length` seconds and
    /// returns when it was taken for forgotten. `works` says when the
    /// network does; the old one is known to it only if `known`.
    fn run(
        first: f64,
        sends: f64,
        length: f64,
        known: bool,
        works: impl Fn(f64) -> bool,
    ) -> Option<f64> {
        let start = Instant::now();
        let at = |now: f64| start + Duration::from_secs_f64(now);
        let mut memory = Memory::default();
        let mut old = Sender::new(first);
        let mut other = Sender::new(first);
        let (mut made, mut look) = (0.0, 0.0);
        // Steps of a tenth of a second: as fine as the shortest wait needs.
        for step in 0..(length * 10.0) as u32 {
            let now = f64::from(step) / 10.0;
            old.tick(now, known && works(now));
            other.tick(now, works(now));
            if now >= sends {
                old.send(now, known && works(now));
            }
            // The other one is in use, and new ones are made when it works.
            if step % 10 == 0 {
                other.send(now, works(now));
                if works(now) {
                    made = now;
                }
            }
            if now >= look {
                // A timer is late, never early.
                look = now + 2.1;
                let readings = HashMap::from([(1, old.reading), (2, other.reading)]);
                if !memory.look(at(now), at(made), &readings).is_empty() {
                    return Some(now);
                }
            }
        }
        None
    }

    #[test]
    fn a_connection_the_router_forgot_is_found() {
        for first in [0.2, 1.0, 3.0] {
            let found = run(first, 5.0, 60.0, false, |_| true).expect("found");
            assert!(found < 5.0 + first + 22.0, "{first}: after {found}");
        }
    }

    /// The router was gone for a while first: only a retransmission after
    /// that tells.
    #[test]
    fn a_connection_a_restarted_router_forgot_is_found() {
        for gone in [30.0, 60.0, 120.0] {
            let back = 5.0 + gone;
            let found = run(0.2, 5.0, 600.0, false, |now| now < 5.0 || now >= back);
            let found = found.expect("found");
            // As long as it was gone, at most, until it is sent again.
            assert!(
                found > back && found < back + gone + 25.0,
                "{gone}: {found}"
            );
        }
    }

    #[test]
    fn a_network_gone_for_a_while_ends_no_connection() {
        let lengths = (1..60).map(f64::from).chain([90.0, 180.0, 240.0]);
        for gone in lengths {
            for first in [0.2, 0.5, 1.0, 3.0] {
                // Sent at any moment around when the network goes.
                for sends in [4.0, 4.9, 5.0, 5.3, 6.1, 7.7, 9.0, 12.0] {
                    let back = 5.0 + gone;
                    let works = |now: f64| now < 5.0 || now >= back;
                    let found = run(first, sends, back + 200.0, true, works);
                    assert_eq!(found, None, "gone {gone}, first {first}, sent {sends}");
                }
            }
        }
    }

    /// Coalescing looks must not make old evidence of a working network
    /// appear recent enough to condemn a connection.
    #[test]
    fn delayed_look_keeps_the_time_of_the_dial() {
        let start = Instant::now();
        let mut memory = Memory::default();
        let mut old = Sender::new(1.0);
        old.send(0.0, false);
        let baseline = HashMap::from([(1, old.reading)]);
        memory.look(start + LOOK, start, &baseline);

        // The dial was too early to corroborate this retransmission. A
        // successful dial afterwards alone does not rule out an outage.
        let retry = start + NEAR + LOOK / 2;
        old.reading.retransmitted += 1;
        let silent = HashMap::from([(1, old.reading)]);
        memory.look(retry, start, &silent);
        let later = retry + LOOK;
        memory.look(later, later, &silent);
        assert!(memory.look(retry + SILENCE, later, &silent).is_empty());
    }

    #[test]
    fn with_nobody_else_on_the_line_nothing_is_said() {
        let start = Instant::now();
        let mut memory = Memory::default();
        let mut old = Sender::new(0.2);
        old.send(0.0, false);
        for second in (0..60u32).step_by(2) {
            old.tick(f64::from(second), false);
            let now = start + Duration::from_secs(second.into());
            assert!(
                memory
                    .look(now, start, &HashMap::from([(1, old.reading)]))
                    .is_empty()
            );
        }
        let later = start + Duration::from_secs(60);
        assert!(!memory.waiting(later), "it is the network");
    }

    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    struct NoNames;
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    impl Resolver for NoNames {
        fn resolve<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            unreachable!("only addresses are dialed")
        }
    }

    /// Dials connections to a listener of its own.
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    struct Line {
        listener: TcpListener,
        target: Target,
        dial: SystemDialer,
        ctx: FlowContext,
    }

    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    impl Line {
        async fn new() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let target = Target::Socket(listener.local_addr().unwrap());
            let options = DialOptions {
                egress: EgressPolicy {
                    runtime: Some(Arc::default()),
                    ..Default::default()
                },
                ..Default::default()
            };
            Self {
                listener,
                dial: SystemDialer::new(
                    Arc::new(NoNames),
                    BufPool::new(1 << 20),
                    CancellationToken::new(),
                    options,
                ),
                ctx: FlowContext::new(
                    Network::Tcp,
                    Tag::new("test").unwrap(),
                    "127.0.0.1:0".parse().unwrap(),
                    target.clone(),
                    Generation(0),
                ),
                target,
            }
        }

        async fn connect(&self) -> (Duplex, tokio::net::TcpStream) {
            let dialed = self.dial.connect(&self.ctx, &self.target);
            let (ours, theirs) = tokio::join!(dialed, self.listener.accept());
            (ours.unwrap(), theirs.unwrap().0)
        }

        /// Another connection, in use for as long as the task runs.
        async fn other(&self) -> tokio::task::JoinHandle<()> {
            let (mut other, mut server) = self.connect().await;
            tokio::spawn(async move {
                loop {
                    server.write_all(b"news").await.unwrap();
                    poll_fn(|cx| other.recv.as_mut().poll_recv(cx))
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            })
        }
    }

    /// A burst shares one delayed look, even if another dial arrives just
    /// before it is due. After that, healthy sockets need no more looks.
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    #[tokio::test]
    async fn new_dials_share_a_deadline() {
        let all = Arc::new(Connections::default());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ends = (addr.ip(), addr.ip());
        let mut pairs = Vec::new();
        for _ in 0..4 {
            let (client, server) =
                tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
            let (stream, path) = crate::tcp::duplex(client.unwrap(), BufPool::new(1024), true);
            pairs.push((path, stream, server.unwrap()));
        }
        tokio::time::pause();
        let dial = |i: usize| all.made(&pairs[i].0, ends.0, ends.1);
        let watching = || all.lock().ends[&ends].watcher;
        let first = Instant::now();
        dial(0);
        dial(1);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(watching().is_none());
        dial(2);
        let timer = watching().unwrap();
        tokio::time::sleep_until(first + LOOK - Duration::from_millis(10)).await;
        assert_eq!(watching(), Some(timer));
        dial(3);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(watching().is_none());
        let next = all.lock().ends[&ends].next_look;
        assert!(next >= first + LOOK * 2);
        tokio::time::sleep(LOOK * 2).await;
        assert_eq!(all.lock().ends[&ends].next_look, next);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dial_during_a_batch_is_not_lost_or_taken_by_an_old_watch() {
        let all = Connections::default();
        let ip = IpAddr::from([127, 0, 0, 1]);
        let ends = (ip, ip);
        let now = Instant::now();
        // Expired paths still take a slot in the snapshot.
        let paths = (0..=BATCH as u64).map(|id| (id, Weak::new())).collect();
        all.lock().ends.insert(
            ends,
            Between {
                paths,
                made: (BATCH as u64, now),
                watcher: Some(1),
                next_look: now,
            },
        );
        let mut memory = Memory::default();
        let mut scan = std::pin::pin!(all.look(ends, 1, &mut memory));
        assert!(futures_util::poll!(&mut scan).is_pending());
        all.lock().ends.get_mut(&ends).unwrap().made = (BATCH as u64 + 1, now);
        assert!(scan.await, "even dials in the same clock tick count");

        let mut memory = Memory::default();
        let mut scan = std::pin::pin!(all.look(ends, 1, &mut memory));
        assert!(futures_util::poll!(&mut scan).is_pending());
        all.lock().ends.get_mut(&ends).unwrap().watcher = Some(2);
        assert!(!scan.await);
        assert_eq!(all.lock().ends[&ends].watcher, Some(2));
    }

    /// A connection the other end stopped answering, as after a router
    /// dropped its record: it fails once another one to the same address
    /// shows that the network works, not when the system gives up a quarter
    /// of an hour later.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_connection_the_network_forgot_fails() {
        let line = Line::new().await;
        let (mut old, peer) = line.connect().await;
        crate::tcp_info::tests::ignore_everything(&peer);
        let mut typed = BufPool::new(1 << 10).allocate(0, 5, 0);
        typed.append(b"typed");
        old.send.as_mut().start_send(typed).unwrap();
        poll_fn(|cx| old.send.as_mut().poll_flush(cx))
            .await
            .unwrap();

        let start = std::time::Instant::now();
        let talk = line.other().await;
        let ended = tokio::time::timeout(
            Duration::from_secs(30),
            poll_fn(|cx| old.recv.as_mut().poll_recv(cx)),
        );
        let error = ended.await.expect("it fails").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(start.elapsed() > Duration::from_secs(10), "not at once");
        assert!(!talk.is_finished(), "the other one goes on");
        talk.abort();
    }

    /// The other end is there but takes nothing for a while: asking whether
    /// it has room again is not sending again.
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    #[tokio::test]
    async fn a_connection_whose_other_end_does_not_read_stays() {
        let line = Line::new().await;
        let (mut old, _peer) = line.connect().await;
        let pool = BufPool::new(1 << 20);
        let full = async {
            loop {
                let mut chunk = pool.allocate(0, 16 << 10, 0);
                chunk.append(&[0; 16 << 10]);
                old.send.as_mut().start_send(chunk).unwrap();
                poll_fn(|cx| old.send.as_mut().poll_ready(cx))
                    .await
                    .unwrap();
            }
        };
        let full = tokio::time::timeout(Duration::from_secs(1), full);
        full.await.expect_err("it takes no more");

        let talk = line.other().await;
        let ended = tokio::time::timeout(
            Duration::from_secs(30),
            poll_fn(|cx| old.recv.as_mut().poll_recv(cx)),
        );
        assert!(ended.await.is_err(), "it goes on");
        assert!(!talk.is_finished());
        talk.abort();
    }
}
