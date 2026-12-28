//! DNS against other people's software: CoreDNS serves a zone over UDP,
//! TCP, TLS and HTTPS, Rivulet asks it through its `udp`, `tcp`, `dot` and
//! `doh` servers, and q asks Rivulet's `dns` inbound. What q gets through
//! Rivulet must be what it gets from CoreDNS itself. `rivulet-conformance
//! fetch clients` installs the pinned programs.
mod support;
use serde_json::{Value, json};
use std::{fmt::Write as _, fs, net::SocketAddr, process::Command, thread};
use support::{
    Daemon, FixtureConfig, naive,
    program::{Program, fixture, free_port},
    wait_until,
};

/// The record types asked for, with a name that has them in every zone.
const RECORDS: [(&str, &str); 22] = [
    ("A", "a"),
    ("AAAA", "aaaa"),
    ("A", "alias"),
    ("AAAA", "alias"),
    ("CNAME", "alias"),
    ("A", "any.wild"),
    ("MX", "mx"),
    ("TXT", "txt"),
    ("SRV", "_svc._tcp"),
    ("CAA", "caa"),
    ("PTR", "ptr"),
    ("NAPTR", "naptr"),
    ("HTTPS", "https"),
    ("SVCB", "svcb"),
    ("TLSA", "_443._tcp"),
    ("SSHFP", "sshfp"),
    ("DS", "child"),
    ("65280", "private"),
    ("NS", ""),
    ("SOA", ""),
    // No such name, and a name without the type.
    ("A", "missing"),
    ("MX", "a"),
];
const TRANSPORTS: [&str; 4] = ["udp", "tcp", "dot", "doh"];

/// The zone, relative to whichever origin it is served under. `mid` needs
/// more than the 512 bytes of plain DNS over UDP, `big` more than the 1232
/// Rivulet accepts, and `huge` nearly fills a TCP message.
fn zone() -> String {
    let mut zone = String::from(
        r#"$TTL 300
@ IN SOA ns admin 7 3600 600 86400 60
@ IN NS ns
ns IN A 192.0.2.53
a IN A 192.0.2.1
a IN A 192.0.2.2
aaaa IN AAAA 2001:db8::1
alias IN CNAME both
both IN A 192.0.2.3
both IN AAAA 2001:db8::3
*.wild IN A 192.0.2.4
mx IN MX 10 a
mx IN MX 20 aaaa
txt IN TXT "one two" "three" "quote \" and \200"
_svc._tcp IN SRV 1 2 443 a
caa IN CAA 0 issue "ca.test"
ptr IN PTR a
naptr IN NAPTR 100 10 "u" "E2U+sip" "!^.*$!sip:x@y.test!" .
https IN HTTPS 1 . alpn="h2,h3" ipv4hint=192.0.2.1 ipv6hint=2001:db8::1
svcb IN SVCB 1 a port=853 key65333="ex"
_443._tcp IN TLSA 3 1 1 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
sshfp IN SSHFP 4 2 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
child IN NS a
child IN DS 1 13 2 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
private IN TYPE65280 \# 4 01020304
"#,
    );
    for (name, count) in [("mid", 4), ("big", 20), ("huge", 270)] {
        for i in 0..count {
            writeln!(zone, "{name} IN TXT \"{i:03}{}\"", "x".repeat(200)).unwrap();
        }
    }
    zone
}

struct CoreDns {
    program: Option<Program>,
    dir: tempfile::TempDir,
    ca: String,
    /// Ports of plain DNS, TLS and HTTPS.
    plain: u16,
    tls: u16,
    https: u16,
}
impl CoreDns {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (ca, leaf, key) = naive::pki();
        let (plain, tls, https) = (free_port(), free_port(), free_port());
        let zones: String = TRANSPORTS.iter().map(|t| format!(" {t}.test")).collect();
        let mut corefile = String::new();
        for (scheme, port, tls) in [
            ("dns", plain, ""),
            ("tls", tls, "tls leaf.pem key.pem"),
            ("https", https, "tls leaf.pem key.pem"),
        ] {
            write!(
                corefile,
                "{scheme}://.:{port} {{\n bind 127.0.0.1\n {tls}\n log . \"{scheme} {{proto}} {{type}} {{name}}\"\n file zone{zones}\n}}\n"
            )
            .unwrap();
        }
        for (name, content) in [
            ("leaf.pem", leaf),
            ("key.pem", key),
            ("zone", zone().into()),
            ("Corefile", corefile.into()),
        ] {
            fs::write(dir.path().join(name), content).unwrap();
        }
        let mut server = Self {
            program: None,
            dir,
            ca,
            plain,
            tls,
            https,
        };
        server.run();
        server
    }
    /// Starts the program, again if it runs already.
    fn run(&mut self) {
        self.program = None;
        let program = Program::start(
            Command::new(fixture("coredns")).current_dir(self.dir.path()),
            &self.log_file(),
        );
        // Printed once every listener is up.
        wait_until("CoreDNS to start", || program.log().contains("CoreDNS-"));
        self.program = Some(program);
    }
    fn log_file(&self) -> std::path::PathBuf {
        self.dir.path().join("log")
    }
    /// The logged queries for `name`, as `<scheme> <protocol> <type> <name>`.
    fn queries(&self, name: &str) -> Vec<String> {
        let log = fs::read_to_string(self.log_file()).unwrap();
        log.lines()
            .filter_map(|l| l.strip_prefix("[INFO] "))
            .filter(|l| l.ends_with(&format!(" {name}.")))
            .map(str::to_owned)
            .collect()
    }
    /// A daemon resolving `<transport>.test` through CoreDNS over that
    /// transport, with a DNS inbound.
    fn daemon(&self, changes: impl FnOnce(&mut Value)) -> Daemon {
        let tls = json!({"certificate": self.ca});
        let mut profile = json!({
            "dns": {
                "servers": [
                    {"name": "udp", "type": "udp", "server": "127.0.0.1", "port": self.plain},
                    {"name": "tcp", "type": "tcp", "server": "127.0.0.1", "port": self.plain},
                    {"name": "dot", "type": "dot", "server": "127.0.0.1", "port": self.tls, "tls": tls},
                    {"name": "doh", "type": "doh", "server": "127.0.0.1", "port": self.https, "tls": tls},
                ],
                "rules": TRANSPORTS.map(|t| json!({"domain_suffix": format!("{t}.test"), "server": t})),
                "final": "udp",
                "suppress_https_records": false
            },
            "final": "direct"
        });
        changes(&mut profile);
        FixtureConfig {
            device: json!({"inbounds": [
                {"name": "dns-in", "type": "dns", "listen": "127.0.0.1", "listen_port": 0}
            ]}),
            profile,
        }
        .start()
    }
}

/// q's view of one answer, and its debug log.
fn ask(server: SocketAddr, record: &str, name: &str, options: &[&str]) -> (Value, String) {
    let out = Command::new(fixture("q"))
        .env_clear()
        .args(["--format=json", "--all", "--verbose"])
        .args([format!("--server={server}"), format!("--type={record}")])
        .arg(format!("--qname={name}"))
        .args(options)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{record} {name} {options:?}: {log}");
    let reply: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{record} {name}: {e}: {log}"));
    (reply[0]["replies"][0].clone(), log)
}

/// Response code, answers and authority without what may differ on the way:
/// TTLs count down in the cache, lengths depend on name compression, and
/// the order of records means nothing.
fn content(reply: &Value) -> Value {
    let section = |name: &str| {
        let mut records = reply[name].as_array().cloned().unwrap_or_default();
        for record in &mut records {
            let header = record["hdr"].as_object_mut().unwrap();
            assert!(header.remove("ttl").unwrap().as_u64().unwrap() <= 300);
            header.remove("rdlength");
        }
        records.sort_by_key(Value::to_string);
        records
    };
    json!({"rcode": reply["rcode"], "answer": section("answer"), "ns": section("ns")})
}

fn full_name(name: &str, zone: &str) -> String {
    if name.is_empty() {
        format!("{zone}.test")
    } else {
        format!("{name}.{zone}.test")
    }
}

/// The OPT record of a reply, as `(UDP size, extended flags)`.
fn opt(reply: &Value) -> Option<(u64, u64)> {
    let extra = reply["extra"].as_array()?;
    let header = &extra.iter().find(|r| r["hdr"]["rrtype"] == 41)?["hdr"];
    Some((header["class"].as_u64()?, header["ttl"].as_u64()?))
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn every_transport_and_record_type_gives_coredns_answer() {
    let coredns = CoreDns::start();
    let daemon = coredns.daemon(|_| {});
    let inbound = daemon.listen_addr("dns-in");
    let direct: SocketAddr = ([127, 0, 0, 1], coredns.plain).into();
    // One client per transport at the same time.
    thread::scope(|scope| {
        for zone in TRANSPORTS {
            scope.spawn(move || {
                for (record, name) in RECORDS {
                    let name = full_name(name, zone);
                    let expected = content(&ask(direct, record, &name, &["--tcp"]).0);
                    for options in [&[][..], &["--tcp"]] {
                        let (reply, _) = ask(inbound, record, &name, options);
                        assert_eq!(content(&reply), expected, "{record} {name} {options:?}");
                        assert_eq!(reply["recursionavailable"], true, "{reply}");
                    }
                }
            });
        }
    });
    // Each server used its own transport, and only that.
    for (zone, logged) in [
        ("udp", "dns udp A a.udp.test."),
        ("tcp", "dns tcp A a.tcp.test."),
        ("dot", "tls tcp A a.dot.test."),
        ("doh", "https tcp A a.doh.test."),
    ] {
        let queries = coredns.queries(&format!("a.{zone}.test"));
        // q itself asked CoreDNS over TCP once.
        let own = "dns tcp A a.".to_owned() + zone + ".test.";
        let mut rivulet = queries
            .iter()
            .filter(|q| q.contains(" A "))
            .collect::<Vec<_>>();
        let at = rivulet.iter().position(|q| **q == own).expect("q's query");
        rivulet.remove(at);
        assert!(
            !rivulet.is_empty() && rivulet.iter().all(|q| *q == logged),
            "{queries:?}"
        );
    }
    println!("{} questions", TRANSPORTS.len() * RECORDS.len() * 2);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn long_answers_arrive_whole_whatever_the_buffer() {
    let coredns = CoreDns::start();
    let daemon = coredns.daemon(|_| {});
    let inbound = daemon.listen_addr("dns-in");
    let retried = |log: &str| log.contains("Truncated reply");
    for zone in TRANSPORTS {
        // (name, records, options, whether UDP is too small for the answer)
        for (name, records, options, truncated) in [
            ("mid", 4, &["--edns=false"][..], true),
            ("mid", 4, &["--udp-buffer=512"], true),
            // Smaller than allowed means 512 (RFC 6891, section 6.2.3).
            ("mid", 4, &["--udp-buffer=100"], true),
            ("mid", 4, &["--udp-buffer=1232"], false),
            ("mid", 4, &["--udp-buffer=4096"], false),
            ("mid", 4, &["--tcp", "--edns=false"], false),
            ("big", 20, &["--udp-buffer=1232"], true),
            ("big", 20, &["--udp-buffer=65535"], true),
            ("big", 20, &["--tcp"], false),
            ("huge", 270, &[], true),
            ("huge", 270, &["--tcp"], false),
        ] {
            let name = full_name(name, zone);
            let (reply, log) = ask(inbound, "TXT", &name, options);
            let what = format!("{name} {options:?}: {log}");
            assert_eq!(
                reply["answer"].as_array().map_or(0, Vec::len),
                records,
                "{what}"
            );
            assert_eq!(reply["truncated"], false, "{what}");
            assert_eq!(retried(&log), truncated, "{what}");
            // OPT only for a client that sent one (RFC 6891, section 7).
            let sent = !options.contains(&"--edns=false");
            assert_eq!(
                opt(&reply).map(|(size, _)| size),
                sent.then_some(1232),
                "{what}"
            );
        }
    }
    // The answer that did not fit over UDP was fetched again over TCP.
    // CoreDNS logs after it answered, so the two may swap places.
    let mut queries = coredns.queries("big.udp.test");
    queries.sort_unstable();
    assert_eq!(
        queries,
        ["dns tcp TXT big.udp.test.", "dns udp TXT big.udp.test."]
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn edns_options_and_refusals_get_an_answer() {
    let coredns = CoreDns::start();
    let daemon = coredns.daemon(|_| {});
    let inbound = daemon.listen_addr("dns-in");
    // Rivulet has no DNSSEC, so it does not claim DO: a validating client
    // learns that from the flag instead of from missing signatures.
    let (reply, _) = ask(inbound, "A", "a.udp.test", &["--dnssec"]);
    assert_eq!(opt(&reply), Some((1232, 0)), "{reply}");
    assert_eq!(reply["answer"].as_array().unwrap().len(), 2, "{reply}");
    // Neither do other options and flags upset it.
    for options in [
        &["--subnet=192.0.2.0/24"][..],
        &["--cookie=0123456789abcdef"],
        &["--nsid"],
        &["--pad"],
        &["--ad"],
        &["--cd"],
    ] {
        let (reply, _) = ask(inbound, "A", "a.udp.test", options);
        assert_eq!(opt(&reply), Some((1232, 0)), "{options:?}: {reply}");
        assert_eq!(reply["answer"].as_array().unwrap().len(), 2, "{options:?}");
    }
    // Only the Internet class exists here.
    let (reply, _) = ask(inbound, "TXT", "version.bind", &["--chaos"]);
    assert!(
        [4, 5].contains(&reply["rcode"].as_u64().unwrap()),
        "{reply}"
    );
    // By default HTTPS records are withheld: an empty success.
    let daemon = coredns.daemon(|p| {
        p["dns"]
            .as_object_mut()
            .unwrap()
            .remove("suppress_https_records");
    });
    let (reply, _) = ask(daemon.listen_addr("dns-in"), "HTTPS", "https.doh.test", &[]);
    assert_eq!(
        (&reply["rcode"], &reply["answer"]),
        (&json!(0), &Value::Null),
        "{reply}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "needs `rivulet-conformance fetch clients`"
)]
fn servers_come_back_after_a_restart_and_certificates_are_checked() {
    let mut coredns = CoreDns::start();
    let daemon = coredns.daemon(|_| {});
    let inbound = daemon.listen_addr("dns-in");
    let answered = |inbound, name: &str| {
        let (reply, _) = ask(inbound, "A", name, &[]);
        assert_eq!(reply["rcode"], 0, "{name}: {reply}");
        assert_eq!(
            reply["answer"].as_array().map_or(0, Vec::len),
            1,
            "{name}: {reply}"
        );
    };
    for zone in TRANSPORTS {
        answered(inbound, &format!("before.wild.{zone}.test"));
    }
    // The pooled connections died with the old process: the first question
    // after the restart is answered, not the second.
    coredns.run();
    for zone in TRANSPORTS {
        answered(inbound, &format!("after.wild.{zone}.test"));
    }
    drop(daemon);

    // Reached by name, with the address given.
    let port = coredns.tls;
    let daemon = coredns.daemon(|p| {
        let server = &mut p["dns"]["servers"][2];
        assert_eq!(server["port"], port);
        server["server"] = json!("resolver.invalid");
        server["bootstrap"] = json!(["127.0.0.1"]);
        server["tls"]["server_name"] = json!("127.0.0.1");
        // An authority nobody trusts.
        p["dns"]["servers"][3]
            .as_object_mut()
            .unwrap()
            .remove("tls");
    });
    let inbound = daemon.listen_addr("dns-in");
    answered(inbound, "named.wild.dot.test");
    let (reply, _) = ask(inbound, "A", "a.doh.test", &[]);
    assert_eq!(
        reply["rcode"], 2,
        "SERVFAIL for an untrusted certificate: {reply}"
    );
    assert!(coredns.queries("a.doh.test").is_empty());
}

/// dig, where installed: the reference for how clients talk to a resolver,
/// and the only one here that sends an EDNS version of the future.
#[test]
#[ignore = "needs dig on PATH and `rivulet-conformance fetch clients`"]
fn dig_agrees() {
    let coredns = CoreDns::start();
    let daemon = coredns.daemon(|_| {});
    let inbound = daemon.listen_addr("dns-in");
    let dig = |server: SocketAddr, args: &[&str]| {
        let out = Command::new("dig")
            // No ~/.digrc; the option for that is newer than macOS's dig.
            .env("HOME", "/nonexistent")
            .args([
                &format!("@{}", server.ip()),
                "-p",
                &server.port().to_string(),
            ])
            .args(["+tries=1", "+time=5"])
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success() && !text.contains("WARNING"),
            "{args:?}: {text}"
        );
        text
    };
    let short = |server, args: &[&str]| {
        let mut args = args.to_vec();
        args.push("+short");
        let mut lines: Vec<String> = dig(server, &args).lines().map(str::to_owned).collect();
        lines.sort();
        lines
    };
    let direct: SocketAddr = ([127, 0, 0, 1], coredns.plain).into();
    for zone in TRANSPORTS {
        for (record, name) in RECORDS {
            let record = if record == "65280" {
                "TYPE65280"
            } else {
                record
            };
            let name = full_name(name, zone);
            let expected = short(direct, &[&name, record, "+tcp"]);
            for transport in ["+notcp", "+tcp"] {
                assert_eq!(
                    short(inbound, &[&name, record, transport]),
                    expected,
                    "{record} {name}"
                );
            }
        }
    }
    // Resolvers that randomize case compare the question byte for byte.
    let text = dig(inbound, &["A.uDp.TeSt", "A"]);
    assert!(
        text.contains(";A.uDp.TeSt.") && text.contains("ANSWER: 2,"),
        "{text}"
    );
    let text = dig(inbound, &["big.udp.test", "TXT", "+ignore"]);
    assert!(
        text.contains(" tc ") && text.contains("udp: 1232"),
        "{text}"
    );
    let text = dig(inbound, &["big.udp.test", "TXT"]);
    assert!(
        text.contains("retrying in TCP mode") && text.contains("ANSWER: 20,"),
        "{text}"
    );
    let text = dig(inbound, &["a.udp.test", "A", "+edns=1", "+noednsneg"]);
    assert!(
        text.contains("status: BADVERS") && text.contains("version: 0"),
        "{text}"
    );
}
