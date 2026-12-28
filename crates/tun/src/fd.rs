//! A TUN interface the platform opened and handed over as a descriptor
//! (Android's `VpnService`): one queue of bare IP packets, with no packet
//! information header and no offload. The platform owns the interface,
//! its addresses, routes and DNS; nothing here changes the system.
use crate::{Error, Tun, TunConfig, device};
use rivulet_core::{
    buf::{Buf, BufPool},
    packet::{Offload, OffloadCaps, Packet, Readiness, TAIL_PARTS},
};
use rustix::io::Errno;
use std::{
    io::{self, IoSlice},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

impl Tun {
    /// Takes over an interface the platform opened, such as the descriptor
    /// of Android's `VpnService`: bare IP packets (no packet information
    /// header), one queue, no offload. Its addresses, routes and DNS are
    /// the platform's; nothing here changes the system. `name` is what
    /// messages call the interface; `mtu` is the MTU the platform set.
    pub fn from_fd(fd: OwnedFd, name: &str, mtu: u16) -> Result<Self, Error> {
        if mtu < 576 {
            return Err(Error::InvalidConfig(format!("MTU {mtu} is below 576")));
        }
        let device = Device::new(
            fd,
            name.to_owned(),
            usize::from(mtu),
            TunConfig::default().headroom,
        )
        .map_err(Error::at("make the TUN descriptor nonblocking"))?;
        Ok(Self {
            device: device::Device::Platform(Arc::new(device)),
        })
    }

    /// Give a bare-IP VPN back to the platform. Existing queues keep their
    /// descriptor until their last I/O finishes. No new queue can take it,
    /// even through another clone of the device.
    pub fn release_fd(&self) {
        if let device::Device::Platform(d) = &self.device {
            d.lock().take();
        }
    }

    /// The platform opened the interface anew (Android, to change its
    /// routes): queues taken from now on use `fd`, which has the same MTU.
    /// The descriptor before it closes with its last queue.
    pub fn replace_fd(&self, fd: OwnedFd) -> io::Result<()> {
        match &self.device {
            device::Device::Platform(d) => d.replace(fd),
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

/// What the platform says about the descriptor.
#[derive(Debug)]
pub(crate) struct Device {
    /// The descriptor new queues use; each keeps its own open.
    fd: Mutex<Option<Arc<OwnedFd>>>,
    name: String,
    index: u32,
    mtu: usize,
    headroom: usize,
}

impl Device {
    /// Takes `fd`, making it nonblocking. `name` is what the interface is
    /// called in messages (and looked up for its index); `mtu` is the MTU
    /// the platform configured.
    pub(crate) fn new(fd: OwnedFd, name: String, mtu: usize, headroom: usize) -> io::Result<Self> {
        let fd = Mutex::new(Some(nonblocking(fd)?));
        let index = crate::interface_index(&name).unwrap_or(0);
        Ok(Self {
            fd,
            name,
            index,
            mtu,
            headroom,
        })
    }
    /// Uses `fd` for the queues taken from now on.
    pub(crate) fn replace(&self, fd: OwnedFd) -> io::Result<()> {
        let mut slot = self.lock();
        let current = slot.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        *current = nonblocking(fd)?;
        Ok(())
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<OwnedFd>>> {
        self.fd.lock().unwrap_or_else(PoisonError::into_inner)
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
        OffloadCaps::default()
    }
    pub(crate) fn queue_count(&self) -> usize {
        usize::from(self.lock().is_some())
    }
}

fn nonblocking(fd: OwnedFd) -> io::Result<Arc<OwnedFd>> {
    let flags = rustix::fs::fcntl_getfl(&fd)?;
    rustix::fs::fcntl_setfl(&fd, flags | rustix::fs::OFlags::NONBLOCK)?;
    Ok(Arc::new(fd))
}

/// The single queue of a [`Device`].
#[derive(Debug)]
pub(crate) struct Queue {
    device: Arc<Device>,
    fd: Arc<OwnedFd>,
    pool: BufPool,
    /// A buffer a read found nothing for, kept for the next one.
    spare: Option<Buf>,
    dropped: u64,
}

impl Queue {
    pub(crate) fn new(device: Arc<Device>, _: usize, pool: BufPool) -> Option<Self> {
        let fd = device.lock().clone()?;
        Some(Self {
            fd,
            device,
            pool,
            spare: None,
            dropped: 0,
        })
    }
    pub(crate) fn index(&self) -> usize {
        0
    }
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
    pub(crate) fn send_retry_after(&self) -> Option<Duration> {
        None
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        OffloadCaps::default()
    }
    pub(crate) fn mtu(&self) -> usize {
        self.device.mtu
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        Readiness::Fd(self.fd())
    }
    fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub(crate) fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        let mut delivered = 0;
        while delivered < max {
            // One byte more than the MTU tells an oversized packet (the
            // platform's MTU is smaller than what it delivers) from a full one.
            let len = self.device.mtu + 1;
            let mut buf = match self.spare.take() {
                Some(buf) => buf,
                None => self.pool.allocate(self.device.headroom, len, 0),
            };
            let result = loop {
                match rustix::io::read(self.fd(), &mut buf.spare_mut()[..len]) {
                    Err(Errno::INTR) => continue,
                    other => break other,
                }
            };
            match result {
                Ok(0) => {
                    self.spare = Some(buf);
                    break;
                }
                Ok(n) if n == len => {
                    self.dropped += 1;
                    self.spare = Some(buf);
                }
                Ok(n) => {
                    buf.commit(n);
                    out.push(Packet::new(buf, Offload::none()));
                    delivered += 1;
                }
                Err(err) => {
                    self.spare = Some(buf);
                    if err == Errno::AGAIN || delivered > 0 {
                        break;
                    }
                    return Err(err.into());
                }
            }
        }
        if delivered == 0 && max > 0 {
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
            let mut iov = [IoSlice::new(&[]); TAIL_PARTS + 1];
            iov[0] = IoSlice::new(packet.buf.as_slice());
            for (slot, part) in iov[1..].iter_mut().zip(&packet.tail) {
                *slot = IoSlice::new(part.as_slice());
            }
            let parts = 1 + packet.tail.len();
            let result = if packet.offload != Offload::none() {
                Err(Errno::INVAL)
            } else {
                loop {
                    match rustix::io::writev(self.fd(), &iov[..parts]) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::packet::PacketQueue;
    use std::os::unix::net::UnixDatagram;

    fn pair() -> (crate::Tun, UnixDatagram) {
        let (ours, theirs) = UnixDatagram::pair().unwrap();
        let tun = crate::Tun::from_fd(ours.into(), "platform", 1500).unwrap();
        theirs.set_nonblocking(true).unwrap();
        (tun, theirs)
    }

    #[test]
    fn moves_packets_both_ways() {
        let (tun, peer) = pair();
        assert_eq!(tun.name(), "platform");
        assert_eq!(tun.queue_count(), 1);
        assert_eq!(tun.offload(), OffloadCaps::default());
        assert!(tun.hand_over().is_err(), "nothing to hand over");
        let pool = BufPool::new(1 << 20);
        let mut queue = tun.queue(0, &pool).unwrap();
        assert!(tun.queue(1, &pool).is_none());
        let mut out = Vec::new();
        assert_eq!(
            queue.try_recv(&mut out, 8).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        peer.send(&[0x45; 40]).unwrap();
        peer.send(&[0x60; 1500]).unwrap();
        // Larger than the MTU: dropped.
        peer.send(&[0x45; 1501]).unwrap();
        peer.send(&[0x45; 20]).unwrap();
        assert_eq!(queue.try_recv(&mut out, 8).unwrap(), 3);
        assert_eq!(
            out.iter().map(Packet::len).collect::<Vec<_>>(),
            [40, 1500, 20]
        );
        assert!(out[0].buf.headroom() >= crate::TunConfig::default().headroom);
        assert_eq!(queue.dropped(), 1);
        let mut packet = pool.allocate(0, 60, 0);
        assert!(packet.append(&[0x45; 60]));
        let mut sent = vec![Packet::new(packet, Offload::none())];
        assert_eq!(queue.try_send(&mut sent).unwrap(), 1);
        assert!(sent.is_empty());
        let mut buf = [0u8; 2048];
        assert_eq!(peer.recv(&mut buf).unwrap(), 60);
    }

    #[test]
    fn releasing_the_vpn_does_not_wait_for_every_device_clone() {
        let (tun, peer) = pair();
        let pool = BufPool::new(1 << 20);
        let queue = tun.queue(0, &pool).unwrap();
        tun.clone().release_fd();
        assert!(tun.queue(0, &pool).is_none());
        peer.send(&[0x45; 40]).unwrap();
        drop(queue);
        assert!(peer.send(&[0x45; 40]).is_err());
        let (other, _) = UnixDatagram::pair().unwrap();
        assert!(tun.replace_fd(other.into()).is_err());
    }

    #[test]
    fn another_descriptor_takes_over() {
        let (tun, old) = pair();
        let pool = BufPool::new(1 << 20);
        let before = tun.queue(0, &pool).unwrap();
        let (ours, new) = UnixDatagram::pair().unwrap();
        tun.replace_fd(ours.into()).unwrap();
        let mut queue = tun.queue(0, &pool).unwrap();
        new.send(&[0x45; 40]).unwrap();
        let mut out = Vec::new();
        assert_eq!(queue.try_recv(&mut out, 8).unwrap(), 1);
        // The old one is open while a queue reads it, and no longer.
        old.send(&[0x45; 40]).unwrap();
        drop(before);
        assert!(old.send(&[0x45; 40]).is_err());
    }
}
