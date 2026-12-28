use http::HeaderValue;
use rivulet_core::component::SettingsError;
use rivulet_tls::ServerName;
use rivulet_transport::{
    carrier::Server,
    settings::{Tls, tls::Requirement},
    tunnel,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw<'a> {
    server: &'a str,
    server_port: u16,
    username: &'a str,
    password: &'a str,
    #[serde(default)]
    quic: bool,
    tls: Option<Value>,
}

pub(crate) struct Settings {
    pub(crate) server: Server,
    pub(crate) credentials: HeaderValue,
    pub(crate) quic: bool,
    pub(crate) tls: Tls,
}

fn error(path: &str, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.to_owned(),
        message: message.into(),
    }
}

impl Settings {
    pub(crate) fn parse(value: &Value) -> Result<Self, Vec<SettingsError>> {
        // Serde includes the supplied number in a string type error.
        // Validate credentials before serializing any diagnostic.
        for field in ["username", "password"] {
            if !value.get(field).is_some_and(Value::is_string) {
                return Err(vec![error(
                    &format!("/{field}"),
                    "expected a Basic credential string",
                )]);
            }
        }
        let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
        let mut errors = Vec::new();
        if raw.server_port == 0 {
            errors.push(error("/server_port", "must be nonzero"));
        }
        let server = Server::parse(raw.server, raw.server_port)
            .map_err(|e| errors.push(error("/server", e)))
            .ok();
        if raw.username.is_empty()
            || raw.username.contains(':')
            || raw.username.chars().any(char::is_control)
        {
            errors.push(error(
                "/username",
                "expected a nonempty username without colons or control characters",
            ));
        }
        if raw.password.is_empty() || raw.password.chars().any(char::is_control) {
            errors.push(error(
                "/password",
                "expected a nonempty password without control characters",
            ));
        }
        let tls = Tls::parse(
            raw.tls.as_ref(),
            "/tls",
            Requirement::Always("TrustTunnel"),
            &mut errors,
        );
        if let (Some(server), Some(tls)) = (&server, &tls)
            && matches!(tls.server_name(&server.host_text()), ServerName::Ip(_))
        {
            errors.push(error(
                "/tls/server_name",
                "TrustTunnel requires a DNS name for SNI",
            ));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Self {
            server: server.expect("validated server"),
            credentials: tunnel::basic(raw.username, raw.password),
            quic: raw.quic,
            tls: tls.expect("validated TLS"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requires_a_verified_endpoint_and_unambiguous_credentials() {
        let mut value = json!({
            "server": "192.0.2.1", "server_port": 443, "username": "user", "password": "x:y",
            "tls": {"server_name": "tunnel.test"}
        });
        let settings = Settings::parse(&value).unwrap();
        assert!(!settings.quic);
        assert!(settings.credentials.is_sensitive());
        value["password"] = json!(39416528);
        let errors = Settings::parse(&value).err().unwrap();
        assert_eq!(errors[0].path, "/password");
        assert!(!errors[0].message.contains("39416528"));
        value["tls"] = json!({});
        value["username"] = json!("u:r");
        value["password"] = json!("a-secret\r");
        let errors = Settings::parse(&value).err().unwrap();
        assert_eq!(
            errors.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
            ["/username", "/password", "/tls/server_name"]
        );
        assert!(!format!("{errors:?}").contains("a-secret"));
        value["username"] = json!("user");
        value["password"] = json!("secret");
        value["server"] = json!("tunnel.test");
        value["tls"] = json!({"enabled": false});
        assert!(Settings::parse(&value).is_err());
    }
}
