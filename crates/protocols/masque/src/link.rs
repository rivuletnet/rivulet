//! One CONNECT-IP request is one virtual IP link. Keep both directions
//! independently runnable while either peer applies backpressure.
use crate::{
    capsule::{Capsule, REQUEST, Reader, Routes},
    settings::{MIN_MTU, Settings},
};
use http::{
    Response,
    header::{CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING},
};
use quinn_proto::{VarInt, coding::Codec};
use rivulet_core::{
    buf::{Buf, BufPool},
    error::{FlowError, FlowErrorKind},
    packet::{Offload, Packet},
    stream::SendStream,
};
use rivulet_netstack::channel::{ChannelPort, FeedError};
use rivulet_transport::{
    framer::Framer,
    tunnel::{Datagrams, Session},
};
use std::{
    future::{pending, poll_fn},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    pin::Pin,
    sync::Arc,
};
use tokio::sync::{mpsc, watch};

pub(crate) struct Link {
    pub(crate) locals: Arc<[IpAddr]>,
    pub(crate) routes: watch::Sender<Routes>,
    pub(crate) mtu: usize,
    reader: Reader,
    writer: Writer,
    h3: Option<Datagrams>,
}

fn check(response: &Response<()>) -> Result<(), FlowError> {
    let status = response.status();
    if !status.is_success() {
        let kind = match status.as_u16() {
            401 | 403 | 407 => FlowErrorKind::Auth,
            _ => FlowErrorKind::Protocol,
        };
        return Err(FlowError::new(
            kind,
            format!("CONNECT-IP returned {status}"),
        ));
    }
    let headers = response.headers();
    let mut capsule = headers.get_all("capsule-protocol").iter();
    let enabled = capsule
        .next()
        .and_then(|h| h.to_str().ok())
        .is_some_and(|v| v.split(';').next().is_some_and(|v| v.trim() == "?1"));
    if !enabled
        || capsule.next().is_some()
        || matches!(status.as_u16(), 204..=206)
        || [CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING]
            .into_iter()
            .any(|k| headers.contains_key(k))
    {
        return Err(FlowError::new(
            FlowErrorKind::Protocol,
            "invalid CONNECT-IP capsule response",
        ));
    }
    Ok(())
}

impl Link {
    pub(crate) async fn open(
        session: &Session,
        settings: &Settings,
        pool: BufPool,
    ) -> Result<Self, FlowError> {
        let (response, stream, h3) = session
            .connect_ip(&settings.authority, &settings.path, &settings.headers)
            .await?;
        check(&response)?;
        let mtu = match &h3 {
            // One more byte than the IP packet for context ID zero.
            Some(d) => settings
                .mtu
                .min(d.max_size().unwrap_or_default().saturating_sub(1)),
            None => settings.mtu,
        };
        if mtu < MIN_MTU {
            return Err(FlowError::new(
                FlowErrorKind::Unsupported,
                "CONNECT-IP needs HTTP datagrams carrying at least 1280 IP bytes",
            ));
        }
        let mut reader = Reader::new(Framer::new(stream.recv, pool.clone()));
        let mut writer = Writer {
            stream: stream.send,
            pool,
        };
        writer
            .control(REQUEST)
            .await
            .map_err(|e| FlowError::new(FlowErrorKind::Io, e))?;
        let mut routes = Routes::default();
        let locals = loop {
            match reader
                .next()
                .await
                .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))?
            {
                Capsule::Assigned(addrs) if addrs.is_empty() => {
                    return Err(FlowError::new(
                        FlowErrorKind::Refused,
                        "CONNECT-IP assigned no usable addresses",
                    ));
                }
                Capsule::Assigned(addrs) => break addrs.into(),
                Capsule::Routes(update) => routes = update,
                Capsule::Reply(bytes) => writer
                    .control(&bytes)
                    .await
                    .map_err(|e| FlowError::new(FlowErrorKind::Io, e))?,
                Capsule::Packet(_) => {} // No locally originated flows yet.
            }
        };
        Ok(Self {
            locals,
            routes: watch::channel(routes).0,
            mtu,
            reader,
            writer,
            h3,
        })
    }

    pub(crate) async fn run(self, port: ChannelPort) {
        let (replies, rx) = mpsc::channel(2);
        let pool = self.writer.pool.clone();
        let h3 = self.h3.as_ref();
        let routes = self.routes.subscribe();
        tokio::select! {
            _ = receive(&port, &pool, &self.locals, self.reader, h3, self.routes, replies) => {}
            _ = self.writer.transmit(&port, h3, routes, rx, self.mtu) => {}
        }
    }
}

// Only accept packets to an assigned address. The stack validates IP and
// transport lengths, fragments and checksums before dispatching them.
fn destination(ip: &[u8]) -> Option<IpAddr> {
    match ip.first()? >> 4 {
        4 => Some(Ipv4Addr::from(*ip.get(16..)?.first_chunk::<4>()?).into()),
        6 => Some(Ipv6Addr::from(*ip.get(24..)?.first_chunk::<16>()?).into()),
        _ => None,
    }
}

fn for_stack(mut data: Buf, locals: &[IpAddr]) -> Option<Packet> {
    let mut bytes = data.as_slice();
    let context = VarInt::decode(&mut bytes).ok()?;
    if context.into_inner() != 0 {
        return None;
    }
    let dst = destination(bytes)?;
    // A context-zero datagram holds exactly one IP packet. The stack can
    // accept link padding on other devices, but there is none on this link.
    let size = if dst.is_ipv4() {
        usize::from(u16::from_be_bytes([bytes[2], bytes[3]]))
    } else {
        40 + usize::from(u16::from_be_bytes([bytes[4], bytes[5]]))
    };
    if size != bytes.len() || !locals.contains(&dst) {
        return None;
    }
    data.advance(data.as_slice().len() - bytes.len());
    Some(Packet::new(data, Offload::none()))
}

async fn receive(
    port: &ChannelPort,
    pool: &BufPool,
    locals: &[IpAddr],
    mut reader: Reader,
    h3: Option<&Datagrams>,
    routes: watch::Sender<Routes>,
    replies: mpsc::Sender<Vec<u8>>,
) -> io::Result<()> {
    loop {
        let data = tokio::select! {
            frame = reader.next() => match frame? {
                Capsule::Packet(data) => data,
                // Replacing an address invalidates all flows bound to it.
                // Retire this link and negotiate a fresh one on the next dial.
                Capsule::Assigned(next) if next != locals => return Ok(()),
                Capsule::Assigned(_) => continue,
                Capsule::Routes(update) => {
                    routes.send_replace(update);
                    continue;
                }
                Capsule::Reply(bytes) => {
                    replies.send(bytes).await.map_err(|_| io::ErrorKind::BrokenPipe)?;
                    continue;
                }
            },
            result = async { match h3 { Some(d) => d.receive().await, None => pending().await } } => {
                let bytes = result.map_err(io::Error::other)?;
                let mut data = pool.allocate(0, bytes.len(), 0);
                data.append(&bytes);
                data
            }
        };
        let Some(mut packet) = for_stack(data, locals) else {
            continue;
        };
        loop {
            match port.try_send(packet) {
                Ok(()) => break,
                Err(FeedError::Closed(_)) => return Ok(()),
                Err(FeedError::Full(p)) => {
                    packet = p;
                    poll_fn(|cx| port.poll_send_ready(cx)).await;
                }
            }
        }
    }
}

// The local stack emits fixed IPv4/IPv6 headers, plus a fragment header
// for oversized IPv6 datagrams. Check the encapsulated protocol in that case.
fn permitted(packet: &Packet, routes: &Routes) -> bool {
    let ip = packet.buf.as_slice();
    let Some(dst) = destination(ip) else {
        return false;
    };
    let proto = if dst.is_ipv4() {
        ip[9]
    } else if ip[6] == 44 {
        let Some(&next) = ip.get(40) else {
            return false;
        };
        next
    } else {
        ip[6]
    };
    routes.allows(dst, proto)
}

struct Writer {
    stream: Pin<Box<dyn SendStream>>,
    pool: BufPool,
}

impl Writer {
    async fn write(&mut self, buf: Buf) -> io::Result<()> {
        poll_fn(|cx| self.stream.as_mut().poll_ready(cx)).await?;
        self.stream.as_mut().start_send(buf)?;
        poll_fn(|cx| self.stream.as_mut().poll_flush(cx)).await
    }

    async fn control(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut buf =
            self.pool
                .allocate(self.stream.headroom(), bytes.len(), self.stream.tailroom());
        buf.append(bytes);
        self.write(buf).await
    }

    async fn transmit(
        mut self,
        port: &ChannelPort,
        h3: Option<&Datagrams>,
        mut routes: watch::Receiver<Routes>,
        mut replies: mpsc::Receiver<Vec<u8>>,
        mtu: usize,
    ) -> io::Result<()> {
        let batch = ((64 << 10) / mtu).clamp(1, 32);
        let mut packets = Vec::with_capacity(batch);
        loop {
            tokio::select! {
                reply = replies.recv() => {
                    let Some(bytes) = reply else { return Ok(()) };
                    self.control(&bytes).await?;
                    continue;
                }
                n = poll_fn(|cx| port.poll_recv(cx, &mut packets, batch)) => {
                    if n == 0 { return Ok(()) }
                }
            }
            let current = routes.borrow_and_update().clone();
            packets.retain(|p| permitted(p, &current));
            if let Some(h3) = h3 {
                for packet in packets.drain(..) {
                    h3.send_packet(&[0], &packet)
                        .await
                        .map_err(io::Error::other)?;
                }
            } else if !packets.is_empty() {
                // Coalesce adjacent DATAGRAM capsules into one HTTP/2 write.
                let size = packets.iter().map(|p| p.len() + 6).sum();
                let mut buf = self.pool.allocate(0, size, 0);
                for packet in packets.drain(..) {
                    let len = VarInt::from_u32(packet.len() as u32 + 1);
                    let mut header = [0; 6]; // Type 0, length (1/2/4 bytes), context 0.
                    let mut rest = &mut header[..];
                    VarInt::from(0u8).encode(&mut rest);
                    len.encode(&mut rest);
                    VarInt::from(0u8).encode(&mut rest);
                    let spare = rest.len();
                    buf.append(&header[..header.len() - spare]);
                    for part in packet.parts() {
                        buf.append(part);
                    }
                }
                self.write(buf).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_and_non_capsule_responses_fail_before_any_address_exchange() {
        let status = |code| Response::builder().status(code).body(()).unwrap();
        assert_eq!(check(&status(401)).unwrap_err().kind, FlowErrorKind::Auth);
        assert!(check(&status(200)).is_err());
        let mut ok = status(200);
        ok.headers_mut()
            .insert("capsule-protocol", "?1".parse().unwrap());
        assert!(check(&ok).is_ok());
        ok.headers_mut()
            .insert(CONTENT_LENGTH, "12".parse().unwrap());
        assert!(check(&ok).is_err());
    }

    #[tokio::test]
    async fn tunnels_echo_and_stops_on_address_withdrawal() {
        use rivulet_core::{addr::Target, compat, datagram::Datagram};
        use rivulet_netstack::{
            channel::{self, ChannelConfig},
            checksum,
            stack::{Offer, Stack, StackConfig},
            wire::{IpPacket, icmpv4},
        };
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            time::{Duration, timeout},
        };
        timeout(Duration::from_secs(3), async {
            let pool = BufPool::new(1 << 16);
            let (client, mut peer) = tokio::io::duplex(256);
            let stream = compat::from_tokio(client, pool.clone());
            let locals = [IpAddr::from([192, 0, 2, 7])];
            let link = Link {
                locals: Arc::from(locals),
                routes: watch::channel(Routes::default()).0,
                mtu: MIN_MTU,
                reader: Reader::new(Framer::new(stream.recv, pool.clone())),
                writer: Writer {
                    stream: stream.send,
                    pool: pool.clone(),
                },
                h3: None,
            };
            let (queue, port) = channel::pair(ChannelConfig::default().with_mtu(MIN_MTU)).unwrap();
            let stack = Stack::spawn(queue, drop::<Offer>, StackConfig::default()).unwrap();
            let mut echo = stack.handle().bind_echo(&locals).await.unwrap();
            let driver = tokio::spawn(link.run(port));
            let target = Target::Socket("192.0.2.10:0".parse().unwrap());
            let mut payload = pool.allocate(0, 6, 0);
            payload.append(b"\x00\x07ping");
            poll_fn(|cx| echo.send.as_mut().poll_ready(cx))
                .await
                .unwrap();
            echo.send
                .as_mut()
                .start_send(Datagram {
                    peer: target.clone(),
                    payload,
                })
                .unwrap();
            poll_fn(|cx| echo.send.as_mut().poll_flush(cx))
                .await
                .unwrap();

            // Reflect the IPv4 echo request under the same context ID.
            let mut frame = [0; 3 + 20 + 8 + 4];
            peer.read_exact(&mut frame).await.unwrap();
            assert_eq!(&frame[..3], &[0, 33, 0]);
            let accepted = |message: &[u8]| {
                let mut buf = pool.allocate(0, message.len(), 0);
                buf.append(message);
                for_stack(buf, &locals).is_some()
            };
            assert!(!accepted(&frame[2..])); // Nonlocal destination.
            let ip = &mut frame[3..];
            let request = IpPacket::parse(ip).unwrap();
            assert_eq!(request.src(), locals[0]);
            assert_eq!(request.payload()[0], icmpv4::ECHO_REQUEST);
            ip[12..20].rotate_left(4);
            ip[20] = icmpv4::ECHO_REPLY;
            ip[22..24].fill(0);
            let sum = checksum::checksum(&ip[20..]);
            ip[22..24].copy_from_slice(&sum.to_be_bytes());
            assert!(!accepted(&frame[2..frame.len() - 1])); // Truncated packet.
            frame[2] = 1;
            assert!(!accepted(&frame[2..])); // Unregistered context.
            frame[2] = 0;
            peer.write_all(&frame).await.unwrap();
            let reply = poll_fn(|cx| echo.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply.peer, target);
            assert_eq!(reply.payload.as_slice(), b"\x00\x07ping");

            peer.write_all(&[1, 0]).await.unwrap();
            driver.await.unwrap();
        })
        .await
        .expect("ICMP exchange and revocation completed");
    }
}
