//! Packet I/O for Apple `utun` control sockets.
//!
//! Every packet on the socket carries a 4-byte protocol family header
//! ([`crate::utun_header`]). Packets move in batches with the private
//! `recvmsg_x`/`sendmsg_x` calls when available, falling back to
//! `recvmsg`/`sendmsg` one datagram at a time.
//!
//! **Write pacing.** When `utun` runs in netif (Skywalk) mode, packets written
//! by the process wait on an input chain that holds at most
//! `net.utun.max_pending_input` (512) packets. A write past that limit fails
//! with `ENOSPC` and the kernel never frees the refused packet's buffer, so
//! every such failure leaks kernel memory until reboot. The chain drains as
//! the kernel ingests packets, which the interface's input packet counter
//! shows. [`Pacer`] keeps an estimate of the chain depth from that counter and
//! stops writing below the limit; while it holds writes back,
//! [`Queue::send_retry_after`] says when to try again, because the socket
//! stays writable throughout.
//!
//! **Large frames.** `sendmsg_x` builds kernel buffers for the whole batch
//! before sending any of it. Frames above 4 KiB take 16 KiB clusters from a
//! small pool, so a large batch of them can fail with `ENOBUFS` without
//! sending anything. Batches that contain such frames shrink when that
//! happens and grow back as they succeed.
//!

use crate::{Tun, TunConfig, UTUN_BATCH_FALLBACKS, device, error::Error, utun_header};
use libc::{c_int, c_uint, c_void, iovec, socklen_t};
use rivulet_core::{
    buf::{Buf, BufPool},
    component::{BatchFallback, BatchSocket},
    packet::{Offload, OffloadCaps, Packet, Readiness},
};
use std::{
    ffi::CString,
    fmt, io,
    mem::{self, MaybeUninit},
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    ptr,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

// From XNU's sys/sys_domain.h and net/if_utun.h. Some of these declarations
// are only in the macOS SDK.
const SYSPROTO_CONTROL: c_int = 2;
const UTUN_OPT_FLAGS: c_int = 1;
const UTUN_OPT_IFNAME: c_int = 2;
const UTUN_OPT_ENABLE_CHANNEL: c_int = 17;
const UTUN_OPT_ENABLE_NETIF: c_int = 20;
const RTM_IFINFO2: u8 = 0x12;

/// Most packets moved by one `recvmsg_x` or `sendmsg_x` call.
const MAX_BATCH: usize = 64;
/// Smallest receive batch; the size adapts between this and [`MAX_BATCH`].
const MIN_RECV_BATCH: usize = 8;
/// Frames above this (header included) need a 16 KiB kernel cluster.
const LARGE_FRAME: usize = 4096;
/// Retry delay after the kernel ran out of buffers for a single frame.
const NO_BUFFER_RETRY: Duration = Duration::from_micros(100);

#[repr(C)]
struct MsgHdrX {
    msg_name: *mut c_void,
    msg_namelen: socklen_t,
    msg_iov: *mut iovec,
    msg_iovlen: c_int,
    msg_control: *mut c_void,
    msg_controllen: socklen_t,
    msg_flags: c_int,
    msg_datalen: usize,
}

impl MsgHdrX {
    /// A header with every field cleared except the vector; older kernels
    /// reject headers with stale fields.
    fn new(iov: *mut iovec, len: c_int) -> Self {
        Self {
            msg_name: ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: iov,
            msg_iovlen: len,
            msg_control: ptr::null_mut(),
            msg_controllen: 0,
            msg_flags: 0,
            msg_datalen: 0,
        }
    }

    fn single(&self) -> libc::msghdr {
        libc::msghdr {
            msg_name: ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: self.msg_iov,
            msg_iovlen: self.msg_iovlen,
            msg_control: ptr::null_mut(),
            msg_controllen: 0,
            msg_flags: 0,
        }
    }
}

type BatchCall = unsafe extern "C" fn(RawFd, *mut MsgHdrX, c_uint, c_int) -> isize;
type Warning = Arc<dyn Fn(BatchFallback) + Send + Sync>;

#[derive(Clone, Copy)]
struct BatchApi {
    recv: BatchCall,
    send: BatchCall,
}

static BATCH_API: OnceLock<Option<BatchApi>> = OnceLock::new();

fn forced_off(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

fn batch_api() -> Option<BatchApi> {
    *BATCH_API.get_or_init(|| {
        if forced_off(std::env::var_os("RIVULET_NO_SENDMSG_X").as_deref()) {
            return None;
        }
        // SAFETY: dlsym reads these NUL-terminated names from loaded libraries.
        let (recv, send) = unsafe {
            (
                libc::dlsym(libc::RTLD_DEFAULT, c"recvmsg_x".as_ptr()),
                libc::dlsym(libc::RTLD_DEFAULT, c"sendmsg_x".as_ptr()),
            )
        };
        if recv.is_null() || send.is_null() {
            return None;
        }
        // SAFETY: these symbols have the msghdr_x ABI defined in XNU.
        Some(unsafe {
            BatchApi {
                recv: mem::transmute::<*mut c_void, BatchCall>(recv),
                send: mem::transmute::<*mut c_void, BatchCall>(send),
            }
        })
    })
}

struct BatchState(AtomicBool);

impl BatchState {
    fn new(active: bool) -> Self {
        Self(AtomicBool::new(active))
    }

    fn active(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn fall_back(&self, error: &io::Error, report: impl FnOnce()) -> bool {
        // Darwin distinguishes ENOTSUP from EOPNOTSUPP. EINVAL can mean
        // invalid headers or flags and ENOBUFS/ENOSPC are backpressure.
        if !matches!(
            error.raw_os_error(),
            Some(libc::ENOSYS | libc::ENOTSUP | libc::EOPNOTSUPP)
        ) {
            return false;
        }
        if self.0.swap(false, Ordering::Relaxed) {
            report();
        }
        true
    }
}

#[derive(Default)]
struct BatchWarning {
    sink: Option<Warning>,
    /// The packet stack can start before the engine can publish events.
    pending: Option<BatchFallback>,
}

impl Tun {
    /// Takes a descriptor of an existing Apple utun interface. Packets carry
    /// a four-byte protocol family header. The platform owns the network
    /// settings and may keep its own descriptor to the same interface.
    pub fn from_utun_fd(fd: OwnedFd, mtu: u16) -> Result<Self, Error> {
        if mtu < 576 {
            return Err(Error::InvalidConfig(format!("MTU {mtu} is below 576")));
        }
        let device = Device::from_platform(fd, usize::from(mtu), TunConfig::default().headroom)?;
        Ok(Self {
            device: device::Device::PlatformUtun(Arc::new(device)),
        })
    }

    /// Sets the sink for a runtime failure of Apple utun batch I/O.
    pub fn set_batch_fallback_warning(&self, warn: Arc<dyn Fn(BatchFallback) + Send + Sync>) {
        match &self.device {
            #[cfg(target_os = "macos")]
            device::Device::System(d) => d.set_warning(warn),
            device::Device::PlatformUtun(d) => d.set_warning(warn),
            _ => {}
        }
    }
}

/// An open `utun` interface.
pub(crate) struct Device {
    fd: OwnedFd,
    name: String,
    index: u32,
    mtu: usize,
    headroom: usize,
    pacer: Option<Mutex<Pacer>>,
    batch: BatchState,
    api: Option<BatchApi>,
    warn: Mutex<BatchWarning>,
}

impl fmt::Debug for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Device")
            .field("name", &self.name)
            .field("index", &self.index)
            .field("mtu", &self.mtu)
            .field("paced", &self.pacer.is_some())
            .finish()
    }
}

impl Device {
    pub(crate) fn new(fd: OwnedFd, mtu: usize, headroom: usize) -> Result<Self, Error> {
        let name = utun_name(fd.as_fd())?;
        let index = interface_index(&name)?;
        let netif = utun_optional_int(fd.as_fd(), UTUN_OPT_ENABLE_NETIF)
            .map_err(|e| Error::sys("read utun netif mode", e))?;
        let pacer = if netif {
            Some(Mutex::new(
                Pacer::new(index).map_err(Error::at("read utun input statistics"))?,
            ))
        } else {
            None
        };
        let api = batch_api();
        if api.is_some() {
            // XNU's list send rejects MSG_NOSIGNAL. In an embedder the
            // process may have the default handler for SIGPIPE.
            rustix::net::sockopt::set_socket_nosigpipe(&fd, true)
                .map_err(Error::at("set SO_NOSIGPIPE"))?;
        }
        Ok(Self {
            fd,
            name,
            index,
            mtu,
            headroom,
            pacer,
            batch: BatchState::new(api.is_some()),
            api,
            warn: Mutex::default(),
        })
    }

    pub(crate) fn from_platform(fd: OwnedFd, mtu: usize, headroom: usize) -> Result<Self, Error> {
        let flags = utun_int(fd.as_fd(), UTUN_OPT_FLAGS)
            .map_err(|e| Error::sys("read utun framing flags", e))?;
        // No UUID header, disabled input/output, or other flag we do not understand.
        if flags != 0 {
            return Err(Error::Unsupported("platform utun socket flags"));
        }
        // XNU routes packets through a kernel pipe when the platform enabled one.
        if utun_optional_int(fd.as_fd(), UTUN_OPT_ENABLE_CHANNEL)
            .map_err(|e| Error::sys("read utun kernel pipe mode", e))?
        {
            return Err(Error::Unsupported("platform utun kernel pipe"));
        }
        Self::new(fd, mtu, headroom)
    }

    pub(crate) fn set_warning(&self, warn: Warning) {
        let pending = {
            let mut state = self.warn.lock().unwrap_or_else(PoisonError::into_inner);
            state.sink = Some(warn.clone());
            state.pending.take()
        };
        if let Some(message) = pending {
            warn(message);
        }
    }

    fn batch_api(&self) -> Option<BatchApi> {
        self.api.filter(|_| self.batch.active())
    }

    fn fall_back(&self, call: &str, error: &io::Error) -> bool {
        self.batch.fall_back(error, || {
            UTUN_BATCH_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            let message = BatchFallback {
                socket: BatchSocket::Tun,
                interface: Some(self.name.clone()),
                operation: call.into(),
                error: error.to_string(),
            };
            let warn = {
                let mut state = self.warn.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(warn) = state.sink.clone() else {
                    state.pending = Some(message);
                    return;
                };
                warn
            };
            warn(message);
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn descriptor(&self) -> &OwnedFd {
        &self.fd
    }
    pub(crate) fn index(&self) -> u32 {
        self.index
    }
    pub(crate) fn headroom(&self) -> usize {
        self.headroom
    }
    pub(crate) fn mtu(&self) -> usize {
        self.mtu
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        let mut caps = OffloadCaps::default();
        caps.max_packet = self.mtu;
        caps
    }
    pub(crate) fn queue_count(&self) -> usize {
        1
    }
}

fn utun_name(fd: BorrowedFd<'_>) -> Result<String, Error> {
    let mut buf = [0u8; libc::IFNAMSIZ];
    let mut len = buf.len() as socklen_t;
    // SAFETY: the option writes at most `len` bytes into `buf` and updates `len`.
    let rc = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            SYSPROTO_CONTROL,
            UTUN_OPT_IFNAME,
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(Error::sys(
            "read the utun interface name",
            io::Error::last_os_error(),
        ));
    }
    let bytes = &buf[..(len as usize).min(buf.len())];
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8(bytes[..end].to_vec()).map_err(|_| Error::Io {
        operation: "read the utun interface name",
        source: io::Error::new(io::ErrorKind::InvalidData, "name is not UTF-8"),
    })
}

fn interface_index(name: &str) -> Result<u32, Error> {
    let cname = CString::new(name).map_err(|_| Error::InvalidConfig(name.into()))?;
    // SAFETY: `cname` is a valid NUL-terminated string.
    let index = unsafe { libc::if_nametoindex(cname.as_ptr()) };
    if index == 0 {
        return Err(Error::sys(
            "look up the interface index",
            io::Error::last_os_error(),
        ));
    }
    Ok(index)
}

fn utun_int(fd: BorrowedFd<'_>, name: c_int) -> io::Result<c_int> {
    let mut value: c_int = 0;
    let mut len = mem::size_of::<c_int>() as socklen_t;
    // SAFETY: the option writes at most `len` bytes into `value`.
    let rc = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            SYSPROTO_CONTROL,
            name,
            ptr::from_mut(&mut value).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if len as usize != mem::size_of::<c_int>() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(value)
}

/// The Skywalk options are absent in XNU builds without utun nexus support.
fn utun_optional_int(fd: BorrowedFd<'_>, name: c_int) -> io::Result<bool> {
    match utun_int(fd, name) {
        Ok(value) => Ok(value != 0),
        Err(error) if error.raw_os_error() == Some(libc::ENOPROTOOPT) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Paces writes in netif mode to keep the input chain below its limit.
///
/// The estimate of packets waiting on the chain is the number written minus
/// the number the interface has counted as input. Sampling the counter costs a
/// `sysctl`, so between samples the estimate only grows by what was written,
/// which errs on the safe side.
struct Pacer {
    index: u32,
    /// The kernel's chain limit.
    limit: u64,
    /// The estimate writes stay under.
    high_water: u64,
    /// Input counter value that corresponds to zero packets written.
    base: u64,
    written: u64,
    /// Estimate at the last sample, and `written` at that time.
    sampled_depth: u64,
    sampled_written: u64,
    sampled_at: Instant,
    last_counter: u64,
    /// Consecutive samples without progress while packets were waiting.
    idle_samples: u32,
}

impl Pacer {
    /// Minimum time between counter samples.
    const SAMPLE_INTERVAL: Duration = Duration::from_millis(1);
    /// Samples without progress before a probe is allowed.
    const PROBE_AFTER: u32 = 16;
    /// Packets in a probe, written to make a stalled chain drain.
    const PROBE: u64 = 8;
    /// Default for `net.utun.max_pending_input`.
    const DEFAULT_LIMIT: u64 = 512;

    fn new(index: u32) -> io::Result<Self> {
        let limit = sysctl_u32("net.utun.max_pending_input")
            .map_or(Self::DEFAULT_LIMIT, u64::from)
            .max(Self::PROBE * 2);
        let counter = input_packets(index)?;
        Ok(Self {
            index,
            limit,
            high_water: limit * 3 / 4,
            base: counter,
            written: 0,
            sampled_depth: 0,
            sampled_written: 0,
            sampled_at: Instant::now(),
            last_counter: counter,
            idle_samples: 0,
        })
    }

    fn depth(&self) -> u64 {
        self.sampled_depth + (self.written - self.sampled_written)
    }

    /// Reads the input counter if the last sample is old enough.
    fn sample(&mut self, now: Instant) {
        if now.duration_since(self.sampled_at) < Self::SAMPLE_INTERVAL {
            return;
        }
        self.sampled_at = now;
        let Ok(counter) = input_packets(self.index) else {
            return;
        };
        let consumed = counter.saturating_sub(self.base);
        self.sampled_depth = self.written.saturating_sub(consumed);
        self.sampled_written = self.written;
        if counter == self.last_counter && self.sampled_depth > 0 {
            self.idle_samples = self.idle_samples.saturating_add(1);
        } else {
            self.idle_samples = 0;
        }
        self.last_counter = counter;
    }

    /// How many of `want` packets may be written now.
    fn room(&mut self, want: usize, now: Instant) -> usize {
        let want = want as u64;
        if self.depth() + want > self.high_water {
            self.sample(now);
        }
        let depth = self.depth();
        let mut room = self.high_water.saturating_sub(depth);
        if room == 0 && self.idle_samples >= Self::PROBE_AFTER {
            // Nothing drained for a while: write a few packets so the kernel
            // syncs the chain, staying under the hard limit when possible.
            room = if depth + Self::PROBE < self.limit {
                Self::PROBE
            } else {
                1
            };
            self.idle_samples = 0;
        }
        room.min(want) as usize
    }

    fn retry_after(&self, now: Instant) -> Duration {
        Self::SAMPLE_INTERVAL
            .saturating_sub(now.duration_since(self.sampled_at))
            .max(NO_BUFFER_RETRY)
    }

    fn wrote(&mut self, n: usize) {
        self.written += n as u64;
    }

    /// The kernel refused a write because the chain is full: realign the
    /// estimate so it reads the limit now. Packets the kernel dropped behind
    /// the refused one never reach the counter, which this also absorbs.
    fn overflowed(&mut self, now: Instant) {
        let counter = input_packets(self.index).unwrap_or(self.last_counter);
        self.base = counter.saturating_sub(self.written.saturating_sub(self.limit));
        self.last_counter = counter;
        self.sampled_depth = self.limit;
        self.sampled_written = self.written;
        self.sampled_at = now;
    }
}

fn sysctl_u32(name: &str) -> Option<u32> {
    let cname = CString::new(name).ok()?;
    let mut value: u32 = 0;
    let mut len = mem::size_of::<u32>();
    // SAFETY: `value` has room for `len` bytes; no new value is written.
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            ptr::from_mut(&mut value).cast(),
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len == mem::size_of::<u32>()).then_some(value)
}

/// Reads the interface's 64-bit input packet counter with the
/// `NET_RT_IFLIST2` sysctl, which returns only the requested interface.
fn input_packets(index: u32) -> io::Result<u64> {
    let mut mib = [
        libc::CTL_NET,
        libc::PF_ROUTE,
        0,
        0,
        libc::NET_RT_IFLIST2,
        index as c_int,
    ];
    let mut buf = vec![0u8; 4096];
    loop {
        let mut len = buf.len();
        // SAFETY: `buf` has room for `len` bytes and `mib` holds `mib.len()`
        // names; no new value is written.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as c_uint,
                buf.as_mut_ptr().cast(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENOMEM) && buf.len() < 1 << 20 {
                buf.resize(buf.len() * 2, 0);
                continue;
            }
            return Err(err);
        }
        buf.truncate(len);
        break;
    }
    let mut rest = buf.as_slice();
    let header = mem::size_of::<libc::if_msghdr2>();
    while rest.len() >= header {
        let mut msg = MaybeUninit::<libc::if_msghdr2>::uninit();
        // SAFETY: `rest` holds at least `size_of::<if_msghdr2>()` bytes, and
        // the struct is plain data valid for any bit pattern; the copy is
        // unaligned-safe.
        let msg = unsafe {
            ptr::copy_nonoverlapping(rest.as_ptr(), msg.as_mut_ptr().cast::<u8>(), header);
            msg.assume_init()
        };
        if msg.ifm_type == RTM_IFINFO2 && u32::from(msg.ifm_index) == index {
            return Ok(msg.ifm_data.ifi_ipackets);
        }
        let step = usize::from(msg.ifm_msglen);
        if step == 0 || step > rest.len() {
            break;
        }
        rest = &rest[step..];
    }
    Err(io::Error::from(io::ErrorKind::NotFound))
}

/// Vectors handed to `recvmsg_x`/`sendmsg_x`. They point into packet buffers
/// only during a call and are rebuilt before every call.
#[derive(Default)]
struct Scratch {
    iov: Vec<iovec>,
    msgs: Vec<MsgHdrX>,
}

// SAFETY: the raw pointers are never dereferenced outside the system call
// that the same thread builds them for, so moving the vectors to another
// thread between calls is harmless.
unsafe impl Send for Scratch {}

/// A handle on the device's single queue.
pub(crate) struct Queue {
    device: Arc<Device>,
    pool: BufPool,
    /// Receive buffers allocated but not yet filled.
    slots: Vec<Buf>,
    recv_batch: usize,
    /// Most packets in a send batch that contains large frames.
    large_batch: usize,
    scratch: Scratch,
    dropped: u64,
    retry_after: Option<Duration>,
}

impl fmt::Debug for Queue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Queue")
            .field("device", &self.device.name)
            .field("recv_batch", &self.recv_batch)
            .field("large_batch", &self.large_batch)
            .field("dropped", &self.dropped)
            .finish()
    }
}

impl Queue {
    pub(crate) fn new(device: Arc<Device>, index: usize, pool: BufPool) -> Self {
        debug_assert_eq!(index, 0);
        Self {
            device,
            pool,
            slots: Vec::new(),
            recv_batch: MIN_RECV_BATCH,
            large_batch: MAX_BATCH,
            scratch: Scratch::default(),
            dropped: 0,
            retry_after: None,
        }
    }

    pub(crate) fn index(&self) -> usize {
        0
    }
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
    pub(crate) fn send_retry_after(&self) -> Option<Duration> {
        self.retry_after
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        self.device.offload()
    }
    pub(crate) fn mtu(&self) -> usize {
        self.device.mtu
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        Readiness::Fd(self.device.fd.as_fd())
    }

    pub(crate) fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        if max == 0 {
            return Ok(0);
        }
        let frame = utun_header::HEADER_LEN + self.device.mtu;
        let mut delivered = 0;
        while delivered < max {
            let batch = self.device.batch_api();
            let count = if batch.is_some() {
                (max - delivered).min(self.recv_batch)
            } else {
                1
            };
            while self.slots.len() < count {
                self.slots
                    .push(self.pool.allocate(self.device.headroom, frame, 0));
            }
            let Scratch { iov, msgs } = &mut self.scratch;
            iov.clear();
            msgs.clear();
            for slot in &mut self.slots[..count] {
                let spare = &mut slot.spare_mut()[..frame];
                iov.push(iovec {
                    iov_base: spare.as_mut_ptr().cast(),
                    iov_len: spare.len(),
                });
            }
            for entry in iov.iter_mut() {
                msgs.push(MsgHdrX::new(entry, 1));
            }
            let fd = self.device.fd.as_raw_fd();
            let received = if let Some(api) = batch {
                // SAFETY: each header points at an iovec over writable space
                // in a slot and all three vectors stay in place for the call.
                unsafe { (api.recv)(fd, msgs.as_mut_ptr(), count as c_uint, libc::MSG_DONTWAIT) }
            } else {
                let msg = &mut msgs[0];
                let mut single = msg.single();
                // SAFETY: single references the writable iovec of the first slot.
                let len = unsafe { libc::recvmsg(fd, &mut single, libc::MSG_DONTWAIT) };
                if len < 0 {
                    len
                } else {
                    msg.msg_datalen = len as usize;
                    msg.msg_flags = single.msg_flags;
                    1
                }
            };
            if received < 0 {
                let err = io::Error::last_os_error();
                if batch.is_some() && self.device.fall_back("recvmsg_x", &err) {
                    continue;
                }
                match err.kind() {
                    io::ErrorKind::Interrupted => continue,
                    _ if delivered > 0 => break,
                    _ => return Err(err),
                }
            }
            let received = received as usize;
            if received == 0 {
                break;
            }
            if batch.is_some() {
                self.recv_batch = if received == count {
                    (count * 2).min(MAX_BATCH)
                } else if received * 2 < count {
                    (count / 2).max(MIN_RECV_BATCH)
                } else {
                    count
                };
            }
            for (msg, mut buf) in msgs.iter().zip(self.slots.drain(..received)) {
                let truncated = msg.msg_flags & libc::MSG_TRUNC != 0;
                let len = msg.msg_datalen.min(frame);
                buf.commit(len);
                if truncated || !utun_header::check(buf.as_slice()) {
                    self.dropped += 1;
                    continue;
                }
                buf.advance(utun_header::HEADER_LEN);
                out.push(Packet::new(buf, Offload::none()));
                delivered += 1;
            }
            if received < count {
                break;
            }
        }
        if delivered == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(delivered)
    }

    pub(crate) fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        self.retry_after = None;
        if packets.is_empty() {
            return Ok(0);
        }
        let mut done = 0;
        let mut error = None;
        'batches: while done < packets.len() {
            // Malformed packets at the front are dropped; one further back
            // ends the batch so the next round drops it here.
            let first = &packets[done];
            if first.offload != Offload::none()
                || utun_header::for_packet(first.buf.as_slice()).is_none()
            {
                self.dropped += 1;
                done += 1;
                continue;
            }
            let mut end = done;
            let mut large = false;
            let batch = self.device.batch_api();
            let max = if batch.is_some() { MAX_BATCH } else { 1 };
            while end < packets.len() && end - done < max {
                let packet = &packets[end];
                let bytes = packet.buf.as_slice();
                if packet.offload != Offload::none() || utun_header::for_packet(bytes).is_none() {
                    break;
                }
                let is_large = packet.len() + utun_header::HEADER_LEN > LARGE_FRAME;
                if (large || is_large) && end - done >= self.large_batch {
                    break;
                }
                large |= is_large;
                end += 1;
            }
            let mut count = end - done;
            let now = Instant::now();
            if let Some(pacer) = &self.device.pacer {
                let mut pacer = pacer.lock().unwrap_or_else(PoisonError::into_inner);
                count = pacer.room(count, now);
                if count == 0 {
                    self.retry_after = Some(pacer.retry_after(now));
                    break;
                }
            }
            loop {
                let Scratch { iov, msgs } = &mut self.scratch;
                iov.clear();
                msgs.clear();
                // Every message is the family header, the packet's buffer
                // and the parts of its tail.
                for packet in &packets[done..done + count] {
                    let bytes = packet.buf.as_slice();
                    let header = utun_header::for_packet(bytes).expect("checked above");
                    iov.push(iovec {
                        iov_base: header.as_ptr().cast_mut().cast(),
                        iov_len: header.len(),
                    });
                    iov.push(iovec {
                        iov_base: bytes.as_ptr().cast_mut().cast(),
                        iov_len: bytes.len(),
                    });
                    for part in &packet.tail {
                        iov.push(iovec {
                            iov_base: part.as_ptr().cast_mut().cast(),
                            iov_len: part.len(),
                        });
                    }
                }
                // Built only once `iov` is complete, so it no longer moves.
                let mut at = 0;
                for packet in &packets[done..done + count] {
                    let parts = 2 + packet.tail.len() as c_int;
                    msgs.push(MsgHdrX::new(iov[at..].as_mut_ptr(), parts));
                    at += parts as usize;
                }
                let fd = self.device.fd.as_raw_fd();
                let sent = if let Some(api) = batch {
                    // SAFETY: headers point at iovecs over the family headers
                    // and packet data, all kept in place for the call.
                    unsafe {
                        (api.send)(fd, msgs.as_mut_ptr(), count as c_uint, libc::MSG_DONTWAIT)
                    }
                } else {
                    // SAFETY: the first header describes one packet just as above.
                    let rc = unsafe {
                        libc::sendmsg(
                            fd,
                            &msgs[0].single(),
                            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                        )
                    };
                    if rc < 0 { rc } else { 1 }
                };
                if sent >= 0 {
                    let sent = (sent as usize).min(count);
                    done += sent;
                    if let Some(pacer) = &self.device.pacer {
                        pacer
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .wrote(sent);
                    }
                    if batch.is_some() && large {
                        self.large_batch = (self.large_batch + 1).min(MAX_BATCH);
                    }
                    if sent < count {
                        break 'batches;
                    }
                    continue 'batches;
                }
                let err = io::Error::last_os_error();
                if batch.is_some() && self.device.fall_back("sendmsg_x", &err) {
                    continue 'batches;
                }
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::EAGAIN) => break 'batches,
                    // Building the batch failed before anything was sent.
                    Some(libc::ENOBUFS) => {
                        if large && count > 1 {
                            count /= 2;
                            self.large_batch = count;
                            continue;
                        }
                        self.retry_after = Some(NO_BUFFER_RETRY);
                        break 'batches;
                    }
                    // The kernel took the whole batch: the packets before the
                    // failing one were delivered and the rest were dropped.
                    Some(libc::ENOSPC) => {
                        if let Some(pacer) = &self.device.pacer {
                            let mut pacer = pacer.lock().unwrap_or_else(PoisonError::into_inner);
                            pacer.wrote(count);
                            pacer.overflowed(now);
                        }
                        self.dropped += 1;
                        done += count;
                        continue 'batches;
                    }
                    Some(libc::EINVAL | libc::EMSGSIZE) => {
                        self.dropped += count as u64;
                        done += count;
                        continue 'batches;
                    }
                    _ => {
                        error = Some(err);
                        break 'batches;
                    }
                }
            }
        }
        packets.drain(..done);
        match error {
            Some(err) if done == 0 => Err(err),
            _ if done == 0 => Err(io::ErrorKind::WouldBlock.into()),
            _ => Ok(done),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::net::UnixDatagram, sync::atomic::AtomicUsize};

    #[test]
    fn batch_switch_is_explicit() {
        assert!(forced_off(Some(OsStr::new("1"))));
        for value in [None, Some(OsStr::new("0")), Some(OsStr::new("true"))] {
            assert!(!forced_off(value));
        }
        if forced_off(std::env::var_os("RIVULET_NO_SENDMSG_X").as_deref()) {
            assert!(batch_api().is_none());
        }
    }

    #[test]
    fn only_unsupported_errors_disable_batching() {
        let state = BatchState::new(true);
        for code in [
            libc::EINTR,
            libc::EAGAIN,
            libc::ENOBUFS,
            libc::ENOSPC,
            libc::EINVAL,
            libc::EMSGSIZE,
            libc::EBADF,
        ] {
            assert!(!state.fall_back(&io::Error::from_raw_os_error(code), || panic!()));
            assert!(state.active());
        }
        for code in [libc::ENOSYS, libc::ENOTSUP, libc::EOPNOTSUPP] {
            let error = io::Error::from_raw_os_error(code);
            let state = BatchState::new(true);
            assert!(state.fall_back(&error, || {}));
            assert!(!state.active());
            assert!(state.fall_back(&error, || panic!("reported twice")));
        }
    }

    #[test]
    fn either_batch_call_switches_the_device_to_single_datagrams() {
        unsafe extern "C" fn unsupported(_: RawFd, _: *mut MsgHdrX, _: c_uint, _: c_int) -> isize {
            // SAFETY: __error points to the current thread's errno.
            unsafe { *libc::__error() = libc::EOPNOTSUPP };
            -1
        }
        let fallbacks = crate::utun_batch_fallbacks();
        let warnings = Arc::new(AtomicUsize::new(0));
        for receive_first in [true, false] {
            let (fd, peer) = UnixDatagram::pair().unwrap();
            peer.set_nonblocking(true).unwrap();
            let dev = Arc::new(Device {
                fd: fd.into(),
                name: "utun-test".into(),
                index: 0,
                mtu: 576,
                headroom: 32,
                pacer: None,
                batch: BatchState::new(true),
                api: Some(BatchApi {
                    recv: unsupported,
                    send: unsupported,
                }),
                warn: Mutex::default(),
            });
            let count = warnings.clone();
            let warn: Warning = Arc::new(move |fallback| {
                assert!(fallback.operation.contains(if receive_first {
                    "recvmsg_x"
                } else {
                    "sendmsg_x"
                }));
                count.fetch_add(1, Ordering::Relaxed);
            });
            let pool = BufPool::new(16 << 10);
            let mut queue = Queue::new(dev.clone(), 0, pool.clone());
            let mut other_queue = Queue::new(dev.clone(), 0, pool.clone());
            let incoming = [0, 0, 0, 30, 0x60, 1, 2];
            let receive = |q: &mut Queue| {
                peer.send(&incoming).unwrap();
                let mut out = Vec::new();
                assert_eq!(q.try_recv(&mut out, 8).unwrap(), 1);
                assert_eq!(out[0].buf.as_slice(), &incoming[utun_header::HEADER_LEN..]);
            };
            let send = |q: &mut Queue| {
                let mut buf = pool.allocate(0, 3, 0);
                assert!(buf.append(&[0x45, 3, 4]));
                let mut packets = vec![Packet::new(buf, Offload::none())];
                assert_eq!(q.try_send(&mut packets).unwrap(), 1);
                assert!(packets.is_empty());
                let mut out = [0u8; 64];
                let n = peer.recv(&mut out).unwrap();
                assert_eq!(&out[..n], &[0, 0, 0, 2, 0x45, 3, 4]);
            };
            if receive_first {
                receive(&mut queue);
                assert_eq!(warnings.load(Ordering::Relaxed), 0);
                dev.set_warning(warn);
                send(&mut other_queue);
            } else {
                dev.set_warning(warn);
                send(&mut queue);
                receive(&mut other_queue);
            }
        }
        assert_eq!(warnings.load(Ordering::Relaxed), 2);
        assert_eq!(crate::utun_batch_fallbacks() - fallbacks, 2);
    }
}
