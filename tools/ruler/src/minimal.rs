//! The minimal forwarder: a plain Tokio SOCKS5-to-direct relay, run as its own
//! process like every other client. It is the floor the others are measured
//! against: no routing, no logging, no accounting.
//!
//! It copies through user space (64 KiB per direction). On Linux the
//! `min-splice` variant moves the bytes inside the kernel with `splice`
//! through a 256 KiB pipe per direction instead, the floor for clients that
//! do the same (sing-box between plain TCP sockets, Rivulet's fast path).

use crate::socks;
use std::net::{IpAddr, SocketAddr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
};

/// Relay buffer per direction.
pub const BUFFER: usize = 64 * 1024;
/// Socket buffers of a redirecting relay's connections, fixed so they
/// never grow to the system's maximum.
const REDIRECT_BUFFER: usize = 1 << 20;

fn limit_buffers(stream: &TcpStream) -> std::io::Result<()> {
    rustix::net::sockopt::set_socket_recv_buffer_size(stream, REDIRECT_BUFFER)?;
    rustix::net::sockopt::set_socket_send_buffer_size(stream, REDIRECT_BUFFER)?;
    Ok(())
}

/// Serves SOCKS5 CONNECT and UDP ASSOCIATE on `listen` until killed. With `corrupt_at`, flips
/// the byte at that offset of each direction of every connection; this exists
/// only so tests can check that the ruler catches corrupted transfers. With
/// `redirect`, connects there (on the requested port) instead of the
/// requested address: the macOS TUN suite's way back to the loopback target.
pub fn run(
    listen: SocketAddr,
    corrupt_at: Option<u64>,
    splice: bool,
    redirect: Option<IpAddr>,
) -> Result<(), String> {
    if splice && !cfg!(target_os = "linux") {
        return Err("--splice needs Linux".into());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    runtime.block_on(async move {
        let listener = TcpListener::bind(listen)
            .await
            .map_err(|e| format!("bind {listen}: {e}"))?;
        loop {
            let Ok((client, _)) = listener.accept().await else {
                continue;
            };
            tokio::spawn(async move {
                let _ = relay(client, corrupt_at, splice, redirect).await;
            });
        }
    })
}

async fn relay(
    mut client: TcpStream,
    corrupt_at: Option<u64>,
    splice: bool,
    redirect: Option<IpAddr>,
) -> std::io::Result<()> {
    client.set_nodelay(true)?;
    let (command, mut target) = socks::accept(&mut client).await?;
    if command == 3 {
        return relay_udp(client, target.port(), redirect).await;
    }
    if let Some(ip) = redirect {
        target.set_ip(ip);
        // The macOS TUN suite: at tens of Gbit/s on loopback, buffers that
        // grow to the system's maximum on every hop of 8 connections use
        // up the kernel's mbufs, and the kernel then shuts down the
        // sockets of the process holding the most, this relay.
        limit_buffers(&client)?;
    }
    let connect = async {
        let socket = if target.is_ipv4() {
            tokio::net::TcpSocket::new_v4()?
        } else {
            tokio::net::TcpSocket::new_v6()?
        };
        if redirect.is_some() {
            socket.set_recv_buffer_size(REDIRECT_BUFFER as u32)?;
            socket.set_send_buffer_size(REDIRECT_BUFFER as u32)?;
        }
        socket.connect(target).await
    };
    let mut upstream = match connect.await {
        Ok(stream) => stream,
        Err(error) => {
            socks::reply_failure(&mut client).await?;
            return Err(error);
        }
    };
    upstream.set_nodelay(true)?;
    socks::reply_success(&mut client, "0.0.0.0:0".parse().unwrap()).await?;
    #[cfg(target_os = "linux")]
    if splice {
        let (cr, cw) = client.split();
        let (ur, uw) = upstream.split();
        tokio::try_join!(
            kernel::pump(cr.as_ref(), uw.as_ref()),
            kernel::pump(ur.as_ref(), cw.as_ref())
        )?;
        return Ok(());
    }
    let _ = splice;
    match corrupt_at {
        None => {
            tokio::io::copy_bidirectional_with_sizes(&mut client, &mut upstream, BUFFER, BUFFER)
                .await?;
        }
        Some(offset) => {
            let (mut cr, mut cw) = client.split();
            let (mut ur, mut uw) = upstream.split();
            tokio::try_join!(
                corrupting_copy(&mut cr, &mut uw, offset),
                corrupting_copy(&mut ur, &mut cw, offset)
            )?;
        }
    }
    Ok(())
}

/// The ruler sends one fixed destination per association.
async fn relay_udp(
    mut control: TcpStream,
    client_port: u16,
    redirect: Option<IpAddr>,
) -> std::io::Result<()> {
    let client_ip = control.peer_addr()?.ip();
    let local_ip = control.local_addr()?.ip();
    let relay = UdpSocket::bind((local_ip, 0)).await?;
    socks::reply_success(&mut control, relay.local_addr()?).await?;
    let mut packet = vec![0; BUFFER];
    let (client, dest, count) = loop {
        let (count, source) = tokio::select! {
            received = relay.recv_from(&mut packet) => received?,
            closed = control.read_u8() => return closed.map(|_| ()),
        };
        if source.ip() == client_ip
            && (client_port == 0 || source.port() == client_port)
            && let Ok((dest, _)) = socks::udp_payload(&packet[..count])
        {
            break (source, dest, count);
        }
    };
    let actual = SocketAddr::new(redirect.unwrap_or(dest.ip()), dest.port());
    let wildcard = if actual.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let upstream = UdpSocket::bind(wildcard).await?;
    upstream.connect(actual).await?;
    relay.connect(client).await?;
    upstream
        .send(socks::udp_payload(&packet[..count])?.1)
        .await?;
    let header = socks::udp_header(dest);
    let mut reply = vec![0; BUFFER];
    reply[..header.len()].copy_from_slice(&header);
    loop {
        tokio::select! {
            received = relay.recv(&mut packet) => {
                let count = received?;
                if let Ok((addr, payload)) = socks::udp_payload(&packet[..count])
                    && addr == dest
                {
                    upstream.send(payload).await?;
                }
            }
            received = upstream.recv(&mut reply[header.len()..]) => {
                relay.send(&reply[..header.len() + received?]).await?;
            }
            closed = control.read_u8() => return closed.map(|_| ()),
        }
    }
}

async fn corrupting_copy(
    from: &mut (impl AsyncReadExt + Unpin),
    to: &mut (impl AsyncWriteExt + Unpin),
    offset: u64,
) -> std::io::Result<()> {
    let mut buffer = vec![0; BUFFER];
    let mut position = 0u64;
    loop {
        let count = from.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        if (position..position + count as u64).contains(&offset) {
            buffer[(offset - position) as usize] ^= 0x01;
        }
        position += count as u64;
        to.write_all(&buffer[..count]).await?;
    }
    to.shutdown().await
}

/// Socket → pipe → socket with `splice(2)`.
#[cfg(target_os = "linux")]
mod kernel {
    use rustix::pipe::{PipeFlags, SpliceFlags, fcntl_setpipe_size, pipe_with, splice};
    use std::{io, os::fd::AsFd};
    use tokio::{io::Interest, net::TcpStream};

    /// Pipe capacity per direction.
    pub const PIPE: usize = 256 * 1024;

    /// Moves `from` to `to` until EOF, then half-closes `to`.
    pub async fn pump(from: &TcpStream, to: &TcpStream) -> io::Result<()> {
        let (pr, pw) = pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC)?;
        let _ = fcntl_setpipe_size(&pw, PIPE);
        let flags = SpliceFlags::MOVE | SpliceFlags::NONBLOCK;
        loop {
            let n = from
                .async_io(Interest::READABLE, || {
                    Ok(splice(from.as_fd(), None, &pw, None, PIPE, flags)?)
                })
                .await?;
            if n == 0 {
                rustix::net::shutdown(to, rustix::net::Shutdown::Write)?;
                return Ok(());
            }
            let mut left = n;
            while left > 0 {
                left -= to
                    .async_io(Interest::WRITABLE, || {
                        Ok(splice(&pr, None, to.as_fd(), None, left, flags)?)
                    })
                    .await?;
            }
        }
    }
}
