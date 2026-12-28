//! Linux TUN devices on `/dev/net/tun`.
//!
//! Each queue is a descriptor attached to the interface with `TUNSETIFF`.
//! With `IFF_VNET_HDR`, every packet read or written is preceded by a
//! [`virtio_net_hdr`](crate::vnet) carrying its offload metadata.
//!
//! **Receive buffers.** With segmentation offload a read may return a 64 KiB
//! super-packet, but most packets are at most one MTU. Each read therefore
//! scatters into an MTU-sized buffer followed by the tail of a large one: an
//! ordinary packet stays in the small buffer without copying, and a
//! super-packet moves only its first MTU of bytes into the large buffer. The
//! unused buffer is kept for the next read.
//!
//! **Full device.** A TUN write fails with `EAGAIN` only when the descriptor's
//! send buffer (`TUNSETSNDBUF`) is exhausted by packets the kernel has not
//! consumed yet; the descriptor polls writable again once it drains. With the
//! kernel's default (effectively unlimited) buffer, writes never block and
//! the kernel drops packets it cannot queue instead.
pub(crate) mod block;
mod dns;
pub use dns::resolved_manages_dns;
mod netlink;
mod nft;
mod nl80211;
mod system;

pub(crate) use dns::{Dns, DnsHold};
pub(crate) use netlink::RouteEvents;
pub(crate) use nl80211::wifi_name;
pub(crate) use system::{
    RouteSocket, Strict, add_mtu_route, add_scoped_default, default_routes, delete_mtu_route,
    delete_scoped_default, interface_routes, link_kind, neighbor, revert, route_prefixes,
};

use crate::{config::TunConfig, error::Error, vnet};
use ipnet::IpNet;
use rivulet_core::{
    buf::{Buf, BufPool},
    packet::{Offload, OffloadCaps, Packet, Readiness, TAIL_PARTS},
};
use rustix::{
    fs::{Mode, OFlags},
    io::Errno,
};
use std::{
    io::{self, IoSlice, IoSliceMut},
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    sync::Arc,
    time::{Duration, Instant},
};

/// Largest packet the kernel hands over with segmentation offload: an IPv6
/// header plus the largest payload length.
const MAX_SUPER_PACKET: usize = 40 + 65535;
/// Largest packet reported in [`OffloadCaps::max_packet`] with offload.
const MAX_OFFLOAD_PACKET: usize = 65535;

const TUN_F_ALL: libc::c_uint =
    libc::TUN_F_CSUM | libc::TUN_F_TSO4 | libc::TUN_F_TSO6 | libc::TUN_F_USO4 | libc::TUN_F_USO6;
const TUN_F_NO_USO: libc::c_uint = libc::TUN_F_CSUM | libc::TUN_F_TSO4 | libc::TUN_F_TSO6;

/// An open TUN interface and its queue descriptors.
#[derive(Debug)]
pub(crate) struct Device {
    name: String,
    index: u32,
    mtu: usize,
    headroom: usize,
    vnet_hdr: bool,
    caps: OffloadCaps,
    queues: Vec<OwnedFd>,
}

impl Device {
    pub(crate) fn open(config: &TunConfig) -> Result<Self, Error> {
        let probe = rustix::net::socket(
            rustix::net::AddressFamily::INET,
            rustix::net::SocketType::DGRAM,
            None,
        )
        .map_err(Error::at("create an AF_INET socket"))?;
        if let Some(name) = &config.name
            && !name.contains('%')
            && rustix::net::netdevice::name_to_index(&probe, name).is_ok()
        {
            return Err(Error::AlreadyExists(name.clone()));
        }

        let mut flags = libc::IFF_TUN | libc::IFF_NO_PI;
        if config.vnet_hdr {
            flags |= libc::IFF_VNET_HDR;
        }
        if config.queues > 1 {
            flags |= libc::IFF_MULTI_QUEUE;
        }
        let requested = config.name.as_deref().unwrap_or("");
        let (first, name) = attach(requested, flags)?;
        // Attaching to an existing persistent device would leave it behind
        // when closed; refuse it.
        if tun_flags(first.as_fd())? & libc::IFF_PERSIST != 0 {
            return Err(Error::AlreadyExists(name));
        }
        let mut queues = vec![first];
        for _ in 1..config.queues {
            queues.push(attach(&name, flags)?.0);
        }

        let mut caps = OffloadCaps::default();
        caps.max_packet = usize::from(config.mtu);
        if config.vnet_hdr {
            let size = vnet::HEADER_LEN as libc::c_int;
            for fd in &queues {
                // SAFETY: TUNSETVNETHDRSZ reads an `int` through the pointer.
                unsafe { ioctl_ptr(fd.as_fd(), libc::TUNSETVNETHDRSZ, &size) }
                    .map_err(Error::at("TUNSETVNETHDRSZ"))?;
            }
            let offload = negotiate_offload(&queues)?;
            caps.checksum = offload & libc::TUN_F_CSUM != 0;
            caps.tcp_gso = offload & libc::TUN_F_TSO4 != 0;
            caps.udp_gso = offload & libc::TUN_F_USO4 != 0;
            if caps.tcp_gso || caps.udp_gso {
                caps.max_packet = MAX_OFFLOAD_PACKET;
            }
        }
        if let Some(bytes) = config.send_buffer {
            let bytes = libc::c_int::try_from(bytes).expect("validated");
            for fd in &queues {
                // SAFETY: TUNSETSNDBUF reads an `int` through the pointer.
                unsafe { ioctl_ptr(fd.as_fd(), libc::TUNSETSNDBUF, &bytes) }
                    .map_err(Error::at("TUNSETSNDBUF"))?;
            }
        }

        let index = rustix::net::netdevice::name_to_index(&probe, &name)
            .map_err(Error::at("look up the interface index"))?;
        let mut nl = Netlink::open().map_err(Error::at("open a netlink socket"))?;
        nl.set_mtu(index, u32::from(config.mtu))
            .map_err(Error::at("set the MTU"))?;
        nl.set_up(index)
            .map_err(Error::at("bring the interface up"))?;
        for net in &config.addresses {
            nl.add_address(index, *net)
                .map_err(Error::at("add an interface address"))?;
        }
        for net in &config.addresses {
            if let IpNet::V6(v6) = net {
                wait_ipv6_local(&mut nl, v6.addr())?;
            }
        }

        Ok(Self {
            name,
            index,
            mtu: usize::from(config.mtu),
            headroom: config.headroom,
            vnet_hdr: config.vnet_hdr,
            caps,
            queues,
        })
    }

    pub(crate) fn hand_over(&self) -> io::Result<(crate::TunTicket, Vec<OwnedFd>)> {
        let fds = self
            .queues
            .iter()
            .map(OwnedFd::try_clone)
            .collect::<io::Result<_>>()?;
        let ticket = crate::TunTicket {
            name: self.name.clone(),
            index: self.index,
            mtu: self.mtu,
            headroom: self.headroom,
            vnet_hdr: self.vnet_hdr,
            offload: crate::handover::OffloadTicket {
                checksum: self.caps.checksum,
                tcp_gso: self.caps.tcp_gso,
                udp_gso: self.caps.udp_gso,
                max_packet: self.caps.max_packet,
            },
        };
        Ok((ticket, fds))
    }

    pub(crate) fn adopt(ticket: &crate::TunTicket, queues: Vec<OwnedFd>) -> Result<Self, Error> {
        let invalid = |what: String| Error::Io {
            operation: "take over the TUN interface",
            source: io::Error::new(io::ErrorKind::InvalidInput, what),
        };
        if queues.is_empty() {
            return Err(invalid("no queue descriptors".into()));
        }
        for fd in &queues {
            let (name, flags) = tun_name_and_flags(fd.as_fd())?;
            if name != ticket.name {
                return Err(invalid(format!(
                    "a descriptor is interface {name}, not {}",
                    ticket.name
                )));
            }
            if (flags & libc::IFF_VNET_HDR != 0) != ticket.vnet_hdr {
                return Err(invalid("the virtio header setting differs".into()));
            }
        }
        if crate::interface_index(&ticket.name) != Some(ticket.index) {
            return Err(invalid(format!(
                "interface {} no longer has index {}",
                ticket.name, ticket.index
            )));
        }
        let mut caps = OffloadCaps::default();
        caps.checksum = ticket.offload.checksum;
        caps.tcp_gso = ticket.offload.tcp_gso;
        caps.udp_gso = ticket.offload.udp_gso;
        caps.max_packet = ticket.offload.max_packet.max(ticket.mtu);
        Ok(Self {
            name: ticket.name.clone(),
            index: ticket.index,
            mtu: ticket.mtu,
            headroom: ticket.headroom,
            vnet_hdr: ticket.vnet_hdr,
            caps,
            queues,
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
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
        self.caps
    }
    pub(crate) fn queue_count(&self) -> usize {
        self.queues.len()
    }
}

use netlink::Netlink;

/// Waits until the kernel delivers traffic for an IPv6 address locally. It
/// installs the address's local route asynchronously after the address is
/// added (even without duplicate address detection), and until then traffic
/// for the address is dropped.
fn wait_ipv6_local(nl: &mut Netlink, addr: std::net::Ipv6Addr) -> Result<(), Error> {
    const LIMIT: Duration = Duration::from_secs(2);
    let start = Instant::now();
    while !nl
        .is_local(addr)
        .map_err(Error::at("look up the local route of an IPv6 address"))?
    {
        if start.elapsed() > LIMIT {
            return Err(Error::Io {
                operation: "wait for an IPv6 address",
                source: io::Error::new(io::ErrorKind::TimedOut, "address never became local"),
            });
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// Opens `/dev/net/tun` and attaches it to interface `name` (empty for a
/// kernel-chosen name). Returns the descriptor and the interface's name.
fn attach(name: &str, flags: libc::c_int) -> Result<(OwnedFd, String), Error> {
    let fd = rustix::fs::open(
        "/dev/net/tun",
        OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| match err {
        Errno::NOENT | Errno::NODEV => Error::Unsupported("TUN without /dev/net/tun"),
        err => Error::sys("open /dev/net/tun", err),
    })?;
    // SAFETY: an all-zero `ifreq` is valid; the name and the `ifru_flags`
    // member are set before TUNSETIFF reads them.
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    for (dst, src) in req.ifr_name.iter_mut().zip(name.bytes()) {
        *dst = src as libc::c_char;
    }
    req.ifr_ifru.ifru_flags = flags as libc::c_short;
    // SAFETY: TUNSETIFF reads and writes a `struct ifreq`.
    unsafe { ioctl_mut(fd.as_fd(), libc::TUNSETIFF, &mut req) }.map_err(|err| {
        match err.raw_os_error() {
            Some(libc::EBUSY) | Some(libc::EEXIST) => Error::AlreadyExists(name.into()),
            _ => Error::sys("TUNSETIFF", err),
        }
    })?;
    let bytes: Vec<u8> = req
        .ifr_name
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c.to_ne_bytes()[0])
        .collect();
    let name = String::from_utf8(bytes).map_err(|_| Error::Io {
        operation: "TUNSETIFF",
        source: io::Error::new(io::ErrorKind::InvalidData, "name is not UTF-8"),
    })?;
    Ok((fd, name))
}

/// Returns the interface name and device flags reported by `TUNGETIFF`.
fn tun_name_and_flags(fd: BorrowedFd<'_>) -> Result<(String, libc::c_int), Error> {
    // SAFETY: an all-zero `ifreq` is valid.
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    // SAFETY: TUNGETIFF writes a `struct ifreq`.
    unsafe { ioctl_mut(fd, libc::TUNGETIFF, &mut req) }.map_err(Error::at("TUNGETIFF"))?;
    let bytes: Vec<u8> = req
        .ifr_name
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c.to_ne_bytes()[0])
        .collect();
    // SAFETY: TUNGETIFF initialized `ifru_flags`.
    let flags = libc::c_int::from(unsafe { req.ifr_ifru.ifru_flags }) & 0xffff;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), flags))
}

/// Returns the device flags reported by `TUNGETIFF`.
fn tun_flags(fd: BorrowedFd<'_>) -> Result<libc::c_int, Error> {
    // SAFETY: an all-zero `ifreq` is valid.
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    // SAFETY: TUNGETIFF writes a `struct ifreq`.
    unsafe { ioctl_mut(fd, libc::TUNGETIFF, &mut req) }.map_err(Error::at("TUNGETIFF"))?;
    // SAFETY: TUNGETIFF initialized `ifru_flags`.
    Ok(libc::c_int::from(unsafe { req.ifr_ifru.ifru_flags }) & 0xffff)
}

/// Enables as much checksum and segmentation offload as the kernel accepts,
/// trying without UDP segmentation (added in Linux 6.2) and then checksum
/// only. Returns the accepted `TUN_F_*` flags.
fn negotiate_offload(queues: &[OwnedFd]) -> Result<libc::c_uint, Error> {
    for flags in [TUN_F_ALL, TUN_F_NO_USO, libc::TUN_F_CSUM] {
        let mut ok = true;
        for fd in queues {
            // SAFETY: TUNSETOFFLOAD takes its flags as the argument value.
            let rc = unsafe {
                libc::ioctl(
                    fd.as_raw_fd(),
                    libc::TUNSETOFFLOAD,
                    libc::c_ulong::from(flags),
                )
            };
            if rc != 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EINVAL) {
                    return Err(Error::sys("TUNSETOFFLOAD", err));
                }
                ok = false;
                break;
            }
        }
        if ok {
            return Ok(flags);
        }
    }
    Ok(0)
}

/// Issues an `ioctl` that reads a `T` through its pointer argument.
///
/// # Safety
///
/// `request` must take a pointer to a `T` that it only reads.
unsafe fn ioctl_ptr<T>(fd: BorrowedFd<'_>, request: libc::Ioctl, arg: &T) -> io::Result<()> {
    // SAFETY: guaranteed by the caller; `arg` is valid for the call.
    let rc = unsafe { libc::ioctl(fd.as_raw_fd(), request, std::ptr::from_ref(arg)) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Issues an `ioctl` that reads and writes a `T` through its pointer argument.
///
/// # Safety
///
/// `request` must take a pointer to a `T`.
unsafe fn ioctl_mut<T>(fd: BorrowedFd<'_>, request: libc::Ioctl, arg: &mut T) -> io::Result<()> {
    // SAFETY: guaranteed by the caller; `arg` is valid and exclusive for the call.
    let rc = unsafe { libc::ioctl(fd.as_raw_fd(), request, std::ptr::from_mut(arg)) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A handle on one queue descriptor.
#[derive(Debug)]
pub(crate) struct Queue {
    device: Arc<Device>,
    index: usize,
    pool: BufPool,
    /// Receive buffer for ordinary packets, kept between reads.
    small: Option<Buf>,
    /// Receive buffer for super-packets, kept between reads.
    large: Option<Buf>,
    dropped: u64,
}

impl Queue {
    pub(crate) fn new(device: Arc<Device>, index: usize, pool: BufPool) -> Self {
        Self {
            device,
            index,
            pool,
            small: None,
            large: None,
            dropped: 0,
        }
    }

    pub(crate) fn index(&self) -> usize {
        self.index
    }
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
    pub(crate) fn send_retry_after(&self) -> Option<Duration> {
        None
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        self.device.caps
    }
    pub(crate) fn mtu(&self) -> usize {
        self.device.mtu
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        Readiness::Fd(self.fd())
    }

    fn fd(&self) -> BorrowedFd<'_> {
        self.device.queues[self.index].as_fd()
    }

    fn header_len(&self) -> usize {
        if self.device.vnet_hdr {
            vnet::HEADER_LEN
        } else {
            0
        }
    }

    /// Frame sizes: the small buffer, and the large one if super-packets
    /// are possible.
    fn frame_sizes(&self) -> (usize, Option<usize>) {
        let header = self.header_len();
        let caps = self.device.caps;
        let large = (caps.tcp_gso || caps.udp_gso).then_some(header + MAX_SUPER_PACKET);
        (header + self.device.mtu, large)
    }

    /// Reads one frame (header and packet). Returns `None` when nothing is
    /// pending.
    fn read_frame(&mut self) -> io::Result<Option<Buf>> {
        let (small_len, large_len) = self.frame_sizes();
        let headroom = self.device.headroom;
        let mut small = match self.small.take() {
            Some(buf) => buf,
            None => self.pool.allocate(headroom, small_len, 0),
        };
        let Some(large_len) = large_len else {
            let result = loop {
                match rustix::io::read(self.fd(), &mut small.spare_mut()[..small_len]) {
                    Err(Errno::INTR) => continue,
                    other => break other,
                }
            };
            return match result {
                Ok(0) => {
                    self.small = Some(small);
                    Ok(None)
                }
                Ok(n) => {
                    small.commit(n);
                    Ok(Some(small))
                }
                Err(err) => {
                    self.small = Some(small);
                    would_block_to_none(err)
                }
            };
        };
        let mut large = match self.large.take() {
            Some(buf) => buf,
            None => self.pool.allocate(headroom, large_len, 0),
        };
        let result = loop {
            let mut iov = [
                IoSliceMut::new(&mut small.spare_mut()[..small_len]),
                IoSliceMut::new(&mut large.spare_mut()[small_len..large_len]),
            ];
            match rustix::io::readv(self.fd(), &mut iov) {
                Err(Errno::INTR) => continue,
                other => break other,
            }
        };
        match result {
            Ok(0) => {
                self.small = Some(small);
                self.large = Some(large);
                Ok(None)
            }
            Ok(n) if n <= small_len => {
                small.commit(n);
                self.large = Some(large);
                Ok(Some(small))
            }
            Ok(n) => {
                large.spare_mut()[..small_len].copy_from_slice(&small.spare_mut()[..small_len]);
                large.commit(n);
                self.small = Some(small);
                Ok(Some(large))
            }
            Err(err) => {
                self.small = Some(small);
                self.large = Some(large);
                would_block_to_none(err)
            }
        }
    }

    pub(crate) fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        if max == 0 {
            return Ok(0);
        }
        let mut delivered = 0;
        while delivered < max {
            let mut buf = match self.read_frame() {
                Ok(Some(buf)) => buf,
                Ok(None) => break,
                Err(err) if delivered == 0 => return Err(err),
                Err(_) => break,
            };
            let offload = if self.device.vnet_hdr {
                match vnet::decode(buf.as_slice()) {
                    Ok(offload) => {
                        buf.advance(vnet::HEADER_LEN);
                        offload
                    }
                    Err(_) => {
                        self.dropped += 1;
                        continue;
                    }
                }
            } else {
                Offload::none()
            };
            if buf.as_slice().is_empty() {
                self.dropped += 1;
                continue;
            }
            out.push(Packet::new(buf, offload));
            delivered += 1;
        }
        if delivered == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(delivered)
    }

    pub(crate) fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        if packets.is_empty() {
            return Ok(0);
        }
        let mut done = 0;
        let mut error = None;
        for packet in packets.iter() {
            let head = packet.buf.as_slice();
            // The virtio-net header (if any), the buffer and the tail.
            let mut iov = [IoSlice::new(&[]); TAIL_PARTS + 2];
            let mut parts = 1;
            iov[1] = IoSlice::new(head);
            for part in &packet.tail {
                parts += 1;
                iov[parts] = IoSlice::new(part.as_slice());
            }
            let result = if self.device.vnet_hdr {
                match vnet::encode(&packet.offload, head, packet.len(), &self.device.caps) {
                    Ok(header) => loop {
                        iov[0] = IoSlice::new(&header);
                        match rustix::io::writev(self.fd(), &iov[..=parts]) {
                            Err(Errno::INTR) => continue,
                            other => break other,
                        }
                    },
                    Err(_) => Err(Errno::INVAL),
                }
            } else if packet.offload != Offload::none() {
                Err(Errno::INVAL)
            } else if packet.tail.is_empty() {
                loop {
                    match rustix::io::write(self.fd(), head) {
                        Err(Errno::INTR) => continue,
                        other => break other,
                    }
                }
            } else {
                loop {
                    match rustix::io::writev(self.fd(), &iov[1..=parts]) {
                        Err(Errno::INTR) => continue,
                        other => break other,
                    }
                }
            };
            match result {
                Ok(_) => done += 1,
                Err(Errno::AGAIN) => break,
                // Rejected as malformed: dropped, counted as written.
                Err(Errno::INVAL | Errno::MSGSIZE | Errno::FAULT) => {
                    self.dropped += 1;
                    done += 1;
                }
                Err(err) => {
                    error = Some(io::Error::from(err));
                    break;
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

fn would_block_to_none(err: Errno) -> io::Result<Option<Buf>> {
    if err == Errno::AGAIN {
        Ok(None)
    } else {
        Err(err.into())
    }
}
