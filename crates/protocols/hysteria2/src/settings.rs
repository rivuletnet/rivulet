use http::HeaderValue;
use rivulet_core::component::SettingsError;
use rivulet_transport::{
    carrier::Server,
    quic::congestion::{BbrConfig, ControllerFactory, NewRenoConfig},
    settings::{Tls, duration, tls::Requirement},
};
use serde::Deserialize;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use zeroize::Zeroizing;

pub(crate) struct Settings {
    pub(crate) server: Server,
    pub(crate) ports: Arc<[u16]>,
    pub(crate) hop_interval: Duration,
    pub(crate) password: HeaderValue,
    pub(crate) upload: Option<u64>,
    pub(crate) download: u64,
    pub(crate) congestion: Congestion,
    pub(crate) salamander: Option<Arc<Zeroizing<String>>>,
    pub(crate) tls: Tls,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Congestion {
    #[default]
    Bbr,
    Reno,
}

impl Congestion {
    pub(crate) fn factory(self) -> Arc<dyn ControllerFactory + Send + Sync> {
        match self {
            Self::Bbr => Arc::new(BbrConfig::default()),
            Self::Reno => Arc::new(NewRenoConfig::default()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: Option<u16>,
    #[serde(default)]
    server_ports: Vec<String>,
    hop_interval: Option<String>,
    password: String,
    up_mbps: Option<u32>,
    down_mbps: Option<u32>,
    #[serde(default)]
    congestion: Congestion,
    obfs: Option<Obfs>,
    tls: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Obfs {
    #[serde(rename = "type")]
    kind: String,
    password: String,
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

fn range(text: &str) -> Option<(u16, u16)> {
    let (first, last) = text.split_once(':').unwrap_or((text, text));
    let port = |text: &str| {
        (text.len() <= 5 && text.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| text.parse::<u16>().ok())
            .flatten()
    };
    let (first, last) = (port(first)?, port(last)?);
    (first != 0 && last >= first).then_some((first, last))
}

fn ports(raw: &Raw, errors: &mut Vec<SettingsError>) -> Arc<[u16]> {
    if raw.server_ports.is_empty() {
        return match raw.server_port {
            Some(port) if port != 0 => Arc::from([port]),
            _ => {
                errors.push(error(
                    "/server_port",
                    "a nonzero port or server_ports is required",
                ));
                Arc::from([])
            }
        };
    }
    let mut ranges = Vec::with_capacity(raw.server_ports.len());
    for (index, text) in raw.server_ports.iter().enumerate() {
        if let Some((first, last)) = range(text) {
            ranges.push((u32::from(first), u32::from(last)));
        } else {
            errors.push(error(
                &format!("/server_ports/{index}"),
                "expected a port or a range such as 2000:3000",
            ));
        }
    }
    ranges.sort_unstable();
    let mut covered = 0;
    let mut ports = Vec::new();
    for (first, last) in ranges {
        ports.extend((first.max(covered + 1)..=last).map(|port| port as u16));
        covered = covered.max(last);
    }
    ports.into()
}

impl Settings {
    pub(crate) fn from_json(value: &Value) -> Result<Self, Vec<SettingsError>> {
        let mut raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        let ports = ports(&raw, &mut errors);
        let server = Server::parse(&raw.server, ports.first().copied().unwrap_or_default())
            .map_err(|cause| errors.push(error("/server", cause)))
            .ok();
        let hop_interval = match raw.hop_interval.as_deref() {
            None | Some("") => Duration::from_secs(30),
            Some(text) => duration(text).filter(|d| !d.is_zero()).unwrap_or_else(|| {
                errors.push(error("/hop_interval", "expected a positive duration"));
                Duration::ZERO
            }),
        };
        let raw_password = Zeroizing::new(std::mem::take(&mut raw.password));
        let password = HeaderValue::from_str(&raw_password)
            .ok()
            .filter(|h| !h.is_empty() && raw_password.trim() == raw_password.as_str());
        if password.is_none() {
            errors.push(error(
                "/password",
                "expected a nonempty HTTP header value without surrounding whitespace",
            ));
        }
        let salamander = raw.obfs.map(|obfs| {
            let password = Zeroizing::new(obfs.password);
            if obfs.kind != "salamander" {
                errors.push(error("/obfs/type", "only salamander is supported"));
            }
            if password.is_empty() {
                errors.push(error("/obfs/password", "password must not be empty"));
            }
            Arc::new(password)
        });
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            Requirement::Always("Hysteria2"),
            &mut errors,
        );
        if !errors.is_empty() {
            return Err(errors);
        }
        let mut password = password.expect("validated password");
        password.set_sensitive(true);
        Ok(Self {
            server: server.expect("validated server"),
            ports,
            hop_interval,
            password,
            upload: raw.up_mbps.filter(|rate| *rate != 0).map(bytes_per_second),
            download: bytes_per_second(raw.down_mbps.unwrap_or_default()),
            congestion: raw.congestion,
            salamander,
            tls: tls.expect("validated TLS"),
        })
    }
}

fn bytes_per_second(mbps: u32) -> u64 {
    u64::from(mbps) * 125_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_congestion_controller() {
        let mut raw = json!({
            "server": "host.invalid", "server_port": 443, "password": "secret"
        });
        assert_eq!(
            Settings::from_json(&raw).unwrap().congestion,
            Congestion::Bbr
        );
        raw["congestion"] = json!("bbr");
        assert_eq!(
            Settings::from_json(&raw).unwrap().congestion,
            Congestion::Bbr
        );
        raw["congestion"] = json!("reno");
        assert_eq!(
            Settings::from_json(&raw).unwrap().congestion,
            Congestion::Reno
        );
        raw["congestion"] = json!("cubic");
        assert!(Settings::from_json(&raw).is_err());
    }

    #[test]
    fn validates_ports_rates_and_tls() {
        let settings = Settings::from_json(&json!({
            "server": "2001:db8::1", "server_port": 443,
            "server_ports": ["3001:3004", "3000", "3002:3003"],
            "hop_interval": "5s", "password": "name:password", "up_mbps": 80,
            "tls": {"insecure": true}, "obfs": {"type": "salamander", "password": "secret"}
        }))
        .unwrap();
        assert_eq!(&*settings.ports, &[3000, 3001, 3002, 3003, 3004]);
        assert_eq!(settings.hop_interval, Duration::from_secs(5));
        assert_eq!(settings.upload, Some(10_000_000));
        assert_eq!(settings.download, 0);
        assert!(settings.tls.insecure);
        assert!(settings.password.is_sensitive());

        let errors = Settings::from_json(&json!({
            "server": "host.invalid", "server_ports": ["5000:4000"],
            "password": "bad\r\nvalue", "hop_interval": "0s",
            "obfs": {"type": "invalid", "password": ""},
            "tls": {"reality": {"enabled": false}}
        }))
        .err()
        .unwrap();
        let paths: Vec<_> = errors.iter().map(|error| error.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/server_ports/0",
                "/hop_interval",
                "/password",
                "/obfs/type",
                "/obfs/password",
                "/tls/reality",
            ]
        );
    }

    #[test]
    fn requires_tls_and_a_port() {
        let errors = Settings::from_json(&json!({
            "server": "host.invalid", "server_port": 0, "password": "secret",
            "tls": {"enabled": false}
        }))
        .err()
        .unwrap();
        assert_eq!(
            errors.into_iter().map(|e| e.path).collect::<Vec<_>>(),
            ["/server_port", "/tls/enabled",]
        );
    }
}
