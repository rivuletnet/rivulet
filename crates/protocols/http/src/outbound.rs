//! The `http` outbound and its factory.
use crate::{basic, client, outbound_settings::OutboundSettings};
use rivulet_core::{
    addr::DomainName,
    addr::Target,
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FileRef,
        OutboundFactory, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone},
    stream::Duplex,
};
use rivulet_transport::{
    carrier::{self, Assembly, CarrierConnector, Host},
    exchange::Exchange,
    settings::tls::valid_pem,
};
use std::{fmt, sync::Arc};

const CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::None,
    multiplexed: false,
    requires_privilege: false,
};

/// The only ALPN offered over TLS: the tunnel is HTTP/1.1 `CONNECT`.
const ALPN: &[&[u8]] = &[b"http/1.1"];

/// Registers the `http` outbound type.
#[derive(Clone, Copy, Debug, Default)]
pub struct HttpOutboundFactory;

impl SettingsFactory for HttpOutboundFactory {
    fn type_name(&self) -> &'static str {
        crate::TYPE_NAME
    }

    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(OutboundSettings::from_json(settings)?))
    }

    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        CAPABILITIES
    }

    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }

    fn effective_fields(
        &self,
        settings: &ValidatedSettings,
    ) -> Vec<(&'static str, rivulet_core::component::FactValue)> {
        use rivulet_core::component::FactValue;
        let Some(s) = settings.downcast_ref::<OutboundSettings>() else {
            return Vec::new();
        };
        let port = s.server.port;
        vec![
            ("server_port", FactValue::Number(port.into())),
            ("tls/enabled", FactValue::Flag(s.tls.is_some())),
        ]
    }
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<OutboundSettings>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }

    /// `tls.certificate_path`, as configured, when TLS is enabled.
    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        settings
            .downcast_ref::<OutboundSettings>()
            .and_then(|s| s.tls.as_ref()?.file("/tls"))
            .into_iter()
            .collect()
    }

    fn check_file(&self, _: &ValidatedSettings, _: &FileRef, content: &[u8]) -> Result<(), String> {
        if valid_pem(content) {
            Ok(())
        } else {
            Err("invalid PEM certificate".into())
        }
    }
}

impl OutboundFactory for HttpOutboundFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<OutboundSettings>()
            .ok_or("settings were not validated by the http outbound factory")?;
        Ok(Arc::new(HttpOutbound::new(settings, &ctx)?))
    }
}

/// The `http` outbound dialer: `CONNECT` tunnels through an HTTP proxy,
/// optionally over TLS, over a carrier from the shared transport layer
/// (the proxy dialed through [`BuildContext::dialer`], then TLS).
///
/// [`Dialer::connect`] returns the tunnel once the proxy answers with a 2xx
/// status; a refusal becomes an error of the kind matching the status. There
/// is no plain (absolute-form) forwarding and no UDP.
pub struct HttpOutbound {
    connector: Arc<dyn CarrierConnector>,
    authorization: Option<String>,
    pool: BufPool,
}

impl fmt::Debug for HttpOutbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpOutbound").finish_non_exhaustive()
    }
}

impl HttpOutbound {
    /// Builds an outbound from validated settings, connecting through
    /// [`BuildContext::dialer`]. Reads `tls.certificate_path` relative to
    /// [`BuildContext::base_dir`].
    pub fn new(settings: &OutboundSettings, ctx: &BuildContext) -> Result<Self, BuildError> {
        let extra_ca = match &settings.tls {
            Some(tls) => tls.certificates(ctx.base_dir.as_deref(), "tls.certificate_path")?,
            None => None,
        };
        let connector = carrier::assemble(
            Assembly {
                server: settings.server.clone(),
                tls: settings.tls.as_ref(),
                extra_ca: extra_ca.as_deref(),
                alpn: ALPN,
                transport: None,
            },
            ctx,
        )?;
        Ok(Self {
            connector,
            authorization: settings
                .credentials
                .as_ref()
                .map(|(u, p)| basic::authorization(u, p)),
            pool: ctx.pool.clone(),
        })
    }

    async fn tunnel(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        let carrier = self.connector.connect(ctx).await?;
        let mut exchange = Exchange::new(carrier.stream, self.pool.clone());
        client::connect(&mut exchange, target, self.authorization.as_deref(), || {
            ctx.reached(Milestone::Requested)
        })
        .await?;
        // The proxy answers once it connected to the target.
        ctx.reached(Milestone::Confirmed);
        Ok(exchange.into_duplex())
    }
}

impl Dialer for HttpOutbound {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.tunnel(ctx, target))
    }

    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async {
            Err(FlowError::new(
                FlowErrorKind::Unsupported,
                "the http outbound does not carry UDP",
            ))
        })
    }
}
