//! VLESS and Hysteria2 fixtures and client configuration.

use crate::{
    adapter::{self, Adapter, Inbound, Param, Program},
    fetch,
    profile::{Link, Protocol, Route},
    server::{self, FixedServer, Upstream},
    util,
};
use base64ct::{Base64UrlUnpadded, Encoding};
use serde_json::{Value, json};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const NAME: &str = server::ANYTLS_NAME;
const UUID: &str = "00000000-0000-4000-8000-000000000001";
const SHORT_ID: &str = "0123456789abcdef";
const VISION: &str = "xtls-rprx-vision";
const AUTH: &str = "rivulet-ruler-placeholder-password";
const SALAMANDER: &str = "rivulet-ruler-placeholder-obfs";

fn tls_client(u: &Upstream) -> Value {
    json!({"enabled": true, "server_name": NAME, "certificate": u.ca})
}

pub fn outbound(upstream: &Upstream, sing_box: bool) -> Value {
    let protocol = upstream.protocol;
    let mut tls = tls_client(upstream);
    let mut config = json!({
        "tag": "out",
        "server": upstream.addr.ip().to_string(),
        "server_port": upstream.addr.port(),
    });
    if protocol.is_vless() {
        config["type"] = json!("vless");
        config["uuid"] = json!(upstream.secret);
        config["packet_encoding"] = json!("xudp");
        if protocol.is_reality() {
            tls["reality"] = json!({
                "enabled": true, "public_key": upstream.public_key, "short_id": SHORT_ID,
            });
        }
        if protocol == Protocol::VlessVision {
            config["flow"] = json!(VISION);
        }
        if sing_box {
            tls["utls"] = json!({"enabled": true, "fingerprint": "chrome"});
            config["multiplex"] = json!({"enabled": false});
        }
    } else {
        config["type"] = json!("hysteria2");
        config["password"] = json!(upstream.secret);
        if let Some(mbps) = upstream.hy2_bandwidth {
            config["up_mbps"] = json!(mbps);
            config["down_mbps"] = json!(mbps);
        }
        if protocol == Protocol::Hy2Salamander {
            config["obfs"] = json!({"type": "salamander", "password": SALAMANDER});
        }
    }
    config["tls"] = tls;
    config
}

fn xray_stream(security: &str, settings: Value) -> Value {
    let mut stream = json!({"network": "raw", "security": security});
    stream[format!("{security}Settings")] = settings;
    stream
}

fn xray_server(u: &Upstream, dir: &Path, reality: Option<(SocketAddr, &str)>) -> Value {
    let mut user = json!({"id": u.secret});
    if u.protocol == Protocol::VlessVision {
        user["flow"] = json!(VISION);
    }
    let stream = match reality {
        Some((target, private)) => xray_stream(
            "reality",
            json!({
                "target": target.to_string(), "serverNames": [NAME],
                "privateKey": private, "shortIds": [SHORT_ID],
            }),
        ),
        None => xray_stream(
            "tls",
            json!({
                "minVersion": "1.3", "maxVersion": "1.3", "alpn": ["h2", "http/1.1"],
                "certificates": [{"certificateFile": dir.join("leaf.pem"), "keyFile": dir.join("leaf.key")}],
            }),
        ),
    };
    json!({
        "log": {"loglevel": "error", "access": "none"},
        "inbounds": [{
            "protocol": "vless", "listen": u.addr.ip().to_string(), "port": u.addr.port(),
            "settings": {"clients": [user], "decryption": "none"},
            "streamSettings": stream,
        }],
        "outbounds": [{
            "protocol": "freedom",
            "settings": {"finalRules": [
                {"action": "allow", "ip": ["127.0.0.0/8"]},
                {"action": "block", "blockDelay": "0"},
            ]},
        }],
    })
}

fn xray_client(u: &Upstream, addr: SocketAddr, ca: &Path) -> Value {
    let mut user = json!({"id": u.secret, "encryption": "none"});
    if u.protocol == Protocol::VlessVision {
        user["flow"] = json!(VISION);
    }
    let stream = if u.protocol.is_reality() {
        xray_stream(
            "reality",
            json!({
                "serverName": NAME, "fingerprint": "chrome",
                "password": u.public_key, "shortId": SHORT_ID,
            }),
        )
    } else {
        xray_stream(
            "tls",
            json!({
                "serverName": NAME, "fingerprint": "chrome", "minVersion": "1.3", "maxVersion": "1.3",
                "disableSystemRoot": true, "certificates": [{"certificateFile": ca, "usage": "verify"}],
            }),
        )
    };
    // With mux disabled, Xray uses one XUDP stream per UDP flow for
    // destinations other than ports 53 and 443. The ruler uses ephemeral ports.
    json!({
        "log": {"loglevel": "error", "error": "/dev/stderr", "access": "none"},
        "inbounds": [{"protocol": "socks", "listen": addr.ip().to_string(), "port": addr.port(),
                      "settings": {"auth": "noauth", "udp": true}}],
        "outbounds": [{
            "protocol": "vless",
            "settings": {"vnext": [{"address": u.addr.ip().to_string(), "port": u.addr.port(), "users": [user]}]},
            "streamSettings": stream,
            "mux": {"enabled": false},
        }],
    })
}

fn hysteria_config(u: &Upstream, dir: &Path, socks: Option<SocketAddr>) -> Value {
    // The official program uses BBR by default.
    let mut config = match socks {
        Some(addr) => json!({
            "server": u.addr.to_string(), "auth": u.secret,
            "tls": {"sni": NAME, "ca": dir.join("ca.pem")},
            "socks5": {"listen": addr.to_string()},
        }),
        None => json!({
            "listen": u.addr.to_string(),
            "tls": {"cert": dir.join("leaf.pem"), "key": dir.join("leaf.key")},
            "auth": {"type": "password", "password": u.secret},
        }),
    };
    if let (Some(_), Some(mbps)) = (socks, u.hy2_bandwidth) {
        config["bandwidth"] = json!({"up": format!("{mbps} mbps"), "down": format!("{mbps} mbps")});
    }
    if u.protocol == Protocol::Hy2Salamander {
        config["obfs"] = json!({"type": "salamander", "salamander": {"password": SALAMANDER}});
    }
    config
}

#[derive(Debug)]
pub struct Official {
    path: PathBuf,
    program: Program,
    xray: bool,
}

impl Official {
    pub fn new(root: &Path, xray: bool) -> Result<Self, String> {
        let (path, version) = if xray {
            (fetch::xray_path(root), fetch::XRAY_VERSION)
        } else {
            (fetch::hysteria_path(root), fetch::HYSTERIA_TAG)
        };
        let sha256 = fetch::verify_installed(&path)?;
        Ok(Self {
            program: Program {
                path: util::display_path(&path, root),
                version: version.into(),
                sha256,
                build: Default::default(),
            },
            path,
            xray,
        })
    }
}

impl Adapter for Official {
    fn kind(&self) -> &'static str {
        if self.xray { "xray" } else { "hysteria" }
    }

    fn program(&self) -> &Program {
        &self.program
    }

    fn supports(&self, route: &Route, link: &Link) -> bool {
        *link == Link::Loopback
            && route.protocol().is_some_and(|p| {
                if self.xray {
                    p.is_vless()
                } else {
                    p.is_hysteria2()
                }
            })
    }

    fn params(&self, _: &[Route]) -> Vec<Param> {
        let mut params = adapter::common(
            (adapter::LOG_LEVEL, "configured"),
            ("true", "default"),
            ("true", "default"),
            ("allowed CPUs", "default"),
        );
        if self.xray {
            params.extend(vless_params("configured"));
        } else {
            params.push(hysteria_params("BBR"));
        }
        params
    }

    fn command(
        &self,
        route: &Route,
        upstream: Option<&Upstream>,
        inbound: Inbound,
        work: &Path,
    ) -> Result<Command, String> {
        let Inbound::Socks(addr) = inbound else {
            return Err(format!("{} requires a SOCKS5 inbound", self.kind()));
        };
        let u = adapter::upstream_of(route, upstream)?.ok_or("expected a fixed proxy server")?;
        let ca = work.join("ca.pem");
        fs::write(&ca, u.ca.as_deref().ok_or("missing test CA")?)
            .map_err(|e| format!("write test CA: {e}"))?;
        let config = if self.xray {
            xray_client(u, addr, &ca)
        } else {
            hysteria_config(u, work, Some(addr))
        };
        let file = adapter::write_config(work, "client.json", &config)?;
        let mut command = adapter::clean_command(&self.path);
        if self.xray {
            command
                .args(["run", "-c"])
                .arg(file)
                .env("XRAY_LOCATION_ASSET", work);
        } else {
            command
                .args(["client", "-c"])
                .arg(file)
                .args(["--log-level", "error"]);
            command.env("HYSTERIA_DISABLE_UPDATE_CHECK", "1");
        }
        Ok(command)
    }
}

pub fn vless_params(source: &str) -> [Param; 2] {
    [
        adapter::param("tls_fingerprint", "chrome", "chrome", source),
        adapter::param("multiplex", "off", "off", "configured"),
    ]
}

pub fn hysteria_params(effective: &str) -> Param {
    adapter::param("quic_congestion", "BBR", effective, "default")
}

pub fn start(
    path: &Path,
    protocol: Protocol,
    cpus: &[usize],
    log: &Path,
    work: tempfile::TempDir,
    ip: Ipv4Addr,
) -> Result<FixedServer, String> {
    let dir = work.path();
    // REALITY mirrors the decoy's flight lengths. Leave enough room in the
    // certificate record for Xray's authentication certificate.
    let san = std::iter::once(format!("DNS:{NAME}"))
        .chain((0..120).map(|i| format!("DNS:{i}.reality-fixture.ruler.test")))
        .collect::<Vec<_>>()
        .join(",");
    let ca = if protocol.is_reality() {
        server::test_certificate_for(dir, &san)?
    } else {
        server::test_certificate(dir)?
    };
    let addr = if protocol.is_vless() {
        server::free_port(ip)?
    } else {
        UdpSocket::bind((ip, 0))
            .and_then(|s| s.local_addr())
            .map_err(|e| format!("reserve Hysteria UDP address: {e}"))?
    };
    let mut upstream = Upstream {
        protocol,
        addr,
        secret: if protocol.is_vless() {
            UUID.into()
        } else {
            AUTH.into()
        },
        ca: Some(ca),
        public_key: None,
        client_address: None,
        hy2_bandwidth: None,
    };
    let mut decoy = None;
    let config = if protocol.is_vless() {
        let (private, public) = rivulet_tls::crypto::x25519_keypair();
        let private = Base64UrlUnpadded::encode_string(&private);
        let reality = if protocol.is_reality() {
            upstream.public_key = Some(Base64UrlUnpadded::encode_string(&public));
            let (addr, child) = reality_target(cpus, dir, log.with_extension("target.log"))?;
            decoy = Some(child);
            Some((addr, private.as_str()))
        } else {
            None
        };
        xray_server(&upstream, dir, reality)
    } else {
        hysteria_config(&upstream, dir, None)
    };
    let config = adapter::write_config(dir, "server.json", &config)?;
    let mut command = adapter::clean_command(path);
    if protocol.is_vless() {
        // VLESS is the inbound, so Xray can use splice after Vision switches.
        // The RAW tunnel-inbound TLS bypass does not apply.
        command
            .args(["run", "-c"])
            .arg(config)
            .env("XRAY_LOCATION_ASSET", dir)
            .env("SSL_CERT_FILE", dir.join("ca.pem"));
    } else {
        command
            .args(["server", "-c"])
            .arg(config)
            .args(["--log-level", "info"]);
        command.env("HYSTERIA_DISABLE_UPDATE_CHECK", "1");
    }
    let mut child = server::LoggedChild::spawn(command, cpus, log)?;
    if protocol.is_vless() {
        server::wait_listening(&mut child.0, addr, "Xray", log)?;
        if protocol.is_reality() {
            // Allow Xray's start-up probe to learn the decoy's record lengths.
            std::thread::sleep(Duration::from_millis(250));
        }
    } else {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child
                .0
                .try_wait()
                .map_err(|e| format!("Hysteria server status: {e}"))?
            {
                return Err(format!(
                    "Hysteria server exited: {status} (log: {})",
                    log.display()
                ));
            }
            if fs::read_to_string(log).is_ok_and(|s| s.contains("server up and running")) {
                break;
            }
            if Instant::now() > deadline {
                return Err(format!("Hysteria server did not start: {}", log.display()));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(FixedServer::with_child(upstream, work, child, decoy))
}

fn reality_target(
    cpus: &[usize],
    work: &Path,
    log: PathBuf,
) -> Result<(SocketAddr, server::LoggedChild), String> {
    let addr = server::free_port(Ipv4Addr::LOCALHOST)?;
    let mut command = adapter::clean_command(Path::new("openssl"));
    command.current_dir(work).args([
        "s_server",
        "-accept",
        &addr.to_string(),
        "-tls1_3",
        "-groups",
        "X25519",
        "-alpn",
        "h2",
        "-servername",
        NAME,
        "-cert",
        "leaf.pem",
        "-key",
        "leaf.key",
        "-cert2",
        "leaf.pem",
        "-key2",
        "leaf.key",
        "-num_tickets",
        "2",
        "-www",
    ]);
    let mut child = server::LoggedChild::spawn(command, cpus, &log)?;
    server::wait_listening(&mut child.0, addr, "REALITY target", &log)?;
    Ok((addr, child))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROTOCOLS: [Protocol; 5] = [
        Protocol::VlessTls,
        Protocol::VlessReality,
        Protocol::VlessVision,
        Protocol::Hy2,
        Protocol::Hy2Salamander,
    ];

    fn upstream(protocol: Protocol) -> Upstream {
        Upstream {
            protocol,
            addr: "127.0.0.1:1234".parse().unwrap(),
            secret: if protocol.is_vless() {
                UUID.into()
            } else {
                AUTH.into()
            },
            ca: Some("test CA".into()),
            public_key: protocol.is_reality().then(|| "test public key".into()),
            client_address: None,
            hy2_bandwidth: None,
        }
    }

    #[test]
    fn hysteria_bandwidth_is_advertised_by_each_client() {
        let mut u = upstream(Protocol::Hy2);
        u.hy2_bandwidth = Some(20);
        for sing_box in [false, true] {
            let config = outbound(&u, sing_box);
            assert_eq!(config["up_mbps"], 20);
            assert_eq!(config["down_mbps"], 20);
        }
        let socks = SocketAddr::from(([127, 0, 0, 1], 1080));
        let client = hysteria_config(&u, Path::new("."), Some(socks));
        assert_eq!(
            client["bandwidth"],
            json!({"up": "20 mbps", "down": "20 mbps"})
        );
        let server = hysteria_config(&u, Path::new("."), None);
        assert!(server.get("bandwidth").is_none());
    }

    #[test]
    fn client_configs_align_credentials_tls_and_transport() {
        let socks = "127.0.0.1:1080".parse().unwrap();
        let dir = Path::new("fixture");
        for protocol in PROTOCOLS {
            let u = upstream(protocol);
            let rivulet = outbound(&u, false);
            let sing_box = outbound(&u, true);
            for client in [&rivulet, &sing_box] {
                assert_eq!(client["server"], "127.0.0.1");
                assert_eq!(client["server_port"], u.addr.port());
                assert_eq!(client["tls"]["server_name"], NAME);
                assert_eq!(client["tls"]["certificate"], "test CA");
            }
            if protocol.is_vless() {
                let config = xray_client(&u, socks, &dir.join("ca.pem"));
                let xray = &config["outbounds"][0];
                let user = &xray["settings"]["vnext"][0]["users"][0];
                let stream = &xray["streamSettings"];
                assert_eq!(xray["mux"]["enabled"], false);
                assert!(rivulet.get("multiplex").is_none());
                assert_eq!(sing_box["multiplex"]["enabled"], false);
                assert_eq!(sing_box["tls"]["utls"]["fingerprint"], "chrome");
                assert_eq!(rivulet["uuid"], user["id"]);
                assert_eq!(sing_box["uuid"], user["id"]);
                assert_eq!(rivulet["flow"], user["flow"]);
                assert_eq!(sing_box["flow"], user["flow"]);
                assert_eq!(
                    user["flow"].as_str(),
                    (protocol == Protocol::VlessVision).then_some(VISION)
                );
                if protocol.is_reality() {
                    let settings = &stream["realitySettings"];
                    assert_eq!(settings["fingerprint"], "chrome");
                    assert_eq!(
                        settings["password"],
                        sing_box["tls"]["reality"]["public_key"]
                    );
                    assert_eq!(settings["shortId"], rivulet["tls"]["reality"]["short_id"]);
                } else {
                    assert_eq!(stream["tlsSettings"]["fingerprint"], "chrome");
                    assert_eq!(stream["tlsSettings"]["minVersion"], "1.3");
                    assert_eq!(stream["tlsSettings"]["certificates"][0]["usage"], "verify");
                }
            } else {
                let hysteria = hysteria_config(&u, dir, Some(socks));
                assert_eq!(hysteria["socks5"]["listen"], socks.to_string());
                assert_eq!(hysteria["auth"], rivulet["password"]);
                assert_eq!(hysteria["auth"], sing_box["password"]);
                assert_eq!(hysteria["tls"]["ca"], "fixture/ca.pem");
                assert_eq!(
                    hysteria["obfs"]["salamander"]["password"],
                    rivulet["obfs"]["password"]
                );
                assert_eq!(hysteria["obfs"]["type"], sing_box["obfs"]["type"]);
                assert!(hysteria.get("bandwidth").is_none());
                assert!(hysteria.get("quic").is_none());
                for client in [&rivulet, &sing_box] {
                    assert!(client.get("up_mbps").is_none());
                    assert!(client.get("down_mbps").is_none());
                }
            }
        }
    }

    #[test]
    fn server_configs_match_each_route() {
        let dir = Path::new("fixture");
        let decoy: SocketAddr = "127.0.0.1:5678".parse().unwrap();
        for protocol in PROTOCOLS {
            let u = upstream(protocol);
            if protocol.is_vless() {
                let config = xray_server(
                    &u,
                    dir,
                    protocol.is_reality().then_some((decoy, "test private key")),
                );
                let inbound = &config["inbounds"][0];
                assert_eq!(inbound["protocol"], "vless");
                assert_eq!(inbound["listen"], "127.0.0.1");
                assert_eq!(inbound["settings"]["clients"][0]["id"], UUID);
                assert_eq!(
                    inbound["settings"]["clients"][0]["flow"].as_str(),
                    (protocol == Protocol::VlessVision).then_some(VISION)
                );
                let stream = &inbound["streamSettings"];
                if protocol.is_reality() {
                    assert_eq!(stream["security"], "reality");
                    assert_eq!(stream["realitySettings"]["target"], decoy.to_string());
                    assert_eq!(stream["realitySettings"]["shortIds"][0], SHORT_ID);
                } else {
                    assert_eq!(stream["security"], "tls");
                    assert_eq!(stream["tlsSettings"]["minVersion"], "1.3");
                    assert_eq!(stream["tlsSettings"]["maxVersion"], "1.3");
                    assert_eq!(
                        stream["tlsSettings"]["certificates"][0]["certificateFile"],
                        "fixture/leaf.pem"
                    );
                }
            } else {
                let config = hysteria_config(&u, dir, None);
                assert_eq!(config["listen"], u.addr.to_string());
                assert_eq!(config["tls"]["cert"], "fixture/leaf.pem");
                assert_eq!(config["auth"]["password"], AUTH);
                assert_eq!(
                    config["obfs"]["salamander"]["password"].as_str(),
                    (protocol == Protocol::Hy2Salamander).then_some(SALAMANDER)
                );
                assert!(config.get("bandwidth").is_none());
                assert!(config.get("quic").is_none());
            }
        }
    }
}
