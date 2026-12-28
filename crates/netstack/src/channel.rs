//! A packet device whose other end is code, not a kernel interface: the
//! caller feeds the stack IP packets and takes the ones it sends. This is how
//! a WireGuard-style endpoint runs the stack over its tunnel, where packets
//! arrive decrypted from the peer and leave to be encrypted.
//!
//! [`pair`] returns the stack's end, a [`ChannelQueue`] to hand to
//! [`Stack::spawn`](crate::stack::Stack::spawn), and the caller's end, a
//! [`ChannelPort`]. Unlike the [memory device](crate::mem), packets are moved
//! as they are, never copied: a packet the stack sends keeps its
//! [tail](rivulet_core::packet::Packet::tail), so the caller sees the payload
//! the stack keeps for retransmission and must not expect one contiguous
//! buffer. Each direction holds a bounded number of packets.
//!
//! The port is driven by wakers ([`ChannelPort::poll_recv`],
//! [`ChannelPort::poll_send_ready`]), so it fits an async task; the queue
//! exposes readiness for the stack's poller, like a real device. The
//! private queue of [`ChannelStack`](crate::stack::ChannelStack) uses the
//! driver's waker in place of that.
use crate::readiness::Signals;
use futures_util::task::AtomicWaker;
use rivulet_core::packet::{OffloadCaps, Packet, PacketQueue, Readiness};
use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};

/// Settings of a channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ChannelConfig {
    /// MTU the stack sees. The caller must not feed larger packets.
    pub mtu: usize,
    /// Offload the caller accepts and delivers. Usually none: a tunnel
    /// carries ordinary packets with complete checksums.
    pub offload: OffloadCaps,
    /// Packets each direction holds before its sender sees it as full.
    pub capacity: usize,
}
impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            mtu: 1280,
            offload: OffloadCaps::default(),
            capacity: 1024,
        }
    }
}
impl ChannelConfig {
    /// Sets the MTU.
    pub fn with_mtu(mut self, mtu: usize) -> Self {
        self.mtu = mtu;
        self
    }
    /// Sets the per-direction capacity in packets (at least 1).
    pub fn with_capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity.max(1);
        self
    }
    /// Sets the offload capabilities.
    pub fn with_offload(mut self, offload: OffloadCaps) -> Self {
        self.offload = offload;
        self
    }
}

#[derive(Debug, Default)]
struct State {
    /// Fed by the caller, read by the stack.
    to_stack: VecDeque<Packet>,
    /// Sent by the stack, taken by the caller.
    from_stack: VecDeque<Packet>,
    /// Whether the stack's readable token is present.
    readable: bool,
    /// Whether the stack was told that its direction is full.
    blocked: bool,
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    signal: Signal,
    config: ChannelConfig,
    /// The caller waiting for packets from the stack.
    recv_waker: AtomicWaker,
    /// The caller waiting for room towards the stack.
    send_waker: AtomicWaker,
    queue_gone: AtomicBool,
    port_gone: AtomicBool,
}
#[derive(Debug)]
enum Signal {
    Device(Signals),
    Task(Arc<AtomicWaker>),
}
impl Signal {
    // Device readiness and the flag must change together. Never call
    // a user-supplied waker while holding the channel lock.
    fn writable(&self, mut state: MutexGuard<'_, State>) {
        state.blocked = false;
        match self {
            Self::Device(signals) => signals.unblock_writable(),
            Self::Task(waker) => {
                drop(state);
                waker.wake();
            }
        }
    }
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Creates a channel: the stack's end and the caller's end.
pub fn pair(config: ChannelConfig) -> io::Result<(ChannelQueue, ChannelPort)> {
    Ok(create(config, Signal::Device(Signals::new()?)))
}

pub(crate) fn for_task(
    config: ChannelConfig,
    waker: Arc<AtomicWaker>,
) -> (ChannelQueue, ChannelPort) {
    create(config, Signal::Task(waker))
}

fn create(config: ChannelConfig, signal: Signal) -> (ChannelQueue, ChannelPort) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State::default()),
        signal,
        config: ChannelConfig {
            capacity: config.capacity.max(1),
            ..config
        },
        recv_waker: AtomicWaker::new(),
        send_waker: AtomicWaker::new(),
        queue_gone: AtomicBool::new(false),
        port_gone: AtomicBool::new(false),
    });
    (
        ChannelQueue {
            shared: shared.clone(),
        },
        ChannelPort { shared },
    )
}

/// The stack's end of a channel.
#[derive(Debug)]
pub struct ChannelQueue {
    shared: Arc<Shared>,
}

impl ChannelQueue {
    pub(crate) fn blocked(&self) -> bool {
        self.shared.lock().blocked
    }
}

impl PacketQueue for ChannelQueue {
    fn offload(&self) -> OffloadCaps {
        self.shared.config.offload
    }
    fn mtu(&self) -> usize {
        self.shared.config.mtu
    }
    fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        let shared = &*self.shared;
        let mut state = shared.lock();
        let n = max.min(state.to_stack.len());
        out.extend(state.to_stack.drain(..n));
        if state.to_stack.is_empty() && state.readable {
            if let Signal::Device(signals) = &shared.signal {
                signals.clear_readable();
            }
            state.readable = false;
        }
        drop(state);
        if n > 0 {
            shared.send_waker.wake();
            return Ok(n);
        }
        Err(io::ErrorKind::WouldBlock.into())
    }
    fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        let shared = &*self.shared;
        if shared.port_gone.load(Ordering::Acquire) {
            // Nobody takes packets any more: they are lost, like on a
            // device whose peer is gone.
            let n = packets.len();
            packets.clear();
            return Ok(n);
        }
        let mut state = shared.lock();
        let room = shared
            .config
            .capacity
            .saturating_sub(state.from_stack.len());
        let n = room.min(packets.len());
        state.from_stack.extend(packets.drain(..n));
        if !packets.is_empty() && !state.blocked {
            if let Signal::Device(signals) = &shared.signal {
                signals.block_writable();
            }
            state.blocked = true;
        }
        drop(state);
        if n > 0 {
            shared.recv_waker.wake();
            return Ok(n);
        }
        if packets.is_empty() {
            return Ok(0);
        }
        Err(io::ErrorKind::WouldBlock.into())
    }
    fn readiness(&self) -> Readiness<'_> {
        let Signal::Device(signals) = &self.shared.signal else {
            unreachable!("task channels are private to the async driver")
        };
        signals.readiness()
    }
}

impl Drop for ChannelQueue {
    fn drop(&mut self) {
        self.shared.queue_gone.store(true, Ordering::Release);
        self.shared.recv_waker.wake();
        self.shared.send_waker.wake();
    }
}

/// The caller's end of a channel.
#[derive(Debug)]
pub struct ChannelPort {
    shared: Arc<Shared>,
}

/// Why [`ChannelPort::try_send`] did not take a packet; the packet is handed
/// back.
#[derive(Debug)]
pub enum FeedError {
    /// The stack's direction is full; wait with
    /// [`ChannelPort::poll_send_ready`].
    Full(Packet),
    /// The stack's end is gone.
    Closed(Packet),
}

impl ChannelPort {
    /// Hands one packet to the stack. It must be whole, without a
    /// [tail](rivulet_core::packet::Packet::tail), like any packet a device
    /// receives: join the parts of a packet taken from another stack first.
    /// Headroom in its buffer becomes headroom of the payload the stack
    /// hands on.
    pub fn try_send(&self, packet: Packet) -> Result<(), FeedError> {
        debug_assert!(
            packet.tail.is_empty(),
            "packets fed to the stack have no tail"
        );
        let shared = &*self.shared;
        if shared.queue_gone.load(Ordering::Acquire) {
            return Err(FeedError::Closed(packet));
        }
        let mut state = shared.lock();
        if state.to_stack.len() >= shared.config.capacity {
            return Err(FeedError::Full(packet));
        }
        state.to_stack.push_back(packet);
        if !state.readable {
            state.readable = true;
            match &shared.signal {
                Signal::Device(signals) => signals.signal_readable(),
                Signal::Task(waker) => {
                    drop(state);
                    waker.wake();
                }
            }
        }
        Ok(())
    }
    /// Waits until the stack's direction has room, or the stack's end is
    /// gone (then [`ChannelPort::try_send`] reports it).
    pub fn poll_send_ready(&self, cx: &mut Context<'_>) -> Poll<()> {
        let ready = |shared: &Shared| {
            shared.queue_gone.load(Ordering::Acquire)
                || shared.lock().to_stack.len() < shared.config.capacity
        };
        if ready(&self.shared) {
            return Poll::Ready(());
        }
        self.shared.send_waker.register(cx.waker());
        if ready(&self.shared) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
    /// Takes up to `max` packets the stack sent, appending them to `out`.
    /// Returns how many.
    pub fn try_recv(&self, out: &mut Vec<Packet>, max: usize) -> usize {
        let shared = &*self.shared;
        let mut state = shared.lock();
        let n = max.min(state.from_stack.len());
        out.extend(state.from_stack.drain(..n));
        if n > 0 && state.blocked {
            shared.signal.writable(state);
        }
        n
    }
    /// Waits for packets the stack sent and takes up to `max` of them into
    /// `out`. Resolves to 0 once the stack's end is gone and nothing is left.
    pub fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        out: &mut Vec<Packet>,
        max: usize,
    ) -> Poll<usize> {
        let n = self.try_recv(out, max);
        if n > 0 {
            return Poll::Ready(n);
        }
        self.shared.recv_waker.register(cx.waker());
        let n = self.try_recv(out, max);
        if n > 0 || self.shared.queue_gone.load(Ordering::Acquire) {
            return Poll::Ready(n);
        }
        Poll::Pending
    }
}

impl Drop for ChannelPort {
    fn drop(&mut self) {
        let shared = &*self.shared;
        shared.port_gone.store(true, Ordering::Release);
        // Unblock a stack that waits for room that will never come.
        let mut state = shared.lock();
        state.from_stack.clear();
        if state.blocked {
            shared.signal.writable(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{buf::BufPool, packet::Offload};
    use std::task::Waker;

    fn packet(tag: u8) -> Packet {
        let mut buf = BufPool::new(1 << 16).allocate(0, 1, 0);
        buf.append(&[tag]);
        Packet::new(buf, Offload::none())
    }

    #[test]
    fn packets_move_both_ways_with_backpressure() {
        let (mut queue, port) = pair(ChannelConfig::default().with_capacity(2)).unwrap();
        let mut cx = Context::from_waker(Waker::noop());
        // Caller to stack.
        port.try_send(packet(1)).unwrap();
        port.try_send(packet(2)).unwrap();
        assert!(matches!(port.try_send(packet(3)), Err(FeedError::Full(_))));
        assert!(port.poll_send_ready(&mut cx).is_pending());
        let mut got = Vec::new();
        assert_eq!(queue.try_recv(&mut got, 8).unwrap(), 2);
        assert_eq!(
            got.iter().map(|p| p.buf.as_slice()[0]).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(port.poll_send_ready(&mut cx).is_ready());
        assert_eq!(
            queue.try_recv(&mut got, 8).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // Stack to caller, keeping the packets as they are.
        let mut out = vec![packet(4), packet(5), packet(6)];
        assert_eq!(queue.try_send(&mut out).unwrap(), 2);
        assert_eq!(out.len(), 1);
        assert_eq!(
            queue.try_send(&mut out).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let mut taken = Vec::new();
        assert!(matches!(
            port.poll_recv(&mut cx, &mut taken, 1),
            Poll::Ready(1)
        ));
        assert_eq!(queue.try_send(&mut out).unwrap(), 1);
        assert_eq!(port.try_recv(&mut taken, 8), 2);
        assert_eq!(
            taken
                .iter()
                .map(|p| p.buf.as_slice()[0])
                .collect::<Vec<_>>(),
            [4, 5, 6]
        );
        assert!(port.poll_recv(&mut cx, &mut taken, 1).is_pending());
        // The stack's end goes away.
        drop(queue);
        assert!(matches!(
            port.poll_recv(&mut cx, &mut taken, 1),
            Poll::Ready(0)
        ));
        assert!(matches!(
            port.try_send(packet(7)),
            Err(FeedError::Closed(_))
        ));
    }
}
