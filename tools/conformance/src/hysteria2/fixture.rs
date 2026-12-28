//! The pinned Hysteria test server, used only on loopback.
use serde_json::{Value, json};
use std::{net::SocketAddr, path::Path};

pub(crate) const PASSWORD: &str = "loopback-auth";

pub(crate) fn official_config(address: SocketAddr, dir: &Path) -> Value {
    json!({
        "listen": address.to_string(),
        "tls": {"cert": dir.join("leaf.pem"), "key": dir.join("leaf.key")},
        "auth": {"type": "password", "password": PASSWORD}
    })
}
