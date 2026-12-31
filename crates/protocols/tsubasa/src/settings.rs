use ipnet::{Ipv4Net, Ipv6Net};
use rivulet_core::{
    addr::{DomainName, Target},
    component::SettingsError,
};
use rivulet_transport::carrier::Server;
use serde::Deserialize;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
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
    pub(crate) address: Addresses,
    pub(crate) paths: u8,
    pub(crate) also: Vec<Target>,
    pub(crate) fec: bool,
    pub(crate) obfs: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw<'a> {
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
    #[serde(borrow, default)]
    also: Vec<&'a str>,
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
        if value
            .get("also")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|a| a.len() > 15)
        {
            return Err(error("/also", "expected at most 15 additional addresses"));
        }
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
        let mut also = Vec::new();
        if value.get("also").is_some() {
            if raw.look.is_some() || relay_password.is_some() {
                return Err(error(
                    "/also",
                    "additional addresses exclude look and relay",
                ));
            }
            if raw.also.is_empty() || raw.also.len() + usize::from(paths) > 16 {
                return Err(error(
                    "/also",
                    "expected at least one extra address and at most 16 paths in total",
                ));
            }
            let primary = server_address(&raw.server, raw.server_port)
                .ok_or_else(|| error("/server", "expected a unicast server address"))?;
            for (i, text) in raw.also.into_iter().enumerate() {
                let target = server_address(text, raw.server_port)
                    .filter(|t| *t != primary && !also.contains(t))
                    .ok_or_else(|| {
                        error(
                            &format!("/also/{i}"),
                            "expected a distinct unicast server address",
                        )
                    })?;
                also.push(target);
            }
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
            also,
            fec: raw.fec.unwrap_or(true),
            obfs,
            pq,
            streams: raw.streams,
            carrier,
            relay_password,
        })
    }
}

/// Parses a unicast server address. A bare IPv6 literal uses the default
/// port. Brackets are required to supply a port with an IPv6 address.
fn server_address(text: &str, default: u16) -> Option<Target> {
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        (
            host,
            if tail.is_empty() {
                None
            } else {
                Some(tail.strip_prefix(':')?)
            },
        )
    } else if text.parse::<Ipv6Addr>().is_ok() {
        (text, None)
    } else {
        text.split_once(':')
            .map_or((text, None), |(h, p)| (h, Some(p)))
    };
    let port = match port {
        Some(s) if s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok()?,
        Some(_) => return None,
        None => default,
    };
    if port == 0 {
        return None;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return unicast_server(ip, port).map(Target::Socket);
    }
    // Do not pass ambiguous numeric addresses to DNS.
    if host.contains('_') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    Some(Target::Domain(DomainName::new(host).ok()?, port))
}

/// Apply the same unicast checks to numeric and DNS-provided server addresses.
pub(super) fn unicast_server(ip: IpAddr, port: u16) -> Option<SocketAddr> {
    let ip = ip.to_canonical();
    if port == 0
        || ip.is_unspecified()
        || ip.is_multicast()
        || matches!(ip, IpAddr::V4(v) if v.is_broadcast())
    {
        return None;
    }
    Some(SocketAddr::new(ip, port))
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
    fn additional_entries_inherit_the_port_and_share_the_path_budget() {
        let mut cfg = json!({"server":"host.example","server_port":15300,"password":"test-only",
            "also":["2001:db8::7","[2001:db8::7]:80","Other.example","192.0.2.1:1000"],"paths":12});
        let s = Settings::from_json(&cfg).unwrap();
        assert_eq!(s.paths, 12);
        assert_eq!(
            s.also,
            [
                Target::Socket("[2001:db8::7]:15300".parse().unwrap()),
                Target::Socket("[2001:db8::7]:80".parse().unwrap()),
                Target::Domain(DomainName::new("other.example").unwrap(), 15300),
                Target::Socket("192.0.2.1:1000".parse().unwrap()),
            ]
        );
        cfg["paths"] = json!(13);
        assert!(Settings::from_json(&cfg).is_err());
        cfg["paths"] = json!(1);
        for (key, value) in [("look", json!("quic")), ("relay_password", json!("relay"))] {
            let mut bad = cfg.clone();
            bad[key] = value;
            assert!(Settings::from_json(&bad).is_err());
        }
        for invalid in [
            json!(null),
            json!([]),
            json!("other"),
            json!(["Host.example.:15300"]),
            json!(["[2001:db8::7]", "2001:db8::7"]),
            json!(["secret@host:1"]),
            json!(["[host]:42"]),
            json!(["host:0"]),
            json!(["host:65536"]),
            json!(["host:+1"]),
            json!(["010.1.1.1"]),
            json!(["::"]),
            json!(["ff02::1"]),
            json!(["255.255.255.255"]),
            json!(["[::1"]),
            json!([""]),
            json!(["a,b"]),
            json!(["host/path"]),
        ] {
            cfg["also"] = invalid;
            let errors = Settings::from_json(&cfg).err().unwrap();
            assert!(!errors[0].message.contains("secret"));
        }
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
