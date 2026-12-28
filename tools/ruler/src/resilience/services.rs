//! In-process servers of a trial, each on a thread inside its namespace:
//! the site (HTTP target), the router's DNS servers and the captive portal.

use super::netns::{self, addr};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::watch,
};

/// Body of the site's normal response; the probe checks for it.
pub const SITE_TOKEN: &str = "rivulet-ruler-site";
/// Name of the site.
pub const SITE_NAME: &str = "site.test";
/// Name of the node.
pub const NODE_NAME: &str = "node.test";

/// Servers running on a thread in one namespace; stopped when dropped.
#[derive(Debug)]
pub struct Services {
    stop: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Services {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the router's DNS servers answer.
#[derive(Debug, Default)]
pub struct DnsMode {
    /// Every name of the client points to the portal.
    pub captive: AtomicBool,
}

fn spawn<F, Fut>(ns: &str, serve: F) -> Result<Services, String>
where
    F: FnOnce(watch::Receiver<bool>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = io::Result<()>>,
{
    let (stop, stopped) = watch::channel(false);
    let (ready_tx, ready) = std::sync::mpsc::channel::<Result<(), String>>();
    let ns = ns.to_owned();
    let thread = std::thread::spawn(move || {
        if let Err(e) = netns::enter(&ns) {
            let _ = ready_tx.send(Err(e));
            return;
        }
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("runtime: {e}")));
                return;
            }
        };
        runtime.block_on(async move {
            let mut until = stopped.clone();
            let serving = serve(stopped);
            let _ = ready_tx.send(Ok(()));
            tokio::select! {
                result = serving => {
                    if let Err(e) = result {
                        eprintln!("rivulet-ruler: service in {ns} failed: {e}");
                    }
                }
                _ = until.wait_for(|s| *s) => {}
            }
        });
    });
    ready
        .recv()
        .map_err(|_| "service thread ended".to_owned())??;
    Ok(Services {
        stop,
        thread: Some(thread),
    })
}

async fn read_head(stream: &mut TcpStream) -> io::Result<Option<String>> {
    let mut head = Vec::new();
    let mut byte = [0u8; 512];
    loop {
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            let text = String::from_utf8_lossy(&head[..i]).into_owned();
            return Ok(Some(text));
        }
        if head.len() > 16 * 1024 {
            return Ok(None);
        }
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            return Ok(None);
        }
        head.extend_from_slice(&byte[..n]);
    }
}

async fn site_connection(mut stream: TcpStream) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    while let Some(head) = read_head(&mut stream).await? {
        let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
        let close = head
            .lines()
            .any(|l| l.to_ascii_lowercase().replace(' ', "") == "connection:close");
        let connection = if close { "close" } else { "keep-alive" };
        if let Some(n) = path
            .strip_prefix("/bytes/")
            .and_then(|n| n.parse::<u64>().ok())
        {
            let n = n.min(1 << 30);
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nConnection: {connection}\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await?;
            let chunk = vec![b'x'; 64 * 1024];
            let mut left = n;
            while left > 0 {
                let take = left.min(chunk.len() as u64) as usize;
                stream.write_all(&chunk[..take]).await?;
                left -= take as u64;
            }
        } else {
            let body = format!("{SITE_TOKEN}\n");
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await?;
        }
        if close {
            break;
        }
    }
    Ok(())
}

/// The site: HTTP/1.1 on port 80 of the site namespace.
pub fn site(ns: &str) -> Result<Services, String> {
    spawn(ns, |_| async {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 80)).await?;
        loop {
            let (stream, _) = listener.accept().await?;
            tokio::spawn(site_connection(stream));
        }
    })
}

/// A DNS answer for `query`: `ip` with `ttl` for A queries of known names
/// (or every name, when captive), an empty answer for AAAA, NXDOMAIN else.
fn answer(query: &[u8], captive: Option<u32>, ttl: u32) -> Option<Vec<u8>> {
    if query.len() < 12 {
        return None;
    }
    let mut i = 12;
    let mut labels = Vec::new();
    while i < query.len() && query[i] != 0 {
        let len = usize::from(query[i]);
        labels.push(String::from_utf8_lossy(query.get(i + 1..i + 1 + len)?).to_ascii_lowercase());
        i += 1 + len;
    }
    let end = i + 5;
    if end > query.len() {
        return None;
    }
    let qtype = u16::from_be_bytes([query[i + 1], query[i + 2]]);
    let name = labels.join(".");
    let known = match name.as_str() {
        NODE_NAME => Some(addr::NODE),
        SITE_NAME => Some(addr::SITE),
        "portal.test" => Some(addr::PORTAL),
        _ => None,
    };
    let (ip, ttl) = match captive {
        Some(portal_ttl) => (Some(addr::PORTAL), portal_ttl),
        None => (known, ttl),
    };
    let mut out = query[..end].to_vec();
    out[2] = 0x81 | (query[2] & 0x01);
    out[3] = 0x80;
    out[6..12].copy_from_slice(&[0, 0, 0, 0, 0, 0]);
    match (ip, qtype) {
        (Some(ip), 1) => {
            out[7] = 1;
            let ip: Ipv4Addr = ip.parse().expect("address");
            out.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1]);
            out.extend_from_slice(&ttl.to_be_bytes());
            out.extend_from_slice(&[0, 4]);
            out.extend_from_slice(&ip.octets());
        }
        (Some(_), _) => {}
        (None, _) => out[3] = 0x83,
    }
    Some(out)
}

/// The router's DNS servers (UDP on both addresses) and the portal (TCP 80
/// answers `302`, TCP 443 closes after the first bytes).
pub fn router(ns: &str, mode: Arc<DnsMode>, ttl: u32, portal_ttl: u32) -> Result<Services, String> {
    spawn(ns, move |_| async move {
        let mut tasks = tokio::task::JoinSet::new();
        for server in [addr::DNS_A, addr::DNS_B] {
            let socket =
                UdpSocket::bind(SocketAddr::new(server.parse().expect("address"), 53)).await?;
            let mode = mode.clone();
            tasks.spawn(async move {
                let mut buf = [0u8; 1500];
                loop {
                    let Ok((n, peer)) = socket.recv_from(&mut buf).await else {
                        return;
                    };
                    let from_client = matches!(peer.ip(), std::net::IpAddr::V4(v) if v.octets()[..2] == [10, 250]);
                    let captive =
                        (from_client && mode.captive.load(Ordering::SeqCst)).then_some(portal_ttl);
                    if let Some(reply) = answer(&buf[..n], captive, ttl) {
                        let _ = socket.send_to(&reply, peer).await;
                    }
                }
            });
        }
        let portal: Ipv4Addr = addr::PORTAL.parse().expect("address");
        let web = TcpListener::bind((portal, 80)).await?;
        tasks.spawn(async move {
            while let Ok((mut stream, _)) = web.accept().await {
                tokio::spawn(async move {
                    if read_head(&mut stream).await.ok().flatten().is_some() {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 302 Found\r\nLocation: http://portal.test/login\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    }
                });
            }
        });
        let tls = TcpListener::bind((portal, 443)).await?;
        tasks.spawn(async move {
            while let Ok((mut stream, _)) = tls.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ = stream.read(&mut buf).await;
                });
            }
        });
        while tasks.join_next().await.is_some() {}
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(name: &str, qtype: u16) -> Vec<u8> {
        let mut q = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&[0, 1]);
        q
    }

    #[test]
    fn dns_answers() {
        let a = answer(&query("node.test", 1), None, 10).unwrap();
        assert_eq!(&a[..2], &[0x12, 0x34]);
        assert_eq!(a[7], 1);
        assert_eq!(&a[a.len() - 4..], &[10, 251, 0, 2]);
        assert_eq!(&a[a.len() - 10..a.len() - 6], &10u32.to_be_bytes());
        let empty = answer(&query("site.test", 28), None, 10).unwrap();
        assert_eq!((empty[3] & 0x0f, empty[7]), (0, 0));
        let missing = answer(&query("example.com", 1), None, 10).unwrap();
        assert_eq!(missing[3] & 0x0f, 3);
        let captive = answer(&query("example.com", 1), Some(5), 10).unwrap();
        assert_eq!(&captive[captive.len() - 4..], &[10, 253, 0, 80]);
        assert_eq!(
            &captive[captive.len() - 10..captive.len() - 6],
            &5u32.to_be_bytes()
        );
        assert!(answer(&[0; 5], None, 10).is_none());
    }
}
