//! Linux can submit several ordered UDP runs, each optionally segmented,
//! with one syscall.
use super::Run;
use std::{collections::VecDeque, io, os::fd::AsRawFd, ptr};

const WIDTH: usize = 16;

#[repr(C)]
struct SegmentControl {
    header: libc::cmsghdr,
    size: u16,
}

impl SegmentControl {
    fn new(size: u16) -> Self {
        Self {
            header: libc::cmsghdr {
                cmsg_len: (size_of::<libc::cmsghdr>() + size_of::<u16>()) as _,
                cmsg_level: libc::SOL_UDP,
                cmsg_type: libc::UDP_SEGMENT,
            },
            size,
        }
    }
}

/// Send already prepared datagrams on a connected socket. Equal lengths
/// (and an optional shorter tail) can share a single Linux UDP GSO message.
/// A rejected message leaves every packet available for ordinary sends.
pub async fn send_connected(
    socket: &tokio::net::UdpSocket,
    mut packets: &[Vec<u8>],
) -> io::Result<()> {
    use tokio::io::Interest;
    while let Some(first) = packets.first() {
        let size = first.len();
        let mut n = 1;
        if size > 0 {
            for p in packets.iter().take(WIDTH).skip(1) {
                if p.is_empty() || p.len() > size || (n + 1) * size > super::MAX_SEND {
                    break;
                }
                n += 1;
                if p.len() < size {
                    break;
                }
            }
        }
        if n == 1
            || socket
                .try_io(Interest::WRITABLE, || segmented(socket, &packets[..n]))
                .is_err()
        {
            for packet in &packets[..n] {
                socket.send(packet).await?;
            }
        }
        packets = &packets[n..];
    }
    Ok(())
}

fn segmented(socket: &tokio::net::UdpSocket, packets: &[Vec<u8>]) -> io::Result<()> {
    let mut control = SegmentControl::new(packets[0].len() as u16);
    let mut iovs: [_; WIDTH] = std::array::from_fn(|i| {
        let p = &packets[i.min(packets.len() - 1)];
        libc::iovec {
            iov_base: p.as_ptr().cast_mut().cast(),
            iov_len: p.len(),
        }
    });
    // SAFETY: a zeroed msghdr has null pointers and zero lengths. The
    // connected socket needs no address. The iovecs and their data, and the
    // aligned segment control, live through sendmsg, which only reads them.
    #[allow(unsafe_code)]
    let sent = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = iovs.as_mut_ptr();
        msg.msg_iovlen = packets.len() as _;
        msg.msg_control = ptr::from_mut(&mut control).cast();
        msg.msg_controllen = size_of::<SegmentControl>() as _;
        libc::sendmsg(socket.as_raw_fd(), &msg, libc::MSG_DONTWAIT)
    };
    if sent < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Sends a prefix of runs to the address of the first one. A short return
/// leaves the unsent runs for the caller to retry in order.
pub(super) fn send_runs(socket: &std::net::UdpSocket, runs: &VecDeque<Run>) -> io::Result<usize> {
    let to = runs[0].to;
    let count = runs
        .iter()
        .take(WIDTH)
        .take_while(|run| run.to == to)
        .count();
    if count < 2 {
        return Ok(0);
    }

    let addr = socket2::SockAddr::from(to);
    let run_at = |i: usize| &runs[i.min(count - 1)];
    let mut iovs: [_; WIDTH] = std::array::from_fn(|i| {
        let run = run_at(i);
        libc::iovec {
            iov_base: run.data.as_ptr().cast_mut().cast(),
            iov_len: run.data.len(),
        }
    });
    let mut controls: [_; WIDTH] =
        std::array::from_fn(|i| SegmentControl::new(run_at(i).segment as u16));
    let mut messages: [_; WIDTH] = std::array::from_fn(|i| {
        let run = run_at(i);
        let (control, controllen) = if run.segment < run.data.len() {
            (
                ptr::from_mut(&mut controls[i]).cast(),
                size_of::<SegmentControl>(),
            )
        } else {
            (ptr::null_mut(), 0)
        };
        libc::mmsghdr {
            msg_hdr: libc::msghdr {
                msg_name: addr.as_ptr().cast_mut().cast(),
                msg_namelen: addr.len(),
                msg_iov: ptr::from_mut(&mut iovs[i]),
                msg_iovlen: 1,
                msg_control: control,
                msg_controllen: controllen as _,
                msg_flags: 0,
            },
            msg_len: 0,
        }
    });
    // SAFETY: all input pointers refer to the live address, runs, iovecs
    // and aligned control buffers above. sendmmsg reads those and writes
    // only inside the first count message headers. The socket owns its fd.
    #[allow(unsafe_code)]
    let sent = unsafe {
        libc::sendmmsg(
            socket.as_raw_fd(),
            messages.as_mut_ptr(),
            count as libc::c_uint,
            libc::MSG_DONTWAIT,
        )
    };
    if sent < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(sent as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UdpSocket;

    #[tokio::test]
    async fn connected_bursts_preserve_packet_boundaries_and_order() {
        let tx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let rx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        tx.connect(rx.local_addr().unwrap()).await.unwrap();
        tx.writable().await.unwrap();
        let mut packets: Vec<_> = (0..20).map(|i| vec![i; 200]).collect();
        packets.extend([vec![20; 17], vec![21; 71], vec![], vec![22; 122]]);
        send_connected(&tx, &packets).await.unwrap();
        let mut buf = [0; 1024];
        for packet in packets {
            let n = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(packet, buf[..n]);
        }
    }
}
