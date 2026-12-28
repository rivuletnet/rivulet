//! Batching for sockets whose fragmentation and ancillary options are set
//! by the caller. These sockets do not use the QUIC offload configuration.
#![allow(unsafe_code)]

use socket2::{SockAddr, SockAddrStorage};
use std::{
    cell::RefCell,
    io,
    mem::MaybeUninit,
    net::SocketAddr,
    os::fd::AsRawFd,
    ptr,
    task::{Context, Poll},
};
use tokio::{io::Interest, net::UdpSocket};

const WIDTH: usize = 8;
const DATAGRAM: usize = 65_536;

/// Asks Linux for more room to absorb bursts while a relay task is off CPU.
/// The kernel caps the request at its configured limit.
pub fn tune_recv_buffer(socket: &UdpSocket) {
    use rustix::net::sockopt::{set_socket_recv_buffer_size, socket_recv_buffer_size};
    const BURST_BUFFER: usize = 256 * 1024;
    // Linux reports twice the requested size. Preserve larger defaults.
    if socket_recv_buffer_size(socket).is_ok_and(|size| size < BURST_BUFFER) {
        let _ = set_socket_recv_buffer_size(socket, BURST_BUFFER);
    }
}

thread_local! {
    // The whole receive window belongs to a worker only during a syscall and
    // its callbacks. An idle association does not retain eight large blocks.
    static SCRATCH: RefCell<Box<[MaybeUninit<u8>]>> =
        RefCell::new(Box::new_uninit_slice(WIDTH * DATAGRAM));
}

/// Receives up to eight UDP datagrams already available on `socket` in one
/// syscall. Each callback borrows its packet until it returns. Use only on
/// sockets without UDP GRO, so a receive record always holds one datagram.
pub fn poll_recv_packets(
    socket: &UdpSocket,
    cx: &mut Context<'_>,
    mut packet: impl FnMut(SocketAddr, &[u8]),
) -> Poll<io::Result<usize>> {
    loop {
        std::task::ready!(socket.poll_recv_ready(cx))?;
        let received = socket.try_io(Interest::READABLE, || {
            SCRATCH.with_borrow_mut(|scratch| recv(socket, scratch, &mut packet))
        });
        match received {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            result => return Poll::Ready(result),
        }
    }
}

fn recv(
    socket: &UdpSocket,
    scratch: &mut [MaybeUninit<u8>],
    packet: &mut impl FnMut(SocketAddr, &[u8]),
) -> io::Result<usize> {
    let mut addrs: [_; WIDTH] = std::array::from_fn(|_| SockAddrStorage::zeroed());
    let mut chunks = scratch.as_chunks_mut::<DATAGRAM>().0.iter_mut();
    let mut iovecs: [_; WIDTH] = std::array::from_fn(|_| {
        let chunk = chunks.next().expect("one buffer per message");
        libc::iovec {
            iov_base: chunk.as_mut_ptr().cast(),
            iov_len: chunk.len(),
        }
    });
    let mut messages: [_; WIDTH] = std::array::from_fn(|i| libc::mmsghdr {
        msg_hdr: libc::msghdr {
            msg_name: (&raw mut addrs[i]).cast(),
            msg_namelen: size_of::<SockAddrStorage>() as _,
            msg_iov: &mut iovecs[i],
            msg_iovlen: 1,
            msg_control: ptr::null_mut(),
            msg_controllen: 0,
            msg_flags: 0,
        },
        msg_len: 0,
    });
    // SAFETY: all message headers, iovecs, payloads, and address storage are
    // live, writable, disjoint for each entry, and correctly sized. The fd
    // remains open for the call. DONTWAIT keeps the call nonblocking.
    let n = unsafe {
        libc::recvmmsg(
            socket.as_raw_fd(),
            messages.as_mut_ptr(),
            WIDTH as _,
            libc::MSG_DONTWAIT,
            ptr::null_mut(),
        )
    };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    for (i, (addr, message)) in addrs.into_iter().zip(messages).take(n as usize).enumerate() {
        let size = message.msg_len as usize;
        if message.msg_hdr.msg_flags & libc::MSG_TRUNC != 0 || size > DATAGRAM {
            continue;
        }
        // SAFETY: recvmmsg filled this IP socket address and its actual length.
        let addr = unsafe { SockAddr::new(addr, message.msg_hdr.msg_namelen) };
        if let Some(addr) = addr.as_socket() {
            let start = i * DATAGRAM;
            // SAFETY: a successful receive initialized exactly these bytes.
            let body = unsafe { scratch[start..start + size].assume_init_ref() };
            packet(addr, body);
        }
    }
    Ok(n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;

    #[tokio::test]
    async fn one_receive_moves_multiple_datagrams_without_truncation() {
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let receiver = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let from = sender.local_addr().unwrap();
        let to = receiver.local_addr().unwrap();
        let large = vec![7; 32_768];
        let packets: &[&[u8]] = &[b"", b"short", &large, b"last"];
        for data in packets {
            sender.send_to(data, to).await.unwrap();
        }
        let mut received = Vec::new();
        let received_in_one_poll = poll_fn(|cx| {
            poll_recv_packets(&receiver, cx, |peer, data| {
                assert_eq!(peer, from);
                received.push(data.to_vec());
            })
        })
        .await
        .unwrap();
        assert_eq!(received_in_one_poll, packets.len());
        assert_eq!(received, packets);
    }
}
