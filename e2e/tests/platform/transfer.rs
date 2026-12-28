//! Stalls, speed and path statistics of flows through real sockets: the
//! "internet" namespace loses everything for a while, loses some packets,
//! queues what it sends, or answers requests with pauses between them.
use super::*;
use std::time::Instant;

fn start(remote: &Remote) -> Daemon {
    let mut cfg = config(false);
    cfg.device["inbounds"] = standard_device()["inbounds"].clone();
    cfg.profile["rules"] = json!([]);
    let mut daemon = cfg.spawn_with_files(&[("ca.pem", &remote.ca)]);
    daemon.wait_ready();
    routed(DIRECT);
    daemon
}

/// Changes what the remote's side of the link does to what it sends.
fn netem(remote: &Remote, args: &[&str]) {
    let mut all = vec!["qdisc", "replace", "dev", "up1", "root", "netem"];
    all.extend_from_slice(args);
    remote.run("tc", &all);
}

fn clear(remote: &Remote) {
    remote.run("tc", &["qdisc", "del", "dev", "up1", "root"]);
}

fn request(stream: &mut TcpStream, kib: u32) {
    stream.write_all(&kib.to_be_bytes()).unwrap();
}

/// Reads `kib` KiB, the answer to [`request`].
fn receive(daemon: &Daemon, stream: &mut TcpStream, kib: u32) {
    let mut left = (kib as usize) << 10;
    let mut buf = vec![0u8; SOURCE_CHUNK];
    while left > 0 {
        let n = stream
            .read(&mut buf[..left.min(SOURCE_CHUNK)])
            .unwrap_or_else(|e| {
                let closed = daemon.json(&["flows", "closed"]);
                panic!("{e} with {left} bytes to go: {closed}\n{}", daemon.log())
            });
        assert!(n > 0, "the source closed with {left} bytes to go");
        left -= n;
    }
}

/// The download half of the closed flow to `destination` that brought
/// `kib` KiB, once it ended.
fn download(daemon: &Daemon, destination: &str, kib: u32) -> Value {
    transfer(daemon, destination, kib)["down"].clone()
}

/// The transfer of the closed flow to `destination` that brought `kib`
/// KiB, once it ended.
fn transfer(daemon: &Daemon, destination: &str, kib: u32) -> Value {
    let mut found = Value::Null;
    wait_until("the flow ends", || {
        let closed = daemon.json(&["flows", "closed"]);
        let flow = closed["flows"].as_array().unwrap().iter().find(|f| {
            f["destination"] == destination && f["downloaded_bytes"] == u64::from(kib) << 10
        });
        if let Some(flow) = flow {
            found = flow["transfer"].clone();
        }
        flow.is_some()
    });
    assert!(found["up"].is_null(), "{found}");
    found
}

/// The source's speed in bits per second, which loss only lowers.
const PACED_BPS: u64 = (SOURCE_CHUNK as u64) * 8 * 1000 / 16;

/// Through the TUN and through SOCKS5, a download that loses everything
/// for 3 seconds stalls once, for as long as TCP took to find out; one
/// that loses 3% of its packets is slower but never stalls; and answers
/// to requests with pauses between them are no stalls either.
#[test]
#[ignore = "requires isolated Linux networking"]
fn outages_stall_and_loss_or_pauses_do_not() {
    isolated(|| {
        let remote = remote();
        let daemon = start(&remote);
        let socks = daemon.listen_addr("socks-in");
        let connect = |ip: &str, via_socks: bool| {
            let to: SocketAddr = format!("{ip}:{SOURCE_PORT}").parse().unwrap();
            let stream = if via_socks {
                socks5(socks, to).unwrap()
            } else {
                TcpStream::connect(to).unwrap()
            };
            stream.set_read_timeout(Some(WAIT)).unwrap();
            stream
        };
        for (ip, via_socks) in [(DIRECT, false), (SOCKSED, true)] {
            let to = format!("{ip}:{SOURCE_PORT}");

            // 10 s of streaming, the link down for 3 s from the third.
            let mut stream = connect(ip, via_socks);
            request(&mut stream, 40 << 10);
            let start = Instant::now();
            receive(&daemon, &mut stream, 8 << 10);
            netem(&remote, &["loss", "100%"]);
            thread::sleep(Duration::from_secs(3));
            clear(&remote);
            receive(&daemon, &mut stream, 32 << 10);
            let took = start.elapsed();
            drop(stream);
            let down = download(&daemon, &to, 40 << 10);
            assert_eq!(down["stalls"], 1, "{to}: {down}");
            let stalled = down["stall_ms"].as_u64().unwrap();
            assert!((2800..8000).contains(&stalled), "{to}: {down}");
            assert!(down["unrecovered"].is_null(), "{to}: {down}");
            assert!(
                down["bulk_ms"].as_u64().unwrap() >= 5000,
                "{to}: {down} in {took:?}"
            );
            let rate = down["rate_bps"].as_u64().unwrap();
            assert!(rate > PACED_BPS / 2 && rate < PACED_BPS * 2, "{to}: {down}");
        }

        // Losing 3% of the packets with a 20 ms round trip: TCP slows
        // down but never stops for long.
        netem(&remote, &["delay", "20ms", "loss", "3%"]);
        let mut stream = connect(DIRECT, false);
        request(&mut stream, 3 << 10);
        receive(&daemon, &mut stream, 3 << 10);
        drop(stream);
        clear(&remote);
        let to = format!("{DIRECT}:{SOURCE_PORT}");
        let lossy = transfer(&daemon, &to, 3 << 10);
        assert!(lossy["down"]["stalls"].is_null(), "{lossy}");
        // Each loss puts the segments after it out of order.
        let path = &lossy["path"];
        assert_eq!(path["source"], "tcp", "{lossy}");
        let out_of_order = path["in_out_of_order"].as_u64().unwrap();
        let segments = path["in_segments"].as_u64().unwrap();
        assert!(out_of_order * 100 > segments, "{lossy}");

        // A link slower than the source: a queue builds in front of the
        // download, with no loss.
        netem(&remote, &["delay", "5ms", "rate", "24mbit", "limit", "400"]);
        let mut stream = connect(DIRECT, false);
        request(&mut stream, 20 << 10);
        receive(&daemon, &mut stream, 20 << 10);
        drop(stream);
        clear(&remote);
        let queued = transfer(&daemon, &to, 20 << 10);
        let path = &queued["path"];
        let queue = path["queue_ms"].as_f64().unwrap();
        let base = path["base_rtt_ms"].as_f64().unwrap();
        assert!(queue > 50.0 && queue > 4.0 * base, "{queued}");
        // Waiting in a queue is not loss. A few may still arrive out of
        // order: the system may hand packets of one link to several CPUs.
        let out_of_order = path["in_out_of_order"].as_u64().unwrap();
        let segments = path["in_segments"].as_u64().unwrap();
        assert!(out_of_order * 100 < segments, "{queued}");

        // Six answers of 512 KiB, 1.5 s apart: each pause follows a
        // request.
        let mut stream = connect(SOCKSED, true);
        for _ in 0..6 {
            request(&mut stream, 512);
            receive(&daemon, &mut stream, 512);
            thread::sleep(Duration::from_millis(1500));
        }
        drop(stream);
        let to = format!("{SOCKSED}:{SOURCE_PORT}");
        let answered = download(&daemon, &to, 6 * 512);
        assert!(answered["stalls"].is_null(), "{answered}");
        let table = daemon.ok(&["flows", "closed", "--transfer", "--wide"]);
        assert!(table.contains("DOWN STALLS"), "{table}");
        assert!(table.contains("OUT OF ORDER"), "{table}");
    });
}
