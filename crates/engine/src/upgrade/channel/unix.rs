//! A Unix stream socket, which carries descriptors.
use super::super::Parcel;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fmt, io,
    mem::MaybeUninit,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};
use tokio::{io::Interest, net::UnixStream};

/// Largest message on a [`Channel`].
const MAX_MESSAGE: usize = 256 << 20;
/// Most descriptors one message carries (Linux takes 253 per message).
const MAX_FDS: usize = 250;

/// Messages with descriptors over a connected Unix stream socket: a
/// four-byte length, then JSON; the descriptors ride on the first byte with
/// `SCM_RIGHTS`.
pub struct Channel {
    stream: UnixStream,
}

impl fmt::Debug for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel").finish_non_exhaustive()
    }
}

impl Channel {
    /// Uses `stream`.
    pub fn new(stream: UnixStream) -> Self {
        Self { stream }
    }

    /// The socket, for checking the peer's credentials.
    pub fn stream(&self) -> &UnixStream {
        &self.stream
    }

    /// Sends `message` with `parcel`'s descriptors.
    pub async fn send<T: Serialize>(&self, message: &T, parcel: Parcel) -> io::Result<()> {
        let body = serde_json::to_vec(message).map_err(io::Error::other)?;
        if body.len() > MAX_MESSAGE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "message too large",
            ));
        }
        let fds: Vec<OwnedFd> = parcel.fds.into_iter().flatten().collect();
        if fds.len() > MAX_FDS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many descriptors",
            ));
        }
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(&body);
        let mut sent = 0;
        while sent < frame.len() {
            let first = sent == 0;
            let n = self
                .stream
                .async_io(Interest::WRITABLE, || {
                    let borrowed: Vec<BorrowedFd<'_>> = if first {
                        fds.iter().map(AsFd::as_fd).collect()
                    } else {
                        Vec::new()
                    };
                    let mut space =
                        vec![MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
                    let mut control = rustix::net::SendAncillaryBuffer::new(&mut space);
                    if !borrowed.is_empty()
                        && !control.push(rustix::net::SendAncillaryMessage::ScmRights(&borrowed))
                    {
                        return Err(io::Error::other("descriptors do not fit"));
                    }
                    rustix::net::sendmsg(
                        &self.stream,
                        &[io::IoSlice::new(&frame[sent..])],
                        &mut control,
                        rustix::net::SendFlags::DONTWAIT | send_flags(),
                    )
                    .map_err(io::Error::from)
                })
                .await?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            sent += n;
        }
        Ok(())
    }

    /// Receives a message and its descriptors. The end of the stream is
    /// [`io::ErrorKind::UnexpectedEof`].
    pub async fn recv<T: DeserializeOwned>(&self) -> io::Result<(T, Parcel)> {
        let mut parcel = Parcel::new();
        let mut header = [0u8; 4];
        self.read_exact(&mut header, &mut parcel).await?;
        let len = u32::from_be_bytes(header) as usize;
        if len > MAX_MESSAGE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "message too large",
            ));
        }
        let mut body = vec![0u8; len];
        self.read_exact(&mut body, &mut parcel).await?;
        let message = serde_json::from_slice(&body)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok((message, parcel))
    }

    async fn read_exact(&self, buf: &mut [u8], parcel: &mut Parcel) -> io::Result<()> {
        let mut filled = 0;
        while filled < buf.len() {
            let n = self
                .stream
                .async_io(Interest::READABLE, || {
                    let mut space =
                        vec![MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
                    let mut control = rustix::net::RecvAncillaryBuffer::new(&mut space);
                    let mut iov = [io::IoSliceMut::new(&mut buf[filled..])];
                    let msg = rustix::net::recvmsg(
                        &self.stream,
                        &mut iov,
                        &mut control,
                        rustix::net::RecvFlags::DONTWAIT | recv_flags(),
                    )
                    .map_err(io::Error::from)?;
                    for message in control.drain() {
                        if let rustix::net::RecvAncillaryMessage::ScmRights(fds) = message {
                            for fd in fds {
                                parcel.push(fd);
                            }
                        }
                    }
                    if msg.flags.contains(rustix::net::ReturnFlags::CTRUNC) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "descriptors were cut off",
                        ));
                    }
                    Ok(msg.bytes)
                })
                .await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            filled += n;
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn send_flags() -> rustix::net::SendFlags {
    rustix::net::SendFlags::NOSIGNAL
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn send_flags() -> rustix::net::SendFlags {
    rustix::net::SendFlags::empty()
}
#[cfg(any(target_os = "linux", target_os = "android"))]
fn recv_flags() -> rustix::net::RecvFlags {
    rustix::net::RecvFlags::CMSG_CLOEXEC
}
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn recv_flags() -> rustix::net::RecvFlags {
    rustix::net::RecvFlags::empty()
}
