use ipnet::Ipv4Net;
use rivulet_core::{addr::DomainName, component::SettingsError};
use rivulet_transport::carrier::Server;
use serde::Deserialize;
use std::net::Ipv4Addr;
use zeroize::Zeroizing;

pub(crate) enum Carrier {
    Udp,
    Quic(DomainName),
    Tcp(DomainName),
}

pub(crate) struct Settings {
    pub(crate) carrier: Carrier,
    pub(crate) pq: bool,
    pub(crate) streams: Option<bool>,
    pub(crate) relay_password: Option<Zeroizing<String>>,
    pub(crate) server: Server,
    pub(crate) password: Zeroizing<String>,
    pub(crate) address: Ipv4Addr,
    pub(crate) paths: u8,
    pub(crate) fec: bool,
    pub(crate) obfs: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    transport: Option<String>,
    look: Option<String>,
    sni: Option<String>,
    pq: Option<bool>,
    streams: Option<bool>,
    relay_password: Option<String>,
    server: String,
    server_port: u16,
    password: String,
    address: Option<String>,
    paths: Option<u8>,
    fec: Option<bool>,
    obfs: Option<bool>,
}

fn error(path: &str, message: &str) -> Vec<SettingsError> {
    vec![SettingsError {
        path: path.into(),
        message: message.into(),
    }]
}

impl Settings {
    pub(crate) fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        // Show field names for configuration diagnostics, never rejected values.
        let raw = Raw::deserialize(value).map_err(|e| {
            let message = e.to_string();
            if message.starts_with("unknown field `") || message.starts_with("missing field `") {
                error("", &message)
            } else {
                error("", "invalid Tsubasa settings")
            }
        })?;
        if value.get("streams").is_some_and(serde_json::Value::is_null) {
            return Err(error("/streams", "expected a boolean"));
        }
        let password = Zeroizing::new(raw.password);
        if password.is_empty() {
            return Err(error("/password", "expected a nonempty password"));
        }
        if raw.server_port == 0 {
            return Err(error("/server_port", "expected a nonzero port"));
        }
        let server =
            Server::parse(&raw.server, raw.server_port).map_err(|e| error("/server", e))?;
        let paths = raw.paths.unwrap_or(1);
        if !(1..=16).contains(&paths) {
            return Err(error("/paths", "expected 1 to 16 paths"));
        }
        let relay_password = raw.relay_password.map(Zeroizing::new);
        if relay_password.as_ref().is_some_and(|p| p.is_empty()) {
            return Err(error(
                "/relay_password",
                "expected a nonempty relay password",
            ));
        }
        let pq = raw.pq.unwrap_or(true);
        let obfs = raw.obfs.unwrap_or(false);
        if (relay_password.is_some() || raw.look.is_some()) && paths != 1 {
            return Err(error("/paths", "a relay or look requires one path"));
        }
        if raw.look.is_some() && (obfs || !pq) {
            return Err(error("/look", "a look requires pq and excludes obfs"));
        }
        if raw.look.is_none() && raw.sni.is_some() {
            return Err(error("/sni", "sni requires a look"));
        }
        let name = || {
            let host = raw.sni.as_deref().unwrap_or("www.example.com");
            if host.parse::<std::net::IpAddr>().is_ok() || host.contains('_') {
                return Err(error("/sni", "expected a DNS name"));
            }
            DomainName::new(host).map_err(|_| error("/sni", "expected a DNS name"))
        };
        let carrier = match (
            raw.transport.as_deref().unwrap_or("udp"),
            raw.look.as_deref(),
        ) {
            ("udp", None) => Carrier::Udp,
            ("udp", Some("quic")) => Carrier::Quic(name()?),
            ("faketcp", Some("tls")) => Carrier::Tcp(name()?),
            _ => {
                return Err(error(
                    "/transport",
                    "expected UDP with no look or quic, or faketcp with tls",
                ));
            }
        };
        let address =
            client_address(raw.address.as_deref().unwrap_or("10.9.0.2/24")).ok_or_else(|| {
                error(
                    "/address",
                    "expected a usable IPv4 tunnel address with prefix",
                )
            })?;
        Ok(Self {
            server,
            password,
            address,
            paths,
            fec: raw.fec.unwrap_or(true),
            obfs,
            pq,
            streams: raw.streams,
            carrier,
            relay_password,
        })
    }
}

// A multi-client link names a subnet. Reserve the network, gateway and broadcast.
// A fixed host on that subnet (including a /32) is used as given.
fn client_address(text: &str) -> Option<Ipv4Addr> {
    let net = text.parse::<Ipv4Net>().ok()?;
    let mut ip = net.addr();
    // Don't sample from a range that can yield loopback, reserved or
    // multicast addresses. Validation must not depend on a random draw.
    if net.to_string() != text || !matches!(ip.octets()[0], 1..=126 | 128..=223) {
        return None;
    }
    if net.prefix_len() <= 30 {
        if ip == net.broadcast() {
            return None;
        }
        if ip == net.network() {
            if net.contains(&Ipv4Addr::LOCALHOST) || net.broadcast().octets()[0] >= 224 {
                return None;
            }
            let count = u32::from(net.hostmask()) - 2;
            let offset = (rivulet_tls::crypto::random_u64() % u64::from(count)) as u32;
            ip = Ipv4Addr::from(u32::from(ip) + 2 + offset);
        }
    }
    Some(ip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_subnet_reserves_gateway_and_broadcast() {
        let host = Some(Ipv4Addr::new(10, 9, 0, 2));
        assert_eq!(client_address("10.9.0.0/30"), host);
        assert_eq!(client_address("10.9.0.2/24"), host);
        assert_eq!(client_address("10.9.0.2/32"), host);
        for bad in [
            "10.9.0.255/24",
            "::1/128",
            "127.0.0.1/8",
            "bad",
            "0.0.0.0/32",
            "0.0.0.0/0",
            "126.0.0.0/7",
            "192.0.0.0/2",
            "224.0.0.0/24",
        ] {
            assert_eq!(client_address(bad), None);
        }
    }
    #[test]
    fn no_implicit_change_of_carrier_or_key_exchange() {
        let mut cfg = json!({"server":"host.example","server_port":15300,"password":"test-only","look":"quic"});
        let s = Settings::from_json(&cfg).unwrap();
        assert!(matches!(s.carrier, Carrier::Quic(_)) && s.pq);
        for (k, v) in [
            ("obfs", json!(true)),
            ("paths", json!(2)),
            ("sni", json!("127.0.0.1")),
            ("pq", json!(false)),
            ("transport", json!("faketcp")),
        ] {
            let mut bad = cfg.clone();
            bad[k] = v;
            assert!(Settings::from_json(&bad).is_err());
        }
        cfg["transport"] = json!("faketcp");
        cfg["look"] = json!("tls");
        assert!(matches!(
            Settings::from_json(&cfg).unwrap().carrier,
            Carrier::Tcp(_)
        ));
    }
    #[test]
    fn settings_reject_unsupported_options() {
        let valid = json!({"server":"host.example","server_port":15300,"password":"test-only"});
        let s = Settings::from_json(&valid).unwrap();
        assert!(s.fec && !s.obfs && s.paths == 1);
        let mut bad_type = valid.clone();
        bad_type["paths"] = json!("private-value");
        let errors = Settings::from_json(&bad_type).err().unwrap();
        assert!(!errors[0].message.contains("private-value"));
        for (k, v) in [
            ("password", json!("")),
            ("paths", json!(17)),
            ("paths", json!(0)),
            ("server_port", json!(0)),
            ("sni", json!("site.example")),
            ("relay_password", json!("")),
            ("look", json!("tls")),
            ("transport", json!("faketcp")),
            ("streams", json!("wrong")),
            ("streams", json!(null)),
            ("obfs", json!("quic")),
        ] {
            let mut bad = valid.clone();
            bad[k] = v;
            assert!(Settings::from_json(&bad).is_err());
        }
    }
}
