//! Automatic group selection through two loopback HTTP proxies.
mod support;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use support::*;

struct Proxy {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    healthy: Arc<AtomicBool>,
    listener: Option<thread::JoinHandle<()>>,
}

impl Proxy {
    fn start(addr: SocketAddr, delay: Duration) -> Self {
        let listener = TcpListener::bind(addr).unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let healthy = Arc::new(AtomicBool::new(true));
        let state = healthy.clone();
        let listener = thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = state.clone();
                        thread::spawn(move || {
                            if let Err(error) = proxy(stream, delay, &state) {
                                assert!(
                                    matches!(
                                        error.kind(),
                                        io::ErrorKind::Interrupted
                                            | io::ErrorKind::ConnectionReset
                                            | io::ErrorKind::BrokenPipe
                                            | io::ErrorKind::TimedOut
                                            | io::ErrorKind::WouldBlock
                                    ),
                                    "{error}"
                                );
                            }
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        });
        Self {
            addr,
            stop,
            healthy,
            listener: Some(listener),
        }
    }

    fn set_healthy(&self, healthy: bool) {
        self.healthy.store(healthy, Ordering::SeqCst);
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.listener.take().unwrap().join().unwrap();
    }
}

fn head(stream: &mut impl BufRead) -> io::Result<String> {
    let mut request = String::new();
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line)? == 0 || line == "\r\n" {
            return Ok(request);
        }
        request.push_str(&line);
    }
}

fn proxy(stream: TcpStream, delay: Duration, healthy: &AtomicBool) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(WAIT))?;
    let mut client = BufReader::new(stream);
    let request = head(&mut client)?;
    // Fail negotiation while retaining the listening address and older tunnels.
    if !healthy.load(Ordering::SeqCst) {
        return Ok(());
    }
    let Some(authority) = request
        .strip_prefix("CONNECT ")
        .and_then(|r| r.split_whitespace().next())
    else {
        return Ok(());
    };
    let target: SocketAddr = authority.parse().unwrap();
    assert!(target.ip().is_loopback());
    // Port 1 identifies the probe and is served by the proxy itself.
    if target.port() == 1 {
        client
            .get_mut()
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        for _ in 0..2 {
            if !head(&mut client)?.starts_with("HEAD ") {
                return Ok(());
            }
            thread::sleep(delay);
            client
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")?;
        }
    } else {
        let mut upstream = TcpStream::connect(target)?;
        client
            .get_mut()
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        let mut downstream = client.get_ref().try_clone()?;
        let mut upstream_reader = upstream.try_clone()?;
        thread::spawn(move || {
            let _ = io::copy(&mut upstream_reader, &mut downstream);
        });
        let _ = io::copy(&mut client, &mut upstream);
        let _ = upstream.shutdown(std::net::Shutdown::Write);
    }
    Ok(())
}

fn config_for(kind: &str, first: &Proxy, second: &Proxy) -> Value {
    json!({
        "nodes": [
            {"name": "a", "type": "http", "server": first.addr.to_string()},
            {"name": "b", "type": "http", "server": second.addr.to_string()}
        ],
        "groups": [{"name":"auto", "type":kind, "members":["a","b"], "interval":"30s", "idle_timeout":"1m"}],
        "final":"auto",
        "latency_test":{"url":"http://127.0.0.1:1/probe","timeout":"2s"}
    })
}

fn connect_through(daemon: &Daemon, echo: SocketAddr, member: &str) -> TcpStream {
    let mut client = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut client, b"via automatic group");
    let flows = daemon.json(&["flows", "list"]);
    assert!(
        flows["flows"].as_array().unwrap().iter().any(|flow| {
            flow["destination"] == echo.to_string() && flow["route"]["outbound"] == member
        }),
        "missing flow via {member}: {flows}",
    );
    client
}

#[test]
fn fallback_switches_on_failure_then_probes_and_switches_back() {
    let first = Proxy::start("127.0.0.1:0".parse().unwrap(), Duration::ZERO);
    let second = Proxy::start("127.0.0.1:0".parse().unwrap(), Duration::ZERO);
    let mut cfg = config_for("fallback", &first, &second);
    cfg["groups"][0]["interval"] = json!("1h");
    cfg["groups"][0]["idle_timeout"] = json!("2h");
    cfg["latency_test"]["timeout"] = json!("10s");
    let daemon = start_listening(&cfg);
    let echo = echo_server();
    let mut old = connect_through(&daemon, echo, "a");
    wait_until("initial probe", || {
        !daemon.json(&["groups", "list"])["groups"]["auto"]["last_probe_ms"].is_null()
    });
    first.set_healthy(false);
    assert!(socks5(daemon.ports().socks(), echo).is_err());
    wait_until("fallback switching to b", || {
        daemon.json(&["groups", "list"])["groups"]["auto"]["tcp"] == "b"
    });
    roundtrip(&mut old, b"existing tunnel survives");
    drop(old);
    drop(connect_through(&daemon, echo, "b"));

    first.set_healthy(true);
    // The manual probe returns after applying the results to the group.
    daemon.json(&["nodes", "test", "auto"]);
    assert_eq!(
        daemon.json(&["groups", "list"])["groups"]["auto"]["tcp"],
        "a"
    );
    drop(connect_through(&daemon, echo, "a"));
}

#[test]
fn urltest_selects_the_faster_upstream() {
    let slow = Proxy::start("127.0.0.1:0".parse().unwrap(), Duration::from_millis(150));
    let fast = Proxy::start("127.0.0.1:0".parse().unwrap(), Duration::ZERO);
    let daemon = start_listening(&config_for("urltest", &slow, &fast));
    let echo = echo_server();
    drop(connect_through(&daemon, echo, "a"));
    wait_until("urltest switching to b", || {
        daemon.json(&["groups", "list"])["groups"]["auto"]["tcp"] == "b"
    });
    drop(connect_through(&daemon, echo, "b"));
    assert!(daemon.ok(&["groups", "list"]).contains("urltest"));
}
