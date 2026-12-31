//! The fixed far end: echo, upload sink and download source, all verifying.

use crate::{
    pattern::{PERIOD, Pattern},
    wire::{HEADER_LEN, Header, Op, READY, SMALL, START, STATUS_MISMATCH, STATUS_OK},
};
use rivulet_tls::{ChromeProfile, ClientConfig, ServerConfig};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    task::JoinHandle,
};

/// Bytes per read or write on the target side.
const BUFFER: usize = 64 * 1024;

/// A running target listening on several loopback ports.
///
/// Spreading connections over a few ports keeps closed connections in
/// `TIME_WAIT` from exhausting the client's ephemeral ports towards one address.
pub struct Target {
    addrs: Vec<SocketAddr>,
    tasks: Vec<JoinHandle<()>>,
    pub tls: Option<Arc<ClientConfig>>,
    pub udp_rate_runtime: Option<tokio::runtime::Handle>,
    pub udp_bind: Option<crate::udp::Bind>,
}

impl Target {
    /// Binds loopback listeners, optionally serving the payload over TLS 1.3.
    pub fn start(ports: usize, tls: bool) -> Result<Self, String> {
        Self::start_on(ports, tls, Ipv4Addr::LOCALHOST)
    }

    pub fn start_on(ports: usize, tls: bool, ip: Ipv4Addr) -> Result<Self, String> {
        let mut config = None;
        let mut client = None;
        if tls {
            let certs = tempfile::Builder::new()
                .prefix(&crate::guard::temp_prefix())
                .tempdir()
                .map_err(|e| format!("payload certificate directory: {e}"))?;
            let ca = crate::server::test_certificate(certs.path())?;
            let read = |file| {
                std::fs::read(certs.path().join(file)).map_err(|e| format!("read {file}: {e}"))
            };
            let leaf = read("leaf.pem")?;
            let key = read("leaf.key")?;
            config = Some(
                ServerConfig::builder(&leaf, &key)
                    .build()
                    .map_err(|e| format!("payload TLS server: {e}"))?,
            );
            client = Some(Arc::new(
                ClientConfig::builder(ChromeProfile::v154())
                    .add_ca_pem(ca.as_bytes())
                    .and_then(|b| b.build())
                    .map_err(|e| format!("payload TLS client: {e}"))?,
            ));
        }
        let mut target = Self::listen(
            ports,
            ip.into(),
            tokio::net::TcpSocket::new_v4,
            config,
            None,
        )
        .map_err(|e| format!("target: {e}"))?;
        target.tls = client;
        Ok(target)
    }

    /// Binds `ports` listeners on `ip` with sockets from `socket` (the TUN
    /// suite makes them in its server namespace) and starts serving.
    pub fn start_at(
        ports: usize,
        ip: std::net::IpAddr,
        socket: impl Fn() -> io::Result<tokio::net::TcpSocket>,
    ) -> io::Result<Self> {
        Self::listen(ports, ip, socket, None, None)
    }

    #[cfg(target_os = "linux")]
    pub fn tsubasa(ports: usize, streams: bool) -> Result<Self, String> {
        Self::listen(
            ports,
            crate::tsubasa::TARGET.into(),
            tokio::net::TcpSocket::new_v4,
            None,
            Some(streams),
        )
        .map_err(|e| format!("Tsubasa target: {e}"))
    }

    fn listen(
        ports: usize,
        ip: std::net::IpAddr,
        socket: impl Fn() -> io::Result<tokio::net::TcpSocket>,
        tls: Option<ServerConfig>,
        tsubasa_streams: Option<bool>,
    ) -> io::Result<Self> {
        let mut addrs = Vec::with_capacity(ports);
        let mut tasks = Vec::with_capacity(ports);
        for _ in 0..ports {
            let socket = socket()?;
            socket.set_reuseaddr(true)?;
            socket.bind(SocketAddr::new(ip, 0))?;
            let listener = socket.listen(1024)?;
            addrs.push(listener.local_addr()?);
            let tls = tls.clone();
            tasks.push(tokio::spawn(async move {
                loop {
                    let Ok((stream, peer)) = listener.accept().await else {
                        continue;
                    };
                    if let Some(streams) = tsubasa_streams
                        && !crate::tsubasa::valid_peer(peer.ip(), streams)
                    {
                        eprintln!("wrong Tsubasa target peer: {peer}");
                        continue;
                    }
                    let tls = tls.clone();
                    tokio::spawn(async move {
                        if stream.set_nodelay(true).is_err() {
                            return;
                        }
                        if let Some(tls) = tls {
                            if let Ok(stream) = tls.accept(stream).await
                                && stream.protocol_version() == "TLSv1.3"
                            {
                                let _ = serve(stream).await;
                            }
                        } else {
                            let _ = serve(stream).await;
                        }
                    });
                }
            }));
        }
        Ok(Self {
            addrs,
            tasks,
            tls: None,
            udp_rate_runtime: None,
            udp_bind: None,
        })
    }

    pub fn udp_socket(&self) -> Result<tokio::net::UdpSocket, crate::driver::Failure> {
        let addr = SocketAddr::new(self.addr(0).ip(), 0);
        let socket = match &self.udp_bind {
            Some(bind) => bind(addr),
            None => std::net::UdpSocket::bind(addr),
        };
        socket
            .and_then(crate::udp::socket)
            .map_err(|e| crate::driver::fail("bind UDP target", e))
    }

    /// The address for the `index`-th connection, rotating over the ports.
    pub fn addr(&self, index: usize) -> SocketAddr {
        self.addrs[index % self.addrs.len()]
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn serve(mut stream: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
    let mut raw = [0; HEADER_LEN];
    stream.read_exact(&mut raw).await?;
    // An unparsable header closes the connection; the driver then fails the sample.
    let Ok(header) = Header::decode(&raw) else {
        return Ok(());
    };
    stream.write_all(&[READY]).await?;
    if header.op == Op::BurstDownload && stream.read_u8().await? != START {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid burst start byte",
        ));
    }
    let mut buffer = vec![0; BUFFER];
    match header.op {
        Op::EchoOnce => {
            let message = &mut buffer[..SMALL];
            stream.read_exact(message).await?;
            stream.write_all(message).await?;
        }
        Op::Echo => loop {
            let count = stream.read(&mut buffer).await?;
            if count == 0 {
                break;
            }
            stream.write_all(&buffer[..count]).await?;
        },
        Op::Upload => {
            let pattern = Pattern::new(header.seed);
            let mut received = 0u64;
            let mut status = STATUS_OK;
            while received < header.length {
                let limit = (header.length - received).min(BUFFER as u64) as usize;
                let count = stream.read(&mut buffer[..limit]).await?;
                if count == 0 {
                    break;
                }
                if !pattern.matches(received, &buffer[..count]) {
                    status = STATUS_MISMATCH;
                    break;
                }
                received += count as u64;
            }
            let mut reply = [0; 9];
            reply[0] = status;
            reply[1..].copy_from_slice(&received.to_le_bytes());
            stream.write_all(&reply).await?;
            if status != STATUS_OK {
                return Ok(());
            }
        }
        Op::Download | Op::BurstDownload => {
            let pattern = Pattern::new(header.seed);
            let mut sent = 0u64;
            while sent < header.length {
                let chunk = pattern.chunk(sent, (header.length - sent).min(PERIOD as u64) as usize);
                stream.write_all(chunk).await?;
                sent += chunk.len() as u64;
            }
        }
    }
    stream.shutdown().await?;
    // Drain until the driver closes its side too.
    while stream.read(&mut buffer).await? != 0 {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn burst_download_waits_for_the_start_byte() {
        let (mut driver, target) = tokio::io::duplex(4096);
        let server = tokio::spawn(serve(target));
        let header = Header {
            op: Op::BurstDownload,
            seed: 42,
            length: 1024,
        };
        driver.write_all(&header.encode()).await.unwrap();
        assert_eq!(driver.read_u8().await.unwrap(), READY);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), driver.read_u8())
                .await
                .is_err()
        );
        driver.write_u8(START).await.unwrap();
        driver.shutdown().await.unwrap();
        let mut payload = Vec::new();
        driver.read_to_end(&mut payload).await.unwrap();
        assert_eq!(payload.len() as u64, header.length);
        assert!(Pattern::new(header.seed).matches(0, &payload));
        server.await.unwrap().unwrap();
    }
}
