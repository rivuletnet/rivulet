//! What the kernel counts about a TCP connection: Linux and Android's
//! `TCP_INFO`, Apple's `TCP_CONNECTION_INFO`, both read as bytes at fixed
//! offsets, and Windows' `SIO_TCP_INFO`; fields the running kernel does not return are `None`.
//! One read costs a few hundred nanoseconds (165 ns on a Linux arm64 VM,
//! 265 ns on a macOS VM).
//!
//! [`TcpPath`] is the [`PathSource`] of a dialed connection: its stream
//! halves keep it informed of when the socket closes, so it never reads a
//! descriptor that was closed (and perhaps reused).
#![allow(unsafe_code)]

use crate::forgotten::Listed;
use futures_util::task::AtomicWaker;
use rivulet_core::{
    fd::{AsRawFd, BorrowedFd, RawFd},
    path::{PathKind, PathReading, PathSource, Segments},
};
use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

/// The kernel's counters of a TCP connection, as far as the platform tells.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TcpInfo {
    /// Bytes (Apple) or segments (Linux) sent and not acknowledged yet.
    pub unacked: u64,
    /// Payload bytes received in order; `None` before Linux 4.1.
    pub received_bytes: Option<u64>,
    /// Changes whenever anything arrives from the other end; `None` before
    /// Linux 4.2 and on Windows. Apple counts no acknowledgments here:
    /// [`TcpPath::info`] adds them.
    pub heard: Option<u64>,
    /// Segments retransmitted, over the connection's life.
    pub retransmitted: u64,
    /// The smoothed round trip.
    pub rtt: Option<Duration>,
    /// The smallest round trip seen (Linux).
    pub min_rtt: Option<Duration>,
    /// The receiver's estimate of the round trip (Linux).
    pub recv_rtt: Option<Duration>,
    /// Data segments received, and those out of order: Linux counts
    /// segments (out of order since 5.4); Apple counts bytes, converted to
    /// segments of the connection's maximum segment size.
    pub data_in: Option<Segments>,
    /// Data segments sent (Linux) or packets sent (Apple), and those
    /// retransmitted.
    pub data_out: Option<Segments>,
    /// Whether anything arrived out of order; `None` when the platform
    /// does not say.
    pub out_of_order: Option<bool>,
}

/// Reads the counters of the TCP socket `fd`.
pub fn tcp_info(fd: BorrowedFd<'_>) -> io::Result<TcpInfo> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // `struct tcp_info` of the kernel's UAPI, read as bytes: older
        // kernels return a prefix, and the C library's copy of the struct
        // lags behind the kernel's.
        let mut info = [0u8; 248];
        let len = getsockopt(fd, libc::IPPROTO_TCP, libc::TCP_INFO, &mut info)?;
        let u32_at = |at: usize| -> Option<u64> {
            (len >= at + 4)
                .then(|| u64::from(u32::from_ne_bytes(info[at..at + 4].try_into().unwrap())))
        };
        let u64_at = |at: usize| -> Option<u64> {
            (len >= at + 8).then(|| u64::from_ne_bytes(info[at..at + 8].try_into().unwrap()))
        };
        let micros = |v: Option<u64>| {
            v.filter(|&us| us > 0 && us != u64::from(u32::MAX))
                .map(Duration::from_micros)
        };
        let retransmitted = u32_at(100).unwrap_or(0);
        // `tcpi_rcv_ooopack`, since 5.4.
        let out_of_order = u32_at(224);
        Ok(TcpInfo {
            unacked: u32_at(24).unwrap_or(0),
            received_bytes: u64_at(128),
            // `tcpi_segs_in`.
            heard: u32_at(140),
            retransmitted,
            rtt: micros(u32_at(68)),
            min_rtt: micros(u32_at(148)),
            recv_rtt: micros(u32_at(92)),
            // `tcpi_data_segs_in` (4.6).
            data_in: u32_at(152)
                .zip(out_of_order)
                .map(|(segments, marked)| Segments { segments, marked }),
            // `tcpi_data_segs_out` (4.6) and `tcpi_total_retrans`.
            data_out: u32_at(156).map(|segments| Segments {
                segments,
                marked: retransmitted,
            }),
            out_of_order: out_of_order.map(|n| n > 0),
        })
    }
    #[cfg(target_vendor = "apple")]
    {
        // `struct tcp_connection_info` of xnu, read as bytes: its TCP Fast
        // Open flags are bit fields sharing one word, which the C library
        // crate lays out as separate words, so its copy of the struct is
        // misplaced from there on. The 64-bit counters start at 56.
        let mut info = [0u8; 128];
        let len = getsockopt(fd, libc::IPPROTO_TCP, libc::TCP_CONNECTION_INFO, &mut info)?;
        let u32_at =
            |at: usize| u64::from(u32::from_ne_bytes(info[at..at + 4].try_into().unwrap()));
        let u64_at = |at: usize| u64::from_ne_bytes(info[at..at + 8].try_into().unwrap());
        // Up to `tcpi_txretransmitpackets`.
        if len < 112 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        // `tcpi_maxseg`.
        let segment = u32_at(16).max(1);
        // `tcpi_rxbytes` counts what arrived out of order too.
        let rx = u64_at(88);
        // `tcpi_rxoutoforderbytes`.
        let out_of_order = u64_at(96);
        // `tcpi_txretransmitpackets`.
        let retransmitted = u64_at(104);
        Ok(TcpInfo {
            // `tcpi_snd_sbbytes`: bytes in the send buffer, which holds
            // what is not acknowledged yet.
            unacked: u32_at(32),
            received_bytes: Some(rx.saturating_sub(out_of_order)),
            // `tcpi_rxpackets`.
            heard: Some(u64_at(80)),
            retransmitted,
            // `tcpi_srtt`, in milliseconds.
            rtt: Some(u32_at(44))
                .filter(|&ms| ms > 0)
                .map(Duration::from_millis),
            min_rtt: None,
            recv_rtt: None,
            data_in: Some(Segments {
                segments: rx.div_ceil(segment),
                marked: out_of_order.div_ceil(segment),
            }),
            // `tcpi_txpackets`.
            data_out: Some(Segments {
                segments: u64_at(56),
                marked: retransmitted,
            }),
            out_of_order: Some(out_of_order > 0),
        })
    }
    #[cfg(windows)]
    {
        let info = rivulet_windows::socket::tcp_info(fd)?;
        let segment = u64::from(info.mss).max(1);
        // The counters are bytes; `RttUs` is 0 before the first sample.
        let segments = |bytes: u64, marked: u32| Segments {
            segments: bytes.div_ceil(segment),
            marked: u64::from(marked).div_ceil(segment),
        };
        let data_out = segments(info.bytes_out, info.bytes_retransmitted);
        let micros = |us: u32| {
            Some(us)
                .filter(|&us| us > 0 && us != u32::MAX)
                .map(|us| Duration::from_micros(us.into()))
        };
        Ok(TcpInfo {
            unacked: info.bytes_in_flight.into(),
            received_bytes: Some(info.bytes_in),
            // Windows gives up on its own after five retransmissions.
            heard: None,
            retransmitted: data_out.marked,
            rtt: micros(info.rtt_us),
            min_rtt: micros(info.min_rtt_us),
            recv_rtt: None,
            data_in: Some(segments(info.bytes_in, info.bytes_reordered)),
            data_out: Some(data_out),
            out_of_order: Some(info.bytes_reordered > 0),
        })
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    )))]
    {
        let _ = fd;
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn getsockopt(fd: BorrowedFd<'_>, level: i32, name: i32, out: &mut [u8]) -> io::Result<usize> {
    let mut len = libc::socklen_t::try_from(out.len()).unwrap_or(libc::socklen_t::MAX);
    // SAFETY: `out` is writable for `len` bytes and `len` is a valid place
    // for the length the kernel writes back; `fd` is open for the call.
    let rc = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            level,
            name,
            out.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(len as usize)
}

/// The path of a dialed TCP connection. Its two stream halves hold it and
/// tell it when they drop their part of the socket ([`TcpPath::drop_half`]),
/// under the same lock as a reading, so a reading never meets a closed
/// descriptor.
#[derive(Debug)]
pub struct TcpPath {
    state: Mutex<State>,
    remote: Option<std::net::SocketAddr>,
    /// Set once the network forgot the connection (see [`crate::forgotten`]).
    given_up: AtomicBool,
    /// The task that waits for something to arrive.
    receiving: AtomicWaker,
    /// Bytes handed to the system to send.
    #[cfg(target_vendor = "apple")]
    written: std::sync::atomic::AtomicU64,
}

#[derive(Debug)]
struct State {
    fd: RawFd,
    /// Halves that still hold the socket.
    halves: u8,
    /// The counters at the last reading.
    last_in: Segments,
    last_out: Segments,
    /// What changed between the last reading and the socket's close, read
    /// just before the last half let go of it; handed out once.
    closing: Option<PathReading>,
    listed: Option<Listed>,
}

impl TcpPath {
    /// The path of the socket `fd`, connected to `remote`, held by both
    /// its halves.
    pub(crate) fn new(fd: BorrowedFd<'_>, remote: Option<std::net::SocketAddr>) -> Self {
        TcpPath {
            state: Mutex::new(State {
                fd: fd.as_raw_fd(),
                halves: 2,
                last_in: Segments::default(),
                last_out: Segments::default(),
                closing: None,
                listed: None,
            }),
            remote,
            given_up: AtomicBool::new(false),
            receiving: AtomicWaker::new(),
            #[cfg(target_vendor = "apple")]
            written: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// The system took `bytes` to send.
    pub(crate) fn wrote(&self, bytes: usize) {
        #[cfg(target_vendor = "apple")]
        self.written.fetch_add(bytes as u64, Ordering::Relaxed);
        #[cfg(not(target_vendor = "apple"))]
        let _ = bytes;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keeps `listed` until the socket closes.
    pub(crate) fn list(&self, listed: Listed) {
        self.lock().listed = Some(listed);
    }

    /// The socket's counters while it is open.
    pub(crate) fn info(&self) -> Option<TcpInfo> {
        let state = self.lock();
        if state.halves == 0 {
            return None;
        }
        // SAFETY: as in [`read`], the halves hold the socket open while
        // `halves` is nonzero and the lock is held.
        let info = tcp_info(unsafe { BorrowedFd::borrow_raw(state.fd) }).ok()?;
        // What left the send buffer was acknowledged.
        #[cfg(target_vendor = "apple")]
        let info = TcpInfo {
            heard: info.heard.map(|packets| {
                let written = self.written.load(Ordering::Relaxed);
                packets.wrapping_add(written.wrapping_sub(info.unacked))
            }),
            ..info
        };
        Some(info)
    }

    /// Ends the connection: whoever receives from it gets an error.
    pub(crate) fn give_up(&self) {
        self.given_up.store(true, Ordering::SeqCst);
        self.receiving.wake();
    }

    /// Ready once the connection is given up; asked when nothing has arrived.
    pub(crate) fn poll_given_up(&self, cx: &mut Context<'_>) -> Poll<io::Error> {
        self.receiving.register(cx.waker());
        if self.given_up.load(Ordering::SeqCst) {
            Poll::Ready(io::ErrorKind::TimedOut.into())
        } else {
            Poll::Pending
        }
    }

    /// Counts a half out and runs `release` (which drops its part of the
    /// socket) under the lock. The last half reads the socket first, so
    /// what the connection did at its end is still handed out.
    pub(crate) fn release(&self, release: impl FnOnce()) {
        let mut state = self.lock();
        if state.halves == 1 {
            state.closing = read(&mut state);
        }
        state.halves = state.halves.saturating_sub(1);
        release();
        let listed = (state.halves == 0).then(|| state.listed.take());
        // It takes a lock that is held while this one is taken.
        drop(state);
        drop(listed);
    }
}

impl PathSource for TcpPath {
    fn read(&self) -> Option<PathReading> {
        let mut state = self.lock();
        if state.halves == 0 {
            return state.closing.take();
        }
        read(&mut state)
    }
    fn remote(&self) -> Option<std::net::SocketAddr> {
        self.remote
    }
    fn rtt(&self) -> Option<std::time::Duration> {
        self.info()?.rtt
    }
}

/// Reads the socket of `state`, whose halves still hold it.
fn read(state: &mut State) -> Option<PathReading> {
    if state.halves == 0 {
        return None;
    }
    // SAFETY: a half holds the socket open while `halves` is nonzero,
    // and lets go of it only under the lock that guards `state`
    // ([`TcpPath::release`]).
    let fd = unsafe { BorrowedFd::borrow_raw(state.fd) };
    let info = tcp_info(fd).ok()?;
    let since = |now: Segments, last: &mut Segments| {
        let delta = Segments {
            segments: now.segments.saturating_sub(last.segments),
            marked: now.marked.saturating_sub(last.marked),
        };
        *last = now;
        delta
    };
    let inbound = info.data_in.map(|now| since(now, &mut state.last_in));
    let outbound = info.data_out.map(|now| since(now, &mut state.last_out));
    Some(PathReading {
        kind: PathKind::Tcp,
        rtt: info.rtt,
        min_rtt: info.min_rtt,
        recv_rtt: info.recv_rtt,
        inbound,
        outbound,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rivulet_core::fd::AsFd;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    ))]
    #[tokio::test]
    async fn a_connection_counts_what_it_moved() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut b = vec![0u8; 5];
            s.read_exact(&mut b).await.unwrap();
            s.write_all(&vec![7u8; 256 << 10]).await.unwrap();
            s
        });
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        c.write_all(b"hello").await.unwrap();
        let mut b = vec![0u8; 256 << 10];
        c.read_exact(&mut b).await.unwrap();
        let _server = server.await.unwrap();
        let info = tcp_info(c.as_fd()).unwrap();
        assert_eq!(info.received_bytes, Some(256 << 10));
        assert!(info.rtt.is_some(), "{info:?}");
        let data_in = info.data_in.expect("segments in");
        assert!(data_in.segments >= 4, "{info:?}");
        assert_eq!(data_in.marked, 0, "{info:?}");
        assert!(info.data_out.unwrap().segments >= 1, "{info:?}");

        // A path hands out what changed since it was last read, and
        // nothing once both halves dropped their part.
        let path = TcpPath::new(c.as_fd(), c.peer_addr().ok());
        assert_eq!(path.remote(), c.peer_addr().ok());
        // Its round trip can be read without taking the counts.
        assert_eq!(path.rtt(), info.rtt);
        let first = path.read().unwrap();
        assert_eq!(first.kind, PathKind::Tcp);
        assert_eq!(first.inbound.unwrap().segments, data_in.segments);
        let again = path.read().unwrap();
        assert_eq!(again.inbound.unwrap().segments, 0);
        path.release(|| ());
        assert!(path.read().is_some());
        path.release(|| ());
        assert!(path.rtt().is_none());
        let closing = path.read().expect("read when the socket closed");
        assert_eq!(closing.inbound.unwrap().segments, 0);
        assert!(path.read().is_none());
    }

    /// What tells a connection with an answer from one without
    /// ([`crate::forgotten`]).
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    #[tokio::test]
    async fn an_acknowledgment_alone_is_heard() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, server) =
            tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let (mut client, _server) = (client.unwrap(), server.unwrap());
        let path = TcpPath::new(client.as_fd(), None);
        let heard = || path.info().unwrap().heard.unwrap();
        for _ in 0..3 {
            let before = heard();
            client.write_all(b"hello").await.unwrap();
            path.wrote(5);
            tokio::time::timeout(Duration::from_secs(5), async {
                while heard() == before {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("heard");
        }
    }

    /// Has the system drop whatever comes for `socket` over loopback, whose
    /// packets start with a TTL of 64.
    #[cfg(target_os = "linux")]
    pub(crate) fn ignore_everything(socket: &tokio::net::TcpStream) {
        let least: libc::c_int = 255;
        // SAFETY: the value is an `int` and the length is its size; the
        // descriptor is open for the call.
        let rc = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_MINTTL,
                (&raw const least).cast(),
                size_of_val(&least) as libc::socklen_t,
            )
        };
        assert_eq!(rc, 0, "{}", io::Error::last_os_error());
    }
}
