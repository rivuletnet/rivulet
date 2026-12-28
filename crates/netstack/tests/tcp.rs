//! TCP through the whole stack with smoltcp as the application's TCP:
//! smoltcp -> memory device -> stack -> `StreamOffer` -> engine tasks, and
//! back. Every byte is checked, also under loss, duplication, reordering and
//! delay.

use rivulet_core::{
    buf::BufPool,
    offer::{AcceptReply, StreamOffer},
    packet::{Packet, PacketQueue},
    stream::Duplex,
};
use rivulet_netstack::{
    mem::{self, Impairment, MemConfig, MemQueue},
    stack::{Offer, Stack, StackConfig, StackStats},
    tcp::{TcpConfig, TcpOffer},
};
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet},
    phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken},
    socket::tcp,
    wire::{HardwareAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address, Ipv6Address},
};
use std::{
    collections::VecDeque,
    future::poll_fn,
    net::SocketAddr,
    sync::mpsc,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(20);

/// The application's end of the memory device, as a smoltcp device.
struct AppDevice {
    queue: MemQueue,
    rx: VecDeque<Vec<u8>>,
    pool: BufPool,
    mtu: usize,
}
impl AppDevice {
    fn fill(&mut self) {
        let mut out = Vec::new();
        while self.queue.try_recv(&mut out, 64).is_ok() {
            self.rx.extend(out.drain(..).map(|p| p.to_vec()));
        }
    }
}
struct Rx(Vec<u8>);
impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
struct Tx<'a>(&'a mut AppDevice);
impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut bytes = vec![0; len];
        let r = f(&mut bytes);
        let mut buf = self.0.pool.allocate(64, len, 0);
        buf.append(&bytes);
        // A full device drops the packet, like a full TUN queue.
        let _ = self
            .0
            .queue
            .send(Packet::new(buf, rivulet_core::packet::Offload::none()));
        r
    }
}
impl Device for AppDevice {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(
        &mut self,
        _: smoltcp::time::Instant,
    ) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let packet = self.rx.pop_front()?;
        Some((Rx(packet), Tx(self)))
    }
    fn transmit(&mut self, _: smoltcp::time::Instant) -> Option<Self::TxToken<'_>> {
        Some(Tx(self))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = self.mtu;
        caps
    }
}

/// The application: smoltcp on the device.
struct App {
    iface: Interface,
    sockets: SocketSet<'static>,
    dev: AppDevice,
    next_port: u16,
}
impl App {
    fn new(queue: MemQueue, mtu: usize) -> Self {
        let mut dev = AppDevice {
            queue,
            rx: VecDeque::new(),
            pool: BufPool::new(64 << 20),
            mtu,
        };
        let mut iface = Interface::new(
            Config::new(HardwareAddress::Ip),
            &mut dev,
            smoltcp::time::Instant::now(),
        );
        iface.update_ip_addrs(|a| {
            a.push(IpCidr::new(IpAddress::v4(10, 0, 0, 2), 24)).unwrap();
            a.push(IpCidr::new(
                IpAddress::Ipv6(Ipv6Address::new(0xfd00, 0, 0, 0, 0, 0, 0, 2)),
                64,
            ))
            .unwrap();
        });
        iface
            .routes_mut()
            .add_default_ipv4_route(Ipv4Address::new(10, 0, 0, 1))
            .unwrap();
        iface
            .routes_mut()
            .add_default_ipv6_route(Ipv6Address::new(0xfd00, 0, 0, 0, 0, 0, 0, 1))
            .unwrap();
        Self {
            iface,
            sockets: SocketSet::new(Vec::new()),
            dev,
            next_port: 40000,
        }
    }
    fn connect(&mut self, to: SocketAddr, buffer: usize) -> SocketHandle {
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; buffer]),
            tcp::SocketBuffer::new(vec![0; buffer]),
        );
        socket.set_nagle_enabled(false);
        let local = self.next_port;
        self.next_port += 1;
        socket
            .connect(self.iface.context(), IpEndpoint::from(to), local)
            .unwrap();
        self.sockets.add(socket)
    }
    fn listen(&mut self, port: u16, buffer: usize) -> SocketHandle {
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; buffer]),
            tcp::SocketBuffer::new(vec![0; buffer]),
        );
        socket.set_nagle_enabled(false);
        socket.listen(port).unwrap();
        self.sockets.add(socket)
    }
    fn socket(&mut self, h: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut::<tcp::Socket>(h)
    }
    /// Runs smoltcp until `done` holds.
    fn drive(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + WAIT;
        loop {
            self.dev.fill();
            let now = smoltcp::time::Instant::now();
            self.iface.poll(now, &mut self.dev, &mut self.sockets);
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out");
            let delay = self
                .iface
                .poll_delay(now, &self.sockets)
                .map_or(Duration::from_millis(2), |d| {
                    Duration::from_micros(d.total_micros())
                })
                .min(Duration::from_millis(2));
            if self.dev.rx.is_empty()
                && let Some(p) = self.dev.queue.recv_timeout(delay)
            {
                self.dev.rx.push_back(p.to_vec());
            }
        }
    }
}

struct Harness {
    app: App,
    offers: mpsc::Receiver<TcpOffer>,
    stack: Option<Stack<MemQueue>>,
    rt: tokio::runtime::Runtime,
}
impl Harness {
    fn new(device: MemConfig, config: StackConfig) -> Self {
        let mtu = device.mtu;
        let (stack_end, app_end) = mem::pair(device).unwrap();
        let (tx, offers) = mpsc::channel();
        let stack = Stack::spawn(
            stack_end,
            move |offer| {
                if let Offer::Tcp(offer) = offer {
                    let _ = tx.send(offer);
                }
            },
            config,
        )
        .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        Self {
            app: App::new(app_end, mtu),
            offers,
            stack: Some(stack),
            rt,
        }
    }
    fn simple() -> Self {
        Self::new(MemConfig::default(), stack_config())
    }
    fn stats(&self) -> StackStats {
        self.stack.as_ref().unwrap().stats()
    }
    /// Waits for the next offer while driving the application.
    fn offer(&mut self) -> TcpOffer {
        let mut got = None;
        let offers = &self.offers;
        self.app.drive(|_| {
            got = offers.try_recv().ok();
            got.is_some()
        });
        got.unwrap()
    }
    /// Accepts on the runtime, driving the application meanwhile.
    fn accept(&mut self, offer: TcpOffer) -> Duplex {
        let task = self.rt.spawn(Box::new(offer).accept(AcceptReply::new()));
        self.app.drive(|_| task.is_finished());
        self.rt.block_on(task).unwrap().unwrap()
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(stack) = self.stack.take() {
            stack.stop().unwrap();
        }
    }
}

fn stack_config() -> StackConfig {
    StackConfig::default().with_tcp(
        TcpConfig::default()
            .with_rto(
                Duration::from_millis(50),
                Duration::from_millis(20),
                Duration::from_secs(2),
            )
            .with_delayed_ack(Duration::from_millis(1)),
    )
}

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

/// Deterministic test data.
fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// The engine side: echo everything back, then close after the EOF.
async fn echo(mut d: Duplex) -> usize {
    let mut total = 0;
    loop {
        match poll_fn(|cx| d.recv.as_mut().poll_recv(cx)).await {
            Ok(Some(buf)) => {
                total += buf.as_slice().len();
                poll_fn(|cx| d.send.as_mut().poll_ready(cx)).await.unwrap();
                d.send.as_mut().start_send(buf).unwrap();
            }
            Ok(None) => {
                poll_fn(|cx| d.send.as_mut().poll_close(cx)).await.unwrap();
                return total;
            }
            Err(e) => panic!("engine recv: {e}"),
        }
    }
}

/// The application sends `data`, closes, and collects what comes back
/// until the engine closes.
fn send_and_collect(app: &mut App, h: SocketHandle, data: &[u8]) -> Vec<u8> {
    let mut sent = 0;
    let mut got = Vec::new();
    let mut closed = false;
    app.drive(|app| {
        let s = app.socket(h);
        if s.can_send() && sent < data.len() {
            sent += s.send_slice(&data[sent..]).unwrap();
        }
        if sent == data.len() && !closed && s.send_queue() == 0 {
            s.close();
            closed = true;
        }
        while s.can_recv() {
            let mut buf = [0u8; 65536];
            let n = s.recv_slice(&mut buf).unwrap();
            got.extend_from_slice(&buf[..n]);
        }
        closed && !s.may_recv() && got.len() >= data.len()
    });
    got
}

fn echo_round_trip(h: &mut Harness, server: SocketAddr, len: usize, seed: u64) {
    let sock = h.app.connect(server, 64 << 10);
    let offer = h.offer();
    assert_eq!(offer.destination(), server);
    let d = h.accept(offer);
    let task = h.rt.spawn(echo(d));
    let data = pattern(len, seed);
    let got = send_and_collect(&mut h.app, sock, &data);
    assert_eq!(got.len(), data.len());
    assert!(got == data, "echoed bytes differ (seed {seed})");
    h.app.drive(|_| task.is_finished());
    assert_eq!(h.rt.block_on(task).unwrap(), len);
    // The application closes too; the connection ends on both sides.
    h.app.drive(|app| {
        app.socket(sock).state() == tcp::State::Closed
            || app.socket(sock).state() == tcp::State::TimeWait
    });
}

#[test]
fn echo_ipv4_and_ipv6() {
    let mut h = Harness::simple();
    echo_round_trip(&mut h, addr("192.0.2.1:443"), 300_000, 1);
    echo_round_trip(&mut h, addr("[2001:db8::1]:443"), 300_000, 2);
    let stats = h.stats();
    assert_eq!(stats.tcp_connections, 2);
    assert_eq!(stats.tcp_established, 2);
    assert_eq!(stats.tcp_rst_sent, 0, "{stats:?}");
}

#[test]
fn many_connections_at_once() {
    let mut h = Harness::simple();
    let server = addr("192.0.2.1:80");
    let n = 16;
    let socks: Vec<_> = (0..n).map(|_| h.app.connect(server, 16 << 10)).collect();
    let mut tasks = Vec::new();
    for _ in 0..n {
        let offer = h.offer();
        let d = h.accept(offer);
        tasks.push(h.rt.spawn(echo(d)));
    }
    let data: Vec<Vec<u8>> = (0..n).map(|i| pattern(20_000, 100 + i as u64)).collect();
    let mut sent = vec![0; n];
    let mut got = vec![Vec::new(); n];
    h.app.drive(|app| {
        let mut done = true;
        for (i, &s) in socks.iter().enumerate() {
            let sock = app.socket(s);
            if sock.can_send() && sent[i] < data[i].len() {
                sent[i] += sock.send_slice(&data[i][sent[i]..]).unwrap();
            }
            if sent[i] == data[i].len() && sock.may_send() && sock.send_queue() == 0 {
                sock.close();
            }
            while sock.can_recv() {
                let mut buf = [0u8; 16384];
                let k = sock.recv_slice(&mut buf).unwrap();
                got[i].extend_from_slice(&buf[..k]);
            }
            done &= got[i].len() == data[i].len() && !sock.may_recv();
        }
        done
    });
    assert_eq!(got, data);
    for t in tasks {
        h.app.drive(|_| t.is_finished());
    }
}

#[test]
fn reject_resets_the_application() {
    let mut h = Harness::simple();
    let sock = h.app.connect(addr("192.0.2.1:22"), 4096);
    let offer = h.offer();
    drop(Box::new(offer));
    h.app
        .drive(|app| app.socket(sock).state() == tcp::State::Closed);
    assert_eq!(h.stats().tcp_rejected, 1);
}

#[test]
fn application_reset_reaches_the_engine() {
    let mut h = Harness::simple();
    let sock = h.app.connect(addr("192.0.2.1:22"), 4096);
    let offer = h.offer();
    let mut d = h.accept(offer);
    h.app.socket(sock).abort();
    h.app
        .drive(|app| app.socket(sock).state() == tcp::State::Closed);
    // Let the RST reach the stack.
    let deadline = Instant::now() + WAIT;
    while h.stats().tcp_rst_received == 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let err =
        h.rt.block_on(poll_fn(|cx| d.recv.as_mut().poll_recv(cx)))
            .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionReset);
}

#[test]
fn engine_abort_resets_the_application() {
    let mut h = Harness::simple();
    let sock = h.app.connect(addr("192.0.2.1:22"), 4096);
    let offer = h.offer();
    let d = h.accept(offer);
    drop(d);
    h.app
        .drive(|app| app.socket(sock).state() == tcp::State::Closed);
    assert_eq!(h.stats().tcp_aborted, 1);
}

#[test]
fn half_close_both_ways() {
    let mut h = Harness::simple();
    let sock = h.app.connect(addr("192.0.2.1:80"), 8192);
    let offer = h.offer();
    let mut d = h.accept(offer);
    // The application sends a request and closes its side.
    h.app.drive(|app| app.socket(sock).can_send());
    h.app
        .socket(sock)
        .send_slice(b"GET / HTTP/1.0\r\n\r\n")
        .unwrap();
    h.app.socket(sock).close();
    let mut request = Vec::new();
    let reader = h.rt.spawn(async move {
        while let Some(buf) = poll_fn(|cx| d.recv.as_mut().poll_recv(cx)).await.unwrap() {
            request.extend_from_slice(buf.as_slice());
        }
        (d, request)
    });
    h.app.drive(|_| reader.is_finished());
    let (mut d, request) = h.rt.block_on(reader).unwrap();
    assert_eq!(request, b"GET / HTTP/1.0\r\n\r\n");
    // The engine answers on its still-open side, then closes.
    let pool = BufPool::new(1 << 20);
    let writer = h.rt.spawn(async move {
        let mut buf = pool.allocate(0, 64, 0);
        buf.append(b"HTTP/1.0 200 OK\r\n\r\nbody");
        poll_fn(|cx| d.send.as_mut().poll_ready(cx)).await.unwrap();
        d.send.as_mut().start_send(buf).unwrap();
        poll_fn(|cx| d.send.as_mut().poll_close(cx)).await.unwrap();
        d
    });
    let mut response = Vec::new();
    h.app.drive(|app| {
        let s = app.socket(sock);
        while s.can_recv() {
            let mut buf = [0u8; 256];
            let n = s.recv_slice(&mut buf).unwrap();
            response.extend_from_slice(&buf[..n]);
        }
        !s.may_recv()
    });
    assert_eq!(response, b"HTTP/1.0 200 OK\r\n\r\nbody");
    drop(h.rt.block_on(writer).unwrap());
}

#[test]
fn slow_engine_backpressures_the_application() {
    // Small windows so the application stalls quickly.
    let config =
        stack_config().with_tcp(TcpConfig::default().with_recv_buffer(8192, 16384).with_rto(
            Duration::from_millis(50),
            Duration::from_millis(20),
            Duration::from_secs(2),
        ));
    let mut h = Harness::new(MemConfig::default(), config);
    let sock = h.app.connect(addr("192.0.2.1:80"), 256 << 10);
    let offer = h.offer();
    let mut d = h.accept(offer);
    let data = pattern(200_000, 7);
    let reader = h.rt.spawn(async move {
        let mut got = Vec::new();
        while let Some(buf) = poll_fn(|cx| d.recv.as_mut().poll_recv(cx)).await.unwrap() {
            got.extend_from_slice(buf.as_slice());
            // A slow consumer.
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
        got
    });
    let mut sent = 0;
    let mut closed = false;
    h.app.drive(|app| {
        let s = app.socket(sock);
        if s.can_send() && sent < data.len() {
            sent += s.send_slice(&data[sent..]).unwrap();
        }
        if sent == data.len() && !closed {
            s.close();
            closed = true;
        }
        reader.is_finished()
    });
    let got = h.rt.block_on(reader).unwrap();
    assert!(got == data, "bytes differ");
    let stats = h.stats();
    assert!(stats.tcp_window_updates > 0, "{stats:?}");
    assert_eq!(stats.tcp_out_of_window, 0, "{stats:?}");
}

#[test]
fn impaired_links_keep_every_byte() {
    let cases = std::env::var("TCP_IMPAIRED_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12u64);
    for seed in 0..cases {
        let p = |base: f64| base * ((seed % 4) as f64 + 1.0) / 4.0;
        let imp = |s: u64| {
            Impairment::none()
                .with_loss(p(0.04))
                .with_duplicate(p(0.03))
                .with_reorder(p(0.06), Duration::from_millis(1 + seed % 3))
                .with_delay(Duration::from_micros(200 * (seed % 3)))
                .with_seed(s)
        };
        let device = MemConfig::default()
            .with_capacity(256)
            .with_impairments(imp(seed * 2 + 1), imp(seed * 2 + 2));
        let mut h = Harness::new(device, stack_config());
        let server = if seed % 2 == 0 {
            addr("192.0.2.1:443")
        } else {
            addr("[2001:db8::1]:443")
        };
        echo_round_trip(&mut h, server, 100_000 + 10_000 * seed as usize, seed);
        let stats = h.stats();
        assert!(stats.tcp_retransmits > 0 || seed % 4 == 0, "{stats:?}");
    }
}

#[test]
fn dropped_connection_sees_no_answer_and_retries_make_no_offers() {
    use rivulet_core::error::{FlowError, FlowErrorKind};
    let mut h = Harness::simple();
    let sock = h.app.connect(addr("192.0.2.1:443"), 4096);
    let offer = h.offer();
    h.rt.block_on(Box::new(offer).reject(FlowError::new(FlowErrorKind::Dropped, "policy")));
    // Long enough for smoltcp to retransmit its SYN.
    let until = Instant::now() + Duration::from_secs(3);
    h.app.drive(|_| Instant::now() >= until);
    assert_eq!(h.app.socket(sock).state(), tcp::State::SynSent);
    assert!(h.offers.try_recv().is_err(), "a retry became a new offer");
    let stats = h.stats();
    assert_eq!((stats.tcp_dropped, stats.tcp_rst_sent), (1, 0), "{stats:?}");
    assert!(stats.tcp_dropped_segments >= 1, "{stats:?}");
}

#[test]
fn an_unanswered_offer_resets_the_application() {
    let config = stack_config()
        .with_tcp(TcpConfig::default().with_offer_timeout(Duration::from_millis(300)));
    let mut h = Harness::new(MemConfig::default(), config);
    let sock = h.app.connect(addr("192.0.2.1:443"), 4096);
    let offer = h.offer();
    h.app
        .drive(|app| app.socket(sock).state() == tcp::State::Closed);
    assert_eq!(h.stats().tcp_offer_timeouts, 1);
    // Answering now fails.
    assert!(
        h.rt.block_on(Box::new(offer).accept(AcceptReply::new()))
            .is_err()
    );
}

// ----- The stack as the side that connects -----

/// The stack connects to smoltcp listening on `port`, sends `data`, closes
/// its sending direction and reads the echo to the end. smoltcp echoes and
/// closes once it saw the stack's FIN.
fn connect_and_echo(h: &mut Harness, local: SocketAddr, remote: SocketAddr, data: Vec<u8>) {
    let listener = h.app.listen(remote.port(), 64 << 10);
    let connect = h
        .stack
        .as_ref()
        .unwrap()
        .handle()
        .connect_tcp(local, remote);
    let len = data.len();
    let pool = BufPool::new(16 << 20);
    let task = h.rt.spawn(async move {
        let d = connect.await.expect("connected");
        let Duplex { mut recv, mut send } = d;
        let writer = tokio::spawn(async move {
            for chunk in data.chunks(20_000) {
                let mut buf = pool.allocate(0, chunk.len(), 0);
                buf.append(chunk);
                poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
                send.as_mut().start_send(buf).unwrap();
            }
            poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
            send
        });
        let mut got = Vec::with_capacity(len);
        while let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap() {
            got.extend_from_slice(buf.as_slice());
        }
        drop(writer.await.unwrap());
        got
    });
    let mut pending: VecDeque<u8> = VecDeque::new();
    let mut closed = false;
    h.app.drive(|app| {
        let s = app.socket(listener);
        while s.can_recv() {
            let mut buf = [0u8; 65536];
            let n = s.recv_slice(&mut buf).unwrap();
            pending.extend(&buf[..n]);
        }
        while s.can_send() && !pending.is_empty() {
            let (a, _) = pending.as_slices();
            let n = s.send_slice(a).unwrap();
            pending.drain(..n);
        }
        // Echo everything, then close after the stack's FIN.
        if !closed && s.state() == tcp::State::CloseWait && !s.can_recv() && pending.is_empty() {
            s.close();
            closed = true;
        }
        task.is_finished()
    });
    let got = h.rt.block_on(task).unwrap();
    assert_eq!(got.len(), len);
    assert!(got == pattern(len, len as u64), "echoed bytes differ");
}

#[test]
fn stack_connects_to_a_listening_peer() {
    let mut h = Harness::simple();
    connect_and_echo(
        &mut h,
        addr("10.0.0.1:0"),
        addr("10.0.0.2:8080"),
        pattern(300_000, 300_000),
    );
    connect_and_echo(
        &mut h,
        addr("[fd00::1]:0"),
        addr("[fd00::2]:8080"),
        pattern(200_000, 200_000),
    );
    let stats = h.stats();
    assert_eq!(stats.tcp_active_opens, 2);
    assert_eq!(stats.tcp_connections, 0, "no offers");
}

#[test]
fn a_closed_port_refuses_the_connect() {
    let mut h = Harness::simple();
    let connect = h
        .stack
        .as_ref()
        .unwrap()
        .handle()
        .connect_tcp(addr("10.0.0.1:0"), addr("10.0.0.2:9"));
    let task = h.rt.spawn(connect);
    h.app.drive(|_| task.is_finished());
    let err = h.rt.block_on(task).unwrap().unwrap_err();
    assert_eq!(err.kind, rivulet_core::error::FlowErrorKind::Refused);
}

#[test]
fn connects_over_impaired_links_keep_every_byte() {
    let cases = std::env::var("TCP_IMPAIRED_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6u64);
    let mut retransmits = 0;
    for seed in 0..cases {
        let imp = |s: u64| {
            Impairment::none()
                .with_loss(0.03)
                .with_duplicate(0.02)
                .with_reorder(0.05, Duration::from_millis(2))
                .with_seed(s)
        };
        let device = MemConfig::default()
            .with_capacity(256)
            .with_impairments(imp(seed * 2 + 101), imp(seed * 2 + 102));
        let mut h = Harness::new(device, stack_config());
        let len = 80_000 + 10_000 * seed as usize;
        connect_and_echo(
            &mut h,
            addr("10.0.0.1:0"),
            addr("10.0.0.2:8080"),
            pattern(len, len as u64),
        );
        retransmits += h.stats().tcp_retransmits;
    }
    // Which packets a seed drops depends on their order, so on timing: one
    // case may lose nothing this side has to send again.
    assert!(retransmits > 0);
}
