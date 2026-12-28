//! A same-port companion for sustained sends to one peer. The receive half
//! keeps polling the unconnected socket as well as the exact-match socket.
use super::Sockets;
use crate::{EgressPolicy, RuntimeState};
use arc_swap::ArcSwapOption;
use futures_util::task::AtomicWaker;
use socket2::SockRef;
use std::{
    io,
    mem::MaybeUninit,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex, Weak,
        atomic::{
            AtomicBool, AtomicU8,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{net::UdpSocket, task::AbortHandle, time::Instant};

const STREAK: u8 = 64;
const WARMUP: Duration = Duration::from_secs(1);
const IDLE_TICK: Duration = Duration::from_secs(5);

const QUIET: u8 = 0;
const ACTIVE: u8 = 1;
const RETIRING: u8 = 2;
const DRAINING: u8 = 3;

pub(super) struct Slot {
    pub(super) current: ArcSwapOption<Connected>,
    pub(super) waiting: AtomicWaker,
    policy: EgressPolicy,
    runtime: RuntimeState,
    in_use: AtomicBool,
}

impl Slot {
    pub(super) fn new(policy: EgressPolicy, runtime: RuntimeState) -> Self {
        Self {
            current: ArcSwapOption::empty(),
            waiting: AtomicWaker::new(),
            policy,
            runtime,
            in_use: AtomicBool::new(false),
        }
    }

    pub(super) fn retire(&self, pin: &Arc<Connected>) {
        if pin.activity.fetch_max(RETIRING, Release) < RETIRING {
            self.drain(pin);
        }
    }

    fn drain(&self, pin: &Arc<Connected>) -> bool {
        pin.redirect_replies();
        pin.writing.wake();
        self.waiting.wake();
        self.close_if_drained(pin)
    }

    pub(super) fn close_if_drained(&self, pin: &Arc<Connected>) -> bool {
        if !pin.is_draining() {
            return false;
        }
        // Tokio may still be waiting for a readiness event for data already
        // in the kernel queue. Check the nonblocking socket itself.
        let mut byte = [MaybeUninit::uninit()];
        if matches!(SockRef::from(&pin.socket).peek_from(&mut byte),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        {
            self.current.compare_and_swap(Arc::as_ptr(pin), None);
            return true;
        }
        false
    }

    fn start(sockets: &Arc<Sockets>, base: &UdpSocket, peer: SocketAddr) -> io::Result<()> {
        let slot = &sockets.connected;
        // A receive poll may still own the previous descriptor after retirement.
        slot.in_use
            .compare_exchange(false, true, Acquire, Relaxed)
            .map_err(|_| io::ErrorKind::WouldBlock)?;
        let lease = SocketLease(Arc::downgrade(sockets));
        let socket = slot.bind(base, peer)?;
        let local = socket.local_addr()?;
        if local == peer {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        let owner = lease.0.clone();
        let connected = Arc::new_cyclic(|this: &Weak<Connected>| {
            let this = this.clone();
            let idle = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(IDLE_TICK).await;
                    let Some(connected) = this.upgrade() else {
                        break;
                    };
                    if connected
                        .activity
                        .compare_exchange(ACTIVE, QUIET, Relaxed, Relaxed)
                        .is_ok()
                    {
                        continue;
                    }
                    let retiring = connected
                        .activity
                        .compare_exchange(QUIET, RETIRING, Relaxed, Relaxed)
                        .is_ok()
                        || connected.is_retiring();
                    if retiring {
                        let Some(sockets) = owner.upgrade() else {
                            break;
                        };
                        if sockets.connected.drain(&connected) {
                            break;
                        }
                    }
                }
            })
            .abort_handle();
            Connected {
                socket,
                local,
                activity: AtomicU8::new(QUIET),
                sending: Mutex::new(()),
                writing: AtomicWaker::new(),
                idle,
                _lease: lease,
            }
        });
        slot.current.store(Some(connected));
        slot.waiting.wake();
        Ok(())
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    fn bind(&self, base: &UdpSocket, peer: SocketAddr) -> io::Result<UdpSocket> {
        use socket2::{Domain, Protocol};

        let socket = self
            .policy
            .socket_with(Domain::for_address(peer), Protocol::UDP, &self.runtime)?
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        if peer.is_ipv6() {
            socket.set_only_v6(true)?;
        }
        let local = base.local_addr()?;
        let base = SockRef::from(base);
        let base_reuse = base.reuse_port()?;
        let socket_reuse = socket.reuse_port()?;
        socket.set_reuse_port(true)?;
        base.set_reuse_port(true)?;
        // Restore the policy's setting after the short bind window.
        let opened = socket
            .bind(&local.into())
            .and_then(|()| socket.connect(&peer.into()));
        let restored = base.set_reuse_port(base_reuse);
        opened?;
        restored?;
        socket.set_reuse_port(socket_reuse)?;
        UdpSocket::from_std(socket.into())
    }

    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    fn bind(&self, _: &UdpSocket, _: SocketAddr) -> io::Result<UdpSocket> {
        let _ = (&self.policy, &self.runtime);
        Err(io::ErrorKind::Unsupported.into())
    }
}

pub(super) struct Connected {
    pub(super) socket: UdpSocket,
    local: SocketAddr,
    activity: AtomicU8,
    sending: Mutex<()>,
    writing: AtomicWaker,
    idle: AbortHandle,
    // Fields drop in declaration order, after closing the socket.
    _lease: SocketLease,
}

struct SocketLease(Weak<Sockets>);

impl Drop for SocketLease {
    fn drop(&mut self) {
        if let Some(sockets) = self.0.upgrade() {
            sockets.connected.in_use.store(false, Release);
        }
    }
}

impl Connected {
    pub(super) fn touch(&self) -> bool {
        match self.activity.load(Relaxed) {
            ACTIVE => true,
            QUIET => matches!(
                self.activity
                    .compare_exchange(QUIET, ACTIVE, Relaxed, Relaxed),
                Ok(_) | Err(ACTIVE)
            ),
            _ => false,
        }
    }

    fn is_retiring(&self) -> bool {
        self.activity.load(Acquire) >= RETIRING
    }

    pub(super) fn is_draining(&self) -> bool {
        self.activity.load(Acquire) == DRAINING
    }

    fn poll_send(&self, cx: &mut Context<'_>, payload: &[u8]) -> Option<Poll<io::Result<usize>>> {
        let _sending = self.sending.lock().unwrap();
        self.touch().then(|| self.socket.poll_send(cx, payload))
    }

    fn redirect_replies(&self) {
        if self.is_draining() {
            return;
        }
        let _sending = self.sending.lock().unwrap();
        // Connecting to our own endpoint changes the exact match without
        // discarding the receive queue. No sends use the socket after this.
        // If the route is unavailable, keep receiving and retry at the next tick.
        if !self.is_draining()
            && SockRef::from(&self.socket)
                .connect(&self.local.into())
                .is_ok()
        {
            self.activity.store(DRAINING, Release);
        }
    }
}
impl Drop for Connected {
    fn drop(&mut self) {
        self.idle.abort();
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Empty,
    Warm {
        first: Instant,
        sent: u8,
    },
    Open,
    Disabled,
}

#[derive(Default)]
pub(super) struct Streak {
    peer: Option<SocketAddr>,
    phase: Phase,
}

impl Streak {
    pub(super) fn poll_send(
        &mut self,
        sockets: &Arc<Sockets>,
        cx: &mut Context<'_>,
        payload: &[u8],
        peer: SocketAddr,
    ) -> Poll<io::Result<usize>> {
        let slot = &sockets.connected;
        if matches!(self.phase, Phase::Open) {
            let current = slot.current.load();
            self.phase = if let Some(pin) = current.as_ref() {
                if self.peer != Some(peer) {
                    return sockets.sender_for(&peer)?.poll_send_to(cx, payload, peer);
                }
                match pin.poll_send(cx, payload) {
                    Some(Poll::Ready(Ok(sent))) => return Poll::Ready(Ok(sent)),
                    Some(Poll::Ready(Err(_))) => {
                        slot.retire(pin);
                        Phase::Disabled
                    }
                    Some(Poll::Pending) => {
                        pin.writing.register(cx.waker());
                        if !pin.is_retiring() {
                            return Poll::Pending;
                        }
                        Phase::Empty
                    }
                    None => Phase::Empty,
                }
            } else {
                Phase::Empty
            };
        }
        if self.peer != Some(peer) {
            self.peer = Some(peer);
            self.phase = Phase::Empty;
        }

        let base = sockets.sender_for(&peer)?;
        let n = ready!(base.poll_send_to(cx, payload, peer))?;
        self.phase = match self.phase {
            Phase::Empty => {
                let ip = peer.ip().to_canonical();
                // A lazy loopback socket has its own egress policy snapshot.
                if cfg!(any(target_vendor = "apple", target_os = "linux"))
                    && sockets
                        .for_peer(&peer)
                        .is_some_and(|s| std::ptr::eq(s, base))
                    && !ip.is_multicast()
                    && !ip.is_unspecified()
                    && ip != Ipv4Addr::BROADCAST
                {
                    Phase::Warm {
                        first: Instant::now(),
                        sent: 1,
                    }
                } else {
                    Phase::Disabled
                }
            }
            Phase::Warm { first, sent } if sent < STREAK - 1 => Phase::Warm {
                first,
                sent: sent + 1,
            },
            Phase::Warm { first, .. } if first.elapsed() > WARMUP => Phase::Warm {
                first: Instant::now(),
                sent: 1,
            },
            Phase::Warm { first, sent } => match Slot::start(sockets, base, peer) {
                Ok(()) => Phase::Open,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Phase::Warm { first, sent },
                Err(_) => Phase::Disabled,
            },
            Phase::Disabled => Phase::Disabled,
            Phase::Open => unreachable!("connected send above"),
        };
        Poll::Ready(Ok(n))
    }
}
