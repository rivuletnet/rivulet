//! A local pipe authenticated by the service and both kernel process IDs.
//! Winsock protocol info is valid once, only in the receiving process.
use super::super::Parcel;
use rivulet_windows::socket;
use serde::{Serialize, de::DeserializeOwned};
use std::{fmt, io, os::windows::io::AsSocket};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::Mutex,
};

const MAX_MESSAGE: usize = 256 << 20;
const MAX_SOCKETS: usize = 250;
trait Pipe: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Pipe for T {}

/// A framed connection to a verified kernel.
pub struct Channel {
    pipe: Mutex<Box<dyn Pipe>>,
    pid: u32,
}

impl fmt::Debug for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel").field("pid", &self.pid).finish()
    }
}

impl Channel {
    /// Wraps the authenticated pipe to process `pid`.
    pub fn new(pipe: impl AsyncRead + AsyncWrite + Send + Unpin + 'static, pid: u32) -> Self {
        Self {
            pipe: Mutex::new(Box::new(pipe)),
            pid,
        }
    }

    /// Sends a message with its sockets.
    pub async fn send<T: Serialize>(&self, message: &T, parcel: Parcel) -> io::Result<()> {
        let body = serde_json::to_vec(message).map_err(io::Error::other)?;
        if body.len() > MAX_MESSAGE || parcel.len() > MAX_SOCKETS {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut pipe = self.pipe.lock().await;
        pipe.write_u32(body.len() as u32).await?;
        pipe.write_u32(parcel.len() as u32).await?;
        for fd in parcel.fds {
            let fd = fd.ok_or(io::ErrorKind::InvalidInput)?;
            pipe.write_all(&socket::duplicate(fd.as_socket(), self.pid)?)
                .await?;
        }
        pipe.write_all(&body).await
    }

    /// Receives a message and its sockets.
    pub async fn recv<T: DeserializeOwned>(&self) -> io::Result<(T, Parcel)> {
        let mut pipe = self.pipe.lock().await;
        let len = pipe.read_u32().await? as usize;
        let count = pipe.read_u32().await? as usize;
        if len > MAX_MESSAGE || count > MAX_SOCKETS {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut parcel = Parcel::new();
        for _ in 0..count {
            let mut ticket = [0; socket::TICKET_SIZE];
            pipe.read_exact(&mut ticket).await?;
            parcel.push(socket::adopt(&ticket)?);
        }
        let mut body = vec![0; len];
        pipe.read_exact(&mut body).await?;
        Ok((
            serde_json::from_slice(&body).map_err(io::Error::other)?,
            parcel,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upgrade::FdRef;
    use std::net::{TcpListener, UdpSocket};
    use tokio::net::{TcpListener as AsyncListener, TcpStream, UdpSocket as AsyncUdp};

    #[tokio::test]
    async fn transferred_listeners_accept_after_originals_close() {
        let (tx, rx) = tokio::io::duplex(64);
        let tx = Channel::new(tx, std::process::id());
        let rx = Channel::new(rx, std::process::id());
        let listener = AsyncListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let udp = AsyncUdp::bind(addr).await.unwrap();
        let mut sent = Parcel::new();
        let refs = [
            sent.push(listener.into_std().unwrap()),
            sent.push(udp.into_std().unwrap()),
        ];
        let (send, recv) = tokio::join!(tx.send(&refs, sent), rx.recv::<[FdRef; 2]>());
        send.unwrap();
        let ([tcp, udp], mut received) = recv.unwrap();
        let listener =
            AsyncListener::from_std(TcpListener::from(received.take(tcp).unwrap())).unwrap();
        let udp = AsyncUdp::from_std(UdpSocket::from(received.take(udp).unwrap())).unwrap();
        let client = AsyncUdp::bind("127.0.0.1:0").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let tcp = TcpStream::connect(addr).await.unwrap();
            assert_eq!(
                listener.accept().await.unwrap().1,
                tcp.local_addr().unwrap()
            );
            client.send_to(b"udp", addr).await.unwrap();
            let mut data = [0; 3];
            udp.recv_from(&mut data).await.unwrap();
            assert_eq!(&data, b"udp");
        })
        .await
        .unwrap();
    }
}
