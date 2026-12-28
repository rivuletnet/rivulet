//! Loopback-only peers for the two CONNECT protocols.
use crate::{
    Result,
    fetch::{trusttunnel_binary, xray_binary},
    interop::fixture::{spawn, spawn_command},
};
use rivulet_core::addr::Target;
use serde_json::json;
use std::{fs, net::SocketAddr, path::Path};
use tokio::process::{Child, Command};

pub(super) const USER: &str = "tunnel@rivulet.test";
pub(super) const PASSWORD: &str = "tunnel-loopback";
const V4: &str = "192.0.2.1";
const V6: &str = "2001:db8::1";

#[derive(Clone, Copy)]
pub(super) enum Peer {
    Xray,
    TrustTunnel,
}

impl Peer {
    // Xray's user-space IP stack does not forward loopback destinations.
    // Use documentation addresses inside CONNECT-IP and only rewrite the IP
    // at the server, preserving the ephemeral port of the real loopback peer.
    pub(super) fn target(self, mut addr: SocketAddr) -> Target {
        if matches!(self, Self::Xray) {
            let ip = if addr.is_ipv4() { V4 } else { V6 };
            addr.set_ip(ip.parse().expect("literal address"));
        }
        Target::Socket(addr)
    }

    pub(super) async fn start(self, dir: &Path, address: SocketAddr, quic: bool) -> Result<Child> {
        match self {
            Self::Xray => xray(dir, address, quic).await,
            Self::TrustTunnel => trusttunnel(dir, address, quic).await,
        }
    }
}

async fn xray(dir: &Path, address: SocketAddr, quic: bool) -> Result<Child> {
    let redirect = |tag: &str, to: &str| {
        json!({
            "tag": tag, "protocol": "freedom",
            "settings": {"redirect": to, "finalRules": [
                {"action": "allow", "ip": ["127.0.0.1/32", "::1/128"]},
                {"action": "block", "delay": "0"},
            ]}
        })
    };
    let alpn = if quic { "h3" } else { "h2" };
    let config = json!({
        "log": {"loglevel": "info"},
        "inbounds": [{
            "listen": address.ip(), "port": address.port(), "protocol": "masque",
            "settings": {
                "users": [{"email": USER, "pass": PASSWORD}],
                "address": ["10.60.0.1/24", "fd60::1/64"], "mtu": 1280
            },
            "streamSettings": {"network": "masque", "security": "tls", "tlsSettings": {
                "alpn": [alpn], "certificates": [{
                    "certificateFile": dir.join("leaf.pem"), "keyFile": dir.join("leaf.key")
                }]
            }}
        }],
        "routing": {"rules": [
            {"ip": [V4], "outboundTag": "v4"},
            {"ip": [V6], "outboundTag": "v6"}
        ]},
        "outbounds": [
            {"protocol":"blackhole"}, redirect("v4", "127.0.0.1:0"), redirect("v6", "[::1]:0")
        ]
    });
    let ready = if quic {
        "listening UDP for MASQUE"
    } else {
        "listening TCP for MASQUE"
    };
    spawn(&xray_binary(), dir, "run", ready, config).await
}

async fn trusttunnel(dir: &Path, address: SocketAddr, quic: bool) -> Result<Child> {
    let protocol = if quic { "quic" } else { "http2" };
    fs::write(
        dir.join("vpn.toml"),
        format!(
            r#"listen_address = "{address}"
ipv6_available = true
allow_private_network_connections = true
credentials_file = "credentials.toml"
[listen_protocols.{protocol}]
"#
        ),
    )?;
    fs::write(
        dir.join("hosts.toml"),
        r#"[[main_hosts]]
hostname = "naive.test"
cert_chain_path = "leaf.pem"
private_key_path = "leaf.key"
"#,
    )?;
    fs::write(
        dir.join("credentials.toml"),
        format!(
            r#"[[client]]
username = "{USER}"
password = "{PASSWORD}"
"#
        ),
    )?;
    let mut command = Command::new(fs::canonicalize(trusttunnel_binary())?);
    command
        .current_dir(dir)
        .args(["vpn.toml", "hosts.toml", "--jobs", "2"]);
    let ready = if quic {
        "Listening to UDP"
    } else {
        "Listening to TCP"
    };
    spawn_command(command, dir, ready).await
}
