//! System sleep and wake.
//!
//! - **Before sleep** the platform's notification ([`macos`]: IOKit's
//!   system power notifications; [`linux`]: logind's `PrepareForSleep`
//!   with a delay lock; [`windows`]: the power manager's) makes the engine write its state files, and the
//!   notification is answered as soon as that is done, or after
//!   [`SAVE_LIMIT`] at the latest, even if the engine never answers. A
//!   "can the system sleep?" question is always answered yes. No network
//!   operation happens here.
//! - **After waking** from a sleep of at least [`SHORT_SLEEP`] (from the
//!   notification to the wake, suspended or not: Doze cuts the network
//!   without necessarily suspending the CPU) the engine
//!   treats it like a network change: the DNS cache is flushed, outbounds
//!   and endpoints stop reusing connections, and the expiry of temporary
//!   modifications and rule-set updates are checked against the wall
//!   clock. Then it publishes `system_resumed` with how long the system
//!   slept and how many shorter sleeps came before
//!   ([`crate::Engine::resumes`]).
//! - **A shorter sleep** is only counted. Locked phones suspend frequently.
//!   The threshold balances the cost of rebuilding sessions against the risk
//!   of reusing an expired connection.
//! - **Without a notification** (no logind, or a platform without one) a
//!   [`ClockGap`] notices the sleep the next time the daemon wakes up for
//!   something else: the clock that keeps running during sleep moved ahead
//!   of the one that stops. The same threshold applies.
//!
//! Nothing here holds a power assertion or a blocking inhibitor lock:
//! whether and when the system sleeps is the system's decision.
use crate::engine::Inner;
use rivulet_control::{
    Event,
    types::{ResumeSource, SystemResume},
};
use std::{
    sync::{
        Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, mpsc};

#[cfg(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    windows
))]
mod clock;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos;
#[cfg(windows)]
mod windows;

/// Longest the system waits for the engine before sleeping.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos", windows)),
    allow(dead_code)
)]
pub(crate) const SAVE_LIMIT: Duration = Duration::from_millis(500);
/// A clock gap at least this long is a sleep. The two clocks only drift
/// apart while the system is suspended, so this only has to cover the
/// time between reading one and the other.
const GAP_THRESHOLD_NS: i128 = 2_000_000_000;
/// A sleep shorter than this does not count as one.
pub(crate) const SHORT_SLEEP: Duration = Duration::from_secs(30);

/// What the platform's notification says.
#[derive(Debug)]
pub(crate) enum Signal {
    /// The system is about to sleep: save state, then send on the channel
    /// (the platform answers the system after [`SAVE_LIMIT`] regardless).
    WillSleep(std::sync::mpsc::SyncSender<()>),
    /// The system will not sleep after all (only macOS says so).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    SleepCancelled,
    /// The system woke up.
    Woke,
    /// The notification turned out not to be available, for this reason.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Unavailable(String),
}

/// A running platform notification; dropping it unregisters.
pub(crate) trait Monitor: Send + Sync {}

/// Starts the platform's notification, sending what it says on `signals`.
/// `None` where there is none; the reason goes into the log.
fn start_monitor(signals: mpsc::UnboundedSender<Signal>) -> Result<Box<dyn Monitor>, String> {
    #[cfg(target_os = "macos")]
    return macos::start(signals);
    #[cfg(target_os = "linux")]
    return linux::start(signals);
    #[cfg(windows)]
    return windows::start(signals);
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        drop(signals);
        Err("this platform has no sleep notification".into())
    }
}

/// How far the clock that keeps running during sleep is ahead of the one
/// that stops, in nanoseconds; `None` where the platform lacks either.
fn clock_offset_ns() -> Option<i128> {
    #[cfg(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        windows
    ))]
    return Some(clock::offset_ns());
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        windows
    )))]
    None
}

/// Notices sleeps from the offset between a clock that keeps running
/// during sleep and one that stops.
#[derive(Debug)]
pub(crate) struct ClockGap {
    /// Offset at the last check.
    offset_ns: Mutex<Option<i128>>,
    read: fn() -> Option<i128>,
}
impl ClockGap {
    fn new(read: fn() -> Option<i128>) -> Self {
        Self {
            offset_ns: Mutex::new(read()),
            read,
        }
    }
    /// How long the system slept since the last call, if it did: at least
    /// [`GAP_THRESHOLD_NS`].
    pub fn check(&self) -> Option<Duration> {
        self.take()
            .filter(|gap| gap.as_nanos() as i128 >= GAP_THRESHOLD_NS)
    }
    /// How long the system slept since the last call, however short;
    /// `None` without the clocks.
    pub fn take(&self) -> Option<Duration> {
        let now = (self.read)()?;
        let mut offset = self.offset_ns.lock().unwrap();
        let gap = offset.map_or(0, |before| now - before);
        *offset = Some(now);
        Some(Duration::from_nanos(
            u64::try_from(gap.max(0)).unwrap_or(u64::MAX),
        ))
    }
}

/// Sleep and wake as the engine sees them.
pub(crate) struct Power {
    clock: ClockGap,
    /// Set from a "will sleep" notification until the matching wake: the
    /// notification reports this sleep, so the clock gap does not.
    notified: AtomicBool,
    /// When the notification came: the sleep it reports lasts until the
    /// wake, including the time the device stayed awake in between (Doze
    /// cuts the network without suspending the CPU).
    asleep_since: Mutex<Option<Instant>>,
    /// Sleeps shorter than [`SHORT_SLEEP`] since the last one reported.
    short_sleeps: AtomicU64,
    resumes: broadcast::Sender<SystemResume>,
    monitor: Mutex<Option<Box<dyn Monitor>>>,
}
impl std::fmt::Debug for Power {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Power")
            .field("notified", &self.notified)
            .finish_non_exhaustive()
    }
}
impl Default for Power {
    fn default() -> Self {
        Self::with_clock(clock_offset_ns)
    }
}

impl Power {
    pub(crate) fn with_clock(read: fn() -> Option<i128>) -> Self {
        Self {
            clock: ClockGap::new(read),
            notified: AtomicBool::new(false),
            asleep_since: Mutex::new(None),
            short_sleeps: AtomicU64::new(0),
            resumes: broadcast::channel(4).0,
            monitor: Mutex::new(None),
        }
    }

    pub(crate) fn asleep(&self) -> bool {
        self.notified.load(Ordering::Relaxed)
    }

    /// Receives every resume from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<SystemResume> {
        self.resumes.subscribe()
    }

    /// Reports a sleep noticed from the clocks, unless a notification is
    /// already reporting it. Cheap; called whenever the engine wakes up
    /// for something else.
    pub fn check_clock_gap(&self, inner: &Inner) {
        if self.notified.load(Ordering::Relaxed) {
            return;
        }
        if let Some(slept) = self.clock.check() {
            self.slept(inner, Some(slept), ResumeSource::ClockGap);
        }
    }

    /// The system woke after sleeping `slept` (`None`: for an unknown
    /// time): a wake when that is at least [`SHORT_SLEEP`] or unknown,
    /// otherwise only counted.
    fn slept(&self, inner: &Inner, slept: Option<Duration>, detected_by: ResumeSource) {
        if let Some(resume) = self.judge(slept, detected_by) {
            inner.resumed(resume);
        }
    }

    /// How long the sleep a notification reported lasted: from the
    /// notification to the wake. `Instant` stops while the system is
    /// suspended; the clock gap adds that part.
    fn notified_sleep(&self) -> Option<Duration> {
        let awake = self
            .asleep_since
            .lock()
            .unwrap()
            .take()
            .map(|since| since.elapsed());
        let suspended = self.clock.take();
        match awake {
            Some(awake) => Some(awake + suspended.unwrap_or_default()),
            None => suspended,
        }
    }

    /// The wake to announce after sleeping `slept`, if it is one.
    fn judge(&self, slept: Option<Duration>, detected_by: ResumeSource) -> Option<SystemResume> {
        if slept.is_some_and(|slept| slept < SHORT_SLEEP) {
            self.short_sleeps.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        Some(SystemResume {
            slept_ms: slept.map_or(0, |slept| slept.as_millis() as u64),
            short_sleeps: self.short_sleeps.swap(0, Ordering::Relaxed),
            detected_by,
        })
    }

    /// Starts the platform's notification for `engine`. Without one, only
    /// the clock gap notices sleeps.
    pub fn start(&self, engine: Weak<Inner>) {
        #[cfg(unix)]
        watch_continue(engine.clone());
        let (signals, mut received) = mpsc::unbounded_channel();
        match start_monitor(signals) {
            Ok(monitor) => *self.monitor.lock().unwrap() = Some(monitor),
            Err(reason) => {
                if let Some(inner) = engine.upgrade() {
                    unavailable(&inner, &reason);
                }
                return;
            }
        }
        tokio::spawn(async move {
            while let Some(signal) = received.recv().await {
                let Some(inner) = engine.upgrade() else {
                    return;
                };
                inner.power.handle(&inner, signal);
            }
        });
    }

    /// Unregisters the platform's notification.
    pub fn stop(&self) {
        self.monitor.lock().unwrap().take();
    }

    /// The embedding platform is about to sleep.
    /// The receiver hears when nothing is left to do before it does.
    pub fn will_sleep(&self, inner: &Inner) -> std::sync::mpsc::Receiver<()> {
        let (done, ready) = std::sync::mpsc::sync_channel(1);
        self.handle(inner, Signal::WillSleep(done));
        ready
    }

    /// The embedding platform woke up.
    pub fn woke(&self, inner: &Inner) {
        self.handle(inner, Signal::Woke);
    }

    fn handle(&self, inner: &Inner, signal: Signal) {
        match signal {
            Signal::WillSleep(done) => {
                // A sleep the clocks saw before this one is not this one.
                self.check_clock_gap(inner);
                self.notified.store(true, Ordering::Relaxed);
                inner.updates.conditions_changed(inner);
                *self.asleep_since.lock().unwrap() = Some(Instant::now());
                // Not announced: a phone sleeps every few seconds. What
                // cannot be saved is reported as a state problem.
                inner.save_for_sleep();
                let links = inner.link.clone();
                if links.connected() {
                    tokio::spawn(async move {
                        links.leave(crate::link::Farewell::Asleep).await;
                        let _ = done.try_send(());
                    });
                } else {
                    let _ = done.try_send(());
                }
            }
            Signal::SleepCancelled => {
                self.notified.store(false, Ordering::Relaxed);
                inner.updates.conditions_changed(inner);
                self.asleep_since.lock().unwrap().take();
                self.clock.take();
                inner.link.back();
            }
            Signal::Woke => {
                self.notified.store(false, Ordering::Relaxed);
                inner.updates.conditions_changed(inner);
                let slept = self.notified_sleep();
                inner.link.back();
                self.slept(inner, slept, ResumeSource::Notification);
            }
            Signal::Unavailable(reason) => unavailable(inner, &reason),
        }
    }
}

/// A daemon that was stopped and continued (`SIGCONT`) missed the time in
/// between like a sleeping one: its connections may have died meanwhile.
/// The signal handler only adds to the default action, which continues the
/// process anyway.
#[cfg(unix)]
fn watch_continue(engine: Weak<Inner>) {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut continued) = signal(SignalKind::from_raw(libc::SIGCONT)) else {
        return;
    };
    tokio::spawn(async move {
        while continued.recv().await.is_some() {
            let Some(inner) = engine.upgrade() else {
                return;
            };
            // How long it was stopped is unknown: always a wake.
            inner.power.slept(&inner, None, ResumeSource::Continued);
        }
    });
}

fn unavailable(inner: &Inner, reason: &str) {
    inner.publish(rivulet_control::Event::Lifecycle(
        rivulet_control::Lifecycle::NoSleepNotification {
            reason: reason.to_owned(),
        },
    ));
}

impl Inner {
    /// Writes the state files that are not written on every change: the
    /// traffic history and the FakeIP mapping. Everything else (runtime
    /// state, configuration history, overlays, latency results) is already
    /// on disk.
    pub(crate) fn save_for_sleep(&self) {
        self.save_traffic();
        if let Err(e) = self.env.network.fakeip.save() {
            self.save_failed(rivulet_control::StateStore::FakeipMapping, e);
        }
    }

    /// The system woke up: announces it. Recovery actions after a sleep go
    /// here, or subscribe through [`crate::Engine::resumes`].
    pub(crate) fn resumed(&self, resume: SystemResume) {
        // Connections kept across the sleep may be dead without knowing it,
        // and cached answers older than they look (the monotonic clock may
        // have stopped while asleep).
        self.refresh_connections(crate::network::NetworkChange::Resumed);
        let _ = self.power.resumes.send(resume.clone());
        self.publish(Event::SystemResumed(resume));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI64;

    static OFFSET: AtomicI64 = AtomicI64::new(0);
    fn fake() -> Option<i128> {
        Some(i128::from(OFFSET.load(Ordering::SeqCst)))
    }

    #[test]
    fn a_clock_gap_counts_as_a_sleep() {
        OFFSET.store(5_000_000, Ordering::SeqCst);
        let gap = ClockGap::new(fake);
        assert_eq!(gap.check(), None, "no time passed");
        // The clocks read a little apart: not a sleep.
        OFFSET.fetch_add(3_000_000, Ordering::SeqCst);
        assert_eq!(gap.check(), None);
        // Asleep for 90 s.
        OFFSET.fetch_add(90_000_000_000, Ordering::SeqCst);
        assert_eq!(gap.check(), Some(Duration::from_secs(90)));
        assert_eq!(gap.check(), None, "each sleep is reported once");
        // A short one still has a length when a notification asks.
        OFFSET.fetch_add(400_000_000, Ordering::SeqCst);
        assert_eq!(gap.take(), Some(Duration::from_millis(400)));
        // A clock read backwards is no sleep.
        OFFSET.fetch_sub(1_000, Ordering::SeqCst);
        assert_eq!(gap.take(), Some(Duration::ZERO));
    }

    #[test]
    fn sleeps_shorter_than_thirty_seconds_are_only_counted() {
        let power = Power::with_clock(|| None);
        let notified =
            |s: u64| power.judge(Some(Duration::from_secs(s)), ResumeSource::Notification);
        assert_eq!(notified(2), None);
        assert_eq!(notified(29), None);
        let resume = notified(30).expect("a wake");
        assert_eq!((resume.slept_ms, resume.short_sleeps), (30_000, 2));
        assert_eq!(notified(5), None);
        // Without the clocks, or stopped for an unknown time: a wake.
        let resume = power.judge(None, ResumeSource::Continued).expect("a wake");
        assert_eq!((resume.slept_ms, resume.short_sleeps), (0, 1));
        assert_eq!(notified(3600).expect("a wake").short_sleeps, 0);
    }

    #[test]
    fn a_notified_sleep_lasts_until_the_wake() {
        let power = Power::with_clock(|| Some(5_000_000_000));
        *power.asleep_since.lock().unwrap() = Instant::now().checked_sub(Duration::from_secs(40));
        let slept = power.notified_sleep().unwrap();
        assert!(slept >= Duration::from_secs(40) && slept < Duration::from_secs(41));
        // A wake without the notice: only what the clocks saw.
        assert_eq!(power.notified_sleep(), Some(Duration::ZERO));
        assert_eq!(Power::with_clock(|| None).notified_sleep(), None);
    }

    #[test]
    fn missing_clocks_never_report() {
        let gap = ClockGap::new(|| None);
        assert_eq!(gap.check(), None);
        assert_eq!(gap.take(), None);
    }

    #[cfg(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        windows
    ))]
    #[test]
    fn the_real_clocks_do_not_drift_while_awake() {
        let gap = ClockGap::new(clock_offset_ns);
        std::thread::sleep(Duration::from_millis(50));
        assert!(gap.take().unwrap() < Duration::from_millis(5));
    }
}
