//! A measurement forwarder, Linux only: creates a TUN device, runs the
//! stack on it, accepts every TCP offer and connects it straight to the
//! offer's destination (or to `--override` with the same port), relaying
//! both ways. No engine, routing or encryption: it measures the stack plus
//! the kernel loopback, the way tun-bench measures its candidates.
//!
//! ```sh
//! sudo target/release/examples/forward --name tun-bench --address 198.18.0.1/29 \
//!     --mtu 9000 --override 127.0.0.1
//! ```
//!
//! Options: `--name`, `--address` (repeatable), `--mtu`, `--no-vnet-hdr`,
//! `--override <ip>`, `--workers <n>` (tokio threads for the relays),
//! `--stats` (print the stack's counters every second). It runs until killed;
//! the device disappears with the process.

#[cfg(target_os = "linux")]
fn main() {
    if let Err(e) = linux::run() {
        eprintln!("forward: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("forward: Linux only");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
mod linux {
    use rivulet_core::{
        buf::BufPool,
        error::{FlowError, FlowErrorKind},
        offer::{AcceptReply, StreamOffer},
        stream::Duplex,
    };
    use rivulet_netstack::{
        stack::{Offer, Stack, StackConfig},
        tcp::TcpOffer,
    };
    use rivulet_tun::{Tun, TunConfig};
    use std::{future::poll_fn, net::IpAddr, net::SocketAddr, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };

    /// Bytes read from an outbound socket per chunk.
    const CHUNK: usize = 64 << 10;

    struct Args {
        config: TunConfig,
        target: Option<IpAddr>,
        workers: usize,
        stats: bool,
    }

    fn args() -> Result<Args, String> {
        let mut config = TunConfig::default();
        config.headroom = 64;
        let mut args = Args {
            config,
            target: None,
            workers: 3,
            stats: false,
        };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            let mut value = || it.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--name" => args.config.name = Some(value()?),
                "--address" => args
                    .config
                    .addresses
                    .push(value()?.parse().map_err(|e| format!("--address: {e}"))?),
                "--mtu" => args.config.mtu = value()?.parse().map_err(|e| format!("--mtu: {e}"))?,
                "--no-vnet-hdr" => args.config.vnet_hdr = false,
                "--override" => {
                    args.target = Some(value()?.parse().map_err(|e| format!("--override: {e}"))?)
                }
                "--workers" => {
                    args.workers = value()?.parse().map_err(|e| format!("--workers: {e}"))?
                }
                "--stats" => args.stats = true,
                other => return Err(format!("unknown option {other}")),
            }
        }
        Ok(args)
    }

    pub(super) fn run() -> Result<(), String> {
        let args = args()?;
        let tun = Tun::open(&args.config).map_err(|e| e.to_string())?;
        let pool = BufPool::new(256 << 20);
        let queue = tun.queue(0, &pool).ok_or("no queue")?;
        eprintln!(
            "forward: {} mtu {} offload {:?}",
            tun.name(),
            tun.mtu(),
            tun.offload()
        );
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(args.workers.max(1))
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let handle = rt.handle().clone();
        let target = args.target;
        let relay_pool = pool.clone();
        let stack = Stack::spawn(
            queue,
            move |offer| match offer {
                Offer::Tcp(offer) => {
                    handle.spawn(relay(offer, target, relay_pool.clone()));
                }
                Offer::Udp(offer) => drop(offer),
                Offer::Echo(offer) => drop(offer),
                Offer::Ip(offer) => drop(offer),
            },
            StackConfig::default().with_pool(pool),
        )
        .map_err(|e| e.to_string())?;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if args.stats {
                eprintln!("{:?}", stack.stats());
            }
        }
    }

    async fn relay(offer: TcpOffer, target: Option<IpAddr>, pool: BufPool) {
        let destination = offer.destination();
        let to = SocketAddr::new(target.unwrap_or(destination.ip()), destination.port());
        let stream = match TcpStream::connect(to).await {
            Ok(stream) => stream,
            Err(e) => {
                let reason = FlowError::new(FlowErrorKind::Io, e.to_string());
                Box::new(offer).reject(reason).await;
                return;
            }
        };
        let _ = stream.set_nodelay(true);
        let Ok(Duplex { mut recv, mut send }) = Box::new(offer).accept(AcceptReply::new()).await
        else {
            return;
        };
        let (mut rd, mut wr) = stream.into_split();
        let upload = async move {
            loop {
                match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
                    Ok(Some(buf)) => {
                        if wr.write_all(buf.as_slice()).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => {
                        let _ = wr.shutdown().await;
                        return;
                    }
                    Err(_) => return,
                }
            }
        };
        let download = async move {
            loop {
                let mut buf = pool.allocate(0, CHUNK, 0);
                let n = match rd.read(buf.spare_mut()).await {
                    Ok(0) | Err(_) => {
                        let _ = poll_fn(|cx| send.as_mut().poll_close(cx)).await;
                        return;
                    }
                    Ok(n) => n,
                };
                buf.commit(n);
                if poll_fn(|cx| send.as_mut().poll_ready(cx)).await.is_err()
                    || send.as_mut().start_send(buf).is_err()
                {
                    return;
                }
            }
        };
        tokio::join!(upload, download);
    }
}
