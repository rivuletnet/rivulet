//! Which process owns a TCP or UDP socket.
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
        UDP_TABLE_OWNER_PID,
    },
    Networking::WinSock::{AF_INET, AF_INET6},
};

/// A socket and its process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Owned {
    /// The address it is bound to.
    pub local: SocketAddr,
    /// The address it is connected to. The system does not tell for UDP.
    pub remote: Option<SocketAddr>,
    /// The process.
    pub pid: u32,
}

fn v4(ip: u32, port: u32) -> SocketAddr {
    (Ipv4Addr::from(u32::from_be(ip)), u16::from_be(port as u16)).into()
}
fn v6(ip: [u8; 16], port: u32) -> SocketAddr {
    let ip = Ipv6Addr::from(ip);
    // An IPv6 socket that carries IPv4 is listed with a mapped address.
    let ip = ip.to_ipv4_mapped().map_or(IpAddr::V6(ip), IpAddr::V4);
    (ip, u16::from_be(port as u16)).into()
}

/// The connected TCP sockets.
pub fn tcp() -> io::Result<Vec<Owned>> {
    let read = |family: u16| {
        move |buffer: *mut u64, size: &mut u32| {
            // SAFETY: a buffer with `size` writable bytes.
            unsafe {
                GetExtendedTcpTable(
                    buffer.cast(),
                    size,
                    0,
                    family.into(),
                    TCP_TABLE_OWNER_PID_CONNECTIONS,
                    0,
                )
            }
        }
    };
    let mut found = table(read(AF_INET), |row: &MIB_TCPROW_OWNER_PID| Owned {
        local: v4(row.dwLocalAddr, row.dwLocalPort),
        remote: Some(v4(row.dwRemoteAddr, row.dwRemotePort)),
        pid: row.dwOwningPid,
    })?;
    found.extend(table(read(AF_INET6), |row: &MIB_TCP6ROW_OWNER_PID| {
        Owned {
            local: v6(row.ucLocalAddr, row.dwLocalPort),
            remote: Some(v6(row.ucRemoteAddr, row.dwRemotePort)),
            pid: row.dwOwningPid,
        }
    })?);
    // Closed connections still waiting for stray packets have no process.
    found.retain(|s| s.pid != 0);
    Ok(found)
}

/// The UDP sockets.
pub fn udp() -> io::Result<Vec<Owned>> {
    let read = |family: u16| {
        move |buffer: *mut u64, size: &mut u32| {
            // SAFETY: a buffer with `size` writable bytes.
            unsafe {
                GetExtendedUdpTable(
                    buffer.cast(),
                    size,
                    0,
                    family.into(),
                    UDP_TABLE_OWNER_PID,
                    0,
                )
            }
        }
    };
    let mut found = table(read(AF_INET), |row: &MIB_UDPROW_OWNER_PID| Owned {
        local: v4(row.dwLocalAddr, row.dwLocalPort),
        remote: None,
        pid: row.dwOwningPid,
    })?;
    found.extend(table(read(AF_INET6), |row: &MIB_UDP6ROW_OWNER_PID| {
        Owned {
            local: v6(row.ucLocalAddr, row.dwLocalPort),
            remote: None,
            pid: row.dwOwningPid,
        }
    })?);
    Ok(found)
}

/// Reads a table: a count, then rows of four-byte fields.
fn table<R>(
    read: impl Fn(*mut u64, &mut u32) -> u32,
    convert: impl Fn(&R) -> Owned,
) -> io::Result<Vec<Owned>> {
    const { assert!(align_of::<R>() == 4) };
    let mut buffer: Vec<u64> = vec![0; 1024];
    loop {
        let mut size = (buffer.len() * 8) as u32;
        match read(buffer.as_mut_ptr(), &mut size) {
            ERROR_SUCCESS => break,
            // Sockets come and go between the calls, so leave some room.
            ERROR_INSUFFICIENT_BUFFER => {
                buffer = vec![0; (size as usize).div_ceil(8) + 512];
            }
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
    let base = buffer.as_ptr().cast::<u8>();
    // SAFETY: the buffer starts with the number of rows.
    let count = unsafe { ptr::read(base.cast::<u32>()) } as usize;
    let count = count.min((buffer.len() * 8 - 4) / size_of::<R>());
    // SAFETY: the rows follow at once, aligned to 4 like the count, and are
    // within the buffer, which outlives the slice.
    let rows = unsafe { std::slice::from_raw_parts(base.add(4).cast::<R>(), count) };
    Ok(rows.iter().map(convert).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[test]
    fn finds_this_process() {
        let pid = std::process::id();
        for ip in ["127.0.0.1", "::1"] {
            let ip: IpAddr = ip.parse().unwrap();
            let listener = TcpListener::bind((ip, 0)).unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let wanted = Owned {
                local: client.local_addr().unwrap(),
                remote: Some(client.peer_addr().unwrap()),
                pid,
            };
            assert!(tcp().unwrap().contains(&wanted), "{wanted:?}");
            let udp_socket = UdpSocket::bind((ip, 0)).unwrap();
            let wanted = Owned {
                local: udp_socket.local_addr().unwrap(),
                remote: None,
                pid,
            };
            assert!(udp().unwrap().contains(&wanted), "{wanted:?}");
        }
    }
}
