//! An in-memory packet device: two connected [`MemQueue`]s, one for the
//! stack and one for the test driving it.
//!
//! The stack can wait for each end's [`Readiness`] like for a real device's.
//! On Unix it is one end of a socket pair: readable while the end has packets
//! to receive, and not writable while the opposite direction is full. Each direction can lose, duplicate, reorder and
//! delay packets, deterministically from a seed.
//!
//! A sent packet's [tail](rivulet_core::packet::Packet::tail) is joined to
//! its buffer, so the receiving end always gets one contiguous buffer.
use crate::{readiness::Signals, rng::Rng};
use rivulet_core::{
    buf::BufPool,
    packet::{GsoKind, OffloadCaps, Packet, PacketQueue, Readiness},
};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// Impairments applied to one direction. Decisions are made per packet in
/// the order: loss, then duplication, then reordering or delay.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Impairment {
    /// Probability that a packet is silently dropped.
    pub loss: f64,
    /// Probability that a packet is delivered twice.
    pub duplicate: f64,
    /// Probability that a packet is held back by `reorder_delay`, letting
    /// packets sent after it overtake it.
    pub reorder: f64,
    /// Extra hold time of a reordered packet.
    pub reorder_delay: Duration,
    /// Delay added to every packet.
    pub delay: Duration,
    /// Seed of the decisions.
    pub seed: u64,
}
impl Impairment {
    /// A perfect link.
    pub const fn none() -> Self {
        Self {
            loss: 0.0,
            duplicate: 0.0,
            reorder: 0.0,
            reorder_delay: Duration::from_millis(1),
            delay: Duration::ZERO,
            seed: 0,
        }
    }
    /// Sets the loss probability.
    pub const fn with_loss(mut self, p: f64) -> Self {
        self.loss = p;
        self
    }
    /// Sets the duplication probability.
    pub const fn with_duplicate(mut self, p: f64) -> Self {
        self.duplicate = p;
        self
    }
    /// Sets the reordering probability and hold time.
    pub const fn with_reorder(mut self, p: f64, hold: Duration) -> Self {
        self.reorder = p;
        self.reorder_delay = hold;
        self
    }
    /// Sets the delay added to every packet.
    pub const fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
    /// Sets the seed.
    pub const fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }
    fn needs_timer(&self) -> bool {
        self.delay > Duration::ZERO || self.reorder > 0.0
    }
}
impl Default for Impairment {
    fn default() -> Self {
        Self::none()
    }
}

/// Settings of a device pair.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct MemConfig {
    /// MTU both ends report.
    pub mtu: usize,
    /// Offload capabilities both ends report; packets carrying offload
    /// metadata the capabilities do not allow are rejected as malformed.
    pub offload: OffloadCaps,
    /// Packets each direction holds, including delayed ones, before senders
    /// see it as full.
    pub capacity: usize,
    /// Headroom of the buffers each end receives packets in.
    pub headroom: usize,
    /// Pool those buffers come from.
    pub pool: BufPool,
    /// Impairments from end `a` to end `b`.
    pub a_to_b: Impairment,
    /// Impairments from end `b` to end `a`.
    pub b_to_a: Impairment,
}
impl Default for MemConfig {
    fn default() -> Self {
        Self {
            mtu: 1500,
            offload: OffloadCaps::default(),
            capacity: 1024,
            headroom: 64,
            pool: BufPool::new(64 << 20),
            a_to_b: Impairment::none(),
            b_to_a: Impairment::none(),
        }
    }
}
impl MemConfig {
    /// Sets the MTU.
    pub fn with_mtu(mut self, mtu: usize) -> Self {
        self.mtu = mtu;
        self
    }
    /// Sets the offload capabilities.
    pub fn with_offload(mut self, offload: OffloadCaps) -> Self {
        self.offload = offload;
        self
    }
    /// Sets the per-direction capacity in packets.
    pub fn with_capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity.max(1);
        self
    }
    /// Sets the headroom of received buffers.
    pub fn with_headroom(mut self, headroom: usize) -> Self {
        self.headroom = headroom;
        self
    }
    /// Sets the impairments of each direction.
    pub fn with_impairments(mut self, a_to_b: Impairment, b_to_a: Impairment) -> Self {
        self.a_to_b = a_to_b;
        self.b_to_a = b_to_a;
        self
    }
}

/// Counters of the packets one end sent.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct MemStats {
    /// Packets accepted by `try_send`, including lost and rejected ones.
    pub sent: u64,
    /// Packets made available to the peer, duplicates included.
    pub delivered: u64,
    /// Packets dropped by the loss impairment.
    pub lost: u64,
    /// Extra copies made by the duplication impairment.
    pub duplicated: u64,
    /// Packets held back by the reordering impairment.
    pub reordered: u64,
    /// Packets rejected as malformed (too large, or unsupported offload).
    pub rejected: u64,
}

#[derive(Debug)]
struct Direction {
    inbox: VecDeque<Packet>,
    /// Packets held back, keyed by release time and a sequence number that
    /// keeps equal times in send order.
    delayed: BTreeMap<(Instant, u64), Packet>,
    seq: u64,
    /// Whether the receiver's readable token is present.
    readable: bool,
    /// Whether the sender's poll socket is filled.
    blocked: bool,
    rng: Rng,
    impairment: Impairment,
    stats: MemStats,
}
impl Direction {
    fn new(impairment: Impairment) -> Self {
        Self {
            inbox: VecDeque::new(),
            delayed: BTreeMap::new(),
            seq: 0,
            readable: false,
            blocked: false,
            rng: Rng::new(impairment.seed),
            impairment,
            stats: MemStats::default(),
        }
    }
    fn queued(&self) -> usize {
        self.inbox.len() + self.delayed.len()
    }
}

#[derive(Debug)]
struct State {
    /// `dirs[i]` carries packets sent by end `i` to end `1 - i`.
    dirs: [Direction; 2],
    shutdown: bool,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    /// Signalled whenever a packet becomes receivable or the timer must
    /// re-plan.
    changed: Condvar,
    signals: [Signals; 2],
    config: MemConfig,
    ends: AtomicUsize,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Moves delayed packets that are due into the inbox of direction `d`.
    fn release_due(&self, state: &mut State, d: usize, now: Instant) {
        let dir = &mut state.dirs[d];
        let mut released = false;
        while let Some(entry) = dir.delayed.first_entry() {
            if entry.key().0 > now {
                break;
            }
            dir.inbox.push_back(entry.remove());
            released = true;
        }
        if released && !dir.readable {
            self.signals[1 - d].signal_readable();
            dir.readable = true;
        }
    }
}

/// One end of an in-memory device.
#[derive(Debug)]
pub struct MemQueue {
    shared: Arc<Shared>,
    /// This end's index: it sends on `dirs[me]` and receives on `dirs[1 - me]`.
    me: usize,
}

/// Creates a connected pair of queues: `a` is conventionally given to the
/// stack and `b` kept by the test.
pub fn pair(config: MemConfig) -> io::Result<(MemQueue, MemQueue)> {
    let timer = config.a_to_b.needs_timer() || config.b_to_a.needs_timer();
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            dirs: [Direction::new(config.a_to_b), Direction::new(config.b_to_a)],
            shutdown: false,
        }),
        changed: Condvar::new(),
        signals: [Signals::new()?, Signals::new()?],
        config,
        ends: AtomicUsize::new(2),
    });
    if timer {
        let shared = shared.clone();
        thread::Builder::new()
            .name("mem-device-timer".into())
            .spawn(move || run_timer(&shared))?;
    }
    Ok((
        MemQueue {
            shared: shared.clone(),
            me: 0,
        },
        MemQueue { shared, me: 1 },
    ))
}

/// Releases delayed packets on time until both ends are gone.
fn run_timer(shared: &Shared) {
    let mut state = shared.lock();
    while !state.shutdown {
        let now = Instant::now();
        shared.release_due(&mut state, 0, now);
        shared.release_due(&mut state, 1, now);
        shared.changed.notify_all();
        let next = state
            .dirs
            .iter()
            .filter_map(|d| d.delayed.first_key_value().map(|(k, _)| k.0))
            .min();
        state = match next {
            Some(at) => {
                let wait = at.saturating_duration_since(Instant::now());
                shared
                    .changed
                    .wait_timeout(state, wait)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            }
            None => shared
                .changed
                .wait(state)
                .unwrap_or_else(|e| e.into_inner()),
        };
    }
}

impl MemQueue {
    /// Counters of the packets this end sent.
    pub fn stats(&self) -> MemStats {
        self.shared.lock().dirs[self.me].stats
    }
    /// Packets waiting to be received by this end, including delayed ones.
    pub fn pending(&self) -> usize {
        self.shared.lock().dirs[1 - self.me].queued()
    }
    /// Sends one packet, for test code. Fails with
    /// [`io::ErrorKind::WouldBlock`] when the direction is full.
    pub fn send(&mut self, packet: Packet) -> io::Result<()> {
        let mut batch = vec![packet];
        self.try_send(&mut batch).map(drop)
    }
    /// Waits up to `timeout` for a packet, for test code.
    pub fn recv_timeout(&mut self, timeout: Duration) -> Option<Packet> {
        let deadline = Instant::now() + timeout;
        let mut out = Vec::with_capacity(1);
        loop {
            if self.try_recv(&mut out, 1).is_ok() {
                return out.pop();
            }
            let state = self.shared.lock();
            if !state.dirs[1 - self.me].inbox.is_empty() {
                continue;
            }
            let wait = deadline.checked_duration_since(Instant::now())?;
            drop(
                self.shared
                    .changed
                    .wait_timeout(state, wait)
                    .unwrap_or_else(|e| e.into_inner()),
            );
        }
    }

    fn accepts(&self, packet: &Packet) -> bool {
        let config = &self.shared.config;
        let caps = &config.offload;
        let len = packet.len();
        let size_ok = match packet.offload.gso {
            None => len <= config.mtu,
            Some(gso) => {
                let allowed = match gso.kind {
                    GsoKind::Udp => caps.udp_gso,
                    _ => caps.tcp_gso,
                };
                allowed && len <= caps.max_packet
            }
        };
        size_ok && (packet.offload.checksum.is_none() || caps.checksum)
    }

    /// Copies a sent packet, tail included, into one receive buffer: a
    /// received packet never has a tail.
    fn copy(&self, packet: &Packet) -> Packet {
        let config = &self.shared.config;
        let mut buf = config.pool.allocate(config.headroom, packet.len(), 0);
        for part in packet.parts() {
            buf.append(part);
        }
        Packet::new(buf, packet.offload)
    }
}

impl PacketQueue for MemQueue {
    fn offload(&self) -> OffloadCaps {
        self.shared.config.offload
    }
    fn mtu(&self) -> usize {
        self.shared.config.mtu
    }
    fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        let shared = &*self.shared;
        let mut state = shared.lock();
        let d = 1 - self.me;
        shared.release_due(&mut state, d, Instant::now());
        let dir = &mut state.dirs[d];
        let n = max.min(dir.inbox.len());
        out.extend(dir.inbox.drain(..n));
        if dir.inbox.is_empty() && dir.readable {
            shared.signals[self.me].clear_readable();
            dir.readable = false;
        }
        if n > 0 && dir.blocked && dir.queued() < shared.config.capacity {
            shared.signals[d].unblock_writable();
            dir.blocked = false;
        }
        if n == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(n)
    }
    fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        let shared = &*self.shared;
        let capacity = shared.config.capacity;
        let mut state = shared.lock();
        let peer_gone = shared.ends.load(Ordering::Acquire) < 2;
        let now = Instant::now();
        let mut written = 0;
        let mut copies = Vec::new();
        for packet in packets.iter() {
            let dir = &mut state.dirs[self.me];
            if dir.queued() >= capacity {
                if !dir.blocked {
                    shared.signals[self.me].block_writable();
                    dir.blocked = true;
                }
                break;
            }
            written += 1;
            dir.stats.sent += 1;
            if !self.accepts(packet) {
                dir.stats.rejected += 1;
                continue;
            }
            let imp = dir.impairment;
            if peer_gone || dir.rng.chance(imp.loss) {
                dir.stats.lost += 1;
                continue;
            }
            copies.clear();
            copies.push(self.copy(packet));
            if dir.rng.chance(imp.duplicate) {
                dir.stats.duplicated += 1;
                copies.push(self.copy(packet));
            }
            for copy in copies.drain(..) {
                let hold = if dir.rng.chance(imp.reorder) {
                    dir.stats.reordered += 1;
                    imp.delay + imp.reorder_delay
                } else {
                    imp.delay
                };
                dir.stats.delivered += 1;
                if hold.is_zero() {
                    dir.inbox.push_back(copy);
                } else {
                    dir.seq += 1;
                    dir.delayed.insert((now + hold, dir.seq), copy);
                }
            }
        }
        let dir = &mut state.dirs[self.me];
        if !dir.inbox.is_empty() && !dir.readable {
            shared.signals[1 - self.me].signal_readable();
            dir.readable = true;
        }
        drop(state);
        shared.changed.notify_all();
        packets.drain(..written);
        if written == 0 && !packets.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(written)
    }
    fn readiness(&self) -> Readiness<'_> {
        self.shared.signals[self.me].readiness()
    }
}

impl Drop for MemQueue {
    fn drop(&mut self) {
        if self.shared.ends.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.shared.lock().shutdown = true;
            self.shared.changed.notify_all();
        }
    }
}
