//! The embedded engine on a real TUN device, opened here the way Android's
//! `VpnService` opens one for an app: an HTTP request from an ordinary
//! socket is routed into the device, through the engine and an HTTP proxy
//! node, to a web server.
//!
//! Needs root, and changes the network: it is ignored by default. Run it in a
//! network namespace on Linux (`sudo unshare -n <test binary> --ignored`) and
//! with `adb root` in the Android emulator. It adds one policy rule and one
//! route for a test address, and removes them.
#![cfg(any(target_os = "linux", target_os = "android"))]
#![allow(unsafe_code)] // opening the TUN device; every block has a SAFETY comment
use rivulet_embed::{Platform, StartOptions};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::fd::{FromRawFd, IntoRawFd, OwnedFd},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const DEVICE: &str = "rvembed0";
/// Routed into the device; a rule sends it to the HTTP proxy.
const TARGET: &str = "198.18.0.10";
const TABLE: &str = "1919";

#[derive(Default)]
struct Counting(AtomicUsize);
impl Platform for Counting {
    fn find_package(&self, _: u8, _: String, _: u16, _: String, _: u16) -> Option<String> {
        None
    }

    fn network_dns(&self) -> Option<std::sync::Arc<dyn rivulet_embed::NetworkDns>> {
        None
    }
    fn protect(&self, _: i32) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        true
    }
}

/// Opens TUN device `name` as `VpnService` does: IP packets without the
/// packet information header.
fn open_tun(name: &str) -> OwnedFd {
    let path = if cfg!(target_os = "android") {
        c"/dev/tun"
    } else {
        c"/dev/net/tun"
    };
    // SAFETY: `path` is NUL-terminated; the result is checked.
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    assert!(
        fd >= 0,
        "open {path:?}: {}",
        std::io::Error::last_os_error()
    );
    // SAFETY: `fd` was just opened and is owned by nothing else.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: `ifreq` is plain data; zeroed is a valid value.
    let mut ifreq: libc::ifreq = unsafe { std::mem::zeroed() };
    for (slot, byte) in ifreq.ifr_name.iter_mut().zip(name.bytes()) {
        *slot = byte as libc::c_char;
    }
    ifreq.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as libc::c_short;
    use std::os::fd::AsRawFd;
    // SAFETY: TUNSETIFF reads and writes the `ifreq` it is given.
    let result = unsafe { libc::ioctl(fd.as_raw_fd(), libc::TUNSETIFF as _, &mut ifreq) };
    assert_eq!(result, 0, "TUNSETIFF: {}", std::io::Error::last_os_error());
    fd
}

fn ip(args: &str) {
    let status = Command::new("ip")
        .args(args.split_whitespace())
        .status()
        .unwrap();
    assert!(status.success(), "ip {args}");
}

/// An HTTP server answering `hello`, and a proxy taking any `CONNECT` to
/// it, on threads.
fn servers() -> SocketAddr {
    let web = TcpListener::bind("127.0.0.1:0").unwrap();
    let web_addr = web.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in web.incoming() {
            let mut stream = stream.unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            );
        }
    });
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_addr = proxy.local_addr().unwrap();
    std::thread::spawn(move || {
        for client in proxy.incoming() {
            let mut client = client.unwrap();
            std::thread::spawn(move || {
                let mut got = Vec::new();
                let mut buf = [0u8; 1024];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = client.read(&mut buf).unwrap();
                    assert!(n > 0);
                    got.extend_from_slice(&buf[..n]);
                }
                assert!(got.starts_with(b"CONNECT "));
                let mut server = TcpStream::connect(web_addr).unwrap();
                client
                    .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .unwrap();
                let mut back = server.try_clone().unwrap();
                let mut to_client = client.try_clone().unwrap();
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut back, &mut to_client);
                    let _ = to_client.shutdown(std::net::Shutdown::Write);
                });
                let _ = std::io::copy(&mut client, &mut server);
                let _ = server.shutdown(std::net::Shutdown::Write);
            });
        }
    });
    proxy_addr
}

#[test]
#[ignore = "needs root and changes the network; see the module documentation"]
fn forwards_an_http_request_through_a_real_tun_device() {
    let proxy = servers();
    let tun = open_tun(DEVICE);
    ip("link set lo up");
    ip(&format!("addr add 172.19.0.1/30 dev {DEVICE}"));
    ip(&format!("link set {DEVICE} up"));
    // Only the test address goes into the device, whatever else routes.
    ip(&format!("route add {TARGET}/32 dev {DEVICE} table {TABLE}"));
    ip(&format!("rule add to {TARGET}/32 lookup {TABLE} pref 50"));

    let dir = std::env::temp_dir().join(format!("rivulet-embed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.json");
    std::fs::write(
        &config,
        serde_json::json!({
            "inbounds": [{ "type": "tun", "tag": "tun-in", "address": ["172.19.0.1/30"], "mtu": 1500 }],
            "outbounds": [
                { "type": "direct", "tag": "direct" },
                { "type": "http", "tag": "proxy", "server": "127.0.0.1", "server_port": proxy.port() }
            ],
            "route": { "rules": [{ "ip_cidr": [format!("{TARGET}/32")], "outbound": "proxy" }], "final": "direct" }
        })
        .to_string(),
    )
    .unwrap();
    let platform = Arc::new(Counting::default());
    let started = rivulet_embed::start(
        StartOptions {
            config_path: config.display().to_string(),
            state_dir: dir.join("state").display().to_string(),
            cache_dir: dir.join("cache").display().to_string(),
            runtime_dir: dir.join("run").display().to_string(),
            tun_fd: Some(tun.into_raw_fd()),
            tun_fd_has_utun_header: false,
            network: None,
            packet_writer: None,
            local_network: None,
            announcer: None,
            bind_sockets: false,
            device_name: None,
        },
        platform.clone(),
    );
    let result = started.map(|_| {
        let mut stream = TcpStream::connect_timeout(
            &SocketAddr::new(TARGET.parse().unwrap(), 80),
            Duration::from_secs(10),
        )
        .unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    });
    rivulet_embed::stop();
    let _ = Command::new("ip")
        .args(["rule", "del", "pref", "50"])
        .status();
    let _ = Command::new("ip")
        .args(["route", "flush", "table", TABLE])
        .status();
    let _ = std::fs::remove_dir_all(&dir);
    let response = result.unwrap();
    assert!(response.ends_with("hello"), "{response}");
    assert!(platform.0.load(Ordering::SeqCst) >= 1, "the proxy socket");
}
