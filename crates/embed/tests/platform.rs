//! The embedded engine with a fake platform: the TUN interface is one end
//! of a datagram socket pair, a second network stack on the other end plays
//! the apps, and the platform's `protect` records the sockets it saw. Then
//! the engine starts again with the interface as calls (iOS's
//! `NEPacketTunnelFlow`): a [`PacketWriter`] and `feed_packets`.
//!
//! On Linux and Android every `connect` and `sendto`/`sendmsg`/`sendmmsg` to an IPv4 or
//! IPv6 address in this process goes through [`guard`]: one on a socket the
//! platform did not protect, outside the test's own servers, fails the test.
//! A socket opened anywhere that skips the protection hook is caught here,
//! whichever component opens it.
//!
//! One test: the engine is one per process.
#![allow(unsafe_code)] // the Linux interposer; every block has a SAFETY comment
use futures_util::StreamExt;
use rivulet_control::{Client, EventKind, methods::DaemonInfoMethod, types};
use rivulet_core::packet::{Offload, Packet};
use rivulet_core::{buf::BufPool, compat};
use rivulet_embed::{NetworkSnapshot, PacketWriter, Platform, StartOptions};
use rivulet_netstack::{
    channel::{ChannelConfig, ChannelPort},
    stack::{Offer, Stack, StackConfig},
};
use std::{
    net::{IpAddr, SocketAddr},
    os::{fd::IntoRawFd, unix::net::UnixDatagram},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(10);
/// The TUN interface's address, as the configuration gives it.
const APP: &str = "172.19.0.1";
/// Where `system_dns` points the system: the hijacked resolver.
const RESOLVER: &str = "172.19.0.2:53";
/// What `proxied.test` resolves to; a rule sends it to the HTTP proxy.
const PROXIED: &str = "198.18.0.10";

#[cfg(any(target_os = "linux", target_os = "android"))]
mod guard {
    //! Interposes the socket calls that pick a destination. The test binary
    //! defines them, so the dynamic linker binds every caller in the
    //! process (std, tokio, socket2 alike) to these.
    use std::{
        cell::Cell,
        collections::HashSet,
        ffi::CStr,
        sync::{Mutex, OnceLock},
    };

    static PROTECTED: Mutex<Option<HashSet<u64>>> = Mutex::new(None);
    static VIOLATIONS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    thread_local! {
        static EXEMPT: Cell<bool> = const { Cell::new(false) };
    }

    /// The calling thread runs the test's own servers.
    pub fn exempt() {
        EXEMPT.with(|e| e.set(true));
    }

    fn inode(fd: libc::c_int) -> Option<u64> {
        // SAFETY: `stat` is a plain struct that `fstat` fills in.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `stat` is valid for writes; a bad `fd` only fails.
        (unsafe { libc::fstat(fd, &mut stat) } == 0).then_some(stat.st_ino)
    }

    /// The platform protected `fd`.
    pub fn protected(fd: libc::c_int) {
        if let Some(inode) = inode(fd) {
            PROTECTED
                .lock()
                .unwrap()
                .get_or_insert_default()
                .insert(inode);
        }
    }

    /// Sockets used without protection so far, emptied.
    pub fn take_violations() -> Vec<String> {
        std::mem::take(&mut *VIOLATIONS.lock().unwrap())
    }

    /// # Safety
    /// `addr` is null or points to a socket address of its family's size.
    unsafe fn check(call: &str, fd: libc::c_int, addr: *const libc::sockaddr) {
        if addr.is_null() || EXEMPT.with(Cell::get) {
            return;
        }
        // SAFETY: the caller's contract; `sa_family` is first in every one.
        let family = i32::from(unsafe { (*addr).sa_family });
        if family != libc::AF_INET && family != libc::AF_INET6 {
            return;
        }
        let known = inode(fd).is_some_and(|i| {
            PROTECTED
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|set| set.contains(&i))
        });
        if !known {
            let thread = std::thread::current();
            VIOLATIONS.lock().unwrap().push(format!(
                "{call} on unprotected socket {fd} (thread {:?})",
                thread.name()
            ));
        }
    }

    fn real<T: Copy>(slot: &OnceLock<usize>, name: &CStr) -> T {
        let address = *slot.get_or_init(|| {
            // SAFETY: `name` is NUL-terminated; RTLD_NEXT finds libc's.
            let found = unsafe { libc::dlsym(libc::RTLD_NEXT, name.as_ptr()) };
            assert!(!found.is_null(), "no {name:?} after this binary");
            found as usize
        });
        assert_eq!(size_of::<T>(), size_of::<usize>());
        // SAFETY: `T` is the function pointer type of `name`, of pointer size.
        unsafe { std::mem::transmute_copy(&address) }
    }

    type Connect =
        unsafe extern "C" fn(libc::c_int, *const libc::sockaddr, libc::socklen_t) -> libc::c_int;
    type SendTo = unsafe extern "C" fn(
        libc::c_int,
        *const libc::c_void,
        libc::size_t,
        libc::c_int,
        *const libc::sockaddr,
        libc::socklen_t,
    ) -> libc::ssize_t;
    type SendMsg =
        unsafe extern "C" fn(libc::c_int, *const libc::msghdr, libc::c_int) -> libc::ssize_t;
    type SendMmsg = unsafe extern "C" fn(
        libc::c_int,
        *mut libc::mmsghdr,
        libc::c_uint,
        libc::c_int,
    ) -> libc::c_int;

    /// # Safety
    /// As libc's `connect`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn connect(
        fd: libc::c_int,
        addr: *const libc::sockaddr,
        len: libc::socklen_t,
    ) -> libc::c_int {
        static REAL: OnceLock<usize> = OnceLock::new();
        // SAFETY: the caller passes a valid address of `len` bytes.
        unsafe { check("connect", fd, addr) };
        // SAFETY: forwarded unchanged to libc's `connect`.
        unsafe { real::<Connect>(&REAL, c"connect")(fd, addr, len) }
    }

    /// # Safety
    /// As libc's `sendto`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sendto(
        fd: libc::c_int,
        buf: *const libc::c_void,
        n: libc::size_t,
        flags: libc::c_int,
        addr: *const libc::sockaddr,
        len: libc::socklen_t,
    ) -> libc::ssize_t {
        static REAL: OnceLock<usize> = OnceLock::new();
        // SAFETY: the caller passes null or a valid address.
        unsafe { check("sendto", fd, addr) };
        // SAFETY: forwarded unchanged to libc's `sendto`.
        unsafe { real::<SendTo>(&REAL, c"sendto")(fd, buf, n, flags, addr, len) }
    }

    /// # Safety
    /// As libc's `sendmsg`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sendmsg(
        fd: libc::c_int,
        msg: *const libc::msghdr,
        flags: libc::c_int,
    ) -> libc::ssize_t {
        static REAL: OnceLock<usize> = OnceLock::new();
        if !msg.is_null() {
            // SAFETY: the caller passes a valid message header.
            unsafe { check("sendmsg", fd, (*msg).msg_name.cast()) };
        }
        // SAFETY: forwarded unchanged to libc's `sendmsg`.
        unsafe { real::<SendMsg>(&REAL, c"sendmsg")(fd, msg, flags) }
    }

    /// # Safety
    /// As libc's `sendmmsg`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn sendmmsg(
        fd: libc::c_int,
        msgs: *mut libc::mmsghdr,
        count: libc::c_uint,
        flags: libc::c_int,
    ) -> libc::c_int {
        static REAL: OnceLock<usize> = OnceLock::new();
        for i in 0..count as usize {
            // SAFETY: the caller passes `count` valid headers.
            unsafe { check("sendmmsg", fd, (*msgs.add(i)).msg_hdr.msg_name.cast()) };
        }
        // SAFETY: forwarded unchanged to libc's `sendmmsg`.
        unsafe { real::<SendMmsg>(&REAL, c"sendmmsg")(fd, msgs, count, flags) }
    }
}

/// Records what the engine asks to protect.
#[derive(Default)]
struct FakePlatform {
    calls: AtomicUsize,
}

impl Platform for FakePlatform {
    fn find_package(&self, _: u8, _: String, _: u16, _: String, _: u16) -> Option<String> {
        None
    }

    fn network_dns(&self) -> Option<std::sync::Arc<dyn rivulet_embed::NetworkDns>> {
        None
    }
    fn protect(&self, fd: i32) -> bool {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // A socket arrives before it connects.
        // SAFETY: the engine passes a live socket for this call.
        let fd_ref = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
        let socket = socket2::SockRef::from(&fd_ref);
        assert!(socket.peer_addr().is_err(), "connected before protection");
        #[cfg(any(target_os = "linux", target_os = "android"))]
        guard::protected(fd);
        true
    }
}

/// The addresses of the local network the engine reached.
#[derive(Default)]
struct Reached(std::sync::Mutex<Vec<String>>);

/// What the engine tells the app as it happens.
#[derive(Default)]
struct Announced {
    lists: AtomicUsize,
    log: std::sync::Mutex<Vec<String>>,
}

impl rivulet_embed::Announcer for Announced {
    fn attention(&self, change: rivulet_embed::AttentionChange) {
        if change.kind == rivulet_embed::AttentionChangeKind::Listed {
            self.lists.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn file_received(&self, _: rivulet_embed::ReceivedFile) {}
    fn files_taken(&self, _: String) {}
    fn logged(&self, line: rivulet_embed::LogLine) {
        self.log.lock().unwrap().push(line.message);
    }
}

impl rivulet_embed::LocalNetwork for Reached {
    fn reached(&self, address: String) {
        self.0.lock().unwrap().push(address);
    }
}

/// A DNS query for the A record of `name`.
fn query(id: u16, name: &str) -> Vec<u8> {
    let mut q = id.to_be_bytes().to_vec();
    q.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.split('.') {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    q
}

/// The name a query asks for, and where its question ends.
fn question(query: &[u8]) -> (String, usize) {
    let (mut labels, mut at) = (Vec::new(), 12);
    while query[at] != 0 {
        let len = usize::from(query[at]);
        labels.push(String::from_utf8_lossy(&query[at + 1..at + 1 + len]).into_owned());
        at += 1 + len;
    }
    (labels.join("."), at + 5)
}

/// A name server for the test's own names (under `.test`), counting their
/// queries and answering their A queries with `address`. Other names are ignored.
async fn name_server(address: &'static str) -> (SocketAddr, Arc<AtomicUsize>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 1500];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            let (name, end) = question(&buf[..n]);
            if name.ends_with(".test") {
                seen.fetch_add(1, Ordering::SeqCst);
            }
            // The question alone: no authority or additional records (the
            // query's EDNS record is dropped).
            let mut answer = buf[..end].to_vec();
            answer[2] = 0x81;
            answer[3] = 0x80;
            answer[8..12].fill(0);
            // Only A queries for the test's names get an answer.
            if name.ends_with(".test") && answer[end - 4..end - 2] == [0, 1] {
                answer[7] = 1;
                let ip: std::net::Ipv4Addr = address.parse().unwrap();
                answer.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                answer.extend_from_slice(&ip.octets());
            }
            let _ = socket.send_to(&answer, from).await;
        }
    });
    (addr, count)
}

/// An HTTP server answering every request with `hello`.
async fn web_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let mut got = Vec::new();
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                    )
                    .await;
            });
        }
    });
    addr
}

/// An HTTP proxy that takes any `CONNECT` to `upstream`, counting them.
async fn proxy(upstream: SocketAddr) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let mut got = Vec::new();
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match client.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                assert!(got.starts_with(b"CONNECT "), "{got:?}");
                let mut server = tokio::net::TcpStream::connect(upstream).await.unwrap();
                client
                    .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            });
        }
    });
    (addr, count)
}

/// A UDP server sending every datagram back.
async fn echo() -> SocketAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 1500];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            let _ = socket.send_to(&buf[..n], from).await;
        }
    });
    addr
}

/// A local app's UDP through the SOCKS inbound at `socks` to `server` and
/// back: the reply comes from the inbound's relay socket.
async fn socks_udp(socks: SocketAddr, server: SocketAddr) -> Vec<u8> {
    let mut control = tokio::net::TcpStream::connect(socks).await.unwrap();
    control.write_all(&[5, 1, 0]).await.unwrap();
    let mut greeting = [0u8; 2];
    control.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, [5, 0]);
    control
        .write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let mut reply = [0u8; 10];
    control.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[..4], [5, 0, 0, 1], "UDP ASSOCIATE refused");
    let relay = SocketAddr::from((
        [reply[4], reply[5], reply[6], reply[7]],
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let SocketAddr::V4(to) = server else {
        panic!("an IPv4 echo server")
    };
    let mut datagram = vec![0, 0, 0, 1];
    datagram.extend_from_slice(&to.ip().octets());
    datagram.extend_from_slice(&to.port().to_be_bytes());
    datagram.extend_from_slice(b"relay");
    client.send_to(&datagram, relay).await.unwrap();
    let mut buf = [0u8; 1500];
    let (n, _) = timeout(WAIT, client.recv_from(&mut buf))
        .await
        .expect("no reply through the SOCKS relay")
        .unwrap();
    drop(control);
    buf[10..n].to_vec()
}

/// Resolves `name` through the TUN interface's resolver.
async fn resolve(apps: &rivulet_netstack::stack::StackHandle, name: &str) -> IpAddr {
    let local: [IpAddr; 1] = [APP.parse().unwrap()];
    let session = apps.bind_udp(&local, 0).await.unwrap();
    let rivulet_core::datagram::DatagramSession { mut recv, mut send } = session;
    let pool = BufPool::new(1 << 20);
    let q = query(7, name);
    let mut buf = pool.allocate(64, q.len(), 0);
    assert!(buf.append(&q));
    let datagram = rivulet_core::datagram::Datagram {
        peer: rivulet_core::addr::Target::Socket(RESOLVER.parse().unwrap()),
        payload: buf,
    };
    std::future::poll_fn(|cx| send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    send.as_mut().start_send(datagram).unwrap();
    std::future::poll_fn(|cx| send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    let answer = timeout(WAIT, std::future::poll_fn(|cx| recv.as_mut().poll_recv(cx)))
        .await
        .expect("an answer")
        .unwrap()
        .unwrap();
    let bytes = answer.payload.as_slice();
    let ip: [u8; 4] = bytes[bytes.len() - 4..].try_into().unwrap();
    IpAddr::from(ip)
}

/// Fetches `/` from `server` through the TUN interface.
async fn fetch(apps: &rivulet_netstack::stack::StackHandle, server: SocketAddr) -> String {
    fetch_after(apps, server, || {}).await
}

/// [`fetch`], with `between` run once the connection stands.
async fn fetch_after(
    apps: &rivulet_netstack::stack::StackHandle,
    server: SocketAddr,
    between: impl FnOnce(),
) -> String {
    let local = SocketAddr::new(APP.parse().unwrap(), 0);
    let stream = timeout(WAIT, apps.connect_tcp(local, server))
        .await
        .expect("connected in time")
        .unwrap();
    between();
    let mut stream = compat::into_tokio(stream, BufPool::new(1 << 20));
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n")
        .await
        .unwrap();
    let mut response = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut response))
        .await
        .expect("answered in time")
        .unwrap();
    String::from_utf8(response).unwrap()
}

/// Sends a datagram to `server` through the TUN interface and waits for it
/// to come back.
async fn bounce(apps: &rivulet_netstack::stack::StackHandle, server: SocketAddr) -> Vec<u8> {
    let local: [IpAddr; 1] = [APP.parse().unwrap()];
    let rivulet_core::datagram::DatagramSession { mut recv, mut send } =
        apps.bind_udp(&local, 0).await.unwrap();
    let pool = BufPool::new(1 << 20);
    let mut buf = pool.allocate(64, 5, 0);
    assert!(buf.append(b"bounce"[..5].as_ref()));
    let datagram = rivulet_core::datagram::Datagram {
        peer: rivulet_core::addr::Target::Socket(server),
        payload: buf,
    };
    std::future::poll_fn(|cx| send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    send.as_mut().start_send(datagram).unwrap();
    std::future::poll_fn(|cx| send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    let back = timeout(WAIT, std::future::poll_fn(|cx| recv.as_mut().poll_recv(cx)))
        .await
        .expect("echoed in time")
        .unwrap()
        .unwrap();
    back.payload.as_slice().to_vec()
}

#[test]
fn forwards_through_the_platforms_tun_with_every_socket_protected() {
    // The test's own servers run here, exempt from the guard.
    let servers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .on_thread_start(|| {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            guard::exempt();
        })
        .build()
        .unwrap();
    let (web, (dns, dns_count), (dns_after, dns_after_count), echo) = servers.block_on(async {
        let web = web_server().await;
        (
            web,
            name_server(PROXIED).await,
            name_server(PROXIED).await,
            echo().await,
        )
    });
    let (proxy, proxied) = servers.block_on(proxy(web));

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.jsonc");
    std::fs::write(
        &config,
        serde_json::to_string_pretty(&serde_json::json!({
            "nodes": [
                { "type": "direct", "name": "direct" },
                { "type": "http", "name": "proxy", "server": format!("127.0.0.1:{}",proxy.port()) }
            ],
            "rules": [{ "ip_cidr": [format!("{PROXIED}/32")], "to": "proxy" }],
            "final": "direct",
            "dns": { "servers": [{ "type": "system", "name": "platform" }], "final": "platform" }
        }))
        .unwrap(),
    )
    .unwrap();
    let config_path = config.display().to_string();

    let state_dir = dir.path().join("state");
    std::fs::create_dir(&state_dir).unwrap();
    std::fs::write(
        state_dir.join("device.jsonc"),
        serde_json::json!({
            "capture":{},
            "tun":{"name":"tun-in","address":["172.19.0.1/30"],"mtu":1500,"auto_route":true,
                   "route_exclude_address":["10.0.0.0/8"],"exclude_package":["com.example.bank"]},
            "inbounds":[{"type":"socks","name":"socks-in","listen":"127.0.0.1","listen_port":0}]
        })
        .to_string(),
    )
    .unwrap();

    // What the app declares to the system.
    let plan = rivulet_embed::tun_plan(config_path.clone(), state_dir.display().to_string())
        .unwrap()
        .unwrap();
    assert_eq!(plan.name, "tun-in");
    assert_eq!(plan.mtu, 1500);
    assert_eq!(
        plan.addresses
            .iter()
            .map(|p| format!("{}/{}", p.address, p.prefix_length))
            .collect::<Vec<_>>(),
        ["172.19.0.1/30"]
    );
    let routes: Vec<String> = plan
        .routes
        .iter()
        .map(|p| format!("{}/{}", p.address, p.prefix_length))
        .collect();
    assert!(routes.contains(&"128.0.0.0/2".to_string()), "{routes:?}");
    let covers = |ip: &str| {
        let ip: std::net::Ipv4Addr = ip.parse().unwrap();
        plan.routes.iter().any(|p| {
            let net: std::net::Ipv4Addr = p.address.parse().unwrap();
            let host_bits = 32 - u32::from(p.prefix_length);
            u64::from(u32::from(ip)) >> host_bits == u64::from(u32::from(net)) >> host_bits
        })
    };
    assert!(covers("223.255.255.255") && covers("240.0.0.1"));
    for local in ["224.0.0.251", "239.255.255.250", "255.255.255.255"] {
        assert!(
            !covers(local),
            "{local} stays on the local network: {routes:?}"
        );
    }
    assert!(
        !routes.iter().any(|r| r.starts_with("10.")) && routes.contains(&"11.0.0.0/8".to_string()),
        "10.0.0.0/8 is left out: {routes:?}"
    );
    // The device's own subnets stay outside too, on Wi-Fi but not on cellular.
    let on = |kind, addresses: [&str; 2]| {
        let network = NetworkSnapshot {
            interface: Some("wlan0".into()),
            kind: Some(kind),
            addresses: addresses.map(str::to_owned).into(),
            ..NetworkSnapshot::default()
        };
        rivulet_embed::tun_plan_on_network(
            config_path.clone(),
            state_dir.display().to_string(),
            network,
        )
        .unwrap()
        .unwrap()
        .routes
    };
    let home = ["192.168.1.20/24", "172.16.0.2/32"];
    let wifi: Vec<String> = on(rivulet_embed::NetworkKind::Wifi, home)
        .iter()
        .map(|p| format!("{}/{}", p.address, p.prefix_length))
        .collect();
    assert!(!wifi.contains(&"192.0.0.0/3".into()), "{wifi:?}");
    assert!(
        wifi.contains(&"192.168.0.0/24".into()) && wifi.contains(&"192.168.2.0/23".into()),
        "only the Wi-Fi's subnet is left out: {wifi:?}"
    );
    assert!(!wifi.iter().any(|r| r.starts_with("192.168.1.")));
    assert_eq!(on(rivulet_embed::NetworkKind::Cellular, home), plan.routes);
    assert_eq!(plan.dns_servers, ["172.19.0.2"]);
    assert!(plan.allow_other_families);
    assert_eq!(plan.exclude_package, ["com.example.bank"]);

    // The platform's interface: the engine reads and writes bare IP packets.
    let (engine_end, apps_end) = UnixDatagram::pair().unwrap();
    // The apps' side of the interface.
    let tun = rivulet_tun::Tun::from_fd(apps_end.into(), "apps", 1500).unwrap();
    let pool = BufPool::new(16 << 20);
    let apps_stack = Stack::spawn(
        tun.queue(0, &pool).unwrap(),
        |_: Offer| {},
        StackConfig::default().with_pool(pool.clone()),
    )
    .unwrap();
    let apps = apps_stack.handle();
    let client = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // A VPN descriptor may contain an app's first DNS packet before start returns.
    let first_query = client.spawn({
        let apps = apps.clone();
        async move { resolve(&apps, "proxied.test").await }
    });
    engine_end.set_read_timeout(Some(WAIT)).unwrap();
    socket2::SockRef::from(&engine_end)
        .peek(&mut [std::mem::MaybeUninit::uninit(); 1])
        .unwrap();
    engine_end.set_read_timeout(None).unwrap();
    let platform = Arc::new(FakePlatform::default());
    let reached = Arc::new(Reached::default());
    let announced = Arc::new(Announced::default());
    // Unix socket paths are short.
    let run = tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in("/tmp")
        .unwrap();
    let started = rivulet_embed::start(
        StartOptions {
            config_path: config_path.clone(),
            state_dir: dir.path().join("state").display().to_string(),
            cache_dir: dir.path().join("cache").display().to_string(),
            runtime_dir: run.path().display().to_string(),
            tun_fd: Some(engine_end.into_raw_fd()),
            tun_fd_has_utun_header: false,
            network: Some(NetworkSnapshot {
                interface: Some("wlan0".into()),
                ipv4_route: true,
                ipv4_gateway: Some("192.168.1.1".into()),
                // Loopback stands in for the Wi-Fi's subnet.
                addresses: vec!["192.168.1.20/24".into(), "127.0.0.1/8".into()],
                dns_servers: vec![dns.to_string()],
                ..NetworkSnapshot::default()
            }),
            packet_writer: None,
            local_network: Some(reached.clone()),
            announcer: Some(announced.clone()),
            bind_sockets: false,
            device_name: None,
        },
        platform.clone(),
    )
    .unwrap();
    assert!(matches!(
        rivulet_embed::start(
            StartOptions {
                config_path: config_path.clone(),
                state_dir: String::new(),
                cache_dir: String::new(),
                runtime_dir: String::new(),
                tun_fd: None,
                tun_fd_has_utun_header: false,
                network: None,
                packet_writer: None,
                local_network: None,
                announcer: None,
                bind_sockets: false,
                device_name: None,
            },
            platform.clone(),
        ),
        Err(rivulet_embed::EmbedError::AlreadyRunning)
    ));

    client.block_on(async {
        // DNS through the hijacked resolver, answered by the platform's
        // name server.
        let resolved = first_query.await.unwrap();
        assert_eq!(resolved, PROXIED.parse::<IpAddr>().unwrap());
        assert_eq!(dns_count.load(Ordering::SeqCst), 1);
        // A proxy node, then a direct connection, then direct UDP.
        let page = fetch(&apps, SocketAddr::new(resolved, 80)).await;
        assert!(page.ends_with("hello"), "{page}");
        assert_eq!(proxied.load(Ordering::SeqCst), 1);
        let page = fetch(&apps, web).await;
        assert!(page.ends_with("hello"), "{page}");
        assert_eq!(proxied.load(Ordering::SeqCst), 1, "went direct");
        assert!(
            reached.0.lock().unwrap().contains(&web.ip().to_string()),
            "the app hears of the local address"
        );
        assert_eq!(bounce(&apps, echo).await, b"bounc");
        // A local app's UDP through the SOCKS inbound: the relay that
        // answers it is protected too (the guard sees its replies).
        let mut control = Client::connect(&started.control_socket).await.unwrap();
        let info = control
            .call::<DaemonInfoMethod>(&Default::default())
            .await
            .unwrap();
        assert!(info.build.ends_with("(embedded)"));
        let socks = info
            .listeners
            .iter()
            .find(|listener| listener.tag == "socks-in")
            .unwrap()
            .addresses[0]
            .parse()
            .unwrap();
        let relayed = servers.spawn(socks_udp(socks, echo)).await.unwrap();
        assert_eq!(relayed, b"relay");

        // The platform's network changes: new name servers, the DNS cache
        // is flushed.
        rivulet_embed::network_changed(NetworkSnapshot {
            interface: Some("rmnet_data0".into()),
            ipv4_route: true,
            addresses: vec!["10.64.0.2".into()],
            dns_servers: vec![dns_after.to_string()],
            ..NetworkSnapshot::default()
        });
        let deadline = tokio::time::Instant::now() + WAIT;
        while dns_after_count.load(Ordering::SeqCst) == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "new name servers used"
            );
            resolve(&apps, "proxied.test").await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        // The app was told without asking: the attention list once, and the
        // log from the start to what just happened.
        assert_eq!(announced.lists.load(Ordering::SeqCst), 1);
        let log = announced.log.lock().unwrap().join("\n");
        assert!(log.contains("rmnet_data0"), "{log}");
        let expiries = tokio::task::spawn_blocking(rivulet_embed::subscription_expiries)
            .await
            .unwrap();
        assert_eq!(expiries, Some(Vec::new()));

        // Sleep and wake, as the platform tells them.
        let events = Client::connect(&started.control_socket).await.unwrap();
        let events = events
            .subscribe(types::Subscribe {
                kinds: vec![EventKind::SystemResumed],
                device: None,
            })
            .await
            .unwrap();
        let mut events = std::pin::pin!(events);
        // A sleep this short is not a wake: nothing is announced or
        // refreshed.
        rivulet_embed::will_sleep();
        rivulet_embed::did_wake();
        assert!(
            timeout(Duration::from_millis(500), events.next())
                .await
                .is_err()
        );
        // Still forwarding.
        let page = fetch(&apps, web).await;
        assert!(page.ends_with("hello"), "{page}");

        // The app opens the interface anew for other routes: a connection
        // made before goes on over the new descriptor.
        let page = fetch_after(&apps, web, || {
            let (engine_end, apps_end) = UnixDatagram::pair().unwrap();
            rivulet_embed::tun_replaced(engine_end.into_raw_fd()).unwrap();
            tun.replace_fd(apps_end.into()).unwrap();
            apps_stack
                .replace_queue(tun.queue(0, &pool).unwrap())
                .unwrap();
        })
        .await;
        assert!(page.ends_with("hello"), "{page}");
    });

    rivulet_embed::stop();
    assert!(
        !std::path::Path::new(&started.control_socket).exists(),
        "the control socket is gone"
    );
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        assert_eq!(guard::take_violations(), Vec::<String>::new());
        // The guard does catch a socket that skips protection.
        std::thread::spawn(move || drop(std::net::TcpStream::connect(web)))
            .join()
            .unwrap();
        assert_eq!(guard::take_violations().len(), 1);
    }
    // The proxy, direct TCP twice, direct UDP, DNS at least twice.
    assert!(platform.calls.load(Ordering::SeqCst) >= 6);
    assert!(
        !rivulet_embed::feed_packets(vec![vec![0x45; 20]]),
        "nothing takes packets"
    );

    // Stopped engines start again, here with the interface as calls: the
    // apps' stack runs on a channel whose packets the writer and a reading
    // thread move, as the iOS extension does with `NEPacketTunnelFlow`.
    let pool = BufPool::new(16 << 20);
    let (apps_queue, port) =
        rivulet_netstack::channel::pair(ChannelConfig::default().with_mtu(1500)).unwrap();
    let port = Arc::new(port);
    std::fs::write(state_dir.join("device.jsonc"), "{}").unwrap();
    let plan = rivulet_embed::tun_plan_on_network(
        config_path.clone(),
        state_dir.display().to_string(),
        NetworkSnapshot::default(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(plan.name, "tun");
    assert!(!plan.routes.is_empty());
    assert!(!plan.dns_servers.is_empty());
    let options = StartOptions {
        config_path: config_path.clone(),
        state_dir: dir.path().join("state").display().to_string(),
        cache_dir: dir.path().join("cache").display().to_string(),
        runtime_dir: run.path().display().to_string(),
        tun_fd: None,
        tun_fd_has_utun_header: false,
        network: None,
        packet_writer: Some(Arc::new(ToApps {
            port: port.clone(),
            pool: pool.clone(),
        })),
        local_network: None,
        announcer: None,
        bind_sockets: false,
        device_name: None,
    };
    #[cfg(target_os = "macos")]
    {
        // A descriptor rejected as utun must be dropped and leave the
        // embedder free to retry with the callback path on the same socket.
        let (bad_fd, peer) = UnixDatagram::pair().unwrap();
        let mut attempt = options.clone();
        attempt.tun_fd = Some(bad_fd.into_raw_fd());
        attempt.tun_fd_has_utun_header = true;
        attempt.packet_writer = None;
        let error = rivulet_embed::start(attempt, platform.clone()).unwrap_err();
        assert!(
            format!("{error:?}").contains("read utun framing flags"),
            "{error:?}"
        );
        assert!(peer.send(b"closed").is_err());
    }
    let started = rivulet_embed::start(options, platform.clone()).unwrap();
    let reading = {
        let port = port.clone();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            loop {
                // Fed even when empty: no packet may come after the stop.
                if port.try_recv(&mut out, 64) == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                let packets = out.drain(..).map(|p| joined(&p)).collect();
                if !rivulet_embed::feed_packets(packets) {
                    return;
                }
            }
        })
    };
    let apps_stack = Stack::spawn(
        apps_queue,
        |_: Offer| {},
        StackConfig::default().with_pool(pool),
    )
    .unwrap();
    let apps = apps_stack.handle();
    client.block_on(async {
        let page = fetch(&apps, web).await;
        assert!(page.ends_with("hello"), "{page}");
        let page = fetch(&apps, SocketAddr::new(PROXIED.parse().unwrap(), 80)).await;
        assert!(page.ends_with("hello"), "{page}");
        assert_eq!(proxied.load(Ordering::SeqCst), 2, "went through the proxy");
    });
    rivulet_embed::stop();
    assert!(!std::path::Path::new(&started.control_socket).exists());
    reading
        .join()
        .expect("the reading thread stops with the engine");
    drop(servers);
}

/// The engine's packets, into the apps' stack.
struct ToApps {
    port: Arc<ChannelPort>,
    pool: BufPool,
}

impl PacketWriter for ToApps {
    fn write_packets(&self, packets: Vec<Vec<u8>>) {
        for bytes in packets {
            let mut buf = self.pool.allocate(64, bytes.len(), 0);
            assert!(buf.append(&bytes));
            // A full channel loses the packet, as a full interface would.
            let _ = self.port.try_send(Packet::new(buf, Offload::none()));
        }
    }
}

/// A packet's parts, joined.
fn joined(packet: &Packet) -> Vec<u8> {
    let mut bytes = packet.buf.as_slice().to_vec();
    for part in &packet.tail {
        bytes.extend_from_slice(part.as_slice());
    }
    bytes
}
