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
    let mut controls: [_; WIDTH] = std::array::from_fn(|i| SegmentControl {
        header: libc::cmsghdr {
            cmsg_len: (size_of::<libc::cmsghdr>() + size_of::<u16>()) as _,
            cmsg_level: libc::SOL_UDP,
            cmsg_type: libc::UDP_SEGMENT,
        },
        size: run_at(i).segment as u16,
    });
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
