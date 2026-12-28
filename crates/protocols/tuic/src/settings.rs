use rivulet_core::component::{Capabilities, SettingsError, UdpSupport};
use rivulet_transport::{
    carrier::Server,
    quic::congestion::{BbrConfig, ControllerFactory, CubicConfig, NewRenoConfig},
    settings::{Tls, duration, tls::Requirement},
};
use serde::Deserialize;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    #[default]
    Native,
    Quic,
}

impl Mode {
    pub(crate) fn capabilities(self) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: match self {
                Self::Native => UdpSupport::Native,
                Self::Quic => UdpSupport::OverStream,
            },
            multiplexed: true,
            requires_privilege: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Congestion {
    #[default]
    Cubic,
    NewReno,
    Bbr,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: u16,
    uuid: String,
    password: String,
    #[serde(default)]
    congestion_control: Congestion,
    #[serde(default)]
    udp_relay_mode: Mode,
    heartbeat: Option<String>,
    tls: Option<Value>,
}

pub(crate) struct Settings {
    pub(crate) server: Server,
    pub(crate) uuid: [u8; 16],
    pub(crate) password: Zeroizing<String>,
    pub(crate) mode: Mode,
    pub(crate) heartbeat: Duration,
    pub(crate) tls: Tls,
    congestion: Congestion,
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

impl Settings {
    pub(crate) fn from_json(value: &Value) -> Result<Self, Vec<SettingsError>> {
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let password = Zeroizing::new(raw.password);
        let mut errors = Vec::new();
        if raw.server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let server = Server::parse(&raw.server, raw.server_port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        let uuid = Uuid::try_parse(&raw.uuid)
            .map_err(|_| errors.push(error("/uuid", "invalid UUID")))
            .ok();
        let heartbeat = duration(raw.heartbeat.as_deref().unwrap_or("10s"))
            .filter(|v| !v.is_zero() && std::time::Instant::now().checked_add(*v).is_some());
        if heartbeat.is_none() {
            errors.push(error("/heartbeat", "expected a positive duration"));
        }
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            Requirement::Always("TUIC"),
            &mut errors,
        );
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("validated server"),
            uuid: uuid.expect("validated UUID").into_bytes(),
            password,
            mode: raw.udp_relay_mode,
            heartbeat: heartbeat.expect("validated heartbeat"),
            tls: tls.expect("validated TLS"),
            congestion: raw.congestion_control,
        })
    }

    pub(crate) fn controller(&self) -> Arc<dyn ControllerFactory + Send + Sync> {
        match self.congestion {
            Congestion::Cubic => Arc::new(CubicConfig::default()),
            Congestion::NewReno => Arc::new(NewRenoConfig::default()),
            Congestion::Bbr => Arc::new(BbrConfig::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_credentials_transport_and_heartbeat() {
        let mut raw = json!({
            "server":"example.org", "server_port":443, "password":"secret",
            "uuid":"550e8400-e29b-41d4-a716-446655440000"
        });
        let settings = Settings::from_json(&raw).unwrap();
        assert_eq!(settings.mode, Mode::Native);
        assert_eq!(settings.heartbeat, Duration::from_secs(10));
        assert!(!settings.tls.insecure);
        raw["udp_relay_mode"] = json!("quic");
        raw["congestion_control"] = json!("new_reno");
        raw["heartbeat"] = json!("2s");
        let settings = Settings::from_json(&raw).unwrap();
        assert_eq!(settings.mode.capabilities().udp, UdpSupport::OverStream);
        assert!(matches!(settings.congestion, Congestion::NewReno));
        raw["uuid"] = json!("bad");
        raw["heartbeat"] = json!("0ms");
        raw["tls"] = json!({"enabled":false,"insecure":true});
        let errors = Settings::from_json(&raw).err().unwrap();
        let paths = errors.iter().map(|e| e.path.as_str()).collect::<Vec<_>>();
        assert_eq!(paths, ["/uuid", "/heartbeat", "/tls/enabled"]);
    }
}
