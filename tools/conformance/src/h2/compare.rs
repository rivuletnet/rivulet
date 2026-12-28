//! Compares recordings of the official client and ours, scenario by scenario.
//!
//! Each recording is reduced to named facts about client behaviour. Values
//! that change on every run are normalized first: random padding becomes a
//! validity check against the specified distribution, ports become `PORT`,
//! window increments become threshold classes, and large record payloads
//! (whose size depends on how the application's writes were read) become
//! `>=1024`. Frame interleaving between connections and the position of the
//! SETTINGS ACK are timing-dependent and not compared. Every fact our client
//! produces must have been produced by one of the official runs.
use super::frame::{DATA, GOAWAY, HEADERS, PING, RST, SETTINGS, WINDOW};
use crate::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

type Facts = BTreeMap<String, Value>;

const ALPHABET: &[u8] = b"!\"#$&'()*+,;<>?@";
const MINUTE_US: f64 = 60e6;
/// Chromium's `kDefaultTimeToBufferSmallWindowUpdates` (spdy_session.h:119),
/// less 0.5 s: the recording sees an update when it arrives, and a loaded
/// machine delayed one by 80 ms, which shortened the next gap to 4.93 s.
const WINDOW_TIMER_US: u64 = 4_500_000;

fn load(path: &Path) -> Result<Vec<Value>> {
    fs::read_to_string(path)?
        .lines()
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

fn valid_padding_header(v: &str) -> bool {
    let b = v.as_bytes();
    (16..=32).contains(&b.len())
        && b[..16].iter().all(|c| ALPHABET.contains(c))
        && b[16..].iter().all(|&c| c == b'X')
}

fn normalize_field(name: &str, value: &str) -> String {
    match name {
        ":authority" => match value.rsplit_once(':') {
            Some((host, _)) => format!("{host}:PORT"),
            None => value.to_owned(),
        },
        "padding" if valid_padding_header(value) => "VALID".into(),
        _ => value.to_owned(),
    }
}

fn int(input: &mut &[u8], bits: u8) -> Option<usize> {
    let (&first, rest) = input.split_first()?;
    *input = rest;
    let max = (1usize << bits) - 1;
    let mut v = usize::from(first) & max;
    if v < max {
        return Some(v);
    }
    let mut shift = 0;
    loop {
        let (&b, rest) = input.split_first()?;
        *input = rest;
        v += usize::from(b & 0x7f) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
}

fn string(input: &mut &[u8]) -> Option<(bool, Vec<u8>)> {
    let huffman = input.first()? & 0x80 != 0;
    let len = int(input, 7)?;
    let (bytes, rest) = input.split_at_checked(len)?;
    *input = rest;
    Some((huffman, bytes.to_vec()))
}

/// The HPACK representations of a block, with the values of `masked` field
/// positions replaced by their name.
fn representations(mut block: &[u8], masked: &BTreeMap<usize, String>) -> Option<Vec<String>> {
    let mut out = vec![];
    let mut field = 0;
    while let Some(&first) = block.first() {
        if first & 0x80 != 0 {
            out.push(format!("indexed {}", int(&mut block, 7)?));
            field += 1;
            continue;
        }
        if first & 0xe0 == 0x20 {
            out.push(format!("size update {}", int(&mut block, 5)?));
            continue;
        }
        let (kind, bits) = match first & 0xf0 {
            0x40..=0x70 => ("incremental", 6),
            0x10 => ("never", 4),
            _ => ("without", 4),
        };
        let index = int(&mut block, bits)?;
        let name = if index == 0 {
            let (h, n) = string(&mut block)?;
            format!(" name {}{}", if h { "H" } else { "" }, hex::encode(n))
        } else {
            format!(" name index {index}")
        };
        let (h, value) = string(&mut block)?;
        let value = match masked.get(&field) {
            Some(label) => label.clone(),
            None => hex::encode(value),
        };
        out.push(format!(
            "{kind}{name} value {}{value}",
            if h { "H" } else { "" }
        ));
        field += 1;
    }
    Some(out)
}

// The HPACK block of a HEADERS frame recorded as wire bytes.
fn header_block(record: &Value) -> Option<Vec<u8>> {
    let wire = hex::decode(record["wire_hex"].as_str()?).ok()?;
    let flags = wire[4];
    let mut body = &wire[9..];
    if flags & 8 != 0 {
        let pad = usize::from(*body.first()?);
        body = &body[1..body.len().checked_sub(pad)?];
    }
    if flags & 32 != 0 {
        body = body.get(5..)?;
    }
    Some(body.to_vec())
}

fn window_class(increment: u64, stream: u64) -> &'static str {
    match (stream, increment) {
        (0, i) if i > 64 << 20 => "more than half the connection window",
        (s, i) if s != 0 && i > 32 << 20 => "more than half the stream window",
        _ => "small",
    }
}

#[derive(Default)]
struct Tunnel {
    records: Vec<Value>,
    raw: u64,
    app: u64,
    frames: Vec<u64>,
    first_data_us: Option<u64>,
    reply_us: Option<u64>,
    close: Vec<String>,
    bounds: Vec<(u64, u64, u64)>, // record start offset, size, payload
}

/// A stream the server finished this recently may still be open at the
/// client when it sends the next HEADERS.
const CLOSE_UNCERTAIN_US: u64 = 100_000;

/// Each request's priority field with its dependency checked against
/// Chromium's rule (net/spdy/http2_priority_dependencies.cc,
/// `OnStreamCreation`): a new stream depends on the newest open stream in
/// the lowest weight band at or above its own, or on the root. A stream
/// leaves the graph when it closes at the client (spdy_session.cc:1855),
/// which the recording cannot see exactly: a stream the server finished
/// within [`CLOSE_UNCERTAIN_US`] before the HEADERS arrived may count as
/// open or closed. So the parent is compared as "per rule" when some
/// choice of those streams gives it, and exclusivity and weight as sent.
fn priorities(conn: &[&Value]) -> BTreeMap<u64, String> {
    struct Open {
        id: u64,
        weight: u64,
        client_done_us: Option<u64>,
        server_done_us: Option<u64>,
    }
    impl Open {
        // Closed at the client for certain: the client ended it last (so
        // it knows), or the server ended it last long enough ago.
        fn closed(&self, now: u64) -> bool {
            match (self.client_done_us, self.server_done_us) {
                (Some(c), Some(s)) => c >= s || now.saturating_sub(s) > CLOSE_UNCERTAIN_US,
                _ => false,
            }
        }
        // Possibly closed: both directions ended, the server's last.
        fn ended(&self) -> bool {
            self.client_done_us.is_some() && self.server_done_us.is_some()
        }
    }
    let mut open: Vec<Open> = vec![];
    let mut out = BTreeMap::new();
    for r in conn {
        let (Some(kind), Some(id)) = (r["type"].as_u64(), r["stream"].as_u64()) else {
            continue;
        };
        let us = r["us"].as_u64().unwrap_or_default();
        let flags = r["flags"].as_u64().unwrap_or_default();
        let client = r["direction"] == "client";
        if client && kind == u64::from(HEADERS) && !open.iter().any(|o| o.id == id) {
            let Some(bytes) = r["detail"]["priority_hex"]
                .as_str()
                .and_then(|h| hex::decode(h).ok())
                .filter(|b| b.len() == 5)
            else {
                continue;
            };
            let exclusive = bytes[0] & 0x80 != 0;
            let parent = u64::from(u32::from_be_bytes([
                bytes[0] & 0x7f,
                bytes[1],
                bytes[2],
                bytes[3],
            ]));
            let weight = u64::from(bytes[4]) + 1;
            open.retain(|o| !o.closed(us));
            let uncertain: Vec<usize> = open
                .iter()
                .enumerate()
                .filter(|(_, o)| o.ended())
                .map(|(i, _)| i)
                .take(8)
                .collect();
            let mut allowed = BTreeSet::new();
            for mask in 0u32..(1 << uncertain.len()) {
                let gone = |i: usize| {
                    uncertain
                        .iter()
                        .position(|&u| u == i)
                        .is_some_and(|bit| mask & (1 << bit) != 0)
                };
                let live = || open.iter().enumerate().filter(|(i, _)| !gone(*i));
                let band = live()
                    .filter(|(_, o)| o.weight >= weight)
                    .map(|(_, o)| o.weight)
                    .min();
                let parent = band.and_then(|w| {
                    live()
                        .filter(|(_, o)| o.weight == w)
                        .map(|(_, o)| o.id)
                        .next_back()
                });
                allowed.insert(parent.unwrap_or(0));
            }
            let parent = if allowed.contains(&parent) {
                "per rule".to_owned()
            } else {
                format!("{parent} (rule allows {allowed:?})")
            };
            out.insert(
                id,
                format!("exclusive {exclusive}, parent {parent}, weight {weight}"),
            );
            open.push(Open {
                id,
                weight,
                client_done_us: (flags & 1 != 0).then_some(us),
                server_done_us: None,
            });
            continue;
        }
        let Some(o) = open.iter_mut().find(|o| o.id == id) else {
            continue;
        };
        let reset = kind == u64::from(RST);
        if reset || (flags & 1 != 0 && (kind == u64::from(DATA) || kind == u64::from(HEADERS))) {
            let (mine, theirs) = if client {
                (&mut o.client_done_us, &mut o.server_done_us)
            } else {
                (&mut o.server_done_us, &mut o.client_done_us)
            };
            mine.get_or_insert(us);
            if reset {
                // A reset ends both directions.
                theirs.get_or_insert(us);
            }
        }
    }
    out
}

fn record_facts(t: &Tunnel) -> bool {
    // Frames never straddle records; records of 201..=1023 payload bytes go
    // out in frames of at most 200 bytes; all frames fit one 16 KiB record.
    let mut ok = true;
    let mut offset = 0u64;
    for &len in &t.frames {
        if len > 16375 {
            ok = false;
        }
        if let Some(&(start, size, payload)) = t
            .bounds
            .iter()
            .find(|(s, size, _)| offset >= *s && offset < s + size)
        {
            if offset + len > start + size {
                ok = false;
            }
            if payload > 200 && payload < 1024 && len > 200 {
                ok = false;
            }
        }
        offset += len;
    }
    ok
}

/// Extracts the facts of one recorded trial.
fn facts(records: &[Value]) -> Result<Facts> {
    let mut f = Facts::new();
    let start_us = 0u64;
    let speculative: BTreeSet<u64> = records
        .iter()
        .filter(|r| r["event"] == "peer_eof_before_preface")
        .filter_map(|r| r["connection"].as_u64())
        .collect();
    // Connections in order of their first client frame.
    let mut order: Vec<u64> = vec![];
    for r in records {
        if r["direction"] == "client"
            && let Some(c) = r["connection"].as_u64()
            && !order.contains(&c)
            && !speculative.contains(&c)
        {
            order.push(c);
        }
    }
    f.insert("connections".into(), json!(order.len()));
    // Connections dropped after TLS: a request whose own connection was
    // ready after another request had started a session moves to that
    // session (`HttpProxyConnectJob::DoSpdyProxyCreateStream`). Compared by
    // what the client sent on them and how they relate in time to the used
    // connection they raced: opened after it and before its first request,
    // and before its TLS completed, the condition for a race at all. Whether
    // a race happens is timing: naiveproxy starts the CONNECT only after the
    // SOCKS request, and on a fast machine the preamble's session may be up
    // by then (see `run` for how a race the official runs lack is judged).
    let at = |c: u64, pick: &dyn Fn(&Value) -> bool| {
        records
            .iter()
            .find(|r| r["connection"] == c && pick(r))
            .and_then(|r| r["us"].as_u64())
    };
    let event = |name: &'static str| move |r: &Value| r["event"] == name;
    let first_request = |r: &Value| r["direction"] == "client" && r["type"] == HEADERS;
    let mut dropped = vec![];
    for &c in &speculative {
        let opened = at(c, &event("accepted"));
        let closed = at(c, &event("peer_eof_before_preface"));
        let raced = opened.and_then(|opened| {
            order.iter().enumerate().rev().find_map(|(k, &u)| {
                let used_opened = at(u, &event("accepted"))?;
                let request = at(u, &first_request)?;
                let ready = at(u, &event("tls_established"));
                (used_opened <= opened && opened <= request).then_some((
                    k + 1,
                    request,
                    ready.map(|ready| opened < ready),
                ))
            })
        });
        let eof = records
            .iter()
            .find(|r| r["connection"] == c && r["event"] == "peer_eof_before_preface");
        dropped.push(json!({
            "client TLS records after the ClientHello": eof.map(|r| r["client_records"].clone()),
            "raced connection": raced.map(|(k, _, _)| k),
            "opened before that connection's TLS completed": raced.and_then(|(_, _, before)| before),
            "closed after that connection's first request": raced
                .zip(closed)
                .map(|((_, request, _), closed)| closed >= request),
        }));
    }
    f.insert("connections dropped after TLS".into(), json!(dropped));
    let mut events = vec![];
    for r in records
        .iter()
        .filter(|r| r["connection"] == 0 && r.get("event").is_some())
    {
        let name = r["event"].as_str().unwrap_or_default();
        if name == "driver_stop" {
            continue;
        }
        events.push(match r.get("outcome") {
            Some(o) => json!([name, o]),
            None => json!(name),
        });
        if name == "idle_socks_eof" {
            let tick = (r["us"].as_f64().unwrap_or_default() - start_us as f64) / MINUTE_US;
            f.insert(
                "idle tunnel closed at cleanup tick".into(),
                json!(tick.round() as u64),
            );
        }
    }
    f.insert("driver events".into(), json!(events));
    for (k, &c) in order.iter().enumerate() {
        let k = k + 1;
        let conn: Vec<&Value> = records.iter().filter(|r| r["connection"] == c).collect();
        let client: Vec<&Value> = conn
            .iter()
            .copied()
            .filter(|r| r["direction"] == "client")
            .collect();
        let key = |name: &str| format!("connection {k}: {name}");
        if let Some(p) = conn.iter().find_map(|r| r.get("preface_hex")) {
            f.insert(key("preface"), p.clone());
        }
        f.insert(
            key("first two frames"),
            json!(
                client
                    .iter()
                    .take(2)
                    .map(|r| r["wire_hex"].clone())
                    .collect::<Vec<_>>()
            ),
        );
        if let Some(third) = client.get(2) {
            f.insert(
                key("third frame"),
                json!({"type": third["type"], "stream": third["stream"]}),
            );
        }
        f.insert(
            key("SETTINGS ACKs"),
            json!(
                client
                    .iter()
                    .filter(|r| r["type"] == SETTINGS && r["flags"] == 1)
                    .map(|r| r["wire_hex"].clone())
                    .collect::<Vec<_>>()
            ),
        );
        let priorities = priorities(&conn);
        let mut requests = vec![];
        let mut connects = vec![];
        for r in client.iter().filter(|r| r["type"] == HEADERS) {
            let Some(headers) = r["detail"]["headers"].as_array() else {
                continue;
            };
            let mut masked = BTreeMap::new();
            let fields: Vec<Value> = headers
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    let (n, v) = (
                        h[0].as_str().unwrap_or_default(),
                        h[1].as_str().unwrap_or_default(),
                    );
                    if n == ":authority" || n == "padding" {
                        masked.insert(i, format!("<{n}>"));
                    }
                    json!([n, normalize_field(n, v)])
                })
                .collect();
            let method = headers
                .first()
                .and_then(|h| h[1].as_str())
                .unwrap_or_default();
            if method == "CONNECT" {
                connects.push(r["stream"].as_u64().unwrap_or_default());
            }
            let hpack = header_block(r).and_then(|b| representations(&b, &masked));
            requests.push(json!({
                "stream": r["stream"], "flags": r["flags"],
                "priority": priorities.get(&r["stream"].as_u64().unwrap_or_default()),
                "fields": fields, "hpack": hpack,
            }));
        }
        f.insert(key("requests"), json!(requests));
        f.insert(
            key("client GOAWAY"),
            json!(client.iter().filter(|r| r["type"] == GOAWAY).count()),
        );
        let mut pings = vec![];
        for (i, r) in client.iter().enumerate() {
            if r["type"] == PING {
                let next = client.get(i + 1).map(|n| n["type"].clone());
                pings.push(json!({"flags": r["flags"], "payload": &r["wire_hex"].as_str().unwrap_or_default()[18..], "next frame type": if r["flags"] == 0 { next } else { None }}));
            }
        }
        f.insert(key("PINGs"), json!(pings));
        // Which updates appear depends on throughput: the client returns
        // credit once more than half a window is pending or 5 s after the
        // previous update (spdy_session.cc:3395-3415, spdy_stream.cc:265-292),
        // and a bulk transfer on loopback takes about as long as the timer.
        // So each update is checked against that rule instead of comparing
        // the sequence, plus which levels sent updates at all.
        let mut last: BTreeMap<u64, u64> = BTreeMap::new();
        let mut levels = BTreeSet::new();
        let mut violations = vec![];
        let mut initial = true;
        for r in &client {
            let id = r["stream"].as_u64().unwrap_or_default();
            let us = r["us"].as_u64().unwrap_or_default();
            if r["type"] == HEADERS && id != 0 {
                // A stream's timer starts when the stream is created.
                last.entry(id).or_insert(us);
            }
            if r["type"] != WINDOW {
                continue;
            }
            if std::mem::take(&mut initial) {
                // The connection update in the preface starts its timer.
                last.insert(0, us);
                continue;
            }
            let inc = r["detail"]["increment"].as_u64().unwrap_or_default();
            levels.insert(if id == 0 { "connection" } else { "stream" });
            let since = last.insert(id, us).map(|t| us.saturating_sub(t));
            if window_class(inc, id) == "small"
                && since.is_none_or(|elapsed| elapsed < WINDOW_TIMER_US)
            {
                violations.push(format!(
                    "{} {inc} after {:.2} s",
                    if id == 0 { "connection" } else { "stream" },
                    since.unwrap_or_default() as f64 / 1e6
                ));
            }
        }
        f.insert(key("WINDOW_UPDATE levels after the first"), json!(levels));
        f.insert(
            key("WINDOW_UPDATEs below half a window before 5 s"),
            json!(violations),
        );
        let end = conn.iter().rev().find_map(|r| match r["event"].as_str() {
            Some("peer_eof" | "peer_reset") => {
                Some((r["us"].as_f64().unwrap_or_default(), "closed"))
            }
            _ => None,
        });
        if let Some((us, what)) = end {
            // Long-lived sessions end on a cleanup tick; others at driver stop.
            let stop = records
                .iter()
                .find(|r| r["event"] == "driver_stop")
                .and_then(|r| r["us"].as_f64())
                .unwrap_or(f64::MAX);
            let when = if us < stop {
                json!({"cleanup tick": (us / MINUTE_US).round() as u64})
            } else {
                json!("after driver stop")
            };
            f.insert(key("end"), json!([what, when]));
        }
        // Tunnels.
        let mut tunnels: BTreeMap<u64, Tunnel> =
            connects.iter().map(|&s| (s, Tunnel::default())).collect();
        for r in &conn {
            let Some(s) = r["stream"].as_u64() else {
                continue;
            };
            let Some(t) = tunnels.get_mut(&s) else {
                continue;
            };
            let us = r["us"].as_u64().unwrap_or_default();
            if r["direction"] == "server" {
                if r["type"] == HEADERS && t.reply_us.is_none() {
                    t.reply_us = Some(us);
                }
                continue;
            }
            match r["type"].as_u64() {
                Some(t0) if t0 == u64::from(DATA) => {
                    let len = r["detail"]["data_length"].as_u64().unwrap_or_default();
                    let flags = r["flags"].as_u64().unwrap_or_default();
                    if flags & 8 != 0 {
                        let pad = r["detail"]["h2_padding"].as_u64().unwrap_or_default();
                        let zero = r["wire_hex"].as_str().unwrap_or_default()[20..]
                            .bytes()
                            .all(|b| b == b'0');
                        t.close.push(format!(
                            "padded empty DATA flags {flags} ({})",
                            if len == 0 && (25..=49).contains(&pad) && zero {
                                "valid"
                            } else {
                                "INVALID"
                            }
                        ));
                        continue;
                    }
                    if len == 0 {
                        t.close.push(format!("empty DATA flags {flags}"));
                        continue;
                    }
                    if t.first_data_us.is_none() {
                        t.first_data_us = Some(us);
                    }
                    t.frames.push(len);
                    for rec in r["detail"]["naive"]["records"]
                        .as_array()
                        .into_iter()
                        .flatten()
                    {
                        let n = rec["payload"].as_u64().unwrap_or_default();
                        let p = rec["padding"].as_u64().unwrap_or_default();
                        let valid = if n < 100 {
                            (255 - n..=255).contains(&p)
                        } else {
                            p <= 255
                        } && n + 3 + p <= 65536
                            && rec["zero"] == true;
                        let size = 3 + n + p;
                        t.bounds.push((t.consumed_records_bytes(), size, n));
                        t.app += n;
                        t.records.push(json!([
                            n,
                            if valid {
                                "valid padding"
                            } else {
                                "INVALID padding"
                            }
                        ]));
                    }
                    let raw = r["detail"]["naive"]["raw_bytes"]
                        .as_u64()
                        .unwrap_or_default();
                    t.raw += raw;
                    t.app += raw;
                }
                Some(t0) if t0 == u64::from(RST) => {
                    t.close.push(format!("RST_STREAM {}", r["detail"]["error"]))
                }
                _ => {}
            }
        }
        for (s, t) in tunnels {
            let key = |name: &str| format!("connection {k} stream {s}: {name}");
            f.insert(
                key("first data relative to the 200"),
                json!(match (t.first_data_us, t.reply_us) {
                    (Some(d), Some(r)) if d < r => "before (Fast Open)",
                    (Some(_), Some(_)) => "after",
                    (Some(_), None) => "without a reply",
                    (None, _) => "no data",
                }),
            );
            // How bulk writes are read from the application socket varies, and
            // so do their record sizes; then only the record shape is compared.
            let records: Vec<Value> = if t.app > 65536 {
                t.records
                    .iter()
                    .map(|r| json!(["varies with application reads", r[1]]))
                    .collect()
            } else {
                t.records.clone()
            };
            f.insert(key("records sent"), json!(records));
            f.insert(key("application bytes sent"), json!(t.app));
            f.insert(
                key("raw bytes after the records"),
                json!(if t.app > 65536 {
                    json!("varies")
                } else {
                    json!(t.raw)
                }),
            );
            f.insert(
                key("DATA frame cutting"),
                json!(if record_facts(&t) { "valid" } else { "INVALID" }),
            );
            f.insert(key("closing frames"), json!(t.close));
        }
    }
    Ok(f)
}

impl Tunnel {
    fn consumed_records_bytes(&self) -> u64 {
        self.bounds.iter().map(|(_, size, _)| size).sum()
    }
}

fn trials(dir: &Path) -> Result<BTreeMap<String, Vec<Facts>>> {
    let mut out: BTreeMap<String, Vec<Facts>> = BTreeMap::new();
    let mut paths: Vec<_> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".jsonl") else {
            continue;
        };
        let case = stem.rsplit_once('-').map_or(stem, |(c, _)| c).to_owned();
        out.entry(case).or_default().push(facts(&load(&path)?)?);
    }
    Ok(out)
}

// The first position where two values differ.
fn difference(a: &Value, b: &Value, path: String) -> Option<(String, String, String)> {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                if let Some(d) = difference(p, q, format!("{path}[{i}]")) {
                    return Some(d);
                }
            }
            (x.len() != y.len()).then(|| {
                (
                    format!("{path}.len"),
                    x.len().to_string(),
                    y.len().to_string(),
                )
            })
        }
        (Value::Object(x), Value::Object(y)) => {
            for (k, p) in x {
                match y.get(k) {
                    Some(q) => {
                        if let Some(d) = difference(p, q, format!("{path}.{k}")) {
                            return Some(d);
                        }
                    }
                    None => {
                        return Some((
                            format!("{path}.{k}"),
                            short(&p.to_string()),
                            "<absent>".into(),
                        ));
                    }
                }
            }
            None
        }
        _ if a != b => Some((path, short(&a.to_string()), short(&b.to_string()))),
        _ => None,
    }
}

fn short(v: &str) -> String {
    if v.len() > 160 {
        format!("{}…", &v[..160])
    } else {
        v.to_owned()
    }
}

/// The result of comparing two recording directories.
pub struct Outcome {
    /// Facts compared.
    pub compared: usize,
    /// Scenarios our client recorded.
    pub scenarios: usize,
    /// One description per differing fact.
    pub mismatches: Vec<String>,
}

/// Compares two recording directories and fails on any difference.
pub fn run(official: &Path, ours: &Path) -> Result<()> {
    let Outcome {
        compared,
        scenarios,
        mismatches,
    } = diff(official, ours)?;
    println!(
        "Compared {compared} facts over {scenarios} scenarios; {} mismatches.",
        mismatches.len()
    );
    for m in &mismatches {
        println!("  {m}");
    }
    if mismatches.is_empty() {
        Ok(())
    } else {
        Err(format!("{} facts differ from the official client", mismatches.len()).into())
    }
}

/// A connection race the official runs lack is allowed when every dropped
/// connection was opened before the connection it raced finished TLS: the
/// official client races too whenever its CONNECT starts that early, which
/// depends on the machine's speed. The opposite, no race where the
/// official client raced, is still a difference.
fn race_allowed(key: &str, expected: &BTreeSet<String>, got: Option<&Value>) -> bool {
    key == "connections dropped after TLS"
        && expected.iter().all(|e| e == "[]")
        && got.and_then(Value::as_array).is_some_and(|dropped| {
            !dropped.is_empty()
                && dropped.iter().all(|d| {
                    d["opened before that connection's TLS completed"] == true
                        && d["closed after that connection's first request"] == true
                        && d["client TLS records after the ClientHello"]
                            == json!([[20, 1], [23, 53]])
                })
        })
}

/// Compares two recording directories.
pub fn diff(official: &Path, ours: &Path) -> Result<Outcome> {
    let official = trials(official)?;
    let ours = trials(ours)?;
    let mut mismatches = vec![];
    let mut compared = 0;
    for (case, runs) in &ours {
        let Some(reference) = official.get(case) else {
            mismatches.push(format!("{case}: no official recording"));
            continue;
        };
        let keys: BTreeSet<&String> = reference
            .iter()
            .chain(runs)
            .flat_map(|f| f.keys())
            .collect();
        for key in keys {
            compared += 1;
            let expected: BTreeSet<String> = reference
                .iter()
                .map(|f| f.get(key).map_or("<absent>".into(), Value::to_string))
                .collect();
            for (i, run) in runs.iter().enumerate() {
                let got = run.get(key).map_or("<absent>".into(), Value::to_string);
                if !expected.contains(&got) && !race_allowed(key, &expected, run.get(key)) {
                    let first = reference.iter().find_map(|f| f.get(key));
                    let at = match (first, run.get(key)) {
                        (Some(a), Some(b)) => difference(a, b, String::new()),
                        _ => None,
                    };
                    mismatches.push(format!(
                        "{case} run {}: {key}{}\n    official: {}\n    rivulet:  {}",
                        i + 1,
                        at.map(|(path, a, b)| format!(" at {path}: official {a}, rivulet {b}"))
                            .unwrap_or_default(),
                        expected
                            .iter()
                            .map(|v| short(v))
                            .collect::<Vec<_>>()
                            .join(" | "),
                        short(&got)
                    ));
                }
            }
        }
    }
    Ok(Outcome {
        compared,
        scenarios: ours.len(),
        mismatches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn representations_mask_values() {
        // :method GET indexed, then :authority literal with incremental indexing.
        let block = [0x82, 0x41, 0x03, b'a', b':', b'1'];
        let masked = BTreeMap::from([(1, "<:authority>".to_owned())]);
        assert_eq!(
            representations(&block, &masked).unwrap(),
            ["indexed 2", "incremental name index 1 value <:authority>"]
        );
    }

    fn headers(us: u64, stream: u64, flags: u64, priority: &str) -> Value {
        json!({"us": us, "direction": "client", "type": HEADERS, "stream": stream,
            "flags": flags, "detail": {"priority_hex": priority}})
    }
    fn server(us: u64, kind: u8, stream: u64, flags: u64) -> Value {
        json!({"us": us, "direction": "server", "type": kind, "stream": stream, "flags": flags})
    }

    #[test]
    fn priority_parents_follow_chromiums_rule() {
        // GET 5 (weight 256, END_STREAM), its empty 200, then CONNECT 7
        // (weight 147).
        let run = |answered: u64, parent: &str| {
            let records = [
                headers(1_000, 5, 0x25, "80000000ff"),
                server(answered, HEADERS, 5, 5),
                headers(2_000, 7, 0x24, &format!("{parent}92")),
            ];
            priorities(&records.iter().collect::<Vec<_>>())[&7].clone()
        };
        let ok = "exclusive true, parent per rule, weight 147";
        // Answered just before: stream 5 may or may not be closed yet.
        assert_eq!(run(1_500, "80000005"), ok);
        assert_eq!(run(1_500, "80000000"), ok);
        // Answered long before: it is closed, the root is the only parent.
        let stale = |parent: &str| {
            let records = [
                headers(1_000, 5, 0x25, "80000000ff"),
                server(2_000, HEADERS, 5, 5),
                headers(300_000, 7, 0x24, &format!("{parent}92")),
            ];
            priorities(&records.iter().collect::<Vec<_>>())[&7].clone()
        };
        assert_eq!(stale("80000000"), ok);
        assert!(stale("80000005").contains("rule allows {0}"));
        // An open stream of the same band is the parent.
        let records = [
            headers(1_000, 3, 0x24, "8000000092"),
            headers(2_000, 7, 0x24, "8000000392"),
        ];
        assert_eq!(priorities(&records.iter().collect::<Vec<_>>())[&7], ok);
        let records = [
            headers(1_000, 3, 0x24, "8000000092"),
            headers(2_000, 7, 0x24, "8000000092"),
        ];
        assert!(priorities(&records.iter().collect::<Vec<_>>())[&7].contains("rule allows {3}"));
    }

    #[test]
    fn a_race_the_official_runs_lack_must_follow_the_rule() {
        let key = "connections dropped after TLS";
        let none = BTreeSet::from(["[]".to_owned()]);
        let race = |opened_early: bool| {
            json!([{"client TLS records after the ClientHello": [[20, 1], [23, 53]],
                "raced connection": 2,
                "opened before that connection's TLS completed": opened_early,
                "closed after that connection's first request": true}])
        };
        assert!(race_allowed(key, &none, Some(&race(true))));
        assert!(!race_allowed(key, &none, Some(&race(false))));
        assert!(!race_allowed(key, &none, Some(&json!([]))));
        assert!(!race_allowed("connections", &none, Some(&race(true))));
        // No race where the official client raced stays a difference.
        let raced = BTreeSet::from([race(true).to_string()]);
        assert!(!race_allowed(key, &raced, Some(&json!([]))));
    }

    #[test]
    fn padding_header_check() {
        assert!(valid_padding_header("\"<!<##+(!<\"?&>!(XXXXX"));
        assert!(!valid_padding_header("short"));
        assert_eq!(
            normalize_field(":authority", "127.0.0.1:34129"),
            "127.0.0.1:PORT"
        );
    }
}
