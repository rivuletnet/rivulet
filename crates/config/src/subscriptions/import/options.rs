//! Options that do not decide whether a node connects or how it is reached:
//! Rivulet sends Chrome's ClientHello whatever browser is named, picks ALPN
//! by the transport, and tunes sockets and windows by itself.
use super::{Object, Rejected, invalid};
use serde_json::Value;

/// Whether a structured node's option can go without changing the node.
pub(super) fn moot(protocol: &str, key: &str, value: &Value) -> bool {
    let quic = matches!(protocol, "hysteria2" | "tuic");
    match key {
        // Clash.
        "udp" | "tfo" | "fast-open" | "mptcp" | "ip-version" | "client-fingerprint" => true,
        "reduce-rtt"
        | "request-timeout"
        | "max-udp-relay-packet-size"
        | "max-open-streams"
        | "cwnd"
        | "disable-mtu-discovery"
        | "udp-mtu"
        | "recv-window"
        | "recv-window-conn"
        | "initial-stream-receive-window"
        | "max-stream-receive-window"
        | "initial-connection-receive-window"
        | "max-connection-receive-window" => quic,
        "version" | "token" => protocol == "tuic",
        "disable-sni" | "udp-over-stream" | "udp-over-tcp" | "packet-addr" => *value == false,
        "udp-over-tcp-version" | "xudp" => true,
        "ech-opts" => value["enable"] != true,
        "smux" => value["enabled"] != true,
        "fingerprint" | "certificate" | "private-key" | "ca" | "ca-str" | "obfs" | "plugin" => {
            value == ""
        }
        // sing-box.
        "domain_resolver"
        | "domain_strategy"
        | "network"
        | "network_strategy"
        | "fallback_delay"
        | "connect_timeout"
        | "tcp_fast_open"
        | "tcp_multi_path"
        | "udp_fragment"
        | "brutal_debug"
        | "disable_tcp_keep_alive"
        | "tcp_keep_alive"
        | "tcp_keep_alive_interval"
        | "hop_interval_max"
        | "zero_rtt_handshake" => true,
        "udp_over_stream" => *value == false,
        // Notes other tools leave on a node.
        "group" | "remark" | "remarks" => true,
        "alpn" => protocol != "trusttunnel" && alpn(protocol, value),
        _ => false,
    }
}

/// The same for a sing-box `tls` object.
pub(super) fn moot_tls(protocol: &str, key: &str, value: &Value) -> bool {
    match key {
        "utls" | "min_version" | "max_version" | "cipher_suites" | "curve_preferences"
        | "handshake_timeout" => true,
        "insecure" | "disable_sni" | "fragment" | "record_fragment" | "kernel_tx" | "kernel_rx" => {
            *value == false
        }
        "ech" | "reality" => value["enabled"] != true,
        "alpn" => alpn(protocol, value),
        _ => false,
    }
}

/// Over TCP the transport decides; over QUIC the server only takes `h3`.
fn alpn(protocol: &str, value: &Value) -> bool {
    let h3 = |value: &Value| {
        value
            .as_str()
            .is_some_and(|s| s.split(',').any(|s| s == "h3"))
    };
    !matches!(protocol, "hysteria2" | "tuic")
        || value == ""
        || h3(value)
        || value
            .as_array()
            .is_some_and(|list| list.is_empty() || list.iter().any(h3))
}

/// Drops what a link says that does not matter, as [`moot`] does.
pub(super) fn link(protocol: &str, fields: &mut Object) {
    fields.retain(|key, value| {
        let off = matches!(value.as_str(), Some("0" | "false"));
        !match key.as_str() {
            _ if value == "" => true,
            "fp" | "tfo" | "udp" | "fast-open" | "fastopen" | "group" | "remarks" | "spx"
            | "reduce_rtt" | "zero_rtt_handshake" => true,
            "mux" | "uot" | "udp-over-tcp" | "disable_sni" | "udp_over_stream" | "ech" => off,
            "headerType" => value == "none",
            "alpn" => alpn(protocol, value),
            _ => false,
        }
    });
}

/// Takes the certificate options of a link, which clients spell many ways.
pub(super) fn link_tls(fields: &mut Object, tls: &mut Object) -> Result<(), Rejected> {
    for key in ["sni", "peer"] {
        if let Some(name) = fields.remove(key) {
            tls.entry("server_name").or_insert(name);
        }
    }
    let mut insecure = false;
    for key in [
        "insecure",
        "allowInsecure",
        "allow_insecure",
        "skip-cert-verify",
    ] {
        if let Some(value) = fields.remove(key) {
            insecure |= flag(&value).ok_or_else(|| invalid("insecure"))?;
        }
    }
    if insecure {
        tls.insert("insecure".into(), true.into());
    }
    Ok(())
}

/// A switch, in any of the ways it is written.
pub(super) fn flag(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::Number(value) => Some(value.as_u64()? != 0),
        Value::String(value) => match value.as_str() {
            "1" | "true" => Some(true),
            "" | "0" | "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Clash clients take a number where text belongs, such as a password of
/// digits, and the other way around. YAML has no way to tell them apart.
pub(super) fn clash_types(node: &mut Object) {
    node.retain(|_, value| !value.is_null());
    for (key, value) in node {
        match key.as_str() {
            "port"
            | "version"
            | "alterId"
            | "idle-session-check-interval"
            | "idle-session-timeout" => {
                if let Some(number) = value.as_str().and_then(|s| s.trim().parse::<u64>().ok()) {
                    *value = number.into();
                }
            }
            "tls" | "skip-cert-verify" => {
                if let Some(flag) = flag(value) {
                    *value = flag.into();
                }
            }
            "reality-opts" => {
                if let Some(options) = value.as_object_mut() {
                    options.values_mut().for_each(text);
                }
            }
            // `007` is no whole number to YAML, and still a name.
            "name" if value.is_f64() => {
                *value = value.to_string().trim_end_matches(".0").into();
            }
            "name" | "server" | "username" | "password" | "relay-password" | "relay_password"
            | "psk" | "uuid" | "obfs-password" | "sni" | "servername" => text(value),
            _ => {}
        }
    }
}

fn text(value: &mut Value) {
    if let Value::Number(number) = value
        && !number.is_f64()
    {
        *value = number.to_string().into();
    }
}

/// Protocols and options the documentation of Clash, sing-box, Surge and the
/// link formats names, for reports to call them by.
#[rustfmt::skip]
pub(super) const KNOWN: &[&str] = &[
    "allow-other-interface", "allowInsecure", "allow_insecure", "allowed-ips", "alpn", "also",
    "alterId", "alter_id", "always-use-connect", "amnezia-wg-option", "anytls", "auth", "auth-
    str", "auth_str", "authenticated-length", "authenticated_length", "authority",
    "bind_address_no_port", "bind_interface", "block-quic", "brutal_debug", "ca", "ca-str",
    "certificate", "certificate_path", "certificate_public_key_sha256", "cipher",
    "cipher_suites", "client-cert", "client-fingerprint", "client_certificate",
    "client_certificate_path", "client_key", "client_key_path", "client_version", "congestion-
    controller", "congestion_control", "connect_timeout", "curve_preferences", "cwnd",
    "data_directory", "detour", "dialer-proxy", "disable-mtu-discovery", "disable-sni",
    "disable_sni", "dns", "domain_resolver", "domain_strategy", "down", "down-speed",
    "down_mbps", "download-bandwidth", "downmbps", "ech", "ech-opts", "ecn", "enabled",
    "encrypt-method", "encryption", "executable_path", "external", "extra", "extra_args",
    "extra_headers", "fallback_delay", "fallback_network_type", "fast-open", "fec", "fingerprint",
    "flow", "fp", "fragment", "fragment_fallback_delay", "global-padding", "global_padding",
    "group", "grpc-opts", "h2-opts", "headerType", "headers", "heartbeat", "heartbeat-interval", "hello",
    "hop-interval", "hop_interval", "host", "host-key", "host-key-algorithms", "host_key",
    "host_key_algorithms", "http", "http-opts", "https", "httpupgrade-opts", "hy2", "hybrid",
    "hysteria", "hysteria2", "idle-session-check-interval", "idle-session-timeout", "idle-
    timeout", "idle_session_check_interval", "idle_session_timeout", "inet4_bind_address",
    "inet6_bind_address", "insecure", "insecure_concurrency", "interface", "interface-name",
    "ip", "ip-version", "ipv6", "juicity", "keepalive", "kernel_rx", "kernel_tx", "look", "masque",
    "max-open-streams", "max-udp-relay-packet-size", "max_version", "method", "mieru", "min-
    idle-session", "min_idle_session", "min_version", "mode", "mport", "mptcp", "mtu",
    "multiplex", "multiplexing", "naive", "name", "netns", "network", "network_strategy",
    "network_type", "obfs", "obfs-host", "obfs-opts", "obfs-param", "obfs-password", "obfs-uri",
    "openvpn", "packet-addr", "packet-encoding", "packet_encoding", "password", "path", "paths", "pbk",
    "peer", "peers", "persistent-keepalive", "pinSHA256", "plugin", "plugin-opts",
    "plugin_opts", "port", "port-hopping", "port-hopping-interval", "port-range", "ports",
    "pq", "pqv", "pre-shared-key", "private-key", "private-key-passphrase", "private_key",
    "private_key_passphrase", "private_key_path", "protect_path", "protocol", "protocol-param",
    "psk", "public-key", "quic", "quic_congestion_control", "reality", "reality-opts",
    "record_fragment", "recv-window", "recv-window-conn", "reduce-rtt", "relay",
    "relay-password", "relay_password", "remark",
    "remarks", "remote-dns-resolve", "request-timeout", "reserved", "reuse", "reuse_addr",
    "routing-mark", "routing_mark", "salamander-password", "section-name", "security", "seed",
    "server", "server-cert-fingerprint-sha256", "server-name", "server_name", "server_port",
    "server_ports", "servername", "serviceName", "shadow-tls-password", "shadow-tls-sni",
    "shadow-tls-version", "shadowsocks", "shadowsocksr", "shadowtls", "sid", "skip-cert-verify",
    "smux", "snell", "sni", "socks", "socks4", "socks4a", "socks5", "spx", "ss", "ss-opts",
    "ssh", "ssr", "streams", "sudoku", "tailscale", "tcp_fast_open", "tcp_multi_path", "test-timeout",
    "test-udp", "test-url", "tfo", "tls", "tls13", "token", "tor", "torrc", "tos", "transport",
    "trojan", "trojan-go", "tsubasa", "tuic", "type", "udp", "udp-over-stream", "udp-over-stream-version",
    "udp-over-tcp", "udp-over-tcp-version", "udp-port", "udp-relay", "udp-relay-mode",
    "udp_fragment", "udp_over_stream", "udp_over_tcp", "udp_relay_mode", "underlying-proxy",
    "up", "up-speed", "up_mbps", "upmbps", "user", "username", "utls", "uuid", "version", "via",
    "vless", "vmess", "vmess-aead", "wg", "wireguard", "workers", "ws", "ws-headers", "ws-opts",
    "ws-path", "xhttp-opts", "xudp", "zero_rtt_handshake",
];
