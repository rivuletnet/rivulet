//! Socket options the standard library and `socket2` do not offer.
use std::{
    io,
    os::windows::io::{AsRawSocket, BorrowedSocket},
    ptr,
};
use windows_sys::Win32::Networking::WinSock::{
    IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, SIO_TCP_INFO, SIO_TCP_INITIAL_RTO,
    SIO_UDP_CONNRESET, SOCKET, TCP_INFO_v0, TCP_INFO_v1, TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS,
    TCP_INITIAL_RTO_PARAMETERS, WSAIoctl, setsockopt,
};

fn raw(socket: BorrowedSocket<'_>) -> SOCKET {
    socket.as_raw_socket() as SOCKET
}

/// Sends everything the socket sends through the interface `index`, whatever
/// the routing table prefers. For an IPv6 socket that also carries IPv4, call
/// it for both.
pub fn bind_interface(socket: BorrowedSocket<'_>, ipv6: bool, index: u32) -> io::Result<()> {
    let (level, name, value) = if ipv6 {
        (IPPROTO_IPV6, IPV6_UNICAST_IF, index)
    } else {
        // Only the IPv4 option takes the index in network byte order.
        (IPPROTO_IP, IP_UNICAST_IF, index.to_be())
    };
    // SAFETY: a live socket and a 4-byte option value.
    let result = unsafe {
        setsockopt(
            raw(socket),
            level,
            name,
            (&raw const value).cast(),
            size_of::<u32>() as i32,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Calls `WSAIoctl` with plain structures and returns the length of the
/// output.
fn ioctl<I, O>(
    socket: BorrowedSocket<'_>,
    code: u32,
    input: &I,
    output: &mut O,
) -> io::Result<u32> {
    let mut returned = 0;
    // SAFETY: both pointers cover their structures for the call, which is
    // not overlapped.
    let result = unsafe {
        WSAIoctl(
            raw(socket),
            code,
            ptr::from_ref(input).cast(),
            size_of::<I>() as u32,
            ptr::from_mut(output).cast(),
            size_of::<O>() as u32,
            &mut returned,
            ptr::null_mut(),
            None,
        )
    };
    if result == 0 {
        Ok(returned)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Stops an ICMP "port unreachable" from one peer making the next receive on
/// an unconnected UDP socket fail, as Windows does by default.
pub fn ignore_unreachable_peers(socket: BorrowedSocket<'_>) -> io::Result<()> {
    ioctl(socket, SIO_UDP_CONNRESET, &0u32, &mut ()).map(drop)
}

/// Makes a connection attempt fail at the first refusal. Windows otherwise
/// tries again for two seconds, which only helps with peers across a network.
pub fn fail_at_first_refusal(socket: BorrowedSocket<'_>) -> io::Result<()> {
    let parameters = TCP_INITIAL_RTO_PARAMETERS {
        // `TCP_INITIAL_RTO_UNSPECIFIED_RTT`: keeps the default.
        Rtt: u16::MAX,
        // `(UCHAR)-2` in the header.
        MaxSynRetransmissions: TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS as u8,
    };
    ioctl(socket, SIO_TCP_INITIAL_RTO, &parameters, &mut ()).map(drop)
}

/// What the kernel knows about a TCP connection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TcpInfo {
    /// Maximum segment size.
    pub mss: u32,
    /// Smoothed round-trip time in microseconds.
    pub rtt_us: u32,
    /// Smallest round-trip time seen, in microseconds.
    pub min_rtt_us: u32,
    /// Bytes sent and not acknowledged.
    pub bytes_in_flight: u32,
    /// Congestion window in bytes.
    pub cwnd: u32,
    /// The peer's receive window in bytes.
    pub send_window: u32,
    /// Bytes received.
    pub bytes_in: u64,
    /// Bytes sent, retransmissions included.
    pub bytes_out: u64,
    /// Bytes received out of order.
    pub bytes_reordered: u32,
    /// Bytes retransmitted.
    pub bytes_retransmitted: u32,
    /// Retransmission timeouts.
    pub timeouts: u32,
    /// Fast retransmissions.
    pub fast_retransmits: u32,
    /// Milliseconds since the connection was made.
    pub age_ms: u64,
}

/// Reads [`TcpInfo`] for a connected TCP socket.
pub fn tcp_info(socket: BorrowedSocket<'_>) -> io::Result<TcpInfo> {
    let mut info = TCP_INFO_v1::default();
    if ioctl(socket, SIO_TCP_INFO, &1u32, &mut info).is_ok() {
        return Ok(TcpInfo {
            mss: info.Mss,
            rtt_us: info.RttUs,
            min_rtt_us: info.MinRttUs,
            bytes_in_flight: info.BytesInFlight,
            cwnd: info.Cwnd,
            send_window: info.SndWnd,
            bytes_in: info.BytesIn,
            bytes_out: info.BytesOut,
            bytes_reordered: info.BytesReordered,
            bytes_retransmitted: info.BytesRetrans,
            timeouts: info.TimeoutEpisodes,
            fast_retransmits: info.FastRetrans,
            age_ms: info.ConnectionTimeMs,
        });
    }
    let mut info = TCP_INFO_v0::default();
    ioctl(socket, SIO_TCP_INFO, &0u32, &mut info)?;
    Ok(TcpInfo {
        mss: info.Mss,
        rtt_us: info.RttUs,
        min_rtt_us: info.MinRttUs,
        bytes_in_flight: info.BytesInFlight,
        cwnd: info.Cwnd,
        send_window: info.SndWnd,
        bytes_in: info.BytesIn,
        bytes_out: info.BytesOut,
        bytes_reordered: info.BytesReordered,
        bytes_retransmitted: info.BytesRetrans,
        timeouts: info.TimeoutEpisodes,
        fast_retransmits: info.FastRetrans,
        age_ms: info.ConnectionTimeMs,
    })
}

/// Opaque, single-use Winsock protocol info for a socket in a specific process.
pub const TICKET_SIZE: usize =
    size_of::<windows_sys::Win32::Networking::WinSock::WSAPROTOCOL_INFOW>();

/// Duplicate a socket without changing its nonblocking or listening state.
pub fn duplicate(socket: BorrowedSocket<'_>, target: u32) -> io::Result<[u8; TICKET_SIZE]> {
    use windows_sys::Win32::Networking::WinSock::{WSADuplicateSocketW, WSAPROTOCOL_INFOW};
    let mut ticket = [0; TICKET_SIZE];
    let mut info = std::mem::MaybeUninit::<WSAPROTOCOL_INFOW>::zeroed();
    // SAFETY: the socket is borrowed, and info is aligned, writable storage.
    if unsafe { WSADuplicateSocketW(raw(socket), target, info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: WSAPROTOCOL_INFOW contains only fixed-width integers and arrays.
    // Its fields fill the whole record, including the protocol name.
    unsafe { ptr::copy_nonoverlapping(info.as_ptr().cast(), ticket.as_mut_ptr(), TICKET_SIZE) };
    Ok(ticket)
}

/// Open the socket duplicated for this process. The provider consumes the ticket.
pub fn adopt(ticket: &[u8; TICKET_SIZE]) -> io::Result<std::os::windows::io::OwnedSocket> {
    use std::os::windows::io::{FromRawSocket, OwnedSocket};
    use windows_sys::Win32::Networking::WinSock::{
        FROM_PROTOCOL_INFO, INVALID_SOCKET, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
        WSAPROTOCOL_INFOW, WSASocketW,
    };
    // Initialize Winsock through std even if this is the process's first socket.
    let _ = std::net::ToSocketAddrs::to_socket_addrs(&("localhost", 0))?;
    // SAFETY: the size is exact and every bit pattern is valid.
    let info = unsafe { ptr::read_unaligned(ticket.as_ptr().cast::<WSAPROTOCOL_INFOW>()) };
    let from = FROM_PROTOCOL_INFO;
    // SAFETY: the provider validates the protocol info; it lives through the call.
    let socket = unsafe {
        WSASocketW(
            from,
            from,
            from,
            &info,
            0,
            WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if socket == INVALID_SOCKET {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh successful WSASocketW result belongs to the caller.
    Ok(unsafe { OwnedSocket::from_raw_socket(socket as _) })
}

/// Wake the packet reader when a nonblocking datagram socket becomes readable.
pub fn notify_readable(socket: BorrowedSocket<'_>, event: &crate::event::Event) -> io::Result<()> {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use windows_sys::Win32::Networking::WinSock::{FD_READ, WSAEventSelect};
    // SAFETY: live socket and event handles. Winsock disassociates on close.
    if unsafe {
        WSAEventSelect(
            raw(socket),
            event.as_handle().as_raw_handle() as _,
            FD_READ as i32,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::{TcpListener, TcpStream, UdpSocket},
        os::windows::io::AsSocket,
        time::Duration,
    };

    #[test]
    fn unreachable_peer_does_not_fail_receives() {
        let gone = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        ignore_unreachable_peers(socket.as_socket()).unwrap();
        socket.send_to(b"x", gone).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let error = socket.recv_from(&mut [0; 8]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    }

    #[test]
    fn a_refused_connection_fails_at_once() {
        let gone = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let socket =
            socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
        fail_at_first_refusal(socket.as_socket()).unwrap();
        let start = std::time::Instant::now();
        let error = socket.connect(&gone.into()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused, "{error}");
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn reads_a_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let info = tcp_info(client.as_socket()).unwrap();
        assert!(info.mss > 0, "{info:?}");
    }

    #[test]
    fn binds_the_loopback_interface() {
        let loopback = crate::net::interfaces()
            .unwrap()
            .into_iter()
            .find(|i| i.is_loopback())
            .unwrap();
        for (address, v6) in [("127.0.0.1:0", false), ("[::1]:0", true)] {
            let socket = UdpSocket::bind(address).unwrap();
            bind_interface(socket.as_socket(), v6, loopback.index).unwrap();
        }
    }
}
