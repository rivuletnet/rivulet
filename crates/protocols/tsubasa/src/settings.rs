use ipnet::{Ipv4Net, Ipv6Net};
use rivulet_core::{addr::DomainName, component::SettingsError};
use rivulet_transport::carrier::Server;
use serde::Deserialize;
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};
use zeroize::Zeroizing;

pub(crate) enum Carrier {
    Udp,
    Quic(DomainName),
    Tcp(DomainName),
}

pub(crate) struct Settings {
    pub(crate) carrier: Carrier,
    pub(crate) pq: bool,
    pub(crate) streams: bool,
    pub(crate) relay_password: Option<Zeroizing<String>>,
    pub(crate) server: Server,
    pub(crate) password: Zeroizing<String>,
    pub(crate) address: Addresses,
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
        let address = Addresses::parse(raw.address.as_deref().unwrap_or("10.9.0.2/24"))
            .ok_or_else(|| {
                error(
                    "/address",
                    "expected an IPv4 CIDR, optionally followed by a comma and an IPv6 CIDR",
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
            streams: raw.streams.unwrap_or(false),
            carrier,
            relay_password,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Addresses {
    pub(crate) v4: Ipv4Addr,
    pub(crate) v6: Option<Ipv6Addr>,
}

impl Addresses {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (v4, v6) = match text.split_once(',') {
            Some((v4, v6)) => (v4, Some(client_address6(v6)?)),
            None => (text, None),
        };
        Some(Self {
            v4: client_address(v4)?,
            v6,
        })
    }

    pub(crate) fn source(self, remote: IpAddr) -> Option<IpAddr> {
        match remote {
            IpAddr::V4(_) => Some(self.v4.into()),
            IpAddr::V6(_) => self.v6.map(IpAddr::V6),
        }
    }

    // Check only the fixed header. The stack validates lengths, extension
    // headers and checksums after reassembly.
    pub(crate) fn accepts(self, packet: &[u8]) -> bool {
        match packet.first().map(|v| v >> 4) {
            Some(4) => packet.get(16..20) == Some(self.v4.octets().as_slice()),
            Some(6) => self
                .v6
                .is_some_and(|v6| packet.get(24..40) == Some(v6.octets().as_slice())),
            _ => false,
        }
    }
}

impl fmt::Display for Addresses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.v4.fmt(f)?;
        if let Some(v6) = self.v6 {
            write!(f, ",{v6}")?;
        }
        Ok(())
    }
}

fn client_address6(text: &str) -> Option<Ipv6Addr> {
    let net = text.parse::<Ipv6Net>().ok()?;
    let ip = net.addr();
    if text.contains('.')
        || ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || ip.to_ipv4_mapped().is_some()
        || !text.ends_with(&format!("/{}", net.prefix_len()))
    {
        return None;
    }
    if ip != net.network() || net.prefix_len() >= 127 {
        return Some(ip);
    }
    // IPv6 has no broadcast. Reserve the subnet address and the gateway,
    // then draw a host without overflowing even for prefixes shorter than /64.
    if net.broadcast().is_multicast() {
        return None;
    }
    let random = (u128::from(rivulet_tls::crypto::random_u64()) << 64)
        | u128::from(rivulet_tls::crypto::random_u64());
    let count = u128::from(net.hostmask()) - 1;
    Some(Ipv6Addr::from(u128::from(ip) + 2 + random % count))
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
    fn dual_stack_has_one_address_per_family_and_reserves_the_ipv6_gateway() {
        let local = Addresses::parse("10.9.0.0/30,fd09::/126").unwrap();
        assert_eq!(local.v4, Ipv4Addr::new(10, 9, 0, 2));
        assert!(matches!(
            local.v6.unwrap().segments(),
            [0xfd09, 0, 0, 0, 0, 0, 0, 2 | 3]
        ));
        assert_eq!(
            Addresses::parse("10.9.0.2/24,FD09::2/64")
                .unwrap()
                .to_string(),
            "10.9.0.2,fd09::2"
        );
        assert_eq!(
            Addresses::parse("10.9.0.2/24,fd09::/128")
                .unwrap()
                .to_string(),
            "10.9.0.2,fd09::"
        );
        for bad in [
            "fd09::2/64",
            "10.9.0.2/24,",
            "10.9.0.2/24,10.9.0.3/24",
            "10.9.0.2/24,fd09::2/64,fd09::3/64",
            "10.9.0.2/24,::1/128",
            "10.9.0.2/24,::/0",
            "10.9.0.2/24,ff02::1/64",
            "10.9.0.2/24,::ffff:1:2/128",
            "10.9.0.2/24,fd09::/129",
            "10.9.0.2/24,fd09::/064",
        ] {
            assert!(Addresses::parse(bad).is_none(), "{bad}");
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
            ("obfs", json!("quic")),
        ] {
            let mut bad = valid.clone();
            bad[k] = v;
            assert!(Settings::from_json(&bad).is_err());
        }
    }
}
