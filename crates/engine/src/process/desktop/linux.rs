//! Linux SOCK_DIAG_BY_FAMILY and procfs socket ownership.
#![allow(unsafe_code)]

use super::{App, Executable, Owners, Result, Socket, socket_rank};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

const DIAG: u16 = 20; // SOCK_DIAG_BY_FAMILY
const HEADER: usize = 16; // nlmsghdr
const REQUEST: usize = HEADER + 56; // inet_diag_req_v2
const INVALID: &str = "process_invalid_socket_table";
const NOT_FOUND: &str = "process_owner_not_found";
const TIMED_OUT: &str = "process_lookup_timeout";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    uid: u32,
    inode: u32,
}

/// Programs here have no name but their own.
pub(crate) fn app_name(_: &str) -> Option<String> {
    None
}

pub(super) fn path(socket: Socket) -> Result<Executable> {
    lookup(&[socket], Duration::from_millis(200)).remove(0)
}

/// The executables of `sockets`, scanning `/proc` once for all of them.
pub(super) fn paths(sockets: &[Socket]) -> Vec<Result<Executable>> {
    lookup(sockets, Duration::from_millis(500))
}

fn lookup(sockets: &[Socket], budget: Duration) -> Vec<Result<Executable>> {
    let deadline = Instant::now() + budget;
    let owners: Vec<Result<Owner>> = sockets
        .iter()
        .map(|&socket| {
            if Instant::now() >= deadline {
                return Err(TIMED_OUT);
            }
            owner(socket)
        })
        .collect();
    let wanted: Vec<Owner> = owners.iter().filter_map(|o| o.ok()).collect();
    let found = executables(&wanted, deadline);
    owners
        .into_iter()
        .map(|owner| {
            let owner = owner?;
            found.get(&owner.inode).cloned().unwrap_or(Err(NOT_FOUND))
        })
        .collect()
}

fn owner(socket: Socket) -> Result<Owner> {
    let mut owners = Owners::new();
    let is_v4 = socket.source.ip().to_canonical().is_ipv4();
    if is_v4 {
        query(socket, libc::AF_INET as u8, &mut owners)?;
        if socket.protocol == 6 && owners.0.is_some() {
            return owners.finish(socket);
        }
    }
    query(socket, libc::AF_INET6 as u8, &mut owners)?;
    owners.finish(socket)
}

fn diag_socket() -> Result<OwnedFd> {
    // SAFETY: socket has no pointer inputs. On success we own its descriptor.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_SOCK_DIAG,
        )
    };
    if fd < 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    // SAFETY: A fresh descriptor was returned by socket.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: sockaddr_nl consists of integers. Zero selects the kernel port and no groups.
    let mut kernel: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    kernel.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    let wait = libc::timeval {
        tv_sec: 0,
        tv_usec: 75_000,
    };
    // SAFETY: Both structures are initialized and readable for the supplied lengths.
    let connected = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&raw const kernel).cast(),
            size_of_val(&kernel) as libc::socklen_t,
        )
    };
    // SAFETY: wait is an initialized timeval.
    let timed = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const wait).cast(),
            size_of_val(&wait) as libc::socklen_t,
        )
    };
    if connected != 0 || timed != 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    Ok(fd)
}

fn io_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "process_permission_denied",
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => TIMED_OUT,
        _ => "process_socket_table_unavailable",
    }
}

fn query(wanted: Socket, family: u8, owners: &mut Owners<Owner>) -> Result<()> {
    let dump = wanted.protocol == 17;
    let request = request(wanted, family, dump);
    let fd = diag_socket()?;
    // SAFETY: request is readable for the supplied length and fd is open.
    let sent = unsafe { libc::send(fd.as_raw_fd(), request.as_ptr().cast(), request.len(), 0) };
    if sent != request.len() as isize {
        return Err(io_error(io::Error::last_os_error()));
    }
    let mut data = [0; 16384];
    let deadline = Instant::now() + Duration::from_millis(75);
    loop {
        if Instant::now() >= deadline {
            return Err(TIMED_OUT);
        }
        // SAFETY: sockaddr_nl consists only of integers.
        let mut sender: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        let mut sender_len = size_of_val(&sender) as libc::socklen_t;
        // SAFETY: data and sender are writable for the supplied lengths.
        // MSG_TRUNC reports the full datagram size even if the buffer is smaller.
        let size = unsafe {
            libc::recvfrom(
                fd.as_raw_fd(),
                data.as_mut_ptr().cast(),
                data.len(),
                libc::MSG_TRUNC,
                (&raw mut sender).cast(),
                &mut sender_len,
            )
        };
        if size < 0 {
            return Err(io_error(io::Error::last_os_error()));
        }
        if sender_len as usize != size_of_val(&sender) || sender.nl_pid != 0 {
            continue;
        }
        let bytes = data
            .get(..size as usize)
            .filter(|v| !v.is_empty())
            .ok_or(INVALID)?;
        if parse(bytes, wanted, owners)? || !dump {
            return Ok(());
        }
    }
}

fn request(wanted: Socket, family: u8, dump: bool) -> [u8; REQUEST] {
    let mut bytes = [0; REQUEST];
    bytes[0..4].copy_from_slice(&(REQUEST as u32).to_ne_bytes());
    bytes[4..6].copy_from_slice(&DIAG.to_ne_bytes());
    let flags: u16 = if dump { 0x301 } else { 1 }; // NLM_F_REQUEST | NLM_F_DUMP
    bytes[6..8].copy_from_slice(&flags.to_ne_bytes());
    bytes[8..12].copy_from_slice(&1u32.to_ne_bytes()); // nlmsg_seq
    bytes[16] = family;
    bytes[17] = wanted.protocol;
    bytes[20..24].fill(0xff); // all socket states
    bytes[24..26].copy_from_slice(&wanted.source.port().to_be_bytes());
    if !dump {
        bytes[26..28].copy_from_slice(&wanted.destination.port().to_be_bytes());
        for (ip, offset) in [(wanted.source.ip(), 28), (wanted.destination.ip(), 44)] {
            match ip.to_canonical() {
                IpAddr::V4(ip) if family == libc::AF_INET as u8 => {
                    bytes[offset..offset + 4].copy_from_slice(&ip.octets());
                }
                ip => {
                    let ip = match ip {
                        IpAddr::V4(ip) => ip.to_ipv6_mapped(),
                        IpAddr::V6(ip) => ip,
                    };
                    bytes[offset..offset + 16].copy_from_slice(&ip.octets());
                }
            }
        }
        if let SocketAddr::V6(source) = wanted.source {
            bytes[60..64].copy_from_slice(&source.scope_id().to_ne_bytes());
        }
    }
    bytes[64..72].fill(0xff); // INET_DIAG_NOCOOKIE
    bytes
}

fn parse(mut bytes: &[u8], wanted: Socket, owners: &mut Owners<Owner>) -> Result<bool> {
    while !bytes.is_empty() {
        let header = bytes.get(..HEADER).ok_or(INVALID)?;
        let len = u32::from_ne_bytes(header[..4].try_into().unwrap()) as usize;
        let message = bytes.get(HEADER..len).ok_or(INVALID)?;
        let flags = u16::from_ne_bytes(header[6..8].try_into().unwrap());
        if flags & 0x10 != 0 || header[8..12] != 1u32.to_ne_bytes() {
            // NLM_F_DUMP_INTR
            return Err(INVALID);
        }
        match u16::from_ne_bytes(header[4..6].try_into().unwrap()) {
            DIAG => record(message, wanted, owners)?,
            3 => {
                // NLMSG_DONE
                if !message.is_empty() && status(message)? != 0 {
                    return Err("process_socket_table_unavailable");
                }
                return Ok(true);
            }
            2 => {
                // NLMSG_ERROR
                return match status(message)? {
                    code if code == -libc::ENOENT => Ok(true),
                    code => Err(io_error(io::Error::from_raw_os_error(
                        code.saturating_neg(),
                    ))),
                };
            }
            _ => return Err(INVALID),
        }
        bytes = bytes.get(len.next_multiple_of(4)..).ok_or(INVALID)?;
    }
    Ok(false)
}

fn status(bytes: &[u8]) -> Result<i32> {
    Ok(i32::from_ne_bytes(
        bytes.get(..4).ok_or(INVALID)?.try_into().unwrap(),
    ))
}

fn record(message: &[u8], wanted: Socket, owners: &mut Owners<Owner>) -> Result<()> {
    const MSG: usize = 72; // inet_diag_msg
    let record = message.get(..MSG).ok_or(INVALID)?;
    let ipv4 = match i32::from(record[0]) {
        libc::AF_INET => true,
        libc::AF_INET6 => false,
        _ => return Err(INVALID),
    };
    let address = |offset, port| {
        let ip = if ipv4 {
            let bytes: [u8; 4] = record[offset..offset + 4].try_into().unwrap();
            IpAddr::from(Ipv4Addr::from(bytes))
        } else {
            let bytes: [u8; 16] = record[offset..offset + 16].try_into().unwrap();
            IpAddr::from(Ipv6Addr::from(bytes))
        };
        SocketAddr::new(
            ip,
            u16::from_be_bytes(record[port..port + 2].try_into().unwrap()),
        )
    };
    let source = address(8, 4);
    let destination = address(24, 6);
    // An IPv6 wildcard can carry IPv4 only with IPV6_V6ONLY disabled.
    if !ipv4
        && source.ip().is_unspecified()
        && wanted.source.ip().to_canonical().is_ipv4()
        && !dual_stack(&message[MSG..])?
    {
        return Ok(());
    }
    if let Some(rank) = socket_rank(wanted, source, destination) {
        let uid = u32::from_ne_bytes(record[64..68].try_into().unwrap());
        let inode = u32::from_ne_bytes(record[68..72].try_into().unwrap());
        if inode != 0 {
            owners.add(rank, Owner { uid, inode });
        }
    }
    Ok(())
}

fn dual_stack(mut attributes: &[u8]) -> Result<bool> {
    while !attributes.is_empty() {
        let header = attributes.get(..4).ok_or(INVALID)?;
        let len = u16::from_ne_bytes(header[..2].try_into().unwrap()) as usize;
        if len < 4 {
            return Err(INVALID);
        }
        let attr = attributes.get(..len).ok_or(INVALID)?;
        if u16::from_ne_bytes(header[2..4].try_into().unwrap()) == 11 {
            // INET_DIAG_SKV6ONLY
            return Ok(attr.get(4) == Some(&0));
        }
        attributes = attributes.get(len.next_multiple_of(4)..).ok_or(INVALID)?;
    }
    Ok(false)
}

/// Processes that owned recently attributed sockets, most recent first. An
/// application that opened one connection usually opens the next, so a lookup
/// reads these processes first and skips the scan of `/proc` when they own
/// every wanted socket.
static RECENT: Mutex<Vec<Recent>> = Mutex::new(Vec::new());
const RECENT_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Recent {
    pid: u32,
    /// Start time in clock ticks after boot; a reused pid has another one.
    start: u64,
    /// Merely the first descriptor to inspect. Its link must still name
    /// a socket inode from the current diagnostic query.
    fd: u32,
}

/// The executable owning each socket inode of `owners`: first the processes
/// that owned recent sockets, then the processes of the owning users from the
/// newest, until every inode is found. A socket shared by several processes
/// belongs to the first one found.
fn executables(owners: &[Owner], deadline: Instant) -> HashMap<u32, Result<Executable>> {
    let mut found: HashMap<u32, Result<Executable>> = HashMap::new();
    if owners.is_empty() {
        return found;
    }
    let mut scan = Scan {
        inodes: owners.iter().map(|o| o.inode).collect(),
        uids: owners.iter().map(|o| o.uid).collect(),
        found: &mut found,
        denied: false,
        owning: Vec::new(),
    };
    let recent = RECENT.lock().unwrap().clone();
    let reason = match scan.run(&recent, deadline) {
        Err(reason) => reason,
        Ok(()) if scan.denied => "process_permission_denied",
        Ok(()) => NOT_FOUND,
    };
    let Scan { inodes, owning, .. } = scan;
    for inode in inodes {
        found.entry(inode).or_insert(Err(reason));
    }
    remember(owning);
    found
}

struct Scan<'a> {
    inodes: HashSet<u32>,
    uids: HashSet<u32>,
    found: &'a mut HashMap<u32, Result<Executable>>,
    denied: bool,
    /// Processes that owned a wanted socket in this lookup.
    owning: Vec<Recent>,
}

impl Scan<'_> {
    fn run(&mut self, recent: &[Recent], deadline: Instant) -> Result<()> {
        // A PID whose start time changed may own a wanted socket now.
        // Skip only processes actually scanned in this lookup.
        let mut scanned = Vec::new();
        for entry in recent {
            if start_time(entry.pid) == Some(entry.start) {
                self.process(entry.pid, Some(*entry), deadline)?;
                if self.done() {
                    return Ok(());
                }
                scanned.push(entry.pid);
            }
        }
        let mut pids: Vec<u32> = fs::read_dir("/proc")
            .map_err(io_error)?
            .flatten()
            .filter_map(|dir| dir.file_name().to_str()?.parse().ok())
            .filter(|pid| !scanned.contains(pid))
            .collect();
        // Connections come mostly from processes that started recently.
        pids.sort_unstable_by(|a, b| b.cmp(a));
        for pid in pids {
            self.process(pid, None, deadline)?;
            if self.done() {
                break;
            }
        }
        Ok(())
    }

    fn done(&self) -> bool {
        self.found.len() == self.inodes.len()
    }

    /// Match the descriptors of one process against the wanted inodes.
    fn process(&mut self, pid: u32, recent: Option<Recent>, deadline: Instant) -> Result<()> {
        if Instant::now() >= deadline {
            return Err(TIMED_OUT);
        }
        let dir = PathBuf::from(format!("/proc/{pid}"));
        // Only the users owning the sockets matter; stat before reading fds.
        let Some(uid) = dir
            .metadata()
            .ok()
            .map(|meta| meta.uid())
            .filter(|uid| self.uids.contains(uid))
        else {
            return Ok(());
        };
        let fds = match fs::read_dir(dir.join("fd")) {
            Ok(fds) => fds,
            Err(err) => {
                self.denied |= err.kind() == io::ErrorKind::PermissionDenied;
                return Ok(());
            }
        };
        let mut exe = None;
        // A new socket often reuses a just-closed descriptor. Only probe it
        // if a hit could finish the scan. A miss must still scan every fd.
        let first = recent
            .filter(|_| self.found.len() + 1 == self.inodes.len())
            .map(|entry| dir.join("fd").join(entry.fd.to_string()));
        for fd in first.into_iter().chain(fds.flatten().map(|fd| fd.path())) {
            if Instant::now() >= deadline {
                return Err(TIMED_OUT);
            }
            let Some(inode) = fs::read_link(&fd)
                .ok()
                .and_then(|link| socket_inode(&link))
                .filter(|inode| self.inodes.contains(inode) && !self.found.contains_key(inode))
            else {
                continue;
            };
            let path = match exe.get_or_insert_with(|| fs::read_link(dir.join("exe"))) {
                Ok(path) => path.clone(),
                Err(err) => {
                    self.denied |= err.kind() == io::ErrorKind::PermissionDenied;
                    return Ok(());
                }
            };
            self.found.insert(
                inode,
                Ok(Executable {
                    pid,
                    uid: Some(uid),
                    path,
                    app: App::default(),
                }),
            );
            // A recent PID was already checked against /proc before scanning
            // its descriptors. The next lookup checks it again before use.
            if !self.owning.iter().any(|entry| entry.pid == pid)
                && let Some(fd) = fd
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.parse().ok())
                && let Some(start) = recent.map(|entry| entry.start).or_else(|| start_time(pid))
            {
                self.owning.push(Recent { pid, start, fd });
            }
            if self.done() {
                break;
            }
        }
        Ok(())
    }
}

/// Put the processes that owned sockets in this lookup in front of the recent
/// ones.
fn remember(owning: Vec<Recent>) {
    if !owning.is_empty() {
        put_first(&mut RECENT.lock().unwrap(), owning);
    }
}

fn put_first(recent: &mut Vec<Recent>, owning: Vec<Recent>) {
    recent.retain(|entry| !owning.iter().any(|new| new.pid == entry.pid));
    recent.splice(0..0, owning);
    recent.truncate(RECENT_LIMIT);
}

/// Field 22 of `/proc/<pid>/stat`, the start time in clock ticks after boot.
fn start_time(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name in field 2 may contain spaces and parentheses.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_ascii_whitespace().nth(19)?.parse().ok()
}

/// The inode of a descriptor link like `socket:[1234]`.
fn socket_inode(link: &std::path::Path) -> Option<u32> {
    link.to_str()?
        .strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_recorded_socket_diagnostics() {
        // Captured from TCP and UDP loopback pairs in the Linux test VM.
        for (bytes, protocol, source, destination, inode) in [
            (
                &include_bytes!("fixtures/linux/tcp4.bin")[..],
                6,
                "127.0.0.1:47820",
                "127.0.0.1:47821",
                3467243,
            ),
            (
                &include_bytes!("fixtures/linux/tcp6.bin")[..],
                6,
                "[::1]:47822",
                "[::1]:47823",
                3467253,
            ),
            (
                &include_bytes!("fixtures/linux/udp4.bin")[..],
                17,
                "127.0.0.1:47824",
                "127.0.0.1:47825",
                3467250,
            ),
            (
                &include_bytes!("fixtures/linux/udp6.bin")[..],
                17,
                "[::1]:47826",
                "[::1]:47827",
                3467257,
            ),
        ] {
            let wanted = Socket {
                protocol,
                source: source.parse().unwrap(),
                destination: destination.parse().unwrap(),
            };
            let mut owners = Owners::new();
            assert_eq!(parse(bytes, wanted, &mut owners), Ok(protocol == 17));
            let owner = owners.finish(wanted).unwrap();
            assert_eq!((owner.uid, owner.inode), (501, inode));
            assert_eq!(
                parse(&bytes[..bytes.len() - 1], wanted, &mut Owners::new()),
                Err(INVALID)
            );
        }
    }

    #[test]
    fn reads_socket_links() {
        assert_eq!(socket_inode("socket:[3467243]".as_ref()), Some(3467243));
        assert_eq!(socket_inode("pipe:[3467243]".as_ref()), None);
        assert_eq!(socket_inode("/dev/null".as_ref()), None);
    }

    #[test]
    fn finds_the_owners_of_own_sockets_in_one_pass() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let sockets = [&client, &server].map(|s| Socket {
            protocol: 6,
            source: s.local_addr().unwrap(),
            destination: s.peer_addr().unwrap(),
        });
        let exe = Executable {
            pid: std::process::id(),
            // SAFETY: geteuid has no inputs.
            uid: Some(unsafe { libc::geteuid() }),
            path: fs::read_link("/proc/self/exe").unwrap(),
            app: App::default(),
        };
        for found in paths(&sockets) {
            assert_eq!(found, Ok(exe.clone()));
        }
        let me = std::process::id();
        let start = start_time(me).unwrap();
        assert!(
            RECENT
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.pid == me && r.start == start)
        );
        // The second lookup is answered from the remembered process.
        for found in paths(&sockets) {
            assert_eq!(found, Ok(exe.clone()));
        }
    }

    #[test]
    fn stale_hints_fall_back_to_the_actual_owner() {
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let wanted = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let pid = std::process::id();
        let inode = fs::metadata(format!("/proc/self/fd/{}", wanted.as_raw_fd()))
            .unwrap()
            .ino() as u32;
        let current = Recent {
            pid,
            start: start_time(pid).unwrap(),
            fd: wanted.as_raw_fd() as u32,
        };
        for hint in [
            Recent {
                fd: other.as_raw_fd() as u32,
                ..current
            },
            Recent {
                fd: u32::MAX,
                ..current
            },
            Recent {
                start: current.start + 1,
                ..current
            },
        ] {
            let mut found = HashMap::new();
            let mut scan = Scan {
                inodes: HashSet::from([inode]),
                uids: HashSet::from([fs::metadata("/proc/self").unwrap().uid()]),
                found: &mut found,
                denied: false,
                owning: Vec::new(),
            };
            scan.run(&[hint], Instant::now() + Duration::from_secs(1))
                .unwrap();
            assert_eq!(scan.owning, [current]);
            assert_eq!(scan.found[&inode].as_ref().unwrap().pid, pid);
        }
    }

    #[test]
    fn remembers_few_recent_owners_newest_first() {
        let entry = |pid| Recent {
            pid,
            start: 1,
            fd: 7,
        };
        let mut recent = Vec::new();
        put_first(
            &mut recent,
            (100..100 + RECENT_LIMIT as u32 + 4).map(entry).collect(),
        );
        let updated = Recent {
            fd: 12,
            ..entry(105)
        };
        put_first(&mut recent, vec![updated]);
        assert_eq!(recent.len(), RECENT_LIMIT);
        assert_eq!(recent[0], updated);
        assert_eq!(recent.iter().filter(|e| e.pid == 105).count(), 1);
    }

    #[test]
    fn reads_start_times() {
        assert!(start_time(std::process::id()).is_some_and(|ticks| ticks > 0));
        assert_eq!(start_time(u32::MAX), None);
    }
}
