//! Paths that lose large packets (MTU black holes): reading a TCP socket's
//! state to recognise a connection stalled by one, and clamping the segment
//! size of new connections on a path known to have one.
//!
//! A black hole drops packets above some size without the ICMP that path
//! MTU discovery needs. The handshake's small packets pass, so the
//! connection is up; then the peer's full-size segments never arrive (the
//! bytes we sent are acknowledged, none arrive in order, perhaps a short
//! tail segment arrives out of order), or ours never arrive (they are
//! retransmitted and never acknowledged). Clamping the segment size to fit
//! a path MTU of 1280 (IPv6's minimum, which every path must carry) cures
//! both directions: the SYN advertises the smaller MSS to the peer.
//!
//! Linux and Android clamp a socket with `TCP_MAXSEG` before it connects.
//! macOS ignores that for the advertised MSS; a host route with an MTU does
//! it instead, which the engine installs through a hook
//! ([`RuntimeEgress::set_clamp`](crate::RuntimeEgress::set_clamp)) when it
//! runs as root. iOS has neither.

use rivulet_core::{
    fd::{AsFd, BorrowedFd, OwnedFd},
    flow::StallObserver,
};
use std::{
    future::Future,
    io,
    net::IpAddr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// The path MTU a clamped connection fits: IPv6's minimum link MTU.
pub const CLAMPED_PATH_MTU: u32 = 1280;

/// How long the peer may stay silent after the first flight before the
/// socket's state is read: a TLS server answers a ClientHello within one
/// round trip.
pub const STALL_AFTER: Duration = Duration::from_secs(2);

/// The MSS of a connection to `peer` that fits [`CLAMPED_PATH_MTU`].
pub fn clamped_mss(peer: IpAddr) -> u32 {
    // The IP and TCP headers without options: 20 and 20, or 40 and 20.
    CLAMPED_PATH_MTU - if peer.is_ipv6() { 60 } else { 40 }
}

/// What the kernel says about a TCP connection, as far as the platform
/// tells.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TcpStats {
    /// Bytes (or segments, on Linux) sent and not acknowledged yet.
    pub unacked: u64,
    /// Payload bytes received in order.
    pub received: u64,
    /// Whether anything arrived out of order; `None` when the platform
    /// does not say.
    pub out_of_order: Option<bool>,
    /// Segments retransmitted so far.
    pub retransmitted: u64,
    /// The smoothed round trip, when known.
    pub rtt: Option<Duration>,
}

/// How a connection looks stalled by a black hole.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stall {
    /// Everything sent was acknowledged and nothing arrived in order:
    /// the peer's segments are lost. `tail` when a later, shorter segment
    /// arrived out of order, which shows small packets pass.
    Download {
        /// A segment arrived out of order.
        tail: bool,
    },
    /// What was sent is retransmitted and not acknowledged, after the
    /// handshake's small packets passed.
    Upload,
}

impl Stall {
    /// Whether the state alone shows that large packets are lost and small
    /// ones pass, without a clamped attempt to confirm it.
    pub fn conclusive(self) -> bool {
        matches!(self, Stall::Download { tail: true } | Stall::Upload)
    }
}

impl TcpStats {
    /// How the connection looks stalled, if it does. Only meaningful once
    /// the first flight went out and [`STALL_AFTER`] passed without an
    /// answer.
    pub fn stall(&self) -> Option<Stall> {
        if self.received > 0 {
            return None;
        }
        if self.unacked == 0 {
            return Some(Stall::Download {
                tail: self.out_of_order == Some(true),
            });
        }
        (self.retransmitted >= 2).then_some(Stall::Upload)
    }
}

/// Reads the state of the TCP socket `fd` (see [`crate::tcp_info`]).
pub fn tcp_stats(fd: BorrowedFd<'_>) -> io::Result<TcpStats> {
    let info = crate::tcp_info::tcp_info(fd)?;
    // Without the bytes received in order (Linux before 4.1) the stall is
    // not judged.
    let received = info
        .received_bytes
        .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
    Ok(TcpStats {
        unacked: info.unacked,
        received,
        out_of_order: info.out_of_order,
        retransmitted: info.retransmitted,
        rtt: info.rtt,
    })
}

/// Set while something can clamp connections on macOS (the engine's host
/// routes).
static CLAMP_ROUTES: AtomicBool = AtomicBool::new(false);

/// Records whether host routes can clamp connections on macOS.
pub fn set_clamp_routes(available: bool) {
    CLAMP_ROUTES.store(available, Ordering::Relaxed);
}

/// Whether new connections can be clamped here: always on Linux and
/// Android, on macOS while the engine's host routes are available, never
/// elsewhere.
pub fn clamp_available() -> bool {
    cfg!(any(target_os = "linux", target_os = "android"))
        || (cfg!(target_os = "macos") && CLAMP_ROUTES.load(Ordering::Relaxed))
}

/// Runs `handshake` over the TCP socket `fd` (a duplicate kept for reading
/// its state) and tells `observer` once the connection looks stalled by a
/// black hole: after [`STALL_AFTER`] (or four round trips, if longer) with
/// nothing received in order and the state of [`TcpStats::stall`]. The
/// handshake goes on either way.
pub async fn watch_handshake<T>(
    fd: OwnedFd,
    observer: &dyn StallObserver,
    handshake: impl Future<Output = T>,
) -> T {
    let started = tokio::time::Instant::now();
    tokio::pin!(handshake);
    let mut check = started + STALL_AFTER;
    loop {
        tokio::select! {
            biased;
            done = &mut handshake => return done,
            () = tokio::time::sleep_until(check) => {}
        }
        let Ok(stats) = tcp_stats(fd.as_fd()) else {
            break;
        };
        if let Some(rtt) = stats.rtt
            && started + rtt * 4 > check
        {
            check = started + rtt * 4;
            continue;
        }
        if let Some(stall) = stats.stall() {
            tracing::debug!(?stall, ?stats, "handshake stalled");
            observer.stalled(stall.conclusive());
        }
        break;
    }
    drop(fd);
    handshake.await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalls_are_told_apart() {
        let quiet = TcpStats::default();
        assert_eq!(quiet.stall(), Some(Stall::Download { tail: false }));
        let tail = TcpStats {
            out_of_order: Some(true),
            ..quiet
        };
        assert_eq!(tail.stall(), Some(Stall::Download { tail: true }));
        assert!(tail.stall().unwrap().conclusive());
        assert!(!quiet.stall().unwrap().conclusive());
        // Anything in order: the path carried the answer.
        assert_eq!(
            TcpStats {
                received: 1,
                ..tail
            }
            .stall(),
            None
        );
        // Unacknowledged and retransmitted: the request is lost.
        let up = TcpStats {
            unacked: 3,
            retransmitted: 2,
            ..quiet
        };
        assert_eq!(up.stall(), Some(Stall::Upload));
        assert!(Stall::Upload.conclusive());
        // Unacknowledged without retransmissions yet: too early to say.
        assert_eq!(
            TcpStats {
                retransmitted: 1,
                ..up
            }
            .stall(),
            None
        );
    }

    #[test]
    fn clamped_segments_fit_the_minimum_mtu() {
        assert_eq!(clamped_mss("192.0.2.1".parse().unwrap()), 1240);
        assert_eq!(clamped_mss("2001:db8::1".parse().unwrap()), 1220);
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    #[tokio::test]
    async fn a_connection_reports_what_it_sent_and_received() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut b = [0u8; 5];
            s.read_exact(&mut b).await.unwrap();
            s.write_all(b"world!").await.unwrap();
            s
        });
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        c.write_all(b"hello").await.unwrap();
        let mut b = [0u8; 6];
        c.read_exact(&mut b).await.unwrap();
        let _server = server.await.unwrap();
        let fd = c.as_fd();
        let stats = tcp_stats(fd).unwrap();
        assert_eq!(stats.received, 6);
        assert_eq!(stats.unacked, 0);
        assert_eq!(stats.stall(), None);
    }
}
