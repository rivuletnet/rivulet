//! The table of problems worth attention through the real daemon: a
//! loopback HTTP proxy node that stops working while another one works,
//! connections through the SOCKS inbound, and what `attention.list` and
//! the `attention_*` events say, across a restart.
mod support;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    thread,
    time::{Duration, Instant},
};
use support::*;

/// A loopback HTTP proxy that, while unhealthy, closes each connection
/// after reading its request.
struct Proxy {
    addr: SocketAddr,
    healthy: Arc<AtomicBool>,
}

impl Proxy {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let healthy = Arc::new(AtomicBool::new(true));
        let state = healthy.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = state.clone();
                thread::spawn(move || {
                    let _ = serve(stream, &state);
                });
            }
        });
        Self { addr, healthy }
    }

    fn set_healthy(&self, healthy: bool) {
        self.healthy.store(healthy, Ordering::SeqCst);
    }
}

fn serve(stream: TcpStream, healthy: &AtomicBool) -> io::Result<()> {
    stream.set_read_timeout(Some(WAIT))?;
    let mut client = BufReader::new(stream);
    let mut request = String::new();
    loop {
        let mut line = String::new();
        if client.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        request.push_str(&line);
    }
    if !healthy.load(Ordering::SeqCst) {
        return Ok(());
    }
    let Some(target) = request
        .strip_prefix("CONNECT ")
        .and_then(|r| r.split_whitespace().next())
        .and_then(|a| a.parse::<SocketAddr>().ok())
    else {
        return Ok(());
    };
    let mut upstream = TcpStream::connect(target)?;
    client
        .get_mut()
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    let mut downstream = client.get_ref().try_clone()?;
    let mut reader = upstream.try_clone()?;
    thread::spawn(move || {
        let _ = io::copy(&mut reader, &mut downstream);
    });
    let _ = io::copy(&mut client, &mut upstream);
    let _ = upstream.shutdown(std::net::Shutdown::Write);
    Ok(())
}

/// `a`, chosen in the manual group, carries everything but the
/// connections to `b_port`, which go through `b`.
fn profile(a: &Proxy, b: &Proxy, b_port: u16) -> Value {
    json!({
        "nodes": [
            {"name": "a", "type": "http", "server": a.addr.to_string()},
            {"name": "b", "type": "http", "server": b.addr.to_string()},
        ],
        "groups": [{"name": "proxy", "members": ["a", "b"]}],
        "rules": [{"port": b_port, "to": "b"}],
        "final": "proxy",
    })
}

/// The `attention_*` events of a running `rivulet events --json`, as
/// `raised node_down:a`.
fn attention_events(daemon: &Daemon) -> (StreamingChild, Receiver<String>) {
    daemon.stream(&[
        "events",
        "--json",
        "--kind",
        "attention_raised,attention_updated,attention_resolved",
    ])
}

/// The next `attention_*` event within `limit`, as `raised node_down:a`
/// or `resolved node_down:a recovered`, while `poke` keeps running.
fn next_event(lines: &Receiver<String>, limit: Duration, mut poke: impl FnMut()) -> String {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(line) = lines.recv_timeout(Duration::from_millis(100)) {
            let event: Value = serde_json::from_str(&line).unwrap();
            let event = &event["event"];
            let kind = event["kind"].as_str().unwrap();
            let data = &event["data"];
            let mut text = format!(
                "{} {}",
                kind.trim_start_matches("attention_"),
                data["key"].as_str().unwrap()
            );
            if let Some(ended) = data["ended"].as_str() {
                text = format!("{text} {ended}");
            }
            return text;
        }
        assert!(Instant::now() < deadline, "no attention event");
        poke();
    }
}

/// Every `attention_*` event that arrives within `quiet`.
fn drain(lines: &Receiver<String>, quiet: Duration) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(line) = lines.recv_timeout(quiet) {
        out.push(line);
    }
    out
}

/// The conclusions that hold, as `node_down:a`.
fn keys(daemon: &Daemon) -> Vec<String> {
    daemon
        .json(&["networks", "conclusions"])
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            format!(
                "{}:{}",
                c["kind"].as_str().unwrap(),
                c["object"]["name"].as_str().unwrap()
            )
        })
        .collect()
}

fn wait_for_network(daemon: &Daemon) {
    wait_until("the network to be known", || {
        let status = daemon.json(&["status"]);
        !status["network"].is_null() && status["network_resolving"] != true
    });
}

#[test]
fn a_node_that_stops_working_is_raised_once_and_resolved_when_it_works() {
    let a = Proxy::start();
    let b = Proxy::start();
    let echo = echo_server();
    let via_b = echo_server();
    let mut daemon = start_listening(&profile(&a, &b, via_b.port()));
    wait_for_network(&daemon);
    let (events, lines) = attention_events(&daemon);
    // `b` works: the network does.
    let works = |daemon: &Daemon| {
        let mut client = socks5(daemon.ports().socks(), via_b).unwrap();
        roundtrip(&mut client, b"through b");
    };
    works(&daemon);
    a.set_healthy(false);

    // Connections through `a` fail from two connections ten seconds apart.
    let started = Instant::now();
    let mut last = None::<Instant>;
    let failing = |daemon: &Daemon, last: &mut Option<Instant>| {
        if last.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
            *last = Some(Instant::now());
            works(daemon);
            assert!(socks5(daemon.ports().socks(), echo).is_err());
        }
    };
    let raised = next_event(&lines, Duration::from_secs(20), || {
        failing(&daemon, &mut last);
    });
    assert_eq!(raised, "raised node_down:a");
    assert!(started.elapsed() < Duration::from_secs(20));
    let items = daemon.json(&["networks", "conclusions"]);
    let item = &items[0];
    assert_eq!(item["kind"], "node_down", "{items}");
    assert_eq!(item["level"], "needs_you");
    assert_eq!(item["args"]["outbound"], "a");
    assert_eq!(item["args"]["group"], "proxy");
    assert!(item["evidence"]["count"].as_u64().unwrap() >= 3, "{items}");
    let status = daemon.ok(&["status"]);
    assert!(
        status
            .lines()
            .any(|l| l.starts_with("needs you  a unreachable")),
        "{status}"
    );
    assert!(
        status.contains("a unreachable: run `rivulet groups select proxy <node>`"),
        "{status}"
    );

    // A restart reads the item back without announcing it again, also as
    // connections through `a` keep failing.
    let file = daemon.path("state/attention.json");
    wait_until("the table saved", || {
        std::fs::read_to_string(&file).is_ok_and(|t| t.contains("node_down"))
    });
    drop(events);
    daemon.signal(Signal::TERM);
    daemon.wait_exit(WAIT);
    daemon.respawn(&[]);
    daemon.wait_ready();
    wait_for_network(&daemon);
    let (_events, lines) = attention_events(&daemon);
    assert_eq!(keys(&daemon), ["node_down:a"]);
    let mut last = None::<Instant>;
    let until = Instant::now() + Duration::from_secs(12);
    while Instant::now() < until {
        failing(&daemon, &mut last);
        thread::sleep(Duration::from_millis(100));
    }
    let after: Vec<String> = drain(&lines, Duration::from_millis(300));
    assert!(
        !after.iter().any(|l| l.contains("attention_raised")),
        "{after:?}"
    );
    assert_eq!(keys(&daemon), ["node_down:a"]);

    // A connection through `a` that works resolves it.
    a.set_healthy(true);
    let mut client = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut client, b"through a again");
    assert_eq!(
        next_event(&lines, WAIT, || {}),
        "resolved node_down:a recovered"
    );
    assert!(keys(&daemon).is_empty());
}
