//! Outbound connections through the injected dialer, so the control
//! server and DERP can later be reached through a proxy (`detour`).
use crate::Error;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    compat::{self, TokioStream},
    component::Dialer,
    flow::{FlowContext, Network},
    generation::Generation,
    tag::Tag,
};
use rivulet_tls::{ClientConfig, ServerName};
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

/// Where a server is and how to verify it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    /// Host name or address literal, as in the URL.
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: bool,
}

impl Endpoint {
    /// The `Host` header value: the host, and the port unless it is the
    /// scheme's default.
    pub(crate) fn authority(&self) -> String {
        let default = if self.tls { 443 } else { 80 };
        let host = match self.host.parse::<IpAddr>() {
            Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
            _ => self.host.clone(),
        };
        if self.port == default {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    pub(crate) fn target(&self) -> Result<Target, Error> {
        match self.host.parse::<IpAddr>() {
            Ok(ip) => Ok(Target::Socket(SocketAddr::new(ip, self.port))),
            Err(_) => DomainName::new(&self.host)
                .map(|name| Target::Domain(name, self.port))
                .map_err(|e| Error::Config(format!("host {:?}: {e}", self.host))),
        }
    }
}

/// Opens TCP connections through the dialer and layers TLS when asked.
#[derive(Clone)]
pub(crate) struct Connector {
    /// Replaceable, so a new `detour` takes effect without a new login.
    pub(crate) dialer: Arc<std::sync::RwLock<Arc<dyn Dialer>>>,
    pub(crate) tag: Tag,
    pub(crate) pool: BufPool,
    /// Client TLS configuration offering only `http/1.1`.
    pub(crate) tls: ClientConfig,
}

impl fmt::Debug for Connector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connector")
            .field("tag", &self.tag)
            .finish_non_exhaustive()
    }
}

impl Connector {
    pub(crate) fn retry_after(&self, error: &Error) -> Option<Self> {
        let cause = match error {
            Error::Connect(e) if e.policy_denied() => return None,
            Error::Connect(_) => "tailscale.connect",
            Error::Io(_) | Error::Http2(_) => "tailscale.transport",
            Error::Control(_) | Error::Status { .. } | Error::Derp(_) => "tailscale.handshake",
            _ => return None,
        };
        let direct = self
            .dialer
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .direct_retry(cause)?;
        Some(Self {
            dialer: Arc::new(std::sync::RwLock::new(direct)),
            ..self.clone()
        })
    }

    /// Connects to `endpoint`, dialing `address` instead of resolving the
    /// host when given. With TLS, the certificate is verified against
    /// `verify_name` (or the host).
    pub(crate) async fn connect(
        &self,
        endpoint: &Endpoint,
        address: Option<IpAddr>,
        verify_name: Option<&str>,
    ) -> Result<TokioStream, Error> {
        let target = match address {
            Some(ip) => Target::Socket(SocketAddr::new(ip, endpoint.port)),
            None => endpoint.target()?,
        };
        let ctx = FlowContext::new(
            Network::Tcp,
            self.tag.clone(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            endpoint.target()?,
            Generation::default(),
        );
        let dialer = self
            .dialer
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let stream = dialer.connect(&ctx, &target).await?;
        if !endpoint.tls {
            return Ok(compat::into_tokio(stream, self.pool.clone()));
        }
        let name = verify_name.unwrap_or(&endpoint.host);
        let server = match name.parse::<IpAddr>() {
            Ok(ip) => ServerName::Ip(ip),
            Err(_) => ServerName::Dns(name.to_owned()),
        };
        let (stream, _) =
            rivulet_transport::tls::connect(stream, &self.tls, &server, self.pool.clone()).await?;
        Ok(compat::into_tokio(stream, self.pool.clone()))
    }
}
