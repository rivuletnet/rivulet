//! SOCKS5 CONNECT and UDP ASSOCIATE for the driver and minimal forwarder.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

fn protocol(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// Sends a no-authentication CONNECT for `target` and waits for success.
///
/// Greeting and request are sent one after the other, waiting for each reply,
/// as common SOCKS5 clients do.
pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    target: SocketAddr,
) -> io::Result<()> {
    request(stream, 1, &numeric_address(target)).await?;
    Ok(())
}

/// Keeps the control stream open for the lifetime of the UDP association.
pub async fn associate(stream: &mut TcpStream, local: SocketAddr) -> io::Result<SocketAddr> {
    let relay = request(stream, 3, &numeric_address(local))
        .await?
        .ok_or_else(|| protocol("UDP relay must have a numeric address"))?;
    let ip = if relay.ip().is_unspecified() {
        stream.peer_addr()?.ip()
    } else {
        relay.ip()
    };
    Ok(SocketAddr::new(ip, relay.port()))
}

fn numeric_address(addr: SocketAddr) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(19);
    match addr.ip() {
        IpAddr::V4(ip) => {
            encoded.push(1);
            encoded.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            encoded.push(4);
            encoded.extend_from_slice(&ip.octets());
        }
    }
    encoded.extend_from_slice(&addr.port().to_be_bytes());
    encoded
}

pub fn udp_header(addr: SocketAddr) -> Vec<u8> {
    let mut header = vec![0, 0, 0];
    header.extend_from_slice(&numeric_address(addr));
    header
}

pub fn udp_payload(packet: &[u8]) -> io::Result<(SocketAddr, &[u8])> {
    if !packet.starts_with(&[0, 0, 0]) {
        return Err(protocol("invalid or fragmented SOCKS5 UDP packet"));
    }
    let (ip, rest) = match packet[3..] {
        [1, a, b, c, d, ref rest @ ..] => (Ipv4Addr::new(a, b, c, d).into(), rest),
        [4, ref octets @ ..] if octets.len() >= 16 => {
            let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&octets[..16]).expect("IPv6 length"));
            (ip.into(), &octets[16..])
        }
        _ => return Err(protocol("invalid SOCKS5 UDP address")),
    };
    let [a, b, payload @ ..] = rest else {
        return Err(protocol("missing SOCKS5 UDP port"));
    };
    Ok((SocketAddr::new(ip, u16::from_be_bytes([*a, *b])), payload))
}

/// Like [`connect`] with a domain name, resolved by the SOCKS5 server.
pub async fn connect_host<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    host: &str,
    port: u16,
) -> io::Result<()> {
    let len = u8::try_from(host.len()).map_err(|_| protocol("host name too long"))?;
    let mut address = Vec::with_capacity(host.len() + 4);
    address.push(3);
    address.push(len);
    address.extend_from_slice(host.as_bytes());
    address.extend_from_slice(&port.to_be_bytes());
    request(stream, 1, &address).await?;
    Ok(())
}

/// Greeting, then a request for the encoded address (type, address, port).
async fn request<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    command: u8,
    address: &[u8],
) -> io::Result<Option<SocketAddr>> {
    stream.write_all(&[5, 1, 0]).await?;
    let mut choice = [0; 2];
    stream.read_exact(&mut choice).await?;
    if choice != [5, 0] {
        return Err(protocol("SOCKS5 server refused no-authentication"));
    }
    let mut request = vec![5, command, 0];
    request.extend_from_slice(address);
    stream.write_all(&request).await?;
    let mut reply = [0; 4];
    stream.read_exact(&mut reply).await?;
    if reply[0] != 5 {
        return Err(protocol("bad SOCKS5 reply version"));
    }
    if reply[1] != 0 {
        return Err(protocol(&format!(
            "SOCKS5 command {command} failed with code {}",
            reply[1]
        )));
    }
    read_address(stream, reply[3]).await
}

async fn read_address(
    stream: &mut (impl AsyncRead + Unpin),
    kind: u8,
) -> io::Result<Option<SocketAddr>> {
    let ip = match kind {
        1 => {
            let mut octets = [0; 4];
            stream.read_exact(&mut octets).await?;
            Ipv4Addr::from(octets).into()
        }
        4 => {
            let mut octets = [0; 16];
            stream.read_exact(&mut octets).await?;
            Ipv6Addr::from(octets).into()
        }
        3 => {
            let len = usize::from(stream.read_u8().await?);
            stream.read_exact(&mut [0; 255][..len]).await?;
            stream.read_u16().await?;
            return Ok(None);
        }
        _ => return Err(protocol("bad SOCKS5 address type")),
    };
    Ok(Some(SocketAddr::new(ip, stream.read_u16().await?)))
}

/// Reads a greeting and a CONNECT or UDP ASSOCIATE with a numeric address.
pub async fn accept(stream: &mut TcpStream) -> io::Result<(u8, SocketAddr)> {
    let mut head = [0; 2];
    stream.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(protocol("not SOCKS5"));
    }
    let mut methods = vec![0; usize::from(head[1])];
    stream.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        stream.write_all(&[5, 0xff]).await?;
        return Err(protocol("client offers no acceptable method"));
    }
    stream.write_all(&[5, 0]).await?;
    let mut request = [0; 4];
    stream.read_exact(&mut request).await?;
    if request[0] != 5 || !matches!(request[1], 1 | 3) || request[2] != 0 {
        stream.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Err(protocol("only CONNECT and UDP ASSOCIATE are supported"));
    }
    let Some(addr) = read_address(stream, request[3]).await? else {
        stream.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Err(protocol("only numeric addresses are supported"));
    };
    Ok((request[1], addr))
}

/// Sends a success reply with the bound address.
pub async fn reply_success(stream: &mut TcpStream, addr: SocketAddr) -> io::Result<()> {
    let mut reply = vec![5, 0, 0];
    reply.extend_from_slice(&numeric_address(addr));
    stream.write_all(&reply).await
}

/// Sends a "general failure" reply.
pub async fn reply_failure(stream: &mut TcpStream) -> io::Result<()> {
    stream.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]).await
}
