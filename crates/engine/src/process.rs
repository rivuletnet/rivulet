//! Attribution of a local proxy client or a TUN flow to its process: on
//! demand when a rule needs it, and in batches for every flow otherwise.
/// The system's own answer: which program holds a socket.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux", windows)),
    path = "process/mobile.rs"
)]
mod desktop;
#[cfg(any(target_os = "macos", windows))]
mod foreground;

use crate::flows::FlowEntry;
use rivulet_core::{
    addr::Target,
    flow::{FlowContext, Network},
};
use rivulet_route::{ProcessIdentity, ProcessObservation};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, OnceCell, Semaphore},
    time::Instant,
};

pub(crate) use desktop::app_name;
#[cfg(target_os = "macos")]
pub use desktop::pid_path;

type Result<T> = std::result::Result<T, &'static str>;

/// The platform callback that identifies an Android connection's owner.
pub type FindPackage = Arc<dyn Fn(u8, SocketAddr, SocketAddr) -> Option<String> + Send + Sync>;

#[derive(Clone, Copy)]
pub(crate) struct Socket {
    pub(crate) protocol: u8,
    pub(crate) source: SocketAddr,
    pub(crate) destination: SocketAddr,
}

impl Socket {
    pub(crate) fn new(ctx: &FlowContext, tun: bool) -> Result<Self> {
        let source = ctx.source;
        if tun {
            let Target::Socket(destination) = *ctx.original_target() else {
                return Err("process_no_socket");
            };
            let protocol = match ctx.network {
                Network::Tcp => 6,
                Network::Udp => 17,
                _ => return Err("process_unsupported_protocol"),
            };
            return Ok(Self {
                protocol,
                source,
                destination,
            });
        }
        if !source.ip().to_canonical().is_loopback() {
            return Err("process_not_local");
        }
        let destination = ctx.proxy_client_endpoint.ok_or("process_no_socket")?;
        // For SOCKS5 UDP, attribute its association's TCP control socket.
        Ok(Self {
            protocol: 6,
            source,
            destination,
        })
    }
}

pub(crate) type SessionLookup = OnceCell<Arc<ProcessObservation>>;

/// A desktop batch that took `d` delays the next one by `d` times this, so
/// lookups use at most 2% of a core whatever the connection rate and however
/// expensive they get. Where they are cheap the next is soon: many
/// connections are over in a few milliseconds, and nobody can tell then whose
/// they were.
const COST_SPACING: u32 = 50;
/// How much of that a quiet time saves up: a page opens dozens of connections
/// at once, and the ones that fail are over at once.
const SAVED: Duration = Duration::from_secs(5);
/// Batches of the Android callback are this far apart.
const ANDROID_INTERVAL: Duration = Duration::from_millis(250);
/// How long a flow that failed at once is kept from its app for its owner to
/// be found: the app closes the socket as soon as it hears.
const PATIENCE: Duration = Duration::from_millis(50);
/// Sockets waiting longer than this when their batch starts are given up.
const STALE: Duration = Duration::from_secs(1);
/// Sockets that may wait; flows beyond stay unattributed.
const QUEUE: usize = 4096;
/// The Android callback answers one socket at a time: at most this many a
/// batch (200 a second), the rest waiting for the next.
const ANDROID_BATCH: usize = 50;
/// Includes waiting for a blocking slot and the platform lookup itself.
const LOOKUP_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone)]
pub(crate) struct ProcessLookup {
    slots: Arc<Semaphore>,
    shared: Arc<Shared>,
}

/// Counters, and the sockets waiting for attribution.
#[derive(Default)]
struct Shared {
    attempts: AtomicU64,
    failures: AtomicU64,
    batches: AtomicU64,
    queue: Mutex<Queue>,
    // Separate tables so a slow fallback for one protocol cannot delay the other.
    #[cfg(any(target_os = "macos", windows))]
    tcp: foreground::Table,
    #[cfg(any(target_os = "macos", windows))]
    udp: foreground::Table,
    /// A batch ended.
    answered: Notify,
}

/// A socket's place among all that were ever queued.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ticket(u64);

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Waiting>,
    /// A worker task is draining the queue.
    running: bool,
    /// When the next batch may start: what the ones before cost is made up
    /// for by then.
    next: Option<Instant>,
    /// Sockets queued, those whose batch started and those whose batch
    /// ended, in the same order.
    queued: u64,
    taken: u64,
    answered: u64,
}

impl Queue {
    /// Puts the next batch off by `rest` for one that started at `at`, less
    /// what was saved up by then.
    fn spend(&mut self, at: Instant, rest: Duration) {
        let saved = at.checked_sub(SAVED).unwrap_or(at);
        self.next = Some(self.next.map_or(saved, |next| next.max(saved)) + rest);
    }
}

struct Waiting {
    socket: Socket,
    owner: Waiter,
    since: Instant,
}

/// Who learns a socket's owner.
enum Waiter {
    /// A flow, unless it ended first.
    Flow(Weak<FlowEntry>),
    /// Told the owner when found, whether or not the flow still runs.
    Told(Found),
}

/// What to do with the owner found.
type Found = Box<dyn FnOnce(ProcessIdentity) + Send>;

/// A waiter whose answer is still wanted.
enum Live {
    Flow(Arc<FlowEntry>),
    Told(Found),
}

impl Waiter {
    fn live(self) -> Option<Live> {
        match self {
            Waiter::Flow(flow) => flow.upgrade().map(Live::Flow),
            Waiter::Told(found) => Some(Live::Told(found)),
        }
    }
}

impl Default for ProcessLookup {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(4)),
            shared: Arc::default(),
        }
    }
}

impl ProcessLookup {
    /// Sockets looked up, failed lookups and attribution batches.
    pub(crate) fn counts(&self) -> (u64, u64, u64) {
        (
            self.shared.attempts.load(Ordering::Relaxed),
            self.shared.failures.load(Ordering::Relaxed),
            self.shared.batches.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn supported(package: Option<&FindPackage>) -> bool {
        package.is_some() || desktop::SUPPORTED
    }

    pub(crate) async fn observe(
        &self,
        socket: Socket,
        package: Option<&FindPackage>,
    ) -> Arc<ProcessObservation> {
        let start = Instant::now();
        self.shared.attempts.fetch_add(1, Ordering::Relaxed);
        let deadline = start + LOOKUP_TIMEOUT;
        let result = tokio::time::timeout_at(deadline, async {
            if let Some(package) = package.cloned() {
                return self.blocking_owner(move || android(&package, socket)).await;
            }
            #[cfg(any(target_os = "macos", windows))]
            {
                self.table_owner(socket, deadline).await
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            {
                self.blocking_owner(move || desktop::owner(socket)).await
            }
        })
        .await
        .unwrap_or(Err("process_lookup_timeout"));
        if result.is_err() {
            self.shared.failures.fetch_add(1, Ordering::Relaxed);
        }
        Arc::new(ProcessObservation {
            result,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }

    async fn blocking_owner(
        &self,
        lookup: impl FnOnce() -> Result<ProcessIdentity> + Send + 'static,
    ) -> Result<ProcessIdentity> {
        // A timed-out blocking call keeps its permit until it actually exits.
        let permit = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "process_lookup_failed")?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            lookup()
        })
        .await
        .map_err(|_| "process_lookup_failed")?
    }

    /// Finds the owner of `flow`'s socket off its path: queued, and looked
    /// up together with the other sockets waiting, in batches as far apart as
    /// their cost asks ([`COST_SPACING`]). The flow learns its owner when its batch
    /// ends, unless it ended first. Nothing runs while nothing waits.
    pub(crate) fn attribute(
        &self,
        socket: Socket,
        flow: &Arc<FlowEntry>,
        package: Option<&FindPackage>,
    ) -> Option<Ticket> {
        self.queue(socket, Waiter::Flow(Arc::downgrade(flow)), package)
    }

    /// Waits for the answer to `ticket`, at most [`PATIENCE`]. For a flow
    /// that is about to end, before its app hears of it.
    pub(crate) async fn wait(&self, ticket: Ticket) {
        let deadline = Instant::now() + PATIENCE;
        let answered = self.shared.answered.notified();
        tokio::pin!(answered);
        loop {
            answered.as_mut().enable();
            {
                let queue = self.shared.queue.lock().unwrap();
                let late = queue.taken <= ticket.0 && queue.next.is_some_and(|n| n > deadline);
                if queue.answered > ticket.0 || late {
                    return;
                }
            }
            if tokio::time::timeout_at(deadline, answered.as_mut())
                .await
                .is_err()
            {
                return;
            }
            answered.set(self.shared.answered.notified());
        }
    }

    /// Looks for the owner of `socket` in a batch, like
    /// [`attribute`](Self::attribute), and calls `found` with it, also when
    /// its flow is over by then. Nothing waits: a socket its client closed
    /// before the batch has no owner left to find.
    pub(crate) fn tell(
        &self,
        socket: Socket,
        package: Option<&FindPackage>,
        found: impl FnOnce(ProcessIdentity) + Send + 'static,
    ) {
        let _ = self.queue(socket, Waiter::Told(Box::new(found)), package);
    }

    fn queue(
        &self,
        socket: Socket,
        owner: Waiter,
        package: Option<&FindPackage>,
    ) -> Option<Ticket> {
        let mut queue = self.shared.queue.lock().unwrap();
        if queue.waiting.len() >= QUEUE {
            drop(queue);
            self.shared.failures.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let ticket = Ticket(queue.queued);
        queue.queued += 1;
        queue.waiting.push_back(Waiting {
            socket,
            owner,
            since: Instant::now(),
        });
        if queue.running {
            return Some(ticket);
        }
        queue.running = true;
        drop(queue);
        tokio::spawn(drain(self.shared.clone(), package.cloned()));
        Some(ticket)
    }
}

/// Runs batches until the queue is empty.
async fn drain(shared: Arc<Shared>, package: Option<FindPackage>) {
    loop {
        let mut live = Vec::new();
        let mut failures = 0;
        let mut taken = 0;
        let now;
        let sleep = {
            let mut queue = shared.queue.lock().unwrap();
            now = Instant::now();
            if queue.waiting.is_empty() {
                queue.running = false;
                return;
            }
            if let Some(next) = queue.next.filter(|&next| next > now) {
                Some(next)
            } else {
                // Every dequeued ticket advances the watermark. Only actual
                // callbacks use up the Android batch and its interval.
                while package.is_none() || live.len() < ANDROID_BATCH {
                    let Some(waiting) = queue.waiting.pop_front() else {
                        break;
                    };
                    taken += 1;
                    let Some(owner) = waiting.owner.live() else {
                        continue;
                    };
                    if now.duration_since(waiting.since) > STALE {
                        failures += 1;
                    } else {
                        live.push((owner, waiting.socket));
                    }
                }
                queue.taken += taken;
                if package.is_some() && !live.is_empty() {
                    queue.next = Some(now + ANDROID_INTERVAL);
                }
                None
            }
        };
        if let Some(next) = sleep {
            tokio::time::sleep_until(next).await;
            continue;
        }
        if live.is_empty() {
            shared.failures.fetch_add(failures, Ordering::Relaxed);
            shared.end_batch(taken);
            continue;
        }
        shared.batches.fetch_add(1, Ordering::Relaxed);
        let sockets: Vec<Socket> = live.iter().map(|(_, socket)| *socket).collect();
        let desktop = package.is_none();
        let package = package.clone();
        let found = tokio::task::spawn_blocking(move || batch_owners(&sockets, package.as_ref()))
            .await
            .unwrap_or_default();
        if desktop {
            let rest = now.elapsed() * COST_SPACING;
            shared.queue.lock().unwrap().spend(now, rest);
        }
        let mut failed = failures;
        shared
            .attempts
            .fetch_add(live.len() as u64, Ordering::Relaxed);
        for (i, (owner, _)) in live.into_iter().enumerate() {
            let identity = match found.get(i) {
                Some(Ok(identity)) => Some(identity.clone()),
                _ => {
                    failed += 1;
                    None
                }
            };
            match owner {
                Live::Flow(flow) => {
                    if let Some(identity) = identity {
                        flow.note_owner(Arc::new(identity));
                    }
                }
                Live::Told(found) => {
                    if let Some(identity) = identity {
                        found(identity);
                    }
                }
            }
        }
        shared.failures.fetch_add(failed, Ordering::Relaxed);
        shared.end_batch(taken);
    }
}

impl Shared {
    fn end_batch(&self, sockets: u64) {
        self.queue.lock().unwrap().answered += sockets;
        self.answered.notify_waiters();
    }
}

/// The owners of `sockets`, by the platform's batch lookup.
fn batch_owners(sockets: &[Socket], package: Option<&FindPackage>) -> Vec<Result<ProcessIdentity>> {
    match package {
        Some(package) => sockets.iter().map(|s| android(package, *s)).collect(),
        None => desktop::owners(sockets),
    }
}

fn android(package: &FindPackage, socket: Socket) -> Result<ProcessIdentity> {
    package(socket.protocol, socket.source, socket.destination)
        .filter(|name| !name.is_empty())
        .map(|package| ProcessIdentity {
            package: Some(package),
            ..ProcessIdentity::default()
        })
        .ok_or("process_owner_not_found")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::RouteInfo;
    use rivulet_control::types::{FlowState, Network, RouteSummary};
    use rivulet_core::{cancel::CancellationToken, tag::Tag};

    fn flow(id: u64) -> Arc<FlowEntry> {
        Arc::new(FlowEntry::new(
            id,
            1,
            Tag::new("tun").unwrap(),
            "10.0.0.2:40000".parse().unwrap(),
            "192.0.2.1:443".into(),
            Network::Tcp,
            CancellationToken::new(),
            RouteInfo {
                summary: RouteSummary {
                    adaptations: Vec::new(),
                    kernel: None,
                    fact_keys: Vec::new(),
                    outbound: "direct".into(),
                    reason: "final".into(),
                    selectors: Vec::new(),
                },
                chain: Vec::new(),
                selectors: Vec::new(),
                explain: None,
                resolution: None,
            },
            FlowState::Established,
        ))
    }

    pub(super) fn socket(port: u16) -> Socket {
        Socket {
            protocol: 6,
            source: SocketAddr::from(([10, 0, 0, 2], port)),
            destination: "192.0.2.1:443".parse().unwrap(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn attributes_queued_flows_in_few_batches() {
        let calls = Arc::new(AtomicU64::new(0));
        let counted = calls.clone();
        let package: FindPackage = Arc::new(move |_, source, _| {
            counted.fetch_add(1, Ordering::Relaxed);
            Some(format!("app.{}", source.port()))
        });
        let lookup = ProcessLookup::default();
        let flows: Vec<_> = (0..120).map(flow).collect();
        for (i, flow) in flows.iter().enumerate() {
            let _ = lookup.attribute(socket(1000 + i as u16), flow, Some(&package));
        }
        // An ended flow is not looked up.
        let _ = lookup.attribute(socket(2000), &flow(999), Some(&package));
        while lookup.shared.queue.lock().unwrap().running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for (i, flow) in flows.iter().enumerate() {
            assert_eq!(flow.app(), Some(format!("app.{}", 1000 + i)));
            assert!(flow.take_unannounced_owner());
        }
        assert_eq!(calls.load(Ordering::Relaxed), 120);
        // 50 a batch, 250 ms apart.
        assert_eq!(lookup.counts(), (120, 0, 3));
    }

    #[tokio::test(start_paused = true)]
    async fn expired_and_ended_flows_do_not_spend_android_callbacks() {
        let lookup = ProcessLookup::default();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let counted = calls.clone();
        let package: FindPackage = Arc::new(move |_, source, _| {
            counted.lock().unwrap().push(source.port());
            Some(format!("app.{}", source.port()))
        });
        let stale = QUEUE - ANDROID_BATCH - 2;
        for _ in 0..stale {
            lookup.tell(socket(1), Some(&package), |_| panic!("expired"));
        }
        for waiting in &mut lookup.shared.queue.lock().unwrap().waiting {
            waiting.since -= STALE + Duration::from_millis(1);
        }
        let _ = lookup.attribute(socket(2), &flow(0), Some(&package));
        let flows: Vec<_> = (0..=ANDROID_BATCH as u64).map(flow).collect();
        let start = Instant::now();
        let mut tickets = Vec::new();
        for (i, flow) in flows.iter().enumerate() {
            let ticket = lookup.attribute(socket(1000 + i as u16), flow, Some(&package));
            tickets.push(ticket.unwrap());
        }
        lookup.wait(tickets[ANDROID_BATCH - 1]).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(lookup.counts(), (ANDROID_BATCH as u64, stale as u64, 1));
        assert_eq!(flows[0].app().as_deref(), Some("app.1000"));
        {
            let queue = lookup.shared.queue.lock().unwrap();
            assert_eq!(queue.taken, tickets[ANDROID_BATCH].0);
            assert_eq!(queue.answered, queue.taken);
            assert_eq!(queue.next, Some(start + ANDROID_INTERVAL));
        }
        lookup.wait(tickets[ANDROID_BATCH]).await;
        assert_eq!(flows[ANDROID_BATCH].app(), None);
        tokio::time::advance(ANDROID_INTERVAL).await;
        lookup.wait(tickets[ANDROID_BATCH]).await;
        assert_eq!(lookup.counts(), (ANDROID_BATCH as u64 + 1, stale as u64, 2));
        assert_eq!(lookup.shared.queue.lock().unwrap().answered, QUEUE as u64);
        assert_eq!(
            *calls.lock().unwrap(),
            (1000..=1000 + ANDROID_BATCH as u16).collect::<Vec<_>>()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_expired_only_queue_leaves_the_next_android_batch_ready() {
        let lookup = ProcessLookup::default();
        let package: FindPackage = Arc::new(|_, _, _| Some("live".into()));
        let first = flow(1);
        let ticket = lookup.attribute(socket(1), &first, Some(&package)).unwrap();
        lookup.shared.queue.lock().unwrap().waiting[0].since -= STALE * 2;
        lookup.wait(ticket).await;
        assert_eq!(lookup.counts(), (0, 1, 0));
        assert_eq!(first.app(), None);
        let second = flow(2);
        let ticket = lookup
            .attribute(socket(2), &second, Some(&package))
            .unwrap();
        lookup.wait(ticket).await;
        assert_eq!(second.app().as_deref(), Some("live"));
        assert_eq!(lookup.counts(), (1, 1, 1));
    }

    /// A refused flow hears its owner from the batch, with the flows
    /// queued alongside it, and hears nothing when none was found.
    #[tokio::test(start_paused = true)]
    async fn a_refused_flow_hears_its_owner_from_the_batch() {
        let package: FindPackage = Arc::new(|_, source, _| {
            (source.port() != 1001).then(|| format!("app.{}", source.port()))
        });
        let lookup = ProcessLookup::default();
        let flow = flow(1);
        let _ = lookup.attribute(socket(1000), &flow, Some(&package));
        let heard = Arc::new(Mutex::new(Vec::new()));
        for port in [1002, 1001] {
            let heard = heard.clone();
            lookup.tell(socket(port), Some(&package), move |owner| {
                heard.lock().unwrap().push((port, owner.package));
            });
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(
            *heard.lock().unwrap(),
            [(1002, Some("app.1002".to_owned()))]
        );
        assert_eq!(flow.app().as_deref(), Some("app.1000"));
        assert_eq!(lookup.counts(), (3, 1, 1));
    }

    /// A flow that fails at once waits for the batch under way, and no
    /// longer than its app would notice.
    #[tokio::test]
    async fn a_flow_about_to_end_waits_briefly_for_its_owner() {
        let package: FindPackage = Arc::new(|_, _, _| Some("app".into()));
        let lookup = ProcessLookup::default();
        let (first, second) = (flow(1), flow(2));
        let ticket = lookup.attribute(socket(1000), &first, Some(&package));
        let start = Instant::now();
        lookup.wait(ticket.unwrap()).await;
        assert_eq!(first.app().as_deref(), Some("app"));
        assert!(start.elapsed() < PATIENCE);
        // Answered already.
        lookup.wait(ticket.unwrap()).await;
        // The callback's batches keep their distance: it is not waited for.
        let ticket = lookup.attribute(socket(1001), &second, Some(&package));
        lookup.wait(ticket.unwrap()).await;
        assert_eq!(second.app(), None);
        assert!(start.elapsed() <= PATIENCE);
    }

    /// The next batch waits until the cost of the last is made up for, and no
    /// longer; a flow about to end waits for one that is soon enough.
    #[tokio::test]
    async fn a_batch_starts_when_the_last_is_made_up_for() {
        let lookup = ProcessLookup::default();
        let flow = flow(1);
        let due = Instant::now() + Duration::from_millis(20);
        lookup.shared.queue.lock().unwrap().next = Some(due);
        let ticket = lookup.attribute(socket(1000), &flow, None);
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(lookup.counts().2, 0);
        lookup.wait(ticket.unwrap()).await;
        assert_eq!(lookup.counts().2, 1);
        assert!(Instant::now() >= due);
        // A dear one is not waited for.
        lookup.shared.queue.lock().unwrap().next = Some(Instant::now() + Duration::from_secs(1));
        let ticket = lookup.attribute(socket(1000), &flow, None);
        let asked = Instant::now();
        lookup.wait(ticket.unwrap()).await;
        assert!(asked.elapsed() < Duration::from_millis(5));
    }

    /// A burst after a quiet time runs batch after batch, and what it spends
    /// is still made up for.
    #[test]
    fn a_quiet_time_saves_up_for_a_burst() {
        let start = Instant::now() + SAVED;
        let mut queue = Queue::default();
        let rest = SAVED / 4;
        for _ in 0..4 {
            queue.spend(start, rest);
            assert!(queue.next.unwrap() <= start);
        }
        queue.spend(start, rest);
        assert_eq!(queue.next, Some(start + rest));
        // No more is saved up however long nothing happens.
        let later = start + SAVED * 100;
        queue.spend(later, SAVED * 2);
        assert_eq!(queue.next, Some(later + SAVED));
    }

    #[tokio::test(start_paused = true)]
    async fn routing_finds_the_owner_first() {
        let package: FindPackage = Arc::new(|_, _, _| Some("late".into()));
        let lookup = ProcessLookup::default();
        let flow = flow(1);
        flow.note_owner(Arc::new(ProcessIdentity {
            name: Some("early".into()),
            ..ProcessIdentity::default()
        }));
        let _ = lookup.attribute(socket(1000), &flow, Some(&package));
        while lookup.shared.queue.lock().unwrap().running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(flow.app().as_deref(), Some("early"));
    }
}
