//! The TUN interface: a Wintun adapter. It has one queue and no offload,
//! and goes away with the process, together with its addresses, routes and
//! DNS servers.
use super::{
    LeaseRequest, owner,
    wintun::{Adapter, Session},
};
use crate::{
    Error, Journal, TunTicket,
    config::TunConfig,
    journal::{Change, EntryId},
};
use rivulet_core::{
    buf::BufPool,
    fd::OwnedFd,
    packet::{Offload, OffloadCaps, Packet, Readiness},
};
use rivulet_windows::{adapter, net, routes::NetworkWatch, wfp::Filters};
use std::{
    io,
    sync::{Arc, Mutex, mpsc},
    thread::sleep,
    time::{Duration, Instant},
};

const DEFAULT_NAME: &str = "Rivulet";
/// Longest wait for the interface of a process that just ended to go away,
/// and for a new one to be ready for its settings.
const PATIENCE: Duration = Duration::from_secs(5);
const STEP: Duration = Duration::from_millis(20);
/// When to write again after the ring was full: the driver drains it
/// without telling.
const RETRY: Duration = Duration::from_micros(500);

#[derive(Debug)]
pub(crate) struct Device {
    session: Mutex<Option<Arc<Session>>>,
    adapter: Arc<Adapter>,
    dormant: rivulet_windows::event::Event,
    lease: Mutex<Option<std::fs::File>>,
    // Drop after the session has removed the adapter.
    netbios: Option<Netbios>,
    /// Lets the interface's ICMP errors past the Windows firewall. Without
    /// it a refused program only waits longer, so it may be missing.
    _errors: Option<Filters>,
    name: String,
    index: u32,
    mtu: usize,
    headroom: usize,
}

/// Registering the machine's names on a point-to-point tunnel cannot
/// succeed. The broadcast retries block another adapter creation for
/// about three seconds, even after this adapter has been removed.
#[derive(Debug)]
struct Netbios {
    journal: Journal,
    entry: EntryId,
    interface: String,
    handed_over: std::sync::atomic::AtomicBool,
}

impl Netbios {
    fn disable(name: &str, luid: u64, journal: &Journal) -> Option<Self> {
        let options = adapter::NetbiosOptions::for_adapter(identifier(name), luid).ok()?;
        if !options.is_default().ok()? {
            return None;
        }
        let entry = journal
            .record(Change::WintunNetbios {
                interface: name.to_owned(),
            })
            .ok()?;
        if !matches!(options.set_disabled(true), Ok(true)) {
            let _ = journal.forget(entry);
            return None;
        }
        Some(Self {
            journal: journal.clone(),
            entry,
            interface: name.to_owned(),
            handed_over: Default::default(),
        })
    }
}

pub(super) fn restore_netbios(name: &str) -> io::Result<()> {
    // A different state directory can already have reopened this name.
    // Its live adapter owns the new key, even though the GUID is the same.
    if net::index_of(name).is_some() {
        return Ok(());
    }
    match adapter::NetbiosOptions::open(identifier(name)) {
        Ok(options) => options.set_disabled(false).map(|_| ()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

impl Drop for Netbios {
    fn drop(&mut self) {
        // The successor still uses the setting. Its journal, which already
        // contains this entry, will restore it when the adapter is gone.
        if !self.handed_over.load(std::sync::atomic::Ordering::Acquire)
            && net::index_of(&self.interface).is_none()
            && restore_netbios(&self.interface).is_ok()
        {
            let _ = self.journal.forget(self.entry);
        }
    }
}

impl Device {
    pub(crate) fn open(config: &TunConfig) -> Result<Self, Error> {
        Self::open_recorded(config, None)
    }

    pub(crate) fn open_recorded(
        config: &TunConfig,
        journal: Option<&Journal>,
    ) -> Result<Self, Error> {
        let name = &match &config.name {
            Some(name) => {
                let mut changes = Changes::default();
                while net::index_of(name).is_some() {
                    if !changes.retry() {
                        return Err(Error::AlreadyExists(name.clone()));
                    }
                }
                name.clone()
            }
            // A reload opens the next one before it closes this one.
            None => (1..)
                .map(|n| match n {
                    1 => DEFAULT_NAME.to_owned(),
                    n => format!("{DEFAULT_NAME} {n}"),
                })
                .find(|name| net::index_of(name).is_none())
                .expect("a free name"),
        };
        let lease = owner::acquire(LeaseRequest::Adapter {
            name: name.clone(),
            adopt: false,
        })
        .map_err(Error::at("ask the service to create the TUN interface"))?;
        let adapter = Arc::new(
            if lease.is_some() {
                Adapter::open(name)
            } else {
                Adapter::create(name, identifier(name))
            }
            .map_err(Error::at("create the TUN interface"))?,
        );
        let session = adapter
            .start()
            .map_err(Error::at("start the TUN session"))?;
        let index =
            adapter::index(adapter.luid()).map_err(Error::at("find the TUN interface's index"))?;
        for v6 in [false, true] {
            if config
                .addresses
                .iter()
                .any(|net| net.addr().is_ipv6() == v6)
            {
                configure(index, v6, config.mtu)?;
            }
        }
        // The last interface of this name may have left some behind.
        adapter::set_dns_servers(index, &[])
            .map_err(Error::at("clear the TUN interface's DNS servers"))?;
        // Before assigning IPv4, which starts name registration. The
        // adapter works as before if NetBT is absent or access is denied.
        let netbios = journal
            .filter(|_| config.addresses.iter().any(|net| net.addr().is_ipv4()))
            .and_then(|journal| Netbios::disable(name, adapter.luid(), journal));
        for net in &config.addresses {
            adapter::add_address(index, net.addr(), net.prefix_len())
                .map_err(Error::at("assign an address to the TUN interface"))?;
        }
        let errors = Filters::new("Rivulet ICMP errors").and_then(|mut filters| {
            filters.allow_icmp_errors(adapter.luid())?;
            Ok(filters)
        });
        Ok(Self {
            session: Mutex::new(Some(Arc::new(session))),
            adapter,
            lease: Mutex::new(lease),
            dormant: rivulet_windows::event::Event::auto_reset()
                .map_err(Error::at("create a TUN event"))?,
            netbios,
            _errors: errors.ok(),
            // Windows may have numbered it.
            name: net::name_of(index).unwrap_or_else(|| name.to_owned()),
            index,
            mtu: usize::from(config.mtu),
            headroom: config.headroom,
        })
    }
    pub(crate) fn hand_over(&self) -> io::Result<(TunTicket, Vec<OwnedFd>)> {
        if self.lease.lock().unwrap().is_none() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok((
            TunTicket {
                name: self.name.clone(),
                index: self.index,
                mtu: self.mtu,
                headroom: self.headroom,
                vnet_hdr: false,
                offload: Default::default(),
            },
            Vec::new(),
        ))
    }
    pub(crate) fn adopt(ticket: &TunTicket, fds: Vec<OwnedFd>) -> Result<Self, Error> {
        if !fds.is_empty() {
            return Err(Error::InvalidConfig(
                "unexpected Windows TUN sockets".into(),
            ));
        }
        let lease = owner::acquire(LeaseRequest::Adapter {
            name: ticket.name.clone(),
            adopt: true,
        })
        .map_err(Error::at("retain the service's TUN adapter"))?
        .ok_or(Error::Unsupported("taking over TUN without the service"))?;
        let adapter =
            Arc::new(Adapter::open(&ticket.name).map_err(Error::at("open the TUN adapter"))?);
        if adapter::index(adapter.luid()).map_err(Error::at("find the adapter"))? != ticket.index {
            return Err(Error::InvalidConfig("the TUN adapter changed".into()));
        }
        let errors = Filters::new("Rivulet ICMP errors").and_then(|mut filters| {
            filters.allow_icmp_errors(adapter.luid())?;
            Ok(filters)
        });
        Ok(Self {
            session: Mutex::new(None),
            adapter,
            lease: Mutex::new(Some(lease)),
            dormant: rivulet_windows::event::Event::auto_reset()
                .map_err(Error::at("create a TUN event"))?,
            netbios: None,
            _errors: errors.ok(),
            name: ticket.name.clone(),
            index: ticket.index,
            mtu: ticket.mtu,
            headroom: ticket.headroom,
        })
    }
    pub(crate) fn pause(&self) -> io::Result<()> {
        let mut session = self.session.lock().unwrap();
        if session.as_ref().is_some_and(|s| Arc::strong_count(s) != 1) {
            return Err(io::Error::other(
                "a packet queue is still using the TUN session",
            ));
        }
        *session = None;
        Ok(())
    }
    pub(crate) fn start(&self) -> io::Result<()> {
        let mut session = self.session.lock().unwrap();
        if session.is_none() {
            *session = Some(Arc::new(self.adapter.start()?));
        }
        Ok(())
    }
    pub(crate) fn release(&self) {
        if let Some(netbios) = &self.netbios {
            netbios
                .handed_over
                .store(true, std::sync::atomic::Ordering::Release);
        }
        self.lease.lock().unwrap().take();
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
        1
    }
}

/// Subscribe only after the first miss, then check again before waiting
/// so a change during registration is never lost.
#[derive(Default)]
struct Changes {
    listening: Option<(NetworkWatch, mpsc::Receiver<()>)>,
    since: Option<Instant>,
}

impl Changes {
    fn retry(&mut self) -> bool {
        let elapsed = self.since.get_or_insert_with(Instant::now).elapsed();
        let Some(left) = PATIENCE.checked_sub(elapsed) else {
            return false;
        };
        if let Some((_, events)) = &self.listening {
            let _ = events.recv_timeout(left);
        } else {
            let (send, receive) = mpsc::sync_channel(1);
            match NetworkWatch::new(move || {
                let _ = send.try_send(());
            }) {
                Ok(watch) => self.listening = Some((watch, receive)),
                Err(_) => sleep(STEP.min(left)),
            }
        }
        true
    }
}

/// Sets the MTU and the metric once the protocol is bound to the interface,
/// a moment after it appeared.
fn configure(index: u32, v6: bool, mtu: u16) -> Result<(), Error> {
    let mut changes = Changes::default();
    loop {
        match adapter::configure(index, v6, mtu.into()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && changes.retry() => {}
            result => return result.map_err(Error::at("configure the TUN interface")),
        }
    }
}

/// The adapter's identifier, the same for the same name (FNV-1a), so that
/// Windows does not take it for a new network at every start.
pub(super) fn identifier(name: &str) -> u128 {
    let hash = name.bytes().fold(
        0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128,
        |hash, byte| (hash ^ u128::from(byte)).wrapping_mul(0x0100_0000_0000_0000_0000_013b),
    );
    // Version 8 and the usual variant: an identifier of our own making.
    hash & !(0xf << 76) & !(0x3 << 62) | 0x8 << 76 | 0x2 << 62
}

#[derive(Debug)]
pub(crate) struct Queue {
    session: Option<Arc<Session>>,
    device: Arc<Device>,
    pool: BufPool,
    dropped: u64,
}

impl Queue {
    pub(crate) fn new(device: Arc<Device>, _: usize, pool: BufPool) -> Self {
        Self {
            session: device.session.lock().unwrap().clone(),
            device: device.clone(),
            pool,
            dropped: 0,
        }
    }
    pub(crate) fn index(&self) -> usize {
        0
    }
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
    pub(crate) fn send_retry_after(&self) -> Option<Duration> {
        Some(RETRY)
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        self.device.offload()
    }
    pub(crate) fn mtu(&self) -> usize {
        self.device.mtu
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        use std::os::windows::io::AsHandle;
        Readiness::Event(match &self.session {
            Some(session) => session.arrived(),
            None => self.device.dormant.as_handle(),
        })
    }

    pub(crate) fn detach(&mut self) {
        self.session = None;
    }
    pub(crate) fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        let session = self.session.as_ref().ok_or(io::ErrorKind::WouldBlock)?;
        let mut delivered = 0;
        while delivered < max {
            let packet = match session.receive() {
                Ok(packet) => packet,
                Err(_) if delivered > 0 => break,
                Err(e) => return Err(e),
            };
            let bytes = packet.bytes();
            let mut buf = self.pool.allocate(self.device.headroom, bytes.len(), 0);
            if !buf.append(bytes) {
                self.dropped += 1;
                continue;
            }
            out.push(Packet::new(buf, Offload::none()));
            delivered += 1;
        }
        Ok(delivered)
    }

    pub(crate) fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        let session = self.session.as_ref().ok_or(io::ErrorKind::WouldBlock)?;
        let mut done = 0;
        let mut error = None;
        for packet in packets.iter() {
            let length = packet.len();
            if packet.offload != Offload::none() || length == 0 || length > usize::from(u16::MAX) {
                // Malformed: dropped, counted as written.
                self.dropped += 1;
                done += 1;
                continue;
            }
            let sent = session.send(length, |mut to| {
                let tail = packet.tail.iter().map(|part| part.as_slice());
                for part in std::iter::once(packet.buf.as_slice()).chain(tail) {
                    let (head, rest) = to.split_at_mut(part.len());
                    head.copy_from_slice(part);
                    to = rest;
                }
            });
            if let Err(e) = sent {
                error = Some(e);
                break;
            }
            done += 1;
        }
        packets.drain(..done);
        match error {
            Some(e) if done == 0 => Err(e),
            _ => Ok(done),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_stable_and_distinct() {
        let id = identifier("Rivulet");
        assert_eq!(id, identifier("Rivulet"));
        assert_ne!(id, identifier("Rivulet 2"));
        assert_eq!((id >> 76) & 0xf, 8);
        assert_eq!((id >> 62) & 0x3, 2);
    }

    /// Elevated, as on the test machine: a program hears at once that nobody
    /// takes its datagram. The Windows firewall alone would keep it waiting.
    #[test]
    fn datagrams_are_refused_and_the_same_adapter_reopens_promptly() {
        if !rivulet_windows::user::is_elevated() {
            return;
        }
        let driver = std::env::current_exe()
            .unwrap()
            .with_file_name("wintun.dll");
        if !driver.exists() {
            let shipped = "../../third_party/wintun/amd64/wintun.dll";
            std::fs::copy(shipped, driver).unwrap();
        }
        let pool = BufPool::new(2048);
        let mut config = TunConfig {
            name: Some("Rivulet test".into()),
            ..TunConfig::default()
        };
        config.addresses = vec![
            "198.51.100.1/30".parse().unwrap(),
            "fdfe:dcba:51::1/126".parse().unwrap(),
        ];
        let dir = tempfile::tempdir().unwrap();
        let (journal, _) = Journal::open(dir.path()).unwrap();
        let device = Arc::new(Device::open_recorded(&config, Some(&journal)).unwrap());
        let mut queue = Queue::new(device, 0, pool.clone());
        for (from, to) in [
            ("198.51.100.1:0", "198.51.100.2:443"),
            ("[fdfe:dcba:51::1]:0", "[fdfe:dcba:51::2]:443"),
        ] {
            let start = Instant::now();
            // An IPv6 address takes a moment to be usable.
            let socket = loop {
                match std::net::UdpSocket::bind(from) {
                    Ok(socket) => break socket,
                    Err(e) => assert!(start.elapsed() < PATIENCE, "{e}"),
                }
                sleep(STEP);
            };
            socket.set_read_timeout(Some(PATIENCE)).unwrap();
            socket.connect(to).unwrap();
            socket.send(b"anyone?").unwrap();
            let mut packets = Vec::new();
            let sent = loop {
                assert!(start.elapsed() < PATIENCE);
                let _ = queue.try_recv(&mut packets, 16);
                match packets
                    .drain(..)
                    .find(|p| p.buf.as_slice().ends_with(b"anyone?"))
                {
                    Some(packet) => break packet.buf.as_slice().to_vec(),
                    None => sleep(STEP),
                }
            };
            let mut answer = pool.allocate(64, 256, 0);
            answer.append(&refusal(&sent));
            queue
                .try_send(&mut vec![Packet::new(answer, Offload::none())])
                .unwrap();
            let error = socket.recv(&mut [0; 16]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::ConnectionReset, "{to}");
        }

        // Request the same name while still in use. Keep the first
        // adapter up long enough for Windows to have started registering
        // its IPv4 names. Neither the registration nor the name lookup
        // should keep the second caller waiting once the first one exits.
        let start = Instant::now();
        let reopened = std::thread::scope(|scope| {
            scope.spawn(move || {
                sleep(Duration::from_millis(200));
                drop(queue);
            });
            Device::open_recorded(&config, Some(&journal)).unwrap()
        });
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(2), "reopen took {elapsed:?}");
        if reopened.netbios.is_some() {
            let name = config.name.as_deref().unwrap();
            restore_netbios(name).unwrap();
            let options = adapter::NetbiosOptions::open(identifier(name)).unwrap();
            assert!(!options.is_default().unwrap());
        }
        drop(reopened);
        assert!(!journal.path().exists());
    }

    /// The port unreachable error the destination of `packet` would answer.
    fn refusal(packet: &[u8]) -> Vec<u8> {
        let v6 = packet[0] >> 4 == 6;
        let (header, from, kind) = if v6 { (40, 8..40, 1) } else { (20, 12..20, 3) };
        let mut answer = packet[..header].to_vec();
        let half = from.len() / 2;
        answer[from.clone()].rotate_left(half);
        let addresses = answer[from].to_vec();
        let code = if v6 { 4 } else { 3 };
        let mut icmp = vec![kind, code, 0, 0, 0, 0, 0, 0];
        icmp.extend_from_slice(packet);
        let length = icmp.len() as u16;
        let mut summed = Vec::new();
        if v6 {
            answer[4..6].copy_from_slice(&length.to_be_bytes());
            answer[6] = 58;
            summed.extend_from_slice(&addresses);
            summed.extend_from_slice(&length.to_be_bytes());
            summed.extend_from_slice(&[0, 58]);
        } else {
            answer[2..4].copy_from_slice(&(length + 20).to_be_bytes());
            answer[9] = 1;
            answer[10..12].fill(0);
            let sum = checksum(&answer);
            answer[10..12].copy_from_slice(&sum.to_be_bytes());
        }
        summed.extend_from_slice(&icmp);
        let sum = checksum(&summed);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        answer.extend_from_slice(&icmp);
        answer
    }

    fn checksum(bytes: &[u8]) -> u16 {
        let mut sum: u32 = bytes
            .chunks(2)
            .map(|pair| u32::from(pair[0]) << 8 | u32::from(*pair.get(1).unwrap_or(&0)))
            .sum();
        while sum > 0xffff {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }
}
