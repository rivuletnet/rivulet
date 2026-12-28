use crate::wire::Password;
use rivulet_core::component::{Capabilities, SettingsError, UdpSupport};
use rivulet_transport::{
    carrier::{self, Server},
    settings::{Multiplex, Tls, Transport, tls::Requirement},
};
use serde::Deserialize;
use serde_json::Value;
use zeroize::Zeroizing;

pub(crate) struct Settings {
    pub(crate) server: Server,
    pub(crate) password: Password,
    pub(crate) tls: Tls,
    pub(crate) transport: Option<Transport>,
    pub(crate) multiplex: Option<Multiplex>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    server: String,
    server_port: u16,
    password: String,
    tls: Option<Value>,
    transport: Option<Value>,
    multiplex: Option<Value>,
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
        if password.is_empty() {
            errors.push(error("/password", "password must not be empty"));
        }
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            Requirement::Always("Trojan"),
            &mut errors,
        );
        let transport = raw.transport.as_ref().and_then(|transport| {
            carrier::parse_transport(transport, tls.as_ref(), "/transport", &mut errors)
        });
        let multiplex = raw
            .multiplex
            .as_ref()
            .and_then(|config| Multiplex::parse(config, "/multiplex", &mut errors));
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("validated server"),
            password: Password::new(password.as_bytes()),
            tls: tls.expect("validated TLS"),
            transport,
            multiplex,
        })
    }

    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::OverStream,
            multiplexed: self.multiplex.is_some()
                || self.transport.as_ref().is_some_and(Transport::multiplexed),
            requires_privilege: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_cleartext_or_empty_credentials() {
        let raw = json!({
            "server":"example.test", "server_port":443, "password":"",
            "tls":{"enabled":false}
        });
        let errors = Settings::from_json(&raw).err().unwrap();
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/password", "/tls/enabled"]);
    }
}
