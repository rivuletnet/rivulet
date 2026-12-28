//! Isolated root, parent and child zones for the proxy confirmation test.
use hickory_proto::{
    op::{Message, MessageType, ResponseCode},
    rr::{
        Name, RData, Record,
        rdata::{A, CNAME, NS, SOA},
    },
};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    sync::{Arc, Condvar, Mutex},
    thread,
};

pub(super) struct Hierarchy {
    queries: Arc<Mutex<Vec<(&'static str, String)>>>,
    gate: Arc<(Mutex<bool>, Condvar)>,
}

impl Hierarchy {
    pub(super) fn start() -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        for (server, child, ns_ip) in [
            ("198.41.0.4", "test.", "192.0.2.52"),
            ("192.0.2.52", "example.test.", "192.0.2.53"),
            ("192.0.2.53", "", ""),
        ] {
            assert!(
                std::process::Command::new("ip")
                    .args(["addr", "add", &format!("{server}/32"), "dev", "lo"])
                    .status()
                    .unwrap()
                    .success()
            );
            let listener = TcpListener::bind((server, 53)).unwrap();
            let seen = seen.clone();
            let release = release.clone();
            thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let mut length = [0; 2];
                    if stream.read_exact(&mut length).is_err() {
                        continue;
                    }
                    let mut data = vec![0; u16::from_be_bytes(length) as usize];
                    stream.read_exact(&mut data).unwrap();
                    let mut m = Message::from_vec(&data).unwrap();
                    assert!(!m.metadata.recursion_desired);
                    let q = m.queries[0].name().clone();
                    let host = q.to_ascii();
                    seen.lock().unwrap().push((server, host.clone()));
                    m.metadata.message_type = MessageType::Response;
                    if server == "192.0.2.52" && host == "nameserver.test." {
                        m.metadata.authoritative = true;
                        m.add_answer(Record::from_rdata(
                            q,
                            60,
                            RData::A(A("192.0.2.53".parse().unwrap())),
                        ));
                    } else if !child.is_empty() {
                        let outside = server == "192.0.2.52" && host.starts_with("glueless.");
                        let ns = if outside {
                            Name::from_ascii("nameserver.test.").unwrap()
                        } else {
                            Name::from_ascii(format!("ns.{child}")).unwrap()
                        };
                        let zone = Name::from_ascii(child).unwrap();
                        m.add_authority(Record::from_rdata(zone, 60, RData::NS(NS(ns.clone()))));
                        m.add_additional(Record::from_rdata(
                            ns,
                            60,
                            RData::A(A(if outside { "192.0.2.200" } else { ns_ip }
                                .parse()
                                .unwrap())),
                        ));
                    } else {
                        if host.starts_with("concurrent.") {
                            let (flag, cv) = &*release;
                            let _ready = cv
                                .wait_timeout_while(
                                    flag.lock().unwrap(),
                                    std::time::Duration::from_secs(3),
                                    |open| !*open,
                                )
                                .unwrap();
                        }
                        m.metadata.authoritative = true;
                        let zone = Name::from_ascii("example.test.").unwrap();
                        let soa = SOA::new(
                            zone.clone(),
                            zone.clone(),
                            1,
                            2,
                            3,
                            4,
                            if host.starts_with("short.") { 2 } else { 600 },
                        );
                        if host.starts_with("present.") {
                            m.add_answer(Record::from_rdata(
                                q,
                                60,
                                RData::A(A(Ipv4Addr::LOCALHOST)),
                            ));
                        } else if host.starts_with("alias.") {
                            m.add_answer(Record::from_rdata(
                                q,
                                60,
                                RData::CNAME(CNAME(
                                    Name::from_ascii("absent.example.test.").unwrap(),
                                )),
                            ));
                        } else if host.starts_with("broken.") {
                            continue;
                        } else {
                            if !host.starts_with("nodata.") {
                                m.metadata.response_code = ResponseCode::NXDomain;
                            }
                            if host.starts_with("non-aa.") {
                                m.metadata.authoritative = false;
                            }
                            m.add_authority(Record::from_rdata(zone, 900, RData::SOA(soa)));
                        }
                    }
                    let data = m.to_vec().unwrap();
                    stream
                        .write_all(&(data.len() as u16).to_be_bytes())
                        .unwrap();
                    stream.write_all(&data).unwrap();
                }
            });
        }

        Self {
            queries: seen,
            gate: release,
        }
    }

    pub(super) fn count(&self, server: &str, name: &str) -> usize {
        let name = format!("{name}.");
        self.queries
            .lock()
            .unwrap()
            .iter()
            .filter(|(ip, q)| *ip == server && q == &name)
            .count()
    }

    pub(super) fn received(&self, server: &str, name: &str) -> bool {
        self.count(server, name) > 0
    }

    pub(super) fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }
}
