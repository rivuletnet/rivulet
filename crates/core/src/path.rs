//! Counters and round trips of the path a flow's connection runs over, as
//! the kernel's TCP socket or a QUIC connection keeps them.
//!
//! Whoever makes the connection hands its [`PathSource`] to the flow through
//! [`FlowContext::path`](crate::flow::FlowContext::path): the system dialer
//! for a TCP connection of its own, a session pool for a session the flow
//! shares with others. The flow reads it now and then, never on a timer.
use std::{
    fmt,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

/// What kind of connection a reading comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathKind {
    /// A kernel TCP socket.
    Tcp,
    /// A QUIC connection.
    Quic,
}

/// Packets of one direction: how many, and how many of them were marked
/// (arrived out of order, or were retransmitted).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Segments {
    /// Data segments or packets.
    pub segments: u64,
    /// Of them, those out of order (incoming) or retransmitted (outgoing).
    pub marked: u64,
}

/// One reading of a path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PathReading {
    /// What it was read from.
    pub kind: PathKind,
    /// The smoothed round trip.
    pub rtt: Option<Duration>,
    /// The smallest round trip seen on the path.
    pub min_rtt: Option<Duration>,
    /// The receiver's own estimate of the round trip (Linux), which grows
    /// with the queue in front of what we download.
    pub recv_rtt: Option<Duration>,
    /// Incoming data segments and those out of order since the source was
    /// last read; `None` where the platform does not count them.
    pub inbound: Option<Segments>,
    /// Outgoing data segments and those retransmitted since the source was
    /// last read; `None` where the platform does not count them.
    pub outbound: Option<Segments>,
}

/// A path that can be read. The counts of a reading are what changed since
/// the source was last read, by any flow, so a connection's packets are
/// counted once however many flows share it.
pub trait PathSource: fmt::Debug + Send + Sync {
    /// Reads the path, or `None` once its connection is gone or when it
    /// cannot be read now.
    fn read(&self) -> Option<PathReading>;
    /// The socket address the connection reached, when it has one.
    fn remote(&self) -> Option<std::net::SocketAddr> {
        None
    }
    /// The smoothed round trip now, read without taking the counts a
    /// [`read`](Self::read) hands out, or `None` when the path has none.
    fn rtt(&self) -> Option<Duration> {
        None
    }
}

/// A [`PathSource`] read at most once a [`Throttled::EVERY`]: a session's,
/// which many flows read when they end.
#[derive(Debug)]
pub struct Throttled {
    inner: Arc<dyn PathSource>,
    last: Mutex<Option<std::time::Instant>>,
}

impl Throttled {
    /// The shortest time between two readings.
    pub const EVERY: Duration = Duration::from_secs(1);

    /// Throttles `inner`.
    pub fn new(inner: Arc<dyn PathSource>) -> Arc<Self> {
        Arc::new(Throttled {
            inner,
            last: Mutex::new(None),
        })
    }
}

impl PathSource for Throttled {
    fn read(&self) -> Option<PathReading> {
        let now = std::time::Instant::now();
        {
            let mut last = self.last.lock().unwrap();
            if last.is_some_and(|at| now.duration_since(at) < Self::EVERY) {
                return None;
            }
            *last = Some(now);
        }
        self.inner.read()
    }
    fn remote(&self) -> Option<std::net::SocketAddr> {
        self.inner.remote()
    }
    fn rtt(&self) -> Option<Duration> {
        self.inner.rtt()
    }
}

/// Holds the [`PathSource`] a dial hands over, for a session that makes its
/// connection itself and gives the source to each flow it carries.
#[derive(Debug, Default)]
pub struct PathCapture(Mutex<Option<Arc<dyn PathSource>>>);

impl PathCapture {
    /// Records `source`, replacing an earlier one.
    pub fn set(&self, source: Arc<dyn PathSource>) {
        *self.0.lock().unwrap() = Some(source);
    }
    /// What was handed over, if anything.
    pub fn get(&self) -> Option<Arc<dyn PathSource>> {
        self.0.lock().unwrap().clone()
    }
}

/// A [`PathSource`] of an object that may be gone, such as a session that
/// reads its own connection.
pub struct WeakSource<T: ?Sized>(pub Weak<T>);

impl<T: ?Sized> fmt::Debug for WeakSource<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WeakSource")
    }
}

impl<T: PathSource + ?Sized> PathSource for WeakSource<T> {
    fn read(&self) -> Option<PathReading> {
        self.0.upgrade()?.read()
    }
    fn remote(&self) -> Option<std::net::SocketAddr> {
        self.0.upgrade()?.remote()
    }
    fn rtt(&self) -> Option<Duration> {
        self.0.upgrade()?.rtt()
    }
}
