//! Record layout from XNU's in_pcb.h and socketvar.h (four-byte packing).
#![allow(unsafe_code)]

mod apps;

pub(crate) use apps::app_name;

use super::{Executable, Owners, Result, Socket, socket_rank};
use std::{
    collections::HashMap,
    ffi::{CStr, OsStr},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    ptr,
    time::{Duration, Instant, UNIX_EPOCH},
};

const HEADER_SIZE: usize = 24; // xinpgen
const PCB: u32 = 0x10; // XSO_INPCB
const SOCKET: u32 = 0x01; // XSO_SOCKET
const MAX_TABLE_BYTES: usize = 32 * 1024 * 1024;

pub(super) fn path(socket: Socket) -> Result<Executable> {
    paths(&[socket]).remove(0)
}

/// The executables of `sockets`, reading each socket table once. macOS 27
/// can leave the sockets of third-party processes out of it, so missing ones
/// are looked up through libproc, except as root, which sees every socket.
pub(super) fn paths(sockets: &[Socket]) -> Vec<Result<Executable>> {
    let mut found: Vec<Result<Executable>> = vec![Err("process_owner_not_found"); sockets.len()];
    let mut pids = HashMap::new();
    let mut path_of = |pid: i32| pids.entry(pid).or_insert_with(|| executable(pid)).clone();
    // SAFETY: geteuid has no inputs.
    let root = unsafe { libc::geteuid() } == 0;
    for protocol in [6, 17] {
        let wanted: Vec<usize> = (0..sockets.len())
            .filter(|&i| sockets[i].protocol == protocol)
            .collect();
        if wanted.is_empty() {
            continue;
        }
        let records = match records_of(protocol) {
            Ok(records) => records,
            Err(reason) => {
                wanted.iter().for_each(|&i| found[i] = Err(reason));
                continue;
            }
        };
        let index = by_port(&records);
        let mut missing = Vec::new();
        for i in wanted {
            match owner_of(&index, sockets[i]) {
                Err("process_owner_not_found") if !root => missing.push(i),
                result => found[i] = result.and_then(&mut path_of),
            }
        }
        if missing.is_empty() {
            continue;
        }
        match visible_records(protocol) {
            Ok(records) => {
                let index = by_port(&records);
                for i in missing {
                    found[i] = owner_of(&index, sockets[i]).and_then(&mut path_of);
                }
            }
            Err(reason) => missing.iter().for_each(|&i| found[i] = Err(reason)),
        }
    }
    found
}

fn records_of(protocol: u8) -> Result<Vec<Record>> {
    let name = if protocol == 6 {
        c"net.inet.tcp.pcblist_n"
    } else {
        c"net.inet.udp.pcblist_n"
    };
    let data = table(name).map_err(|err| match err.kind() {
        io::ErrorKind::PermissionDenied => "process_permission_denied",
        _ => "process_socket_table_unavailable",
    })?;
    records(&data, protocol)
}

/// The executable and user of process `pid`.
fn executable(pid: i32) -> Result<Executable> {
    pid_path(pid).map(|path| Executable {
        pid: pid as u32,
        uid: pid_uid(pid),
        app: apps::app(&path, || {
            let by = responsible(pid).filter(|&by| by != pid)?;
            pid_path(by).ok()
        }),
        path,
    })
}

/// The process the system holds responsible for `pid`: for a service, the
/// app it was started for. This is what privacy prompts name; the function
/// has no header, so a system without it gives no answer.
fn responsible(pid: i32) -> Option<i32> {
    type Responsible = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;
    static FUNCTION: std::sync::OnceLock<Option<Responsible>> = std::sync::OnceLock::new();
    let function = (*FUNCTION.get_or_init(|| {
        // SAFETY: The name is a C string; the default handle covers libSystem.
        let symbol = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"responsibility_get_pid_responsible_for_pid".as_ptr(),
            )
        };
        // SAFETY: The function takes and returns a pid, and null becomes None.
        unsafe { std::mem::transmute::<*mut libc::c_void, Option<Responsible>>(symbol) }
    }))?;
    // SAFETY: Any pid may be asked about; the answer for an unknown one is negative.
    let by = unsafe { function(pid) };
    (by > 0).then_some(by)
}

/// The effective user of process `pid`, which any process may read.
fn pid_uid(pid: i32) -> Option<u32> {
    bsd_info(pid).map(|info| info.pbi_uid)
}

fn bsd_info(pid: i32) -> Option<libc::proc_bsdinfo> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: proc_bsdinfo is plain old data, for which zero bytes are valid.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    // SAFETY: The buffer is a writable proc_bsdinfo of the size supplied.
    let len =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (len == size).then_some(info)
}

/// The executable of process `pid`.
pub fn pid_path(pid: i32) -> Result<PathBuf> {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: The buffer is writable for the length supplied to libproc.
    let len = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if len <= 0 {
        return Err(match io::Error::last_os_error().kind() {
            io::ErrorKind::PermissionDenied => "process_permission_denied",
            _ => "process_path_unavailable",
        });
    }
    let path = CStr::from_bytes_until_nul(&buffer).map_err(|_| "process_path_unavailable")?;
    Ok(OsStr::from_bytes(path.to_bytes()).into())
}

fn table(name: &CStr) -> io::Result<Vec<u8>> {
    for _ in 0..3 {
        let mut size = 0;
        // SAFETY: A null output buffer requests the size at the valid out pointer.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                ptr::null_mut(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        if status != 0 {
            return Err(io::Error::last_os_error());
        }
        if size > MAX_TABLE_BYTES {
            return Err(io::Error::other("socket table is too large"));
        }
        let mut data = vec![0; size];
        // SAFETY: The output buffer is writable for the input value of size.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                data.as_mut_ptr().cast(),
                &mut size,
                ptr::null_mut(),
                0,
            )
        };
        if status == 0 {
            data.truncate(size);
            return Ok(data);
        }
        let err = io::Error::last_os_error();
        // The table can grow between queries.
        if err.raw_os_error() != Some(libc::ENOMEM) {
            return Err(err);
        }
    }
    Err(io::Error::other("socket table grew during lookup"))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn address(bytes: &[u8], v4: bool, port: &[u8]) -> SocketAddr {
    let ip = if v4 {
        IpAddr::from(Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]))
    } else {
        let bytes: [u8; 16] = bytes.try_into().unwrap();
        IpAddr::from(Ipv6Addr::from(bytes))
    };
    SocketAddr::new(ip, u16::from_be_bytes([port[0], port[1]]))
}

fn rank(
    wanted: Socket,
    flags: u8,
    source: &[u8],
    source_port: &[u8],
    destination: &[u8],
    destination_port: &[u8],
) -> Option<u8> {
    let wants_v4 = wanted.source.ip().to_canonical().is_ipv4();
    let v4 = flags & 1 != 0 && wants_v4;
    if !v4 && flags & 2 == 0 {
        return None;
    }
    let source = address(source, v4, source_port);
    // An IPv6-only wildcard cannot be the source of an IPv4 datagram.
    if wants_v4 && !v4 && source.ip().is_unspecified() {
        return None;
    }
    socket_rank(wanted, source, address(destination, v4, destination_port))
}

/// A socket's local and remote address in the layout of the socket table
/// (both families in 16 bytes, ports in network order) and its owner.
struct Record {
    flags: u8,
    source: [u8; 16],
    source_port: [u8; 2],
    destination: [u8; 16],
    destination_port: [u8; 2],
    pid: i32,
}

impl Record {
    fn new(
        flags: u8,
        source: &[u8],
        source_port: &[u8],
        destination: &[u8],
        destination_port: &[u8],
        pid: i32,
    ) -> Self {
        Self {
            flags,
            source: source.try_into().unwrap(),
            source_port: source_port.try_into().unwrap(),
            destination: destination.try_into().unwrap(),
            destination_port: destination_port.try_into().unwrap(),
            pid,
        }
    }
    fn rank(&self, wanted: Socket) -> Option<u8> {
        rank(
            wanted,
            self.flags,
            &self.source,
            &self.source_port,
            &self.destination,
            &self.destination_port,
        )
    }
}

/// The sockets of `protocol` in a socket table.
fn records(table: &[u8], protocol: u8) -> Result<Vec<Record>> {
    const INVALID: &str = "process_invalid_socket_table";
    if u32_at(table, 0) != Some(HEADER_SIZE as u32) {
        return Err(INVALID);
    }
    let mut data = table.get(HEADER_SIZE..).ok_or(INVALID)?;
    let mut records = Vec::new();
    let mut pcb = None;
    while data.len() > HEADER_SIZE {
        let len = u32_at(data, 0).ok_or(INVALID)? as usize;
        if len < 8 {
            return Err(INVALID);
        }
        let record = data.get(..len).ok_or(INVALID)?;
        match u32_at(record, 4) {
            Some(PCB) if record.len() >= 80 => pcb = Some(record),
            Some(SOCKET) if record.len() >= 72 => {
                if let Some(inp) = pcb.take()
                    && inp[8..16] == record[28..36]
                    && u32_at(record, 36) == Some(u32::from(protocol))
                {
                    let pid = i32::from_ne_bytes(record[68..72].try_into().unwrap());
                    records.push(Record::new(
                        inp[44],
                        &inp[64..80],
                        &inp[18..20],
                        &inp[48..64],
                        &inp[16..18],
                        pid,
                    ));
                }
            }
            Some(PCB | SOCKET) => return Err(INVALID),
            _ => {}
        }
        data = data.get(len.next_multiple_of(8)..).ok_or(INVALID)?;
    }
    if data.len() != HEADER_SIZE || u32_at(data, 0) != Some(HEADER_SIZE as u32) {
        return Err(INVALID);
    }
    Ok(records)
}

/// Records by local port: every owner candidate shares the wanted port.
fn by_port(records: &[Record]) -> HashMap<u16, Vec<&Record>> {
    let mut index: HashMap<u16, Vec<&Record>> = HashMap::new();
    for record in records {
        index
            .entry(u16::from_be_bytes(record.source_port))
            .or_default()
            .push(record);
    }
    index
}

fn owner_of(index: &HashMap<u16, Vec<&Record>>, wanted: Socket) -> Result<i32> {
    let mut owners = Owners::new();
    for record in index.get(&wanted.source.port()).into_iter().flatten() {
        if let Some(rank) = record.rank(wanted) {
            owners.add(rank, record.pid);
        }
    }
    let pid = owners.finish(wanted)?;
    (pid > 0).then_some(pid).ok_or("process_owner_not_found")
}

#[cfg(test)]
fn owner(table: &[u8], wanted: Socket) -> Result<i32> {
    owner_of(&by_port(&records(table, wanted.protocol)?), wanted)
}

/// Whether the sockets of process `pid` can be inspected without harm.
///
/// Closing a descriptor while `proc_pidfdinfo` looks at it makes XNU drain
/// the socket, which breaks it for every process sharing it. A process being
/// spawned holds copies of its parent's sockets and closes them on exec, so
/// looking at it then cuts the parent's connections.
fn inspectable(pid: i32) -> bool {
    const IN_EXIT: u32 = 0x4; // PROC_FLAG_INEXIT
    const EXEC: u32 = 0x4000; // PROC_FLAG_EXEC
    /// A fork that has not called exec by then is taken to be a worker
    /// running its parent's program. Start times are in whole seconds.
    const SPAWN: Duration = Duration::from_secs(2);
    let Some(info) = bsd_info(pid) else {
        return false;
    };
    if info.pbi_flags & IN_EXIT != 0 {
        return false;
    }
    let started = UNIX_EPOCH + Duration::from_secs(info.pbi_start_tvsec);
    info.pbi_flags & EXEC != 0 || started.elapsed().is_ok_and(|age| age >= SPAWN)
}

const UID_ONLY: u32 = 4; // PROC_UID_ONLY

/// The sockets of this user's processes.
fn visible_records(protocol: u8) -> Result<Vec<Record>> {
    // SAFETY: geteuid has no inputs.
    records_held(&pids(UID_ONLY, unsafe { libc::geteuid() })?, protocol)
}

/// The processes `filter` selects by `id`.
fn pids(filter: u32, id: u32) -> Result<Vec<i32>> {
    // SAFETY: A null output requests the byte count.
    let size = unsafe { libc::proc_listpids(filter, id, ptr::null_mut(), 0) };
    if size <= 0 {
        return Err("process_permission_denied");
    }
    let slots = size as usize / size_of::<i32>() + 64;
    let mut pids = vec![0; slots];
    let capacity = size_of_val(pids.as_slice()) as i32;
    // SAFETY: The array is writable for capacity bytes.
    let size = unsafe { libc::proc_listpids(filter, id, pids.as_mut_ptr().cast(), capacity) };
    if size <= 0 || size == capacity {
        return Err("process_socket_table_unavailable");
    }
    pids.truncate(size as usize / size_of::<i32>());
    pids.retain(|pid| *pid > 0);
    Ok(pids)
}

// Uses the public layouts in sys/proc_info.h.
fn records_held(pids: &[i32], protocol: u8) -> Result<Vec<Record>> {
    const SOCKET_FD: u32 = 2;
    const SOCKET_INFO: i32 = 3; // PROC_PIDFDSOCKETINFO
    const INFO_SIZE: usize = 792; // socket_fdinfo
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut records = Vec::new();
    let mut info = [0; INFO_SIZE];

    for pid in pids.iter().copied().filter(|&pid| inspectable(pid)) {
        if Instant::now() >= deadline {
            return Err("process_lookup_timeout");
        }
        for fd in socket_fds(pid)
            .into_iter()
            .filter(|fd| fd.proc_fdtype == SOCKET_FD)
        {
            if Instant::now() >= deadline {
                return Err("process_lookup_timeout");
            }
            // SAFETY: The supplied buffer is writable for INFO_SIZE bytes.
            let size = unsafe {
                libc::proc_pidfdinfo(
                    pid,
                    fd.proc_fd,
                    SOCKET_INFO,
                    info.as_mut_ptr().cast(),
                    INFO_SIZE as i32,
                )
            };
            if size as usize != INFO_SIZE || u32_at(&info, 180) != Some(u32::from(protocol)) {
                continue;
            }
            if let Some(record) = fd_record(&info, pid) {
                records.push(record);
            }
        }
    }
    Ok(records)
}

fn socket_fds(pid: i32) -> Vec<libc::proc_fdinfo> {
    // SAFETY: A null output requests the byte count.
    let size = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, ptr::null_mut(), 0) };
    if size <= 0 {
        return Vec::new();
    }
    let slots = size as usize / size_of::<libc::proc_fdinfo>() + 16;
    let mut fds: Vec<_> = (0..slots)
        .map(|_| libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        })
        .collect();
    // SAFETY: The array is writable for its supplied byte size.
    let size = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            size_of_val(fds.as_slice()) as i32,
        )
    };
    fds.truncate(size.max(0) as usize / size_of::<libc::proc_fdinfo>());
    fds
}

fn fd_record(info: &[u8], pid: i32) -> Option<Record> {
    match u32_at(info, 256)? {
        1 | 2 => {} // SOCKINFO_IN or SOCKINFO_TCP
        _ => return None,
    }
    Some(Record::new(
        info[288],
        &info[312..328],
        &info[268..270],
        &info[296..312],
        &info[264..266],
        pid,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read as _, Write as _},
        net::{TcpListener, TcpStream},
        process::Command,
        sync::atomic::{AtomicBool, Ordering},
        thread,
    };

    #[test]
    fn reads_the_user_of_a_process() {
        // SAFETY: geteuid has no inputs.
        let me = unsafe { libc::geteuid() };
        assert_eq!(pid_uid(std::process::id() as i32), Some(me));
        assert_eq!(pid_uid(-1), None);
    }

    #[test]
    fn the_system_says_who_a_process_works_for() {
        let me = std::process::id() as i32;
        let by = responsible(me).expect("the system should know who runs the tests");
        assert!(pid_path(by).is_ok());
        assert_eq!(responsible(-1), None);
        // The tests are a program of their own, whatever started them.
        assert_eq!(executable(me).unwrap().app.serves, None);
    }

    #[test]
    fn finds_a_socket_through_libproc() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let wanted = Socket {
            protocol: 6,
            source: client.local_addr().unwrap(),
            destination: client.peer_addr().unwrap(),
        };
        let me = std::process::id() as i32;
        let records = records_held(&[me], 6).unwrap();
        assert_eq!(owner_of(&by_port(&records), wanted), Ok(me));
    }

    #[test]
    fn looking_at_spawning_children_keeps_the_parents_connections() {
        const PPID_ONLY: u32 = 6; // PROC_PPID_ONLY
        let stop = AtomicBool::new(false);
        let running = || !stop.load(Ordering::Relaxed);
        thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while running() {
                        Command::new("/usr/bin/true").status().unwrap();
                    }
                });
            }
            scope.spawn(|| {
                while running() {
                    // No children at this moment is an error.
                    if let Ok(children) = pids(PPID_ONLY, std::process::id()) {
                        let _ = records_held(&children, 6);
                    }
                }
            });
            let talk = || -> io::Result<()> {
                let listener = TcpListener::bind("127.0.0.1:0")?;
                let mut client = TcpStream::connect(listener.local_addr()?)?;
                let (mut server, _) = listener.accept()?;
                for _ in 0..20 {
                    client.write_all(b"ping")?;
                    server.read_exact(&mut [0; 4])?;
                }
                Ok(())
            };
            let result = (0..500).try_for_each(|_| talk());
            stop.store(true, Ordering::Relaxed);
            result.unwrap();
        });
    }

    #[test]
    fn ipv6_only_wildcard_does_not_own_ipv4_datagrams() {
        let wanted = Socket {
            protocol: 17,
            source: "127.0.0.1:1234".parse().unwrap(),
            destination: "127.0.0.1:4321".parse().unwrap(),
        };
        let port = 1234u16.to_be_bytes();
        assert_eq!(rank(wanted, 2, &[0; 16], &port, &[0; 16], &[0; 2]), None);
        assert_eq!(rank(wanted, 3, &[0; 16], &port, &[0; 16], &[0; 2]), Some(0));
    }

    #[test]
    fn parses_recorded_socket_tables() {
        // These are the client records from local TCP and UDP pairs, with
        // the real header and trailer and unrelated socket records removed.
        for (bytes, protocol, source, destination) in [
            (
                &include_bytes!("fixtures/macos/tcp4.bin")[..],
                6,
                "127.0.0.1:63428",
                "127.0.0.1:63427",
            ),
            (
                &include_bytes!("fixtures/macos/tcp6.bin")[..],
                6,
                "[::1]:63430",
                "[::1]:63429",
            ),
            (
                &include_bytes!("fixtures/macos/udp4.bin")[..],
                17,
                "127.0.0.1:64896",
                "127.0.0.1:58835",
            ),
            (
                &include_bytes!("fixtures/macos/udp6.bin")[..],
                17,
                "[::1]:51973",
                "[::1]:49384",
            ),
        ] {
            let wanted = Socket {
                protocol,
                source: source.parse().unwrap(),
                destination: destination.parse().unwrap(),
            };
            assert_eq!(owner(bytes, wanted), Ok(44699));
            assert!(owner(&bytes[..bytes.len() - 1], wanted).is_err());
            let mut reversed = wanted;
            std::mem::swap(&mut reversed.source, &mut reversed.destination);
            assert_eq!(owner(bytes, reversed), Err("process_owner_not_found"));
        }
    }
}
