//! The Linux kernel's TCP as the application: kernel sockets connect through
//! a real TUN device to the stack, which echoes or misbehaves on the engine's
//! behalf. They create interfaces and need root, so they are ignored by
//! default; run them in the Linux test VM:
//!
//! ```sh
//! cargo test -p rivulet-netstack --test kernel \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored
//! ```
#![cfg(target_os = "linux")]

use rivulet_core::{
    buf::BufPool,
    offer::{AcceptReply, StreamOffer},
    stream::Duplex,
};
use rivulet_netstack::{
    stack::{Offer, Stack, StackConfig, StackStats},
    tcp::TcpOffer,
};
use rivulet_tun::{Tun, TunConfig, TunQueue};
use std::{
    future::poll_fn,
    io::{ErrorKind, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(30);

/// What the engine does with each accepted connection.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Engine {
    /// Echo everything, close after the application's FIN.
    Echo,
    /// Reject every offer.
    Reject,
    /// Accept, then drop the stream at once (abort).
    Abort,
    /// Accept and read until the end, recording how it ended.
    Drain,
}

/// How each drained connection ended: bytes read and the error, if any.
type Ends = Arc<Mutex<Vec<(usize, Option<ErrorKind>)>>>;

struct Setup {
    stack: Option<Stack<TunQueue>>,
    rt: tokio::runtime::Runtime,
    ends: Ends,
    _tun: Tun,
}
impl Setup {
    fn new(subnet: u8, vnet_hdr: bool, mtu: u16, engine: Engine) -> Self {
        let mut config = TunConfig::default();
        config.addresses = vec![
            format!("10.{subnet}.0.1/24").parse().unwrap(),
            format!("fd00:{subnet}::1/64").parse().unwrap(),
        ];
        config.vnet_hdr = vnet_hdr;
        config.mtu = mtu;
        let tun = Tun::open(&config).unwrap();
        assert_eq!(tun.offload().tcp_gso, vnet_hdr);
        let pool = BufPool::new(256 << 20);
        let queue = tun.queue(0, &pool).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let handle = rt.handle().clone();
        let ends = Arc::new(Mutex::new(Vec::new()));
        let sink_ends = ends.clone();
        let stack = Stack::spawn(
            queue,
            move |offer| {
                if let Offer::Tcp(offer) = offer {
                    handle.spawn(serve(offer, engine, sink_ends.clone()));
                }
            },
            StackConfig::default().with_pool(pool),
        )
        .unwrap();
        Self {
            stack: Some(stack),
            rt,
            ends,
            _tun: tun,
        }
    }
    fn stats(&self) -> StackStats {
        self.stack.as_ref().unwrap().stats()
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        if let Some(stack) = self.stack.take() {
            let _ = stack.stop();
        }
        let _ = &self.rt;
    }
}

async fn serve(offer: TcpOffer, engine: Engine, ends: Ends) {
    if engine == Engine::Reject {
        drop(offer);
        return;
    }
    let Ok(mut d) = Box::new(offer).accept(AcceptReply::new()).await else {
        return;
    };
    match engine {
        Engine::Abort => drop(d),
        Engine::Drain => {
            let mut total = 0;
            let end = loop {
                match poll_fn(|cx| d.recv.as_mut().poll_recv(cx)).await {
                    Ok(Some(buf)) => total += buf.as_slice().len(),
                    Ok(None) => break None,
                    Err(e) => break Some(e.kind()),
                }
            };
            ends.lock().unwrap().push((total, end));
            // Keep the send half until the end was observed, then close.
            let _ = poll_fn(|cx| d.send.as_mut().poll_close(cx)).await;
        }
        Engine::Echo => echo(&mut d).await,
        Engine::Reject => unreachable!(),
    }
}

async fn echo(d: &mut Duplex) {
    loop {
        match poll_fn(|cx| d.recv.as_mut().poll_recv(cx)).await {
            Ok(Some(buf)) => {
                if poll_fn(|cx| d.send.as_mut().poll_ready(cx)).await.is_err() {
                    return;
                }
                let _ = d.send.as_mut().start_send(buf);
            }
            Ok(None) => {
                let _ = poll_fn(|cx| d.send.as_mut().poll_close(cx)).await;
                return;
            }
            Err(_) => return,
        }
    }
}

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

/// Writes `data` from one thread while reading the echo on this one.
fn echo_through(to: SocketAddr, data: Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&to, WAIT).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let len = data.len();
    let expect = data.clone();
    let w = thread::spawn(move || {
        writer.write_all(&data).unwrap();
        writer.shutdown(Shutdown::Write).unwrap();
    });
    let mut got = Vec::with_capacity(len);
    stream.read_to_end(&mut got).unwrap();
    w.join().unwrap();
    assert_eq!(got.len(), len);
    assert!(got == expect, "echoed bytes differ");
}

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn bulk_echo_with_and_without_vnet_hdr() {
    for (i, vnet_hdr) in [false, true].into_iter().enumerate() {
        for mtu in [1500, 9000] {
            let subnet = 160 + i as u8 * 2 + u8::from(mtu == 9000);
            let setup = Setup::new(subnet, vnet_hdr, mtu, Engine::Echo);
            let start = Instant::now();
            echo_through(addr(&format!("10.{subnet}.0.2:5001")), pattern(32 << 20, 1));
            echo_through(
                addr(&format!("[fd00:{subnet}::2]:5001")),
                pattern(8 << 20, 2),
            );
            let stats = setup.stats();
            eprintln!(
                "vnet_hdr {vnet_hdr} mtu {mtu}: {:?}, retransmits {}, local losses {}, \
                 rx {} tx {}",
                start.elapsed(),
                stats.tcp_retransmits,
                stats.tcp_local_losses,
                stats.rx_packets,
                stats.tx_packets
            );
            assert_eq!(stats.tcp_established, 2);
            assert_eq!(stats.rx_bad_checksum, 0);
        }
    }
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn many_concurrent_connections() {
    let setup = Setup::new(170, true, 1500, Engine::Echo);
    let threads: Vec<_> = (0..200)
        .map(|i| {
            thread::spawn(move || {
                let to = if i % 2 == 0 {
                    addr("10.170.0.2:7000")
                } else {
                    addr("[fd00:170::2]:7000")
                };
                echo_through(to, pattern(100_000 + i * 1000, i as u64));
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let stats = setup.stats();
    assert_eq!(stats.tcp_established, 200);
    eprintln!("{stats:?}");
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn rejected_offer_refuses_the_connection() {
    let _setup = Setup::new(171, true, 1500, Engine::Reject);
    let err = TcpStream::connect_timeout(&addr("10.171.0.2:80"), WAIT).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::ConnectionRefused);
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn engine_abort_resets_the_kernel_socket() {
    let _setup = Setup::new(172, true, 1500, Engine::Abort);
    // The reset follows the handshake so closely that the connect call
    // (which checks `SO_ERROR` after the handshake) or the option call may
    // be the one to report it.
    let err = match TcpStream::connect_timeout(&addr("10.172.0.2:80"), WAIT) {
        Err(e) => e,
        Ok(mut stream) => match stream.set_read_timeout(Some(WAIT)) {
            Err(e) => e,
            Ok(()) => stream.read(&mut [0u8; 16]).unwrap_err(),
        },
    };
    assert_eq!(err.kind(), ErrorKind::ConnectionReset);
}

/// Waits until the engine recorded `n` connection ends.
fn wait_ends(setup: &Setup, n: usize) -> Vec<(usize, Option<ErrorKind>)> {
    let deadline = Instant::now() + WAIT;
    loop {
        let ends = setup.ends.lock().unwrap().clone();
        if ends.len() >= n {
            return ends;
        }
        assert!(Instant::now() < deadline, "engine did not see the end");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn kernel_reset_reaches_the_engine() {
    let setup = Setup::new(173, true, 1500, Engine::Drain);
    let stream = TcpStream::connect_timeout(&addr("10.173.0.2:80"), WAIT).unwrap();
    let socket = socket2::Socket::from(stream);
    // Linger zero: close sends RST instead of FIN.
    socket.set_linger(Some(Duration::ZERO)).unwrap();
    let mut stream = TcpStream::from(socket);
    stream.write_all(&[1; 1000]).unwrap();
    thread::sleep(Duration::from_millis(100));
    drop(stream);
    let ends = wait_ends(&setup, 1);
    assert_eq!(ends[0], (1000, Some(ErrorKind::ConnectionReset)));
    assert!(setup.stats().tcp_rst_received >= 1);
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn application_closes_abruptly() {
    let setup = Setup::new(174, true, 1500, Engine::Drain);
    // A process that writes and exits: the kernel closes with FIN.
    let mut stream = TcpStream::connect_timeout(&addr("10.174.0.2:80"), WAIT).unwrap();
    stream.write_all(&pattern(3 << 20, 5)).unwrap();
    drop(stream);
    let ends = wait_ends(&setup, 1);
    assert_eq!(ends[0], (3 << 20, None));
}
