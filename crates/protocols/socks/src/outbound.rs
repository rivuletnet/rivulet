//! The `socks` outbound and its factory.
use crate::{association, client, codec, outbound_settings::OutboundSettings};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, OutboundFactory,
        SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone},
    stream::Duplex,
};
use rivulet_transport::exchange::Exchange;
use std::{
    fmt,
    future::Future,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};

/// UDP over TCP carries datagrams on a stream; otherwise they go to the
/// server's relay natively.
fn capabilities(udp_over_tcp: bool) -> Capabilities {
    Capabilities {
        tcp: true,
        udp: if udp_over_tcp {
            UdpSupport::OverStream
        } else {
            UdpSupport::Native
        },
        multiplexed: false,
        requires_privilege: false,
    }
}

/// Registers the `socks` outbound type.
#[derive(Clone, Copy, Debug, Default)]
pub struct SocksOutboundFactory;

impl SettingsFactory for SocksOutboundFactory {
    fn type_name(&self) -> &'static str {
        crate::TYPE_NAME
    }

    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(OutboundSettings::from_json(settings)?))
    }

    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        capabilities(
            settings
                .downcast_ref::<OutboundSettings>()
                .is_some_and(|s| s.udp_over_tcp.is_some()),
        )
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
        let port = match &s.server {
            Target::Domain(_, p) => *p,
            Target::Socket(a) => a.port(),
        };
        vec![("server_port", FactValue::Number(port.into()))]
    }
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<OutboundSettings>()?.server {
            Target::Domain(name, _) => Some(name.clone()),
            Target::Socket(_) => None,
        }
    }
}

impl OutboundFactory for SocksOutboundFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<OutboundSettings>()
            .ok_or("settings were not validated by the socks outbound factory")?
            .clone();
        Ok(Arc::new(SocksOutbound::new(settings, &ctx)))
    }
}

/// The `socks` outbound dialer: a SOCKS5 client reaching its server through
/// [`BuildContext::dialer`].
///
/// - [`Dialer::connect`] sends `CONNECT`; the stream is handed back once the
///   server reports success, and a refusal becomes an error of the kind
///   matching the reply code.
/// - [`Dialer::open_datagrams`] sends `UDP ASSOCIATE` on a control
///   connection and exchanges datagrams with the server's relay through the
///   lower dialer's datagram session. A relay reported as `0.0.0.0` or `::`,
///   or on loopback while the server is not, is taken to be on the
///   configured server. Fragmented datagrams are dropped.
/// - With `udp_over_tcp`, [`Dialer::open_datagrams`] instead sends
///   `CONNECT` to the UDP over TCP destination and carries the datagrams on
///   that stream ([`rivulet_transport::uot`]).
pub struct SocksOutbound {
    settings: OutboundSettings,
    capabilities: Capabilities,
    dialer: Arc<dyn Dialer>,
    pool: BufPool,
    cancel: CancellationToken,
}

impl fmt::Debug for SocksOutbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SocksOutbound")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl SocksOutbound {
    /// Builds an outbound from validated settings, connecting through
    /// [`BuildContext::dialer`].
    pub fn new(settings: OutboundSettings, ctx: &BuildContext) -> Self {
        Self {
            capabilities: capabilities(settings.udp_over_tcp.is_some()),
            settings,
            dialer: ctx.dialer.clone(),
            pool: ctx.pool.clone(),
            cancel: ctx.cancel.clone(),
        }
    }

    /// Runs `operation` unless the instance is cancelled first.
    async fn until_cancelled<T>(
        &self,
        operation: impl Future<Output = Result<T, FlowError>>,
    ) -> Result<T, FlowError> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                Err(FlowError::new(FlowErrorKind::Cancelled, "component closed"))
            }
            result = operation => result,
        }
    }

    /// Connects to the server and runs the handshake for `command`, calling
    /// `sent` once the command went out.
    async fn request(
        &self,
        ctx: &FlowContext,
        command: u8,
        target: &Target,
        sent: impl FnOnce(),
    ) -> Result<(Exchange, Target), FlowError> {
        let stream = self
            .dialer
            .connect(ctx, &self.settings.server)
            .await
            .map_err(FlowError::on_proxy_path)?;
        let mut exchange = Exchange::new(stream, self.pool.clone());
        let bound = client::handshake(
            &mut exchange,
            self.settings.credentials.as_ref(),
            command,
            target,
            sent,
        )
        .await?;
        Ok((exchange, bound))
    }

    async fn open_tunnel(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        let (exchange, _) = self
            .until_cancelled(self.request(ctx, codec::CMD_CONNECT, target, || {
                ctx.reached(Milestone::Requested);
            }))
            .await?;
        // The server replies once it connected to the target.
        ctx.reached(Milestone::Confirmed);
        Ok(exchange.into_duplex())
    }

    async fn open_association(&self, ctx: &FlowContext) -> Result<DatagramSession, FlowError> {
        if let Some(uot) = self.settings.udp_over_tcp {
            let (exchange, _) = self
                .until_cancelled(self.request(ctx, codec::CMD_CONNECT, &uot.target(), || {}))
                .await?;
            return Ok(uot.session(exchange.into_duplex(), self.pool.clone()));
        }
        // The client's own UDP address is not known before the lower session
        // sends, so the request names none (RFC 1928 allows zeros).
        let any = Target::Socket(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
        let (exchange, bound, lower) = self
            .until_cancelled(async {
                let (exchange, bound) = self
                    .request(ctx, codec::CMD_UDP_ASSOCIATE, &any, || {})
                    .await?;
                let lower = self.dialer.open_datagrams(ctx).await?;
                Ok((exchange, bound, lower))
            })
            .await?;
        Ok(association::session(
            exchange.into_duplex(),
            lower,
            association::relay_target(bound, &self.settings.server),
            self.pool.clone(),
            self.cancel.child_token(),
        ))
    }
}

impl Dialer for SocksOutbound {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.open_tunnel(ctx, target))
    }

    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(self.open_association(ctx))
    }
}
