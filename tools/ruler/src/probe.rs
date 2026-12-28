//! `rivulet-ruler probe`: a continuous HTTP client for resilience
//! measurements.
//!
//! Every `interval` it starts one fresh connection that makes one small
//! HTTP/1.1 round trip (`Connection: close`), without waiting for earlier
//! ones; meanwhile `long` keep-alive connections make one round trip every
//! `long_interval`. A long connection that fails once is closed and never
//! reopened, so whether it is still alive at the end says whether it
//! survived. Every request is written to standard output as one JSON line
//! ([`Record`]) with its start and end on `CLOCK_MONOTONIC` (shared by all
//! processes of the machine) and the wall clock.
//!
//! Standard input takes commands, one per line: `pause` (stop starting
//! requests and wait for those in flight; answered by a `paused` record),
//! `resume`, and `stop` (also end of input). `stop` waits for requests in
//! flight, reports the long connections and ends with an `end` record.

use crate::socks;
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead as _, Write as _},
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
    task::JoinSet,
    time::{Instant, MissedTickBehavior, timeout},
};

/// Largest response head the probe accepts.
const MAX_HEAD: usize = 16 * 1024;

/// Nanoseconds on `CLOCK_MONOTONIC`.
pub fn mono_ns() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// Milliseconds since the Unix epoch.
pub fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// What the probe does.
#[derive(Clone, Debug)]
pub struct ProbeOptions {
    /// SOCKS5 proxy to go through; `None` connects directly (through a TUN).
    pub socks: Option<SocketAddr>,
    /// HTTP host: sent to the proxy as a name, or resolved by the system.
    pub host: String,
    /// HTTP port.
    pub port: u16,
    /// Request path.
    pub path: String,
    /// Text the response body must contain; any 2xx status passes when `None`.
    pub expect: Option<String>,
    /// Pause between fresh connections.
    pub interval: Duration,
    /// Keep-alive connections.
    pub long: u32,
    /// Pause between round trips on a keep-alive connection.
    pub long_interval: Duration,
    /// Limit for one fresh-connection request, name lookup included.
    pub timeout: Duration,
    /// Stop on its own after this long.
    pub duration: Option<Duration>,
    /// Every this many fresh connections, fetch `bulk_bytes` instead (0: never).
    pub bulk_every: u64,
    /// Size of the bulk responses (`GET /bytes/<n>`, served by the ruler's site).
    pub bulk_bytes: u64,
}

/// One line of probe output.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    /// The probe started.
    Start {
        /// Monotonic time.
        mono_ns: u64,
        /// Wall time.
        wall_ms: u64,
    },
    /// One request finished (or failed).
    Request {
        /// `None` for a fresh connection, else the keep-alive connection's index.
        long: Option<u32>,
        /// Sequence number: per fresh connection, or per round on a long one.
        seq: u64,
        /// Monotonic start.
        start_ns: u64,
        /// Monotonic end.
        end_ns: u64,
        /// Wall time at the start.
        wall_ms: u64,
        /// Whether a correct response arrived in time.
        ok: bool,
        /// What failed: the stage and the reason.
        error: Option<String>,
        /// Response body bytes received.
        bytes: u64,
    },
    /// All requests in flight finished; nothing starts until `resume`.
    Paused {
        /// Monotonic time.
        at_ns: u64,
    },
    /// Requests start again.
    Resumed {
        /// Monotonic time.
        at_ns: u64,
    },
    /// The state of a keep-alive connection when the probe stopped.
    Long {
        /// Index.
        index: u32,
        /// Whether it is still open (never failed).
        open: bool,
        /// Start of a round trip still waiting for its response.
        pending_since_ns: Option<u64>,
        /// Successful round trips.
        ok_rounds: u64,
    },
    /// The probe stopped.
    End {
        /// Monotonic time.
        at_ns: u64,
    },
}

fn emit(record: &Record) {
    let line = serde_json::to_string(record).expect("JSON");
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Running,
    Paused,
    Stopped,
}

/// A stream that is either direct or through SOCKS5, connected to the site.
async fn open(options: &ProbeOptions) -> Result<TcpStream, String> {
    match options.socks {
        Some(proxy) => {
            let mut stream = TcpStream::connect(proxy)
                .await
                .map_err(|e| format!("socks connect: {e}"))?;
            let _ = stream.set_nodelay(true);
            socks::connect_host(&mut stream, &options.host, options.port)
                .await
                .map_err(|e| format!("socks: {e}"))?;
            Ok(stream)
        }
        None => {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((options.host.as_str(), options.port))
                    .await
                    .map_err(|e| format!("dns: {e}"))?
                    .collect();
            let addr = addrs
                .iter()
                .find(|a| a.is_ipv4())
                .or(addrs.first())
                .ok_or("dns: no address")?;
            let stream = TcpStream::connect(addr)
                .await
                .map_err(|e| format!("connect: {e}"))?;
            let _ = stream.set_nodelay(true);
            Ok(stream)
        }
    }
}

/// Sends one GET and reads the whole response; returns the body length.
pub async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    host: &str,
    path: &str,
    keep_alive: bool,
    expect: Option<&str>,
) -> Result<u64, String> {
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: rivulet-ruler-probe\r\nConnection: {}\r\n\r\n",
        if keep_alive { "keep-alive" } else { "close" }
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("send: {e}"))?;
    let mut head = Vec::with_capacity(512);
    let mut byte = [0u8; 1024];
    let end = loop {
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if head.len() > MAX_HEAD {
            return Err("http: response head too long".into());
        }
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|e| format!("http: {e}"))?;
        if n == 0 {
            return Err(if head.is_empty() {
                "http: closed before the response".into()
            } else {
                "http: closed inside the response head".into()
            });
        }
        head.extend_from_slice(&byte[..n]);
    };
    let text = String::from_utf8_lossy(&head[..end]).into_owned();
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or("http: bad status line")?;
    let length: Option<u64> = text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse().ok())?
    });
    let mut body = head[end..].to_vec();
    let mut received = body.len() as u64;
    let keep_body = expect.is_some();
    loop {
        if length.is_some_and(|l| received >= l) {
            break;
        }
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|e| format!("http body: {e}"))?;
        if n == 0 {
            if length.is_some() || keep_alive {
                return Err("http: closed inside the body".into());
            }
            break;
        }
        received += n as u64;
        if keep_body && body.len() < MAX_HEAD {
            body.extend_from_slice(&byte[..n]);
        }
    }
    if !(200..300).contains(&status) {
        return Err(format!("status: {status}"));
    }
    if let Some(token) = expect
        && !String::from_utf8_lossy(&body).contains(token)
    {
        return Err("body: unexpected content".into());
    }
    Ok(received)
}

async fn fresh(options: Arc<ProbeOptions>, seq: u64) {
    let (start_ns, wall) = (mono_ns(), wall_ms());
    let bulk = options.bulk_every > 0 && seq % options.bulk_every == options.bulk_every - 1;
    let path = if bulk {
        format!("/bytes/{}", options.bulk_bytes)
    } else {
        options.path.clone()
    };
    let expect = if bulk {
        None
    } else {
        options.expect.as_deref()
    };
    let limit = if bulk {
        options.timeout * 4
    } else {
        options.timeout
    };
    let result = timeout(limit, async {
        let mut stream = open(&options).await?;
        exchange(&mut stream, &options.host, &path, false, expect).await
    })
    .await
    .unwrap_or_else(|_| Err(format!("timeout: {} ms", limit.as_millis())));
    emit(&Record::Request {
        long: None,
        seq,
        start_ns,
        end_ns: mono_ns(),
        wall_ms: wall,
        ok: result.is_ok(),
        bytes: *result.as_ref().unwrap_or(&0),
        error: result.err(),
    });
}

/// Shared state of one keep-alive connection, read when the probe stops.
#[derive(Default)]
struct LongState {
    open: AtomicBool,
    pending_since: AtomicU64,
    ok_rounds: AtomicU64,
    idle: AtomicBool,
}

async fn long(
    options: Arc<ProbeOptions>,
    index: u32,
    state: Arc<LongState>,
    mut control: watch::Receiver<State>,
) {
    let opened = timeout(options.timeout, open(&options)).await;
    let mut stream = match opened {
        Ok(Ok(stream)) => stream,
        other => {
            let error = match other {
                Ok(Err(e)) => e,
                _ => "timeout: opening".into(),
            };
            let now = mono_ns();
            emit(&Record::Request {
                long: Some(index),
                seq: 0,
                start_ns: now,
                end_ns: now,
                wall_ms: wall_ms(),
                ok: false,
                error: Some(error),
                bytes: 0,
            });
            state.idle.store(true, Ordering::SeqCst);
            return;
        }
    };
    state.open.store(true, Ordering::SeqCst);
    for seq in 0.. {
        state.idle.store(true, Ordering::SeqCst);
        loop {
            match *control.borrow_and_update() {
                State::Running => break,
                State::Stopped => return,
                State::Paused => {}
            }
            if control.changed().await.is_err() {
                return;
            }
        }
        state.idle.store(false, Ordering::SeqCst);
        let (start_ns, wall) = (mono_ns(), wall_ms());
        state.pending_since.store(start_ns, Ordering::SeqCst);
        let result = exchange(
            &mut stream,
            &options.host,
            &options.path,
            true,
            options.expect.as_deref(),
        )
        .await;
        state.pending_since.store(0, Ordering::SeqCst);
        let ok = result.is_ok();
        emit(&Record::Request {
            long: Some(index),
            seq,
            start_ns,
            end_ns: mono_ns(),
            wall_ms: wall,
            ok,
            bytes: *result.as_ref().unwrap_or(&0),
            error: result.err(),
        });
        if !ok {
            state.open.store(false, Ordering::SeqCst);
            state.idle.store(true, Ordering::SeqCst);
            return;
        }
        state.ok_rounds.fetch_add(1, Ordering::SeqCst);
        state.idle.store(true, Ordering::SeqCst);
        let _ = timeout(options.long_interval, async {
            while control.changed().await.is_ok() {
                if *control.borrow() == State::Stopped {
                    break;
                }
            }
        })
        .await;
    }
}

/// Runs the probe until `stop`, end of input or `duration`.
pub fn run(options: ProbeOptions) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    let (control, watcher) = watch::channel(State::Running);
    let (notify_tx, mut notify) = tokio::sync::mpsc::unbounded_channel::<String>();
    {
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let line = line.trim().to_owned();
                if line.is_empty() {
                    continue;
                }
                if notify_tx.send(line).is_err() {
                    return;
                }
            }
            let _ = notify_tx.send("stop".into());
        });
    }
    let options = Arc::new(options);
    runtime.block_on(async move {
        emit(&Record::Start {
            mono_ns: mono_ns(),
            wall_ms: wall_ms(),
        });
        let states: Vec<Arc<LongState>> = (0..options.long)
            .map(|_| Arc::new(LongState::default()))
            .collect();
        let mut longs = JoinSet::new();
        for (index, state) in states.iter().enumerate() {
            longs.spawn(long(
                options.clone(),
                index as u32,
                state.clone(),
                watcher.clone(),
            ));
        }
        let mut fresh_set = JoinSet::new();
        let mut ticker = tokio::time::interval(options.interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let deadline = options.duration.map(|d| Instant::now() + d);
        let mut seq = 0u64;
        let mut state = State::Running;
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        break;
                    }
                    if state == State::Running {
                        fresh_set.spawn(fresh(options.clone(), seq));
                        seq += 1;
                    }
                    while fresh_set.try_join_next().is_some() {}
                }
                command = notify.recv() => {
                    match command.as_deref() {
                        Some("pause") => {
                            state = State::Paused;
                            let _ = control.send(State::Paused);
                            while fresh_set.join_next().await.is_some() {}
                            // Long round trips in flight finish (or time out) too.
                            let until = Instant::now() + options.timeout;
                            while Instant::now() < until
                                && !states.iter().all(|s| s.idle.load(Ordering::SeqCst))
                            {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                            emit(&Record::Paused { at_ns: mono_ns() });
                        }
                        Some("resume") => {
                            state = State::Running;
                            let _ = control.send(State::Running);
                            ticker.reset_immediately();
                            emit(&Record::Resumed { at_ns: mono_ns() });
                        }
                        Some("stop") | None => break,
                        Some(_) => {}
                    }
                }
            }
        }
        while fresh_set.join_next().await.is_some() {}
        let _ = control.send(State::Stopped);
        // Round trips still waiting are reported as pending, not waited for.
        tokio::time::sleep(Duration::from_millis(50)).await;
        longs.abort_all();
        for (index, s) in states.iter().enumerate() {
            let pending = s.pending_since.load(Ordering::SeqCst);
            emit(&Record::Long {
                index: index as u32,
                open: s.open.load(Ordering::SeqCst),
                pending_since_ns: (pending != 0).then_some(pending),
                ok_rounds: s.ok_rounds.load(Ordering::SeqCst),
            });
        }
        emit(&Record::End { at_ns: mono_ns() });
    });
    runtime.shutdown_timeout(Duration::from_millis(100));
    Ok(())
}

/// Finds sleeps in probe output, where no fresh request started for longer
/// than `gap_s`, and reports for each wake how requests recovered (within
/// the next 60 s).
pub fn wake_report(records: &[Record], gap_s: u64) -> String {
    use std::fmt::Write as _;
    struct Req {
        long: Option<u32>,
        wall: u64,
        ms: u64,
        ok: bool,
    }
    let reqs: Vec<Req> = records
        .iter()
        .filter_map(|r| match r {
            Record::Request {
                long,
                start_ns,
                end_ns,
                wall_ms,
                ok,
                ..
            } => Some(Req {
                long: *long,
                wall: *wall_ms,
                ms: end_ns.saturating_sub(*start_ns) / 1_000_000,
                ok: *ok,
            }),
            _ => None,
        })
        .collect();
    let mut fresh: Vec<&Req> = reqs.iter().filter(|r| r.long.is_none()).collect();
    fresh.sort_by_key(|r| r.wall);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} fresh requests, {} failed; {} keep-alive round trips",
        fresh.len(),
        fresh.iter().filter(|r| !r.ok).count(),
        reqs.len() - fresh.len()
    );
    let mut wakes = 0;
    for pair in fresh.windows(2) {
        let (before, after) = (pair[0], pair[1]);
        if after.wall.saturating_sub(before.wall) <= gap_s * 1000 {
            continue;
        }
        wakes += 1;
        let wake = after.wall;
        let window: Vec<&&Req> = fresh
            .iter()
            .filter(|r| r.wall >= wake && r.wall < wake + 60_000)
            .collect();
        let recovered = window
            .iter()
            .filter(|r| r.ok)
            .map(|r| r.wall + r.ms)
            .min()
            .map_or("not within 60 s".to_owned(), |end| {
                format!("{} ms", end.saturating_sub(wake))
            });
        let spanning = fresh
            .iter()
            .filter(|r| r.wall <= before.wall && r.wall + r.ms > wake)
            .count();
        let mut longs = String::new();
        let indices: std::collections::BTreeSet<u32> = reqs.iter().filter_map(|r| r.long).collect();
        for i in indices {
            let first_after = reqs
                .iter()
                .filter(|r| r.long == Some(i) && r.wall + r.ms >= wake)
                .min_by_key(|r| r.wall);
            let state = match first_after {
                Some(r) if r.ok => "alive",
                Some(_) => "failed",
                None => "no round",
            };
            let _ = write!(longs, " {i}:{state}");
        }
        let _ = writeln!(
            out,
            "sleep of {:.0} s ending at wall {} ms: recovery {recovered}; {} of {} requests in the next 60 s failed; first request {} ms; {spanning} spanned the sleep; keep-alive{longs}",
            (wake - before.wall) as f64 / 1000.0,
            wake,
            window.iter().filter(|r| !r.ok).count(),
            window.len(),
            window.first().map_or(0, |r| r.ms),
        );
    }
    if wakes == 0 {
        let _ = writeln!(out, "no gap longer than {gap_s} s: no sleep seen");
    }
    out
}

/// Parses probe output, skipping lines that are not records.
pub fn parse(text: &str) -> Vec<Record> {
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn exchange_reads_a_response() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            let n = server.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            server
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                .await
                .unwrap();
            let n = server.read(&mut buf).await.unwrap();
            server
                .write_all(b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            (request, String::from_utf8_lossy(&buf[..n]).into_owned())
        });
        assert_eq!(
            exchange(&mut client, "site.test", "/", true, Some("hell")).await,
            Ok(5)
        );
        assert_eq!(
            exchange(&mut client, "site.test", "/", true, None).await,
            Err("status: 302".into())
        );
        let (first, _) = server.await.unwrap();
        assert!(first.starts_with("GET / HTTP/1.1\r\nHost: site.test\r\n"));
        assert!(first.contains("Connection: keep-alive"));
    }

    #[test]
    fn wake_report_finds_a_sleep() {
        let req = |long, wall: u64, ms: u64, ok| Record::Request {
            long,
            seq: 0,
            start_ns: wall * 1_000_000,
            end_ns: (wall + ms) * 1_000_000,
            wall_ms: wall,
            ok,
            error: None,
            bytes: 0,
        };
        let records = vec![
            req(None, 1000, 10, true),
            req(None, 1100, 10, true),
            req(Some(0), 1050, 5, true),
            req(None, 61_100, 3000, false),
            req(None, 61_200, 500, true),
            req(Some(0), 61_300, 5, false),
        ];
        let text = wake_report(&records, 5);
        assert!(text.contains("sleep of 60 s"), "{text}");
        assert!(text.contains("recovery 600 ms"), "{text}");
        assert!(text.contains("1 of 2 requests"), "{text}");
        assert!(text.contains("0:failed"), "{text}");
        assert!(wake_report(&records[..2], 5).contains("no sleep seen"));
    }

    #[test]
    fn records_round_trip() {
        let r = Record::Request {
            long: Some(1),
            seq: 2,
            start_ns: 3,
            end_ns: 4,
            wall_ms: 5,
            ok: false,
            error: Some("timeout: 5000 ms".into()),
            bytes: 0,
        };
        let line = serde_json::to_string(&r).unwrap();
        assert_eq!(parse(&format!("noise\n{line}\n")), vec![r]);
    }
}
